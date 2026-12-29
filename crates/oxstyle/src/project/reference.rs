use std::{
    ffi::OsString,
    fs,
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Component, Path, PathBuf},
    sync::Arc,
};

use globset::{GlobBuilder, GlobMatcher};
use ignore::WalkBuilder;
use oxc_css_parser::{Allocator, ParserBuilder, Syntax, ast::Stylesheet};
use rustc_hash::FxHashSet;

use super::{
    ConfigFailure, ProjectError, SourceText,
    file_kind::{FileKind, syntax_from_name},
    runner::embedded_reference_sections,
};
use crate::{
    config::{ReferenceFileEntry, ReferenceLoader, ResolvedConfig},
    lint::ReferenceRoots,
    utils::scan::{ImportKind, for_each_import_specifier},
};

const INVALID_ENTRY: &str = "Every entry in the \"referenceFiles\" configuration property must be a string or an object with a \"files\" property, e.g. { \"referenceFiles\": [\"tokens.css\"] }.";

/// Maximum number of imported stylesheet files added to one file's reference graph.
const MAX_PROJECT_DEPENDENCY_FILES: usize = 256;
/// Maximum import nesting depth followed from the linted file.
const MAX_PROJECT_DEPENDENCY_DEPTH: usize = 32;
/// Maximum total size of imported stylesheet text added to one file's reference graph.
const MAX_PROJECT_DEPENDENCY_BYTES: usize = 8 * 1024 * 1024;
/// Stylesheet extensions accepted as local project dependencies.
const STYLE_EXTENSIONS: &[&str] = &[
    "css", "pcss", "postcss", "scss", "sass", "sss", "sugarss", "less",
];

struct ReferenceFailure {
    message: String,
}

impl ReferenceFailure {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

pub(crate) fn load_reference_roots(
    resolved: &ResolvedConfig,
) -> Result<Arc<ReferenceRoots>, ProjectError> {
    if let Some(roots) = resolved.reference_roots() {
        return Ok(roots);
    }
    let mut builder = RootBuilder::default();
    for entry in &resolved.reference_files {
        builder
            .add_entry(entry)
            .map_err(|error| ProjectError::Config(ConfigFailure::ReferenceFiles(error.message)))?;
    }
    let roots = Arc::new(builder.finish());
    resolved.cache_reference_roots(Arc::clone(&roots));
    Ok(roots)
}

/// Reference roots for linting one text: the configured `referenceFiles` roots plus,
/// when project analysis is enabled and the file has a path, the local stylesheet
/// dependency graph rooted at that file.
pub(crate) fn reference_roots_for_file(
    resolved: &ResolvedConfig,
    path: Option<&Path>,
    source: &str,
    kind: FileKind,
    syntax_override: Option<Syntax>,
) -> Result<Arc<ReferenceRoots>, ProjectError> {
    let configured = load_reference_roots(resolved)?;
    if !resolved.options.project_analysis {
        return Ok(configured);
    }
    let Some(path) = path else {
        return Ok(configured);
    };
    let graph = build_project_graph(&configured, path, source, kind, syntax_override);
    if graph.sources.is_empty() {
        return Ok(configured);
    }
    let mut sources: Vec<String> = configured.sources().map(str::to_owned).collect();
    let mut files: Vec<PathBuf> = configured.file_paths().to_vec();
    sources.extend(graph.sources);
    files.extend(graph.files);
    Ok(Arc::new(ReferenceRoots::new(sources, files)))
}

/// Files in the project dependency graph for `path`, used as extra cache inputs.
pub(crate) fn project_dependency_files(
    resolved: &ResolvedConfig,
    configured: &ReferenceRoots,
    path: &Path,
    kind: FileKind,
    syntax_override: Option<Syntax>,
) -> Vec<PathBuf> {
    if !resolved.options.project_analysis {
        return Vec::new();
    }
    let Ok(bytes) = fs::read(path) else {
        return Vec::new();
    };
    let source = SourceText::from_bytes(bytes);
    build_project_graph(configured, path, source.text(), kind, syntax_override).files
}

struct ProjectGraph {
    visited: FxHashSet<PathBuf>,
    files: Vec<PathBuf>,
    sources: Vec<String>,
    total_bytes: usize,
}

fn build_project_graph(
    configured: &ReferenceRoots,
    path: &Path,
    source: &str,
    kind: FileKind,
    syntax_override: Option<Syntax>,
) -> ProjectGraph {
    let mut graph = ProjectGraph {
        visited: FxHashSet::default(),
        files: Vec::new(),
        sources: Vec::new(),
        total_bytes: 0,
    };
    graph.visited.insert(canonical_key(path));
    for file in configured.file_paths() {
        graph.visited.insert(canonical_key(file));
    }
    let base_dir = path.parent().unwrap_or_else(|| Path::new("."));
    if kind.is_embedded() {
        let default_syntax = syntax_override.unwrap_or_else(|| kind.syntax());
        for (section, syntax) in embedded_reference_sections(source, kind, default_syntax) {
            for spec in collect_import_specs(section, syntax) {
                graph.add_spec(&spec, syntax, base_dir, 1);
            }
        }
    } else {
        let syntax = syntax_override.unwrap_or_else(|| kind.syntax());
        for spec in collect_import_specs(source, syntax) {
            graph.add_spec(&spec, syntax, base_dir, 1);
        }
    }
    graph
}

impl ProjectGraph {
    fn add_spec(&mut self, raw: &str, importer_syntax: Syntax, base_dir: &Path, depth: usize) {
        if self.files.len() >= MAX_PROJECT_DEPENDENCY_FILES
            || self.total_bytes >= MAX_PROJECT_DEPENDENCY_BYTES
        {
            return;
        }
        let Some(spec) = local_specifier(raw) else {
            return;
        };
        let Some(resolved) = resolve_dependency(base_dir, spec, importer_syntax) else {
            return;
        };
        self.add_file(resolved, depth);
    }

    fn add_file(&mut self, path: PathBuf, depth: usize) {
        if self.files.len() >= MAX_PROJECT_DEPENDENCY_FILES {
            return;
        }
        let key = canonical_key(&path);
        if !self.visited.insert(key) {
            return;
        }
        let Ok(metadata) = fs::metadata(&path) else {
            return;
        };
        if !metadata.is_file() {
            return;
        }
        let Ok(metadata_len) = usize::try_from(metadata.len()) else {
            return;
        };
        if metadata_len > MAX_PROJECT_DEPENDENCY_BYTES.saturating_sub(self.total_bytes) {
            return;
        }
        let Ok(text) = fs::read_to_string(&path) else {
            return;
        };
        let Some(kind) = FileKind::from_path(&path) else {
            return;
        };
        let base_dir = path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        let syntax = kind.syntax();
        if kind.is_embedded() {
            let sections: Vec<(String, Syntax)> = embedded_reference_sections(&text, kind, syntax)
                .into_iter()
                .map(|(section, section_syntax)| (section.to_owned(), section_syntax))
                .collect();
            if sections.is_empty() {
                return;
            }
            self.files.push(path);
            self.total_bytes += text.len();
            for (section, section_syntax) in sections {
                let specs = collect_import_specs(&section, section_syntax);
                self.sources
                    .push(reference_dependency_source(&section, section_syntax));
                if depth < MAX_PROJECT_DEPENDENCY_DEPTH {
                    for spec in specs {
                        self.add_spec(&spec, section_syntax, &base_dir, depth + 1);
                    }
                }
            }
            return;
        }
        let specs = collect_import_specs(&text, syntax);
        self.files.push(path);
        self.total_bytes += text.len();
        self.sources
            .push(reference_dependency_source(&text, syntax));
        if depth < MAX_PROJECT_DEPENDENCY_DEPTH {
            for spec in specs {
                self.add_spec(&spec, syntax, &base_dir, depth + 1);
            }
        }
    }
}

/// Reference rules scan raw text assuming brace blocks and semicolons. Convert
/// indented Sass statements to that shape before adding them as reference sources.
fn reference_dependency_source(source: &str, syntax: Syntax) -> String {
    if !matches!(syntax, Syntax::Sass) {
        return source.to_owned();
    }
    let mut lines: Vec<(usize, &str)> = Vec::new();
    for raw_line in source.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with("//")
            || (trimmed.starts_with("/*") && !trimmed.contains("*/"))
        {
            continue;
        }
        let indent = raw_line.len() - raw_line.trim_start_matches([' ', '\t']).len();
        lines.push((indent, trimmed));
    }
    let mut out = String::with_capacity(source.len() + lines.len() * 3);
    let mut stack: Vec<usize> = Vec::new();
    for (index, &(indent, line)) in lines.iter().enumerate() {
        while let Some(&top) = stack.last() {
            if indent <= top {
                stack.pop();
                out.push_str("}\n");
            } else {
                break;
            }
        }
        let has_children = lines.get(index + 1).is_some_and(|&(next, _)| next > indent);
        out.push_str(line);
        if has_children {
            out.push_str(" {\n");
            stack.push(indent);
        } else if line.ends_with(['{', ';', ',']) {
            out.push('\n');
        } else {
            out.push_str(";\n");
        }
    }
    while stack.pop().is_some() {
        out.push_str("}\n");
    }
    out
}

fn collect_import_specs(source: &str, syntax: Syntax) -> Vec<String> {
    let mut specs = Vec::new();
    for_each_import_specifier(source, syntax, |_kind: ImportKind, spec| {
        if local_specifier(spec).is_some() {
            specs.push(spec.to_owned());
        }
    });
    specs
}

fn local_specifier(raw: &str) -> Option<&str> {
    let spec = raw.trim();
    if spec.is_empty()
        || spec.starts_with("//")
        || spec.starts_with('~')
        || spec.starts_with('#')
        || spec.starts_with('@')
        || spec.contains('\0')
    {
        return None;
    }
    if let Some(colon) = spec.find(':') {
        let scheme = &spec[..colon];
        let is_windows_drive = scheme.len() == 1
            && scheme.as_bytes()[0].is_ascii_alphabetic()
            && matches!(spec.as_bytes().get(colon + 1), Some(b'/' | b'\\'));
        let has_scheme = !scheme.is_empty()
            && scheme
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.'));
        if has_scheme && !is_windows_drive {
            return None;
        }
    }
    Some(spec)
}

fn resolve_dependency(base_dir: &Path, spec: &str, importer_syntax: Syntax) -> Option<PathBuf> {
    let raw = Path::new(spec);
    let candidate = if raw.is_absolute() {
        normalize_path(raw)
    } else {
        normalize_path(&base_dir.join(raw))
    };
    if is_style_file(&candidate) {
        if candidate.is_file() {
            return Some(candidate);
        }
        let partial = partial_path(&candidate);
        return partial.filter(|path| path.is_file());
    }
    let file_name = candidate.file_name()?;
    let parent = candidate.parent().unwrap_or_else(|| Path::new("."));
    let extensions = resolution_extensions(importer_syntax);
    for &extension in extensions {
        let mut normal_name = file_name.to_os_string();
        normal_name.push(".");
        normal_name.push(extension);
        let normal = parent.join(normal_name);
        if normal.is_file() {
            return Some(normalize_path(&normal));
        }
        if !starts_with_underscore(file_name) {
            let mut partial_name = OsString::from("_");
            partial_name.push(file_name);
            partial_name.push(".");
            partial_name.push(extension);
            let partial = parent.join(partial_name);
            if partial.is_file() {
                return Some(normalize_path(&partial));
            }
        }
    }
    if candidate.is_dir() {
        for &extension in extensions {
            let index = candidate.join(format!("index.{extension}"));
            if index.is_file() {
                return Some(normalize_path(&index));
            }
            let partial_index = candidate.join(format!("_index.{extension}"));
            if partial_index.is_file() {
                return Some(normalize_path(&partial_index));
            }
        }
    }
    None
}

fn starts_with_underscore(name: &std::ffi::OsStr) -> bool {
    name.to_string_lossy().starts_with('_')
}

fn partial_path(path: &Path) -> Option<PathBuf> {
    let name = path.file_name()?;
    if starts_with_underscore(name) {
        return None;
    }
    let mut partial_name = OsString::from("_");
    partial_name.push(name);
    Some(path.with_file_name(partial_name))
}

fn is_style_file(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            STYLE_EXTENSIONS
                .iter()
                .any(|known| extension.eq_ignore_ascii_case(known))
        })
}

fn resolution_extensions(syntax: Syntax) -> &'static [&'static str] {
    match syntax {
        Syntax::Css => &[
            "css", "pcss", "postcss", "scss", "sass", "sss", "sugarss", "less",
        ],
        Syntax::Scss => &[
            "scss", "sass", "css", "pcss", "postcss", "sss", "sugarss", "less",
        ],
        Syntax::Sass => &[
            "sass", "sss", "sugarss", "scss", "css", "pcss", "postcss", "less",
        ],
        Syntax::Less => &[
            "less", "css", "pcss", "postcss", "scss", "sass", "sss", "sugarss",
        ],
    }
}

fn canonical_key(path: &Path) -> PathBuf {
    let normalized = normalize_path(path);
    fs::canonicalize(&normalized).unwrap_or(normalized)
}

fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                } else if !matches!(
                    out.components().next_back(),
                    Some(Component::RootDir | Component::Prefix(_))
                ) {
                    out.push(Component::ParentDir);
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    out
}

#[derive(Default)]
struct RootBuilder {
    sources: Vec<String>,
    files: Vec<PathBuf>,
}

impl RootBuilder {
    fn add_entry(&mut self, entry: &ReferenceFileEntry) -> Result<(), ReferenceFailure> {
        let Some(patterns) = &entry.files else {
            return Err(ReferenceFailure::new(INVALID_ENTRY));
        };
        if patterns.is_empty() {
            return Err(ReferenceFailure::new(INVALID_ENTRY));
        }
        let matched = expand_reference_files(patterns)?;
        let loader = reference_loader(entry.loader.as_ref())?;
        let target = reference_target(entry.custom_syntax.as_deref())?;
        for file in matched {
            let mut text = fs::read_to_string(&file).map_err(|error| {
                ReferenceFailure::new(format!(
                    "Failed to parse reference file \"{}\": {error}",
                    file.display()
                ))
            })?;
            let mut dependency_files = Vec::new();
            if loader == Some(ReferenceLoaderKind::PostcssImport) {
                text = inline_imports(&text, &file, &mut dependency_files, 0)?;
            }
            self.files.push(file.clone());
            self.files.extend(dependency_files);
            match target {
                ReferenceTarget::Root(syntax) => {
                    validate_reference_source(&text, syntax, &file)?;
                    self.sources.push(text);
                }
                ReferenceTarget::Embedded(kind, syntax) => {
                    for (section, section_syntax) in
                        embedded_reference_sections(&text, kind, syntax)
                    {
                        validate_reference_source(section, section_syntax, &file)?;
                        self.sources.push(section.to_owned());
                    }
                }
            }
        }
        Ok(())
    }

    fn finish(self) -> ReferenceRoots {
        ReferenceRoots::new(self.sources, self.files)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReferenceLoaderKind {
    PostcssImport,
}

enum ReferenceTarget {
    Root(Syntax),
    Embedded(FileKind, Syntax),
}

fn reference_target(custom_syntax: Option<&str>) -> Result<ReferenceTarget, ReferenceFailure> {
    match custom_syntax {
        None => Ok(ReferenceTarget::Root(Syntax::Css)),
        Some("postcss-html") => Ok(ReferenceTarget::Embedded(FileKind::Html, Syntax::Css)),
        Some(name) => syntax_from_name(name)
            .map(ReferenceTarget::Root)
            .ok_or_else(|| ReferenceFailure::new(format!("Could not find \"{name}\""))),
    }
}

fn reference_loader(
    loader: Option<&ReferenceLoader>,
) -> Result<Option<ReferenceLoaderKind>, ReferenceFailure> {
    match loader {
        None => Ok(None),
        Some(ReferenceLoader::Name(name))
            if name == "postcss-import"
                || name.ends_with("/postcss-import")
                || name.ends_with("\\postcss-import") =>
        {
            Ok(Some(ReferenceLoaderKind::PostcssImport))
        }
        Some(ReferenceLoader::Name(name)) => {
            Err(ReferenceFailure::new(format!("Could not find \"{name}\"")))
        }
        Some(ReferenceLoader::Unsupported) => Err(ReferenceFailure::new(
            "Loader must be a string or a PostCSS plugin",
        )),
    }
}

fn validate_reference_source(
    source: &str,
    syntax: Syntax,
    file: &Path,
) -> Result<(), ReferenceFailure> {
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    let allocator = Allocator::default();
    let mut parser = ParserBuilder::new(&allocator, source)
        .syntax(syntax)
        .comments()
        .build();
    let parsed = catch_unwind(AssertUnwindSafe(|| parser.parse::<Stylesheet>()));
    let failure = match parsed {
        Ok(Ok(_)) => parser
            .recoverable_errors()
            .iter()
            .find(|error| {
                matches!(
                    error.kind,
                    oxc_css_parser::error::ErrorKind::EofInBlock
                        | oxc_css_parser::error::ErrorKind::UnterminatedString
                        | oxc_css_parser::error::ErrorKind::BadString
                        | oxc_css_parser::error::ErrorKind::UnclosedParen
                )
            })
            .map(|error| error.kind.to_string()),
        Ok(Err(error)) => Some(error.kind.to_string()),
        Err(_) => Some("syntax error".to_owned()),
    };
    match failure {
        None => Ok(()),
        Some(message) => Err(ReferenceFailure::new(format!(
            "Failed to parse reference file \"{}\": {message}",
            file.display()
        ))),
    }
}

struct CompiledPattern {
    matcher: GlobMatcher,
    root: PathBuf,
    pattern: String,
}

fn has_glob_meta(text: &str) -> bool {
    text.bytes()
        .any(|byte| matches!(byte, b'*' | b'?' | b'[' | b']' | b'{' | b'}'))
}

fn to_glob_string(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn compile_pattern(pattern: &Path) -> Result<CompiledPattern, ReferenceFailure> {
    let full = to_glob_string(pattern);
    let matcher = GlobBuilder::new(&full)
        .literal_separator(true)
        .backslash_escape(false)
        .case_insensitive(cfg!(windows))
        .build()
        .map_err(|error| ReferenceFailure::new(format!("Invalid referenceFiles glob: {error}")))?
        .compile_matcher();
    let mut root = PathBuf::new();
    for component in pattern.components() {
        let text = component.as_os_str().to_string_lossy();
        if has_glob_meta(&text) {
            break;
        }
        root.push(component.as_os_str());
    }
    if root.as_os_str().is_empty() {
        root.push(".");
    }
    Ok(CompiledPattern {
        matcher,
        root,
        pattern: full,
    })
}

#[allow(clippy::filetype_is_file)]
fn expand_reference_files(patterns: &[PathBuf]) -> Result<Vec<PathBuf>, ReferenceFailure> {
    let mut positives = Vec::new();
    let mut negatives = Vec::new();
    for pattern in patterns {
        let text = to_glob_string(pattern);
        let (negated, actual) = match text.strip_prefix('!') {
            Some(rest) => (true, rest),
            None => (false, text.as_str()),
        };
        let compiled = compile_pattern(Path::new(actual))?;
        if negated {
            negatives.push(compiled.matcher);
        } else {
            positives.push(compiled);
        }
    }
    let mut matched = Vec::new();
    for compiled in &positives {
        let mut current = Vec::new();
        if has_glob_meta(&compiled.pattern) {
            let walker = WalkBuilder::new(&compiled.root)
                .hidden(false)
                .git_ignore(false)
                .git_global(false)
                .git_exclude(false)
                .ignore(false)
                .parents(false)
                .require_git(false)
                .follow_links(false)
                .build();
            for entry in walker.flatten() {
                if !entry.file_type().is_some_and(|kind| kind.is_file()) {
                    continue;
                }
                let path = entry.path();
                let candidate = to_glob_string(path);
                if compiled.matcher.is_match(&candidate) {
                    current.push(path.to_path_buf());
                }
            }
        } else {
            let path = PathBuf::from(&compiled.pattern);
            if path.is_file() {
                current.push(path);
            }
        }
        current.sort();
        for path in current {
            if !negatives
                .iter()
                .any(|matcher| matcher.is_match(to_glob_string(&path)))
                && !matched.contains(&path)
            {
                matched.push(path);
            }
        }
    }
    if matched.is_empty() {
        let joined = patterns
            .iter()
            .map(|pattern| pattern.to_string_lossy())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(ReferenceFailure::new(format!(
            "No files matching the pattern \"{joined}\" were found."
        )));
    }
    Ok(matched)
}

fn inline_imports(
    source: &str,
    file: &Path,
    files: &mut Vec<PathBuf>,
    depth: usize,
) -> Result<String, ReferenceFailure> {
    if depth > 32 {
        return Err(ReferenceFailure::new(format!(
            "Failed to parse reference file \"{}\": import depth exceeded",
            file.display()
        )));
    }
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0usize;
    while i < len {
        if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let end = crate::utils::text::skip_comment(bytes, i);
            out.push_str(&source[i..end]);
            i = end;
            continue;
        }
        if matches!(bytes[i], b'"' | b'\'') {
            let end = crate::utils::text::skip_quoted(bytes, i);
            out.push_str(&source[i..end]);
            i = end;
            continue;
        }
        if bytes[i] == b'@' && is_import_at_word(bytes, i) {
            let end = import_statement_end(bytes, i + 7);
            let params = source[i + 7..end].trim();
            if let Some(spec) = local_import_path(params) {
                let imported = resolve_import_path(file, &spec);
                let nested = fs::read_to_string(&imported).map_err(|error| {
                    ReferenceFailure::new(format!(
                        "Failed to parse reference file \"{}\": {error}",
                        imported.display()
                    ))
                })?;
                files.push(imported.clone());
                let expanded = inline_imports(&nested, &imported, files, depth + 1)?;
                out.push_str(&expanded);
                if !expanded.ends_with('\n') {
                    out.push('\n');
                }
                i = if end < len { end + 1 } else { len };
                continue;
            }
            out.push_str(&source[i..end]);
            i = end;
            continue;
        }
        let ch = source[i..].chars().next().unwrap_or('\0');
        let width = ch.len_utf8();
        out.push_str(&source[i..i + width]);
        i += width;
    }
    Ok(out)
}

fn is_import_at_word(bytes: &[u8], at: usize) -> bool {
    let Some(word) = bytes.get(at + 1..at + 7) else {
        return false;
    };
    if !word.eq_ignore_ascii_case(b"import") {
        return false;
    }
    !bytes
        .get(at + 7)
        .is_some_and(|byte| byte.is_ascii_alphanumeric() || matches!(*byte, b'-' | b'_' | b'\\'))
}

fn import_statement_end(bytes: &[u8], from: usize) -> usize {
    let len = bytes.len();
    let mut i = from;
    let mut parens = 0usize;
    while i < len {
        if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i = crate::utils::text::skip_comment(bytes, i);
            continue;
        }
        if matches!(bytes[i], b'"' | b'\'') {
            i = crate::utils::text::skip_quoted(bytes, i);
            continue;
        }
        match bytes[i] {
            b'(' => parens += 1,
            b')' => parens = parens.saturating_sub(1),
            b';' if parens == 0 => return i,
            _ => {}
        }
        i += 1;
    }
    len
}

fn local_import_path(params: &str) -> Option<String> {
    let trimmed = params.trim_start();
    let lower = trimmed.get(..4).unwrap_or("").to_ascii_lowercase();
    let raw = if lower == "url(" {
        let rest = &trimmed[4..];
        let close = rest.find(')')?;
        rest[..close].trim()
    } else if matches!(trimmed.as_bytes().first(), Some(b'"' | b'\'')) {
        let bytes = trimmed.as_bytes();
        let quote = bytes[0];
        let mut end = 1usize;
        while end < bytes.len() && bytes[end] != quote {
            if bytes[end] == b'\\' {
                end += 1;
            }
            end += 1;
        }
        if end >= bytes.len() {
            return None;
        }
        &trimmed[1..end]
    } else {
        trimmed
            .split(|ch: char| ch.is_ascii_whitespace() || ch == ';')
            .next()?
    };
    let raw = raw.trim().trim_matches('"').trim_matches('\'');
    if raw.is_empty()
        || raw.starts_with("http://")
        || raw.starts_with("https://")
        || raw.starts_with("//")
        || raw.starts_with("data:")
    {
        return None;
    }
    Some(raw.to_owned())
}

fn resolve_import_path(file: &Path, spec: &str) -> PathBuf {
    let raw = Path::new(spec);
    if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        file.parent().unwrap_or_else(|| Path::new(".")).join(raw)
    }
}
