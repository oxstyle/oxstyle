//! The parts of a lint run shared by the command line and the Node API.
//!
//! Loading configs, finding the config for a file, ignore handling, linting one text and
//! writing fixes back all live here: `file_kind` maps paths to syntaxes, `walk` expands
//! inputs, `pass`/`execute` run the configured rules, `fix` applies fixes,
//! `runner` lints a file (including embedded `<style>` sections), and `run` is the shared
//! lint-run service over those primitives for the CLI and Node API. Printing, exit codes
//! and the shape of the results belong to the callers.

mod cache;
mod css_in_js;
mod error;
mod execute;
pub mod file_kind;
pub(crate) mod fix;
pub(crate) mod pass;
mod plugin;
mod reference;
mod run;
pub mod runner;
mod safe_parse;
mod suppression;
pub mod walk;

pub(crate) use self::suppression::{STALE_SUPPRESSION_RULE, apply_suppressions};
pub use self::{
    cache::FileCache,
    error::{CacheError, ConfigFailure, ErrorKind, IoError, LintError, ProjectError, UsageError},
    run::{
        MaxWarningsExceeded, RunCache, RunConfig, RunConfigIssue, RunIgnores, RunInput, RunOutput,
        RunOverrides, RunRequest, SuppressionOptions, run,
    },
    walk::GlobOptions,
};
pub use oxstyle_diagnostics::{Formatter, UnknownFormatter};

use self::{
    file_kind::FileKind,
    runner::{FixMode, RunOptions, edit_infos as compute_edit_infos, lint_file_text_with_path},
    walk::{Gitignore, WalkError, default_ignored, ignore_matcher, ignored_by, resolve_files},
};

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use rayon::prelude::*;

pub use crate::diagnostic::{Linted, RunFile, RunRule};

use crate::{
    Syntax,
    config::LoadedConfig,
    diagnostic::{Issue, Severity, StylelintWarning},
    lint::{DisableReportSetting, LintPatch},
};

/// The rule name of the warning that reports a syntax error.
const PARSE_ERROR_RULE: &str = "CssSyntaxError";

/// Characters PostCSS treats as a byte order mark when they lead the text.
const BOM_CHARS: [char; 2] = ['\u{feff}', '\u{fffe}'];

impl From<WalkError> for ProjectError {
    fn from(error: WalkError) -> Self {
        match error {
            WalkError::Usage(message) => Self::Usage(UsageError::InvalidGlob(message)),
            WalkError::NoFilesMatched => Self::Lint(LintError::NoFilesMatched),
            WalkError::Io { path, source } => Self::Io(IoError::File { path, source }),
            WalkError::IoMessage { path, message } => Self::Io(IoError::Message { path, message }),
        }
    }
}

/// Resolves `path` against `cwd` and removes `.`/`..` components.
#[must_use]
pub fn absolute(cwd: &Path, path: &Path) -> PathBuf {
    walk::absolute(cwd, path)
}

/// Source text as the linter sees it: valid UTF-8 without a leading byte order mark.
///
/// This mirrors what Stylelint does before parsing: Node decodes the file as UTF-8,
/// replacing invalid sequences with U+FFFD instead of failing, and PostCSS drops one
/// leading BOM so that offsets and columns are counted without it.
///
/// Decoding is lossy by design, so writing the text back could destroy the original
/// bytes. [`SourceText::is_lossy`] lets callers refuse to do that.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceText {
    text: String,
    bom: Option<char>,
    lossy: bool,
}

impl SourceText {
    /// Decodes `bytes`, replacing invalid UTF-8 with U+FFFD and stripping one leading BOM.
    ///
    /// Never fails: input that is not text (a binary file, UTF-16) simply produces text
    /// that the syntax check will reject for that one file.
    #[must_use]
    pub fn from_bytes(bytes: Vec<u8>) -> Self {
        let (mut text, lossy) = match String::from_utf8(bytes) {
            // Fast path: valid UTF-8 is reused without copying.
            Ok(text) => (text, false),
            Err(error) => (String::from_utf8_lossy(error.as_bytes()).into_owned(), true),
        };
        let bom = text.chars().next().filter(|c| BOM_CHARS.contains(c));
        if let Some(bom) = bom {
            text.drain(..bom.len_utf8());
        }
        Self { text, bom, lossy }
    }

    /// Reads and decodes the file at `path`.
    ///
    /// # Errors
    ///
    /// Returns the underlying I/O error. Invalid UTF-8 is not an error.
    pub fn read(path: &Path) -> io::Result<Self> {
        fs::read(path).map(Self::from_bytes)
    }

    /// The text without its BOM. All offsets and positions refer to this text.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Moves the decoded text out, leaving an empty string while keeping the BOM
    /// and lossy flags for [`Self::restore_bom`].
    pub fn take_text(&mut self) -> String {
        std::mem::take(&mut self.text)
    }

    /// Whether the input started with a BOM.
    #[must_use]
    pub fn has_bom(&self) -> bool {
        self.bom.is_some()
    }

    /// Whether invalid UTF-8 was replaced while decoding.
    #[must_use]
    pub fn is_lossy(&self) -> bool {
        self.lossy
    }

    /// `text` with the original BOM put back, ready to be written out.
    #[must_use]
    pub fn restore_bom(&self, text: &str) -> String {
        match self.bom {
            Some(bom) => {
                let mut out = String::with_capacity(bom.len_utf8() + text.len());
                out.push(bom);
                out.push_str(text);
                out
            }
            None => text.to_owned(),
        }
    }
}

/// Options given on the command line or through the API that beat the config file.
///
/// As in Stylelint's `augmentConfig` (`addOptions`), a flag is applied only when it is true:
/// `None` and `Some(false)` leave the config's value alone, and `Some(true)` for a
/// `report*Disables` flag replaces that setting of the config as a whole.
#[derive(Clone, Copy, Debug, Default)]
pub struct LintFlags {
    pub ignore_disables: Option<bool>,
    pub report_needless_disables: Option<bool>,
    pub report_invalid_scope_disables: Option<bool>,
    pub report_descriptionless_disables: Option<bool>,
    pub report_unscoped_disables: Option<bool>,
    /// Severity override for all enabled `report*Disables` settings.
    pub report_disable_severity: Option<Severity>,
    pub compute_edit_info: Option<bool>,
}

impl LintFlags {
    #[must_use]
    pub fn patch(self) -> LintPatch {
        let truthy = |flag: Option<bool>| flag.filter(|&on| on);
        let report = |flag: Option<bool>| {
            truthy(flag).map(|_| DisableReportSetting {
                enabled: true,
                ..DisableReportSetting::default()
            })
        };
        LintPatch {
            ignore_disables: truthy(self.ignore_disables),
            report_needless_disables: report(self.report_needless_disables),
            report_invalid_scope_disables: report(self.report_invalid_scope_disables),
            report_descriptionless_disables: report(self.report_descriptionless_disables),
            report_unscoped_disables: report(self.report_unscoped_disables),
            report_disable_severity: self.report_disable_severity,
            compute_edit_info: truthy(self.compute_edit_info),
            ..LintPatch::default()
        }
    }
}

/// Run-wide ignores: `.oxstyleignore` (or `.stylelintignore` as fallback, or the given files),
/// extra patterns and `node_modules`.
#[derive(Debug)]
pub struct Ignores {
    matcher: Gitignore,
    default_ignores: bool,
}

impl Ignores {
    /// An empty `files` list means `.oxstyleignore` in `cwd`, falling back to `.stylelintignore`.
    ///
    /// # Errors
    ///
    /// Returns a [`ProjectError::Lint`] error when an ignore pattern is invalid or an
    /// ignore file cannot be read.
    pub fn new(
        cwd: &Path,
        files: &[PathBuf],
        patterns: &[String],
        default_ignores: bool,
    ) -> Result<Self, ProjectError> {
        let default = if cwd.join(".oxstyleignore").try_exists().unwrap_or(false) {
            PathBuf::from(".oxstyleignore")
        } else {
            PathBuf::from(".stylelintignore")
        };
        let files: &[PathBuf] = if files.is_empty() {
            std::slice::from_ref(&default)
        } else {
            files
        };
        let matcher = ignore_matcher(cwd, files, patterns)
            .map_err(|message| ProjectError::Lint(LintError::IgnoreMatcher(message)))?;
        Ok(Self {
            matcher,
            default_ignores,
        })
    }

    /// Builds ignores from explicit patterns only, without reading the default
    /// `.oxstyleignore`/`.stylelintignore` file.
    ///
    /// # Errors
    ///
    /// Returns a [`ProjectError::Lint`] error when an ignore pattern is invalid.
    pub fn without_ignore_files(
        cwd: &Path,
        patterns: &[String],
        default_ignores: bool,
    ) -> Result<Self, ProjectError> {
        let matcher = ignore_matcher(cwd, &[], patterns)
            .map_err(|message| ProjectError::Lint(LintError::IgnoreMatcher(message)))?;
        Ok(Self {
            matcher,
            default_ignores,
        })
    }

    /// Expands files, directories and globs, dropping everything ignored.
    ///
    /// # Errors
    ///
    /// Returns a [`ProjectError`] when the paths cannot be walked or the input matches
    /// nothing and `allow_empty_input` is false.
    pub fn list_files(
        &self,
        paths: &[PathBuf],
        cwd: &Path,
        allow_empty_input: bool,
    ) -> Result<Vec<PathBuf>, ProjectError> {
        self.list_files_with_glob_options(paths, cwd, allow_empty_input, &GlobOptions::default())
    }

    /// Like [`Self::list_files`] with explicit `globbyOptions` glob behavior.
    ///
    /// # Errors
    ///
    /// Returns a [`ProjectError`] when the paths cannot be walked or the input matches
    /// nothing and `allow_empty_input` is false.
    pub fn list_files_with_glob_options(
        &self,
        paths: &[PathBuf],
        cwd: &Path,
        allow_empty_input: bool,
        glob_options: &GlobOptions,
    ) -> Result<Vec<PathBuf>, ProjectError> {
        Ok(resolve_files(
            paths,
            cwd,
            &self.matcher,
            self.default_ignores,
            allow_empty_input,
            glob_options,
        )?
        .into_iter()
        .collect())
    }

    /// Run-wide ignores only (`.oxstyleignore`/`.stylelintignore`, patterns and default
    /// `node_modules`).
    #[must_use]
    pub fn ignores_path_only(&self, path: &Path) -> bool {
        (self.default_ignores && default_ignored(path)) || ignored_by(&self.matcher, path)
    }

    /// For input that did not come from a directory walk (stdin, `code`): run-wide ignores
    /// plus the config's own `ignoreFiles`.
    #[must_use]
    pub fn ignores_input(&self, path: &Path, config: &LoadedConfig) -> bool {
        self.ignores_path_only(path) || config.is_ignored(path)
    }
}

/// How one text is linted.
#[derive(Clone, Copy, Debug)]
pub struct LintSettings {
    pub custom_syntax: Option<Syntax>,
    pub quiet: bool,
    /// `Some(mode)` fixes; `None` leaves fixing to the config's `fix` option.
    pub fix: Option<FixMode>,
    /// Apply suggestion fixes in addition to safe fixes while fixing. Implies
    /// fixing in strict mode when `fix` is `None`.
    pub fix_suggestions: bool,
    pub compute_edit_info: bool,
    /// Whether the config's `ignoreFiles` apply to files in this run.
    pub ignore_config_files: bool,
    /// Collect per-rule execution timings.
    pub collect_timings: bool,
    /// File kind for in-memory input without a filename (for example an LSP document).
    pub file_kind: Option<FileKind>,
}

impl Default for LintSettings {
    fn default() -> Self {
        Self {
            custom_syntax: None,
            quiet: false,
            fix: None,
            fix_suggestions: false,
            compute_edit_info: false,
            ignore_config_files: true,
            collect_timings: false,
            file_kind: None,
        }
    }
}

/// The custom `url` of the rule that reported a warning, like `customUrls` in Stylelint.
/// Only a rule that ran has one: the warnings of `CssSyntaxError` and of disable comments
/// never get a `url`.
#[must_use]
pub fn custom_url<'a>(rules: &'a [RunRule], rule: &str) -> Option<&'a str> {
    rules
        .iter()
        .find(|run| run.name == rule)
        .and_then(|run| run.url.as_deref())
}

/// Validates `jsPlugins` modules, rule names and rule options for a loaded config.
///
/// Returns the same config issues the CLI and Node API report. Plugin-free configs
/// return an empty list without starting Node.
#[must_use]
pub fn plugin_config_issues(config: &LoadedConfig) -> Vec<Issue> {
    plugin::config_issues(config, true)
}

/// Lints one text.
///
/// `source` must not start with a byte order mark: decode raw input with
/// [`SourceText`] first, so that columns and offsets are counted the way Stylelint does.
pub fn lint_source(
    source: &str,
    path: Option<&Path>,
    config: &LoadedConfig,
    settings: LintSettings,
) -> Linted {
    try_lint_source(source, path, config, settings).unwrap_or_else(|error| Linted {
        warnings: vec![StylelintWarning {
            line: 1,
            column: 1,
            end_line: 1,
            end_column: 1,
            rule: "configuration",
            severity: "error",
            text: error.to_string(),
            fix: None,
        }],
        edit_infos: Vec::new(),
        fixed: None,
        autofixed: false,
        fixed_rules: Vec::new(),
        rules: Vec::new(),
        cached: false,
        rule_timings: Vec::new(),
    })
}

pub(crate) fn try_lint_source(
    source: &str,
    path: Option<&Path>,
    config: &LoadedConfig,
    settings: LintSettings,
) -> Result<Linted, ProjectError> {
    let kind = settings
        .file_kind
        .or_else(|| path.and_then(FileKind::from_path))
        .unwrap_or(FileKind::Css);
    let resolved = config.resolve(path);
    let custom_syntax = settings.custom_syntax.or(resolved.custom_syntax);
    let reference_roots =
        reference::reference_roots_for_file(&resolved, path, source, kind, custom_syntax)?;
    let quiet = settings.quiet || resolved.options.quiet;
    let fix = settings
        .fix
        .or_else(|| (settings.fix_suggestions || resolved.options.fix).then_some(FixMode::Strict));
    let compute_edit_info = settings.compute_edit_info || resolved.options.compute_edit_info;
    let run = RunOptions {
        quiet,
        fix,
        fix_suggestions: settings.fix_suggestions,
        compute_edit_info,
        collect_timings: settings.collect_timings,
    };
    let outcome = lint_file_text_with_path(
        source,
        kind,
        custom_syntax,
        &resolved,
        run,
        path,
        Some(reference_roots),
    );
    let warnings = outcome.warnings;
    let fixed_rules = if fix.is_some() {
        outcome.fixed_rules
    } else {
        Vec::new()
    };
    let rules = if warnings.iter().any(|w| w.rule == PARSE_ERROR_RULE) {
        Vec::new()
    } else {
        let mut rules = resolved.run_rules().to_vec();
        rules.extend(plugin::run_rules(&resolved));
        rules
    };
    // After fixing, warning positions describe the new text, so edit info (which is
    // relative to `source`) is only meaningful without a fix. A syntax error has none.
    let wants_edit_info =
        compute_edit_info && fix.is_none() && !warnings.iter().any(|w| w.rule == PARSE_ERROR_RULE);
    let edit_infos = if wants_edit_info {
        compute_edit_infos(source, &warnings)
    } else {
        Vec::new()
    };
    Ok(Linted {
        rules,
        fixed_rules,
        autofixed: outcome
            .fixed
            .as_deref()
            .is_some_and(|fixed| fixed != source),
        fixed: outcome.fixed,
        warnings,
        edit_infos,
        cached: false,
        rule_timings: outcome.rule_timings,
    })
}

/// Reads and lints one file, writing the fixed text back when something was fixed.
/// `None` means the config's `ignoreFiles` exclude the file.
///
/// A file that is not valid UTF-8 is linted as decoded text (invalid bytes become
/// U+FFFD) but is never rewritten: saving the fixed text would replace the original
/// bytes with replacement characters. In that case `autofixed` is reported as `false`.
/// Stylelint writes the file regardless; this is a deliberate divergence.
///
/// # Errors
///
/// A [`ProjectError::Io`] error when the file cannot be read or written.
pub fn lint_file(
    path: &Path,
    config: &LoadedConfig,
    settings: LintSettings,
) -> Result<Option<Linted>, ProjectError> {
    if settings.ignore_config_files && config.is_ignored(path) {
        return Ok(None);
    }
    let source = SourceText::read(path).map_err(|error| ProjectError::io(path, error))?;
    let mut linted = try_lint_source(source.text(), Some(path), config, settings)?;
    if let Some(fixed) = &linted.fixed
        && linted.autofixed
    {
        if source.is_lossy() {
            linted.autofixed = false;
        } else {
            fs::write(path, source.restore_bom(fixed))
                .map_err(|error| ProjectError::io(path, error))?;
        }
    }
    Ok(Some(linted))
}

/// Lints files in parallel. Each input is a path plus the index of its config in `configs`.
/// The result is in input order.
///
/// # Errors
///
/// Returns the first [`ProjectError`] produced while reading or writing a file.
pub fn lint_files(
    inputs: &[(PathBuf, usize)],
    configs: &[LoadedConfig],
    settings: LintSettings,
) -> Result<Vec<Option<Linted>>, ProjectError> {
    inputs
        .par_iter()
        .map(|(path, index)| lint_file(path, &configs[*index], settings))
        .collect()
}

/// Lints files in input order, reusing clean results recorded in `cache` and updating the
/// cache file at the end. With `use_cache` false the cache file is removed instead.
///
/// # Errors
///
/// Returns a [`ProjectError`] when a file cannot be read or written or the cache file
/// cannot be persisted.
pub fn lint_files_cached(
    inputs: &[(PathBuf, usize)],
    configs: &[LoadedConfig],
    settings: LintSettings,
    cache: &mut FileCache,
    use_cache: bool,
) -> Result<Vec<Option<Linted>>, ProjectError> {
    if !use_cache {
        cache.destroy();
        return lint_files(inputs, configs, settings);
    }
    let mut cached_state: Vec<bool> = Vec::with_capacity(inputs.len());
    let mut lint_inputs: Vec<(PathBuf, usize)> = Vec::new();
    for (path, config_index) in inputs {
        let ignored = settings.ignore_config_files && configs[*config_index].is_ignored(path);
        let mut dependencies = Vec::new();
        if !ignored {
            let resolved = configs[*config_index].resolve(Some(path));
            let configured = reference::load_reference_roots(&resolved)?;
            if resolved.options.project_analysis {
                dependencies.extend(configured.file_paths().iter().cloned());
                let kind = FileKind::from_path(path).unwrap_or(FileKind::Css);
                let custom_syntax = settings.custom_syntax.or(resolved.custom_syntax);
                dependencies.extend(reference::project_dependency_files(
                    &resolved,
                    &configured,
                    path,
                    kind,
                    custom_syntax,
                ));
            }
        }
        // `has_file_changed` only reads `config_key` while establishing the cache's
        // first config hash; later files reuse that hash and ignore the argument.
        let config_key = if !ignored && cache.hash_of_config.is_none() {
            format!("{}|{settings:?}", configs[*config_index].cache_key(path))
        } else {
            String::new()
        };
        let changed =
            !ignored && cache.has_file_changed_with_dependencies(path, &config_key, &dependencies);
        cached_state.push(!changed && !ignored);
        if changed || ignored {
            lint_inputs.push((path.clone(), *config_index));
        }
    }
    let linted = lint_files(&lint_inputs, configs, settings)?;
    let mut linted_iter = linted.into_iter();
    let mut results = Vec::with_capacity(inputs.len());
    for (index, input) in inputs.iter().enumerate() {
        if cached_state[index] {
            results.push(Some(Linted::cached()));
            continue;
        }
        let result = linted_iter.next().unwrap_or(None);
        match &result {
            // Stylelint leaves the entry of an ignored file alone and keeps a clean one.
            Some(linted) if linted.warnings.is_empty() => {}
            Some(_) => cache.remove_entry(&input.0),
            None => {}
        }
        results.push(result);
    }
    cache.reconcile();
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    use crate::config::{Config, ConfigPool};

    const SOURCE: &str = "a { color: #ffffff; }";

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("oxstyle-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn write(&self, name: &str, bytes: &[u8]) -> PathBuf {
            let path = self.0.join(name);
            fs::write(&path, bytes).unwrap();
            path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn loaded(config: Value) -> LoadedConfig {
        LoadedConfig::from_config(
            Config::from_json_for_tests(config).0,
            None,
            Vec::new(),
            LintPatch::default(),
        )
        .unwrap()
    }

    fn short_hex() -> LoadedConfig {
        loaded(json!({"rules": {"color-hex-length": "short"}}))
    }

    fn fixing() -> LintSettings {
        LintSettings {
            fix: Some(FixMode::Lax),
            ..LintSettings::default()
        }
    }

    #[test]
    fn fix_suggestions_implies_strict_fixing_even_when_config_fix_is_false() {
        let config = loaded(json!({
            "fix": false,
            "rules": { "color-hex-length": "short" }
        }));
        let linted = super::lint_source(
            SOURCE,
            None,
            &config,
            LintSettings {
                fix_suggestions: true,
                ..LintSettings::default()
            },
        );
        assert!(linted.autofixed);
        assert_eq!(linted.fixed.as_deref(), Some("a { color: #fff; }"));
        assert!(linted.warnings.is_empty());
    }

    #[test]
    fn cache_keys_include_the_fix_suggestions_setting() {
        let dir = TempDir::new("cache-fix-suggestions");
        let clean = dir.write("clean.css", b"a { color: red; }");
        let inputs = vec![(clean, 0)];
        let config = || loaded(json!({"rules": {"block-no-empty": true}}));
        let settings = || LintSettings {
            fix_suggestions: true,
            ..LintSettings::default()
        };
        let mut cache = super::FileCache::new(None, "metadata", &dir.0).unwrap();
        let first =
            super::lint_files_cached(&inputs, &[config()], settings(), &mut cache, true).unwrap();
        assert!(!first[0].as_ref().unwrap().cached);

        let mut cache = super::FileCache::new(None, "metadata", &dir.0).unwrap();
        let second = super::lint_files_cached(
            &inputs,
            &[config()],
            LintSettings::default(),
            &mut cache,
            true,
        )
        .unwrap();
        assert!(
            !second[0].as_ref().unwrap().cached,
            "changing fixSuggestions must invalidate the cache"
        );
    }

    // ---- SourceText -------------------------------------------------------------------

    #[test]
    fn valid_utf8_is_kept_as_is() {
        let source = SourceText::from_bytes(b"a {}".to_vec());
        assert_eq!(source.text(), "a {}");
        assert!(!source.has_bom());
        assert!(!source.is_lossy());
    }

    #[test]
    fn invalid_utf8_is_replaced_instead_of_rejected() {
        let source = SourceText::from_bytes(b"a { content: \"\xff\" }".to_vec());
        assert_eq!(source.text(), "a { content: \"\u{fffd}\" }");
        assert!(source.is_lossy());
    }

    #[test]
    fn a_truncated_sequence_becomes_one_replacement_character() {
        let source = SourceText::from_bytes(b"\xe2\x82a".to_vec());
        assert_eq!(source.text().matches('\u{fffd}').count(), 1);
    }

    #[test]
    fn utf16_input_does_not_panic() {
        let source = SourceText::from_bytes(vec![0xff, 0xfe, b'a', 0, b'{', 0, b'}', 0]);
        assert!(source.is_lossy());
    }

    #[test]
    fn a_leading_bom_is_stripped_once_and_restored_on_output() {
        let source = SourceText::from_bytes("\u{feff}\u{feff}a".as_bytes().to_vec());
        assert_eq!(source.text(), "\u{feff}a");
        assert!(source.has_bom());
        assert_eq!(source.restore_bom("b"), "\u{feff}b");

        let reversed = SourceText::from_bytes("\u{fffe}a".as_bytes().to_vec());
        assert_eq!(reversed.text(), "a");
        assert_eq!(reversed.restore_bom("a"), "\u{fffe}a");

        let plain = SourceText::from_bytes(b"a".to_vec());
        assert_eq!(plain.restore_bom("b"), "b");

        let mut taken = SourceText::from_bytes("\u{feff}a".as_bytes().to_vec());
        let text = taken.take_text();
        assert_eq!(text, "a");
        assert_eq!(taken.text(), "");
        assert_eq!(taken.restore_bom("b"), "\u{feff}b");

        assert_eq!(SourceText::from_bytes(Vec::new()).text(), "");
        assert_eq!(
            SourceText::from_bytes("\u{feff}".as_bytes().to_vec()).text(),
            ""
        );
    }

    // ---- missing config ---------------------------------------------------------------

    #[test]
    fn a_run_without_any_config_uses_the_default_presets() {
        let dir = TempDir::new("no-config");
        let file = dir.0.join("a.css");
        let mut pool = ConfigPool::without_config_discovery(&dir.0, LintPatch::default());
        let index = pool
            .config_index(&dir.0, &file)
            .expect("default config applies");
        let config = pool.configs()[index].config();
        assert!(config.rules().contains_key("block-no-empty"));
        assert!(!config.rules().contains_key("color-no-hex"));
        assert!(!config.rules().contains_key("color-hex-length"));
        assert_eq!(pool.configs().len(), 1);
        assert_eq!(pool.configs()[index].path(), None);
    }

    #[test]
    fn a_discovered_config_replaces_the_default_presets() {
        let dir = TempDir::new("config-replaces-default");
        dir.write(".oxstylerc.json", br#"{"rules": {"color-no-hex": true}}"#);
        let file = dir.0.join("a.css");
        let mut pool = ConfigPool::new(None, &dir.0, LintPatch::default());
        let index = pool
            .config_index(&dir.0, &file)
            .expect("discovered config applies");
        let config = pool.configs()[index].config();
        assert!(config.rules().contains_key("color-no-hex"));
        assert!(!config.rules().contains_key("block-no-empty"));
        assert!(!config.rules().contains_key("color-hex-length"));
    }

    #[test]
    fn a_config_above_the_file_is_found_and_loaded_once() {
        let dir = TempDir::new("pool");
        dir.write(".oxstylerc.json", br#"{"rules": {"block-no-empty": true}}"#);
        let nested = dir.0.join("a").join("b");
        fs::create_dir_all(&nested).unwrap();
        let mut pool = ConfigPool::new(None, &dir.0, LintPatch::default());
        let first = pool.config_index(&nested, &nested.join("x.css")).unwrap();
        let second = pool.config_index(&dir.0, &dir.0.join("y.css")).unwrap();
        assert_eq!(first, second);
        assert_eq!(pool.configs().len(), 1);
    }

    #[test]
    fn an_unreadable_explicit_config_is_a_config_error() {
        let dir = TempDir::new("explicit-missing");
        let mut pool = ConfigPool::new(
            Some(Path::new("missing.json")),
            &dir.0,
            LintPatch::default(),
        );
        let error = pool
            .config_index(&dir.0, &dir.0.join("a.css"))
            .map_err(ProjectError::from)
            .unwrap_err();
        assert!(matches!(error, ProjectError::Config(_)));
    }

    // ---- lint_source ------------------------------------------------------------------

    #[test]
    fn without_fix_the_text_is_reported_and_left_alone() {
        let linted = lint_source(SOURCE, None, &short_hex(), LintSettings::default());
        assert_eq!(linted.warnings.len(), 1);
        assert_eq!(linted.fixed, None);
        assert!(!linted.autofixed);
        assert!(linted.edit_infos.is_empty());
    }

    #[test]
    fn with_fix_the_fixed_text_is_returned() {
        let linted = lint_source(SOURCE, None, &short_hex(), fixing());
        assert_eq!(linted.fixed.as_deref(), Some("a { color: #fff; }"));
        assert!(linted.autofixed);
        assert!(linted.edit_infos.is_empty());
    }

    #[test]
    fn edit_info_is_parallel_to_the_warnings() {
        let settings = LintSettings {
            compute_edit_info: true,
            ..LintSettings::default()
        };
        let linted = lint_source(SOURCE, None, &short_hex(), settings);
        assert_eq!(linted.edit_infos.len(), linted.warnings.len());
        assert!(linted.edit_infos[0].is_some());
    }

    #[test]
    fn config_fix_and_quiet_apply_without_cli_flags() {
        let config = loaded(json!({
            "fix": true,
            "rules": { "color-hex-length": "short" }
        }));
        let linted = super::lint_source(
            "a { color: #ffffff; }",
            None,
            &config,
            LintSettings::default(),
        );
        assert!(linted.autofixed);
        assert_eq!(linted.fixed.as_deref(), Some("a { color: #fff; }"));

        let config = loaded(json!({
            "quiet": true,
            "defaultSeverity": "warning",
            "rules": { "block-no-empty": true }
        }));
        let linted = super::lint_source("a {}", None, &config, LintSettings::default());
        assert!(linted.warnings.is_empty(), "{:?}", linted.warnings);
    }

    #[test]
    fn lax_fix_marks_safe_parse_repairs_as_autofixed() {
        let config = loaded(json!({ "rules": { "length-zero-no-unit": true } }));
        let linted = super::lint_source("a { top: 0px } a {", None, &config, fixing());
        assert!(linted.autofixed);
        assert_eq!(linted.fixed.as_deref(), Some("a { top: 0 } a {}"));
        assert!(linted.warnings.is_empty());

        let linted = super::lint_source("// comment", None, &config, fixing());
        assert!(!linted.autofixed);
        assert_eq!(linted.fixed.as_deref(), Some("// comment"));
        assert!(linted.warnings.is_empty());
    }

    #[test]
    fn config_compute_edit_info_is_used() {
        let config = loaded(json!({
            "computeEditInfo": true,
            "rules": { "color-hex-length": "short" }
        }));
        let linted = super::lint_source(
            "a { color: #ffffff; }",
            None,
            &config,
            LintSettings::default(),
        );
        assert_eq!(linted.edit_infos.len(), 1);
        assert!(linted.edit_infos[0].is_some());
    }

    #[test]
    fn a_syntax_error_has_no_edit_info() {
        let settings = LintSettings {
            custom_syntax: super::file_kind::syntax_from_name("postcss-scss"),
            compute_edit_info: true,
            ..LintSettings::default()
        };
        let config = loaded(json!({"rules": {"block-no-empty": true}}));
        let linted = lint_source("}", None, &config, settings);
        assert!(linted.warnings.iter().any(|w| w.rule == PARSE_ERROR_RULE));
        assert!(linted.edit_infos.is_empty());
    }

    // ---- lint_file --------------------------------------------------------------------

    #[test]
    fn a_file_with_invalid_utf8_is_linted_and_not_rewritten() {
        let dir = TempDir::new("lossy");
        let bytes = b"/* \xff */ a { color: #ffffff; }";
        let path = dir.write("a.css", bytes);
        let linted = lint_file(&path, &short_hex(), fixing()).unwrap().unwrap();
        assert_eq!(linted.warnings.len(), 0, "the fixed text is clean");
        assert!(!linted.autofixed);
        assert_eq!(fs::read(&path).unwrap(), bytes, "original bytes survive");
    }

    #[test]
    fn a_bom_does_not_shift_columns() {
        let dir = TempDir::new("bom-columns");
        let plain = dir.write("plain.css", SOURCE.as_bytes());
        let bom = dir.write("bom.css", format!("\u{feff}{SOURCE}").as_bytes());
        let config = short_hex();
        let settings = LintSettings::default();
        let plain = lint_file(&plain, &config, settings).unwrap().unwrap();
        let bom = lint_file(&bom, &config, settings).unwrap().unwrap();
        assert_eq!(plain.warnings[0].column, bom.warnings[0].column);
        assert_eq!(plain.warnings[0].end_column, bom.warnings[0].end_column);
    }

    #[test]
    fn fixing_a_file_keeps_its_bom() {
        let dir = TempDir::new("bom-fix");
        let path = dir.write("a.css", format!("\u{feff}{SOURCE}").as_bytes());
        let linted = lint_file(&path, &short_hex(), fixing()).unwrap().unwrap();
        assert!(linted.autofixed);
        assert_eq!(
            fs::read(&path).unwrap(),
            "\u{feff}a { color: #fff; }".as_bytes()
        );
    }

    #[test]
    fn an_unfixable_file_is_not_touched() {
        let dir = TempDir::new("untouched");
        let path = dir.write("a.css", b"a { color: #fff; }");
        let before = fs::metadata(&path).unwrap().modified().unwrap();
        let linted = lint_file(&path, &short_hex(), fixing()).unwrap().unwrap();
        assert!(!linted.autofixed);
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), before);
    }

    // ---- flags, lookup, ignores -------------------------------------------------------

    #[test]
    fn flags_become_a_patch_that_only_sets_what_is_true() {
        let patch = LintFlags::default().patch();
        assert_eq!(patch.ignore_disables, None);
        assert!(patch.report_needless_disables.is_none());
        assert_eq!(patch.compute_edit_info, None);

        // Stylelint's `addOptions` applies a flag only when its value is truthy.
        let patch = LintFlags {
            ignore_disables: Some(false),
            report_needless_disables: Some(false),
            report_invalid_scope_disables: Some(false),
            report_descriptionless_disables: Some(false),
            report_unscoped_disables: Some(false),
            report_disable_severity: None,
            compute_edit_info: Some(false),
        }
        .patch();
        assert_eq!(patch.ignore_disables, None);
        assert!(patch.report_needless_disables.is_none());
        assert!(patch.report_invalid_scope_disables.is_none());
        assert!(patch.report_descriptionless_disables.is_none());
        assert!(patch.report_unscoped_disables.is_none());
        assert_eq!(patch.compute_edit_info, None);

        let patch = LintFlags {
            ignore_disables: Some(true),
            report_unscoped_disables: Some(true),
            report_disable_severity: Some(Severity::Warning),
            compute_edit_info: Some(true),
            ..LintFlags::default()
        }
        .patch();
        assert_eq!(patch.ignore_disables, Some(true));
        assert_eq!(patch.report_disable_severity, Some(Severity::Warning));
        assert_eq!(patch.compute_edit_info, Some(true));
        assert_eq!(
            patch.report_unscoped_disables.as_ref().map(|s| s.enabled),
            Some(true)
        );
        assert_eq!(
            patch
                .report_unscoped_disables
                .as_ref()
                .map(|s| s.except.is_empty()),
            Some(true)
        );
        assert!(patch.report_invalid_scope_disables.is_none());
    }

    #[test]
    fn run_wide_ignores_cover_node_modules_and_extra_patterns() {
        let cwd = std::env::current_dir().unwrap();
        let config = LoadedConfig::standard(LintPatch::default());
        let patterns = ["vendor/**".to_owned()];

        let ignores = Ignores::new(&cwd, &[], &patterns, true).unwrap();
        assert!(ignores.ignores_input(&cwd.join("node_modules/a.css"), &config));
        assert!(ignores.ignores_input(&cwd.join("vendor/a.css"), &config));
        assert!(!ignores.ignores_input(&cwd.join("src/a.css"), &config));

        let ignores = Ignores::new(&cwd, &[], &patterns, false).unwrap();
        assert!(!ignores.ignores_input(&cwd.join("node_modules/a.css"), &config));
    }

    #[test]
    fn oxstyle_ignore_file_is_preferred_and_stylelint_is_a_fallback() {
        let config = LoadedConfig::standard(LintPatch::default());

        let dir = TempDir::new("ignore-oxstyle");
        dir.write(".oxstyleignore", b"ours/**\n");
        dir.write(".stylelintignore", b"legacy/**\n");
        let ignores = Ignores::new(&dir.0, &[], &[], true).unwrap();
        assert!(ignores.ignores_input(&dir.0.join("ours/a.css"), &config));
        assert!(!ignores.ignores_input(&dir.0.join("legacy/a.css"), &config));

        let fallback = TempDir::new("ignore-stylelint-fallback");
        fallback.write(".stylelintignore", b"vendor/**\n");
        let ignores = Ignores::new(&fallback.0, &[], &[], true).unwrap();
        assert!(ignores.ignores_input(&fallback.0.join("vendor/a.css"), &config));
        assert!(!ignores.ignores_input(&fallback.0.join("src/a.css"), &config));
    }
}
