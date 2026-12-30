//! Shared lint-run orchestration for the CLI, Node API and embedders.
//!
//! This is the application service above the individual primitives in
//! [`super`]: it resolves option precedence from the config and overrides,
//! discovers configs, applies ignores and the file cache, lints code or files,
//! and returns canonical per-file results plus the config issues the caller
//! decides how to present.

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::{
    FileCache, GlobOptions, Ignores, LintError, LintSettings, Linted, ProjectError,
    STALE_SUPPRESSION_RULE, UsageError, absolute, apply_suppressions,
    error::INVALID_FORMATTER_OPTION_MESSAGE, file_kind::FileKind, lint_files_cached,
    try_lint_source,
};
use crate::{
    config::{ConfigPool, LoadedConfig},
    diagnostic::Issue,
    lint::LintPatch,
};

const DEFAULT_CACHE_STRATEGY: &str = "metadata";
const DEFAULT_CODE_LABEL: &str = "<input css 1>";

/// The built-in report formatter selected by a run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Formatter {
    Agent,
    Checkstyle,
    Compact,
    Github,
    Gitlab,
    Json,
    Junit,
    Sarif,
    String,
    Tap,
    Unix,
    Verbose,
}

impl Formatter {
    /// Resolves a `--formatter` value.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "agent" => Some(Self::Agent),
            "checkstyle" => Some(Self::Checkstyle),
            "compact" => Some(Self::Compact),
            "github" => Some(Self::Github),
            "gitlab" => Some(Self::Gitlab),
            "json" => Some(Self::Json),
            "junit" => Some(Self::Junit),
            "sarif" => Some(Self::Sarif),
            "string" => Some(Self::String),
            "tap" => Some(Self::Tap),
            "unix" => Some(Self::Unix),
            "verbose" => Some(Self::Verbose),
            _ => None,
        }
    }

    /// The message reported when `--formatter` names nothing known. The CLI prints it
    /// without Node's stack trace (D21).
    #[must_use]
    pub fn invalid_option_message() -> &'static str {
        INVALID_FORMATTER_OPTION_MESSAGE
    }
}

impl std::str::FromStr for Formatter {
    type Err = UnknownFormatter;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        Self::from_name(name).ok_or(UnknownFormatter)
    }
}

/// The error returned when a formatter name is not one of the built-ins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnknownFormatter;

impl std::fmt::Display for UnknownFormatter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(Formatter::invalid_option_message())
    }
}

impl std::error::Error for UnknownFormatter {}

/// What a run lints.
#[derive(Debug)]
pub enum RunInput {
    /// In-memory code, optionally associated with a virtual filename.
    Code {
        text: String,
        filename: Option<PathBuf>,
    },
    /// Files, directories or globs, resolved by the ignore matcher and walker.
    Files(Vec<PathBuf>),
}

/// Where the configuration comes from.
#[derive(Debug)]
pub enum RunConfig {
    /// An explicit config file or config discovery starting at `cwd`.
    File {
        path: Option<PathBuf>,
        basedir: Option<PathBuf>,
    },
    /// An inline config object, resolved against `basedir` or `cwd`.
    Inline {
        value: Value,
        basedir: Option<PathBuf>,
    },
}

/// Frontend option overrides that beat the config file (`override > config > default`).
#[derive(Debug, Default)]
pub struct RunOverrides {
    pub formatter: Option<String>,
    pub max_warnings: Option<usize>,
    pub allow_empty_input: Option<bool>,
    pub cache: Option<bool>,
    pub validate: Option<bool>,
}

/// Run-wide ignore inputs.
#[derive(Debug)]
pub struct RunIgnores {
    pub paths: Vec<PathBuf>,
    pub patterns: Vec<String>,
    pub default_ignores: bool,
    /// Whether to read the default ignore file (`.oxstyleignore`/`.stylelintignore`).
    pub ignore_files: bool,
}

impl Default for RunIgnores {
    fn default() -> Self {
        Self {
            paths: Vec::new(),
            patterns: Vec::new(),
            default_ignores: true,
            ignore_files: true,
        }
    }
}

/// File cache inputs.
#[derive(Debug, Default)]
pub struct RunCache {
    pub location: Option<String>,
    pub strategy: Option<String>,
}

/// Report suppression inputs matching Stylelint's experimental suppressions options.
#[derive(Debug, Clone, Default)]
pub struct SuppressionOptions {
    pub all: bool,
    pub location: Option<String>,
    pub rules: Vec<String>,
    /// Remove stale entries without recording new problems.
    pub prune: bool,
}

/// One complete lint run request.
#[derive(Debug)]
pub struct RunRequest {
    pub cwd: PathBuf,
    pub input: RunInput,
    pub config: RunConfig,
    pub patch: LintPatch,
    pub settings: LintSettings,
    pub overrides: RunOverrides,
    pub default_formatter: Formatter,
    pub ignores: RunIgnores,
    pub globby_options: GlobOptions,
    pub suppressions: SuppressionOptions,
    pub cache: RunCache,
    /// Resolve every input to the explicit config or the config discovered from `cwd`,
    /// ignoring nested per-directory configs.
    pub disable_nested_config: bool,
    /// Abort before linting (and before fixing) when an error config issue is found
    /// and validation is enabled. The CLI uses this; the Node API reports issues per file.
    pub abort_on_config_error: bool,
}

/// One config issue with the config file it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunConfigIssue {
    /// `None` for inline or preset configs.
    pub config_path: Option<PathBuf>,
    pub issue: Issue,
}

impl RunConfigIssue {
    /// Structured native diagnostic including the config file path.
    #[must_use]
    pub fn diagnostic(&self) -> crate::diagnostic::NativeDiagnostic {
        self.issue.to_native(self.config_path.as_deref())
    }

    /// Rendered native diagnostic text including the config file path.
    #[must_use]
    pub fn text(&self) -> String {
        self.diagnostic().render()
    }
}

/// One file's lint result.
#[derive(Debug)]
pub struct RunFile {
    /// The display label the result and formatters use as `source`.
    pub source: String,
    /// `None` when the config's `ignoreFiles` exclude the file.
    pub linted: Option<Linted>,
    /// Config issues reported as `invalidOptionWarnings` when validation is enabled.
    pub invalid_option_warnings: Vec<RunConfigIssue>,
}

/// Summary of the effective `maxWarnings` check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MaxWarningsExceeded {
    pub max_warnings: usize,
    pub found_warnings: usize,
}

/// The result of one lint run.
#[derive(Debug)]
pub struct RunOutput {
    pub cwd: PathBuf,
    pub formatter: Formatter,
    pub files: Vec<RunFile>,
    /// The fixed text for a [`RunInput::Code`] run, when fixing was requested.
    pub fixed_code: Option<String>,
    /// Config issues from every config loaded for the run.
    pub config_issues: Vec<RunConfigIssue>,
    /// Whether the suppressions feature applied to this run.
    pub suppressions_active: bool,
    /// Set when [`RunRequest::abort_on_config_error`] stopped the run before linting.
    pub config_error_path: Option<PathBuf>,
    pub max_warnings_exceeded: Option<MaxWarningsExceeded>,
}

#[derive(Default)]
struct Globals {
    formatter: Option<String>,
    max_warnings: Option<usize>,
    allow_empty_input: Option<bool>,
    cache: Option<bool>,
    validate: Option<bool>,
}

fn globals(config: &LoadedConfig) -> Globals {
    let config = config.config();
    Globals {
        formatter: config.formatter().map(str::to_owned),
        max_warnings: config.max_warnings(),
        allow_empty_input: config.allow_empty_input(),
        cache: config.cache(),
        validate: config.validate(),
    }
}

fn config_issues(inline: Option<&LoadedConfig>, pool: &ConfigPool) -> Vec<RunConfigIssue> {
    let mut issues = Vec::new();
    if let Some(config) = inline {
        issues.extend(config.issues().iter().cloned().map(|issue| RunConfigIssue {
            config_path: config.path().map(Path::to_path_buf),
            issue,
        }));
    }
    for config in pool.configs() {
        let config_path = config.path().map(Path::to_path_buf);
        issues.extend(config.issues().iter().cloned().map(|issue| RunConfigIssue {
            config_path: config_path.clone(),
            issue,
        }));
    }
    issues
}

fn first_config_error(issues: &[RunConfigIssue], validate: bool, abort: bool) -> Option<PathBuf> {
    if !validate || !abort {
        return None;
    }
    issues.iter().find_map(|entry| {
        (entry.issue.is_error() && entry.config_path.is_some())
            .then(|| entry.config_path.clone())
            .flatten()
    })
}

fn invalid_warnings(config: &LoadedConfig, validate: bool) -> Vec<RunConfigIssue> {
    if validate {
        let config_path = config.path().map(Path::to_path_buf);
        config
            .issues()
            .iter()
            .cloned()
            .map(|issue| RunConfigIssue {
                config_path: config_path.clone(),
                issue,
            })
            .collect()
    } else {
        Vec::new()
    }
}

/// Runs one lint request through config discovery, ignores, cache and linting.
///
/// # Errors
///
/// Returns [`ProjectError`] for invalid options, missing or unreadable configs,
/// file walk/cache failures and missing inputs. Config *issues* are returned in
/// [`RunOutput::config_issues`] so each frontend can present them in its own shape.
pub fn run(request: RunRequest) -> Result<RunOutput, ProjectError> {
    let RunRequest {
        cwd,
        input,
        config,
        patch,
        settings,
        overrides,
        default_formatter,
        ignores: ignore_options,
        globby_options,
        suppressions,
        cache: cache_options,
        disable_nested_config,
        abort_on_config_error,
    } = request;

    let (inline, config_file, config_basedir) = match config {
        RunConfig::Inline { value, basedir } => {
            if !value.is_object() {
                return Err(ProjectError::Usage(UsageError::ConfigNotObject));
            }
            let base = basedir.map_or_else(|| cwd.clone(), |dir| absolute(&cwd, &dir));
            let loaded = LoadedConfig::from_json_with_cwd(value, &base, &cwd, patch.clone())?;
            (Some(loaded), None, None)
        }
        RunConfig::File { path, basedir } => (None, path, basedir.map(|dir| absolute(&cwd, &dir))),
    };

    let mut pool = ConfigPool::with_config_basedir(
        config_file.as_deref(),
        &cwd,
        patch,
        config_basedir.as_deref(),
    );
    if disable_nested_config {
        pool = pool.without_nested_config();
    }

    let globals = match &inline {
        Some(config) => globals(config),
        None => match pool.maybe_config_index(&cwd, &cwd)? {
            Some(index) => globals(&pool.configs()[index]),
            None => Globals::default(),
        },
    };

    let formatter = match overrides.formatter.or(globals.formatter) {
        Some(name) => {
            Formatter::from_name(&name).ok_or(ProjectError::Lint(LintError::UnknownFormatter))?
        }
        None => default_formatter,
    };
    let max_warnings = overrides.max_warnings.or(globals.max_warnings);
    let allow_empty_input = overrides
        .allow_empty_input
        .or(globals.allow_empty_input)
        .unwrap_or(false);
    let use_cache = overrides.cache.or(globals.cache).unwrap_or(false);
    let validate = overrides.validate.or(globals.validate).unwrap_or(true);
    let cache_strategy = cache_options
        .strategy
        .as_deref()
        .unwrap_or(DEFAULT_CACHE_STRATEGY);
    let mut file_cache = FileCache::new(cache_options.location.as_deref(), cache_strategy, &cwd)?;
    if !use_cache {
        file_cache.destroy();
    }
    let ignores = if ignore_options.ignore_files {
        Ignores::new(
            &cwd,
            &ignore_options.paths,
            &ignore_options.patterns,
            ignore_options.default_ignores,
        )?
    } else {
        Ignores::without_ignore_files(
            &cwd,
            &ignore_options.patterns,
            ignore_options.default_ignores,
        )?
    };

    let mut files = Vec::new();
    let mut file_quiet = Vec::new();
    let mut fixed_code = None;
    let mut reported_issues = Vec::new();
    let mut config_error_path = None;
    let file_input = matches!(&input, RunInput::Files(_));
    let suppression_targets = match &input {
        RunInput::Files(paths) => paths.clone(),
        RunInput::Code { .. } => Vec::new(),
    };

    match input {
        RunInput::Code { text, filename } => {
            let path = filename.map(|name| absolute(&cwd, &name));
            let label = path.as_ref().map_or_else(
                || DEFAULT_CODE_LABEL.to_owned(),
                |path| path.display().to_string(),
            );
            // Run-wide ignores win before any config lookup and do not report config issues.
            if !path
                .as_ref()
                .is_some_and(|path| ignores.ignores_path_only(path))
            {
                let search_dir = path.as_deref().and_then(Path::parent).unwrap_or(&cwd);
                let subject = path.as_deref().unwrap_or(&cwd);
                let config = match &inline {
                    Some(config) => config,
                    None => {
                        let index = pool.config_index(search_dir, subject)?;
                        &pool.configs()[index]
                    }
                };
                reported_issues = config_issues(inline.as_ref(), &pool);
                config_error_path =
                    first_config_error(&reported_issues, validate, abort_on_config_error);
                let config_ignored = settings.ignore_config_files
                    && path.as_ref().is_some_and(|path| config.is_ignored(path));
                if config_error_path.is_none()
                    && !config_ignored
                    && !path
                        .as_ref()
                        .is_some_and(|path| ignores.ignores_path_only(path))
                {
                    let invalid_option_warnings = invalid_warnings(config, validate);
                    let linted = try_lint_source(&text, path.as_deref(), config, settings)?;
                    fixed_code.clone_from(&linted.fixed);
                    files.push(RunFile {
                        source: label,
                        linted: Some(linted),
                        invalid_option_warnings,
                    });
                    file_quiet.push(settings.quiet);
                }
            }
        }
        RunInput::Files(paths) => {
            if paths.is_empty() {
                if !allow_empty_input {
                    return Err(ProjectError::Usage(UsageError::MissingInput));
                }
                lint_files_cached(&[], &[], settings, &mut file_cache, use_cache)?;
                reported_issues = config_issues(inline.as_ref(), &pool);
                config_error_path =
                    first_config_error(&reported_issues, validate, abort_on_config_error);
            } else {
                let matched = ignores.list_files_with_glob_options(
                    &paths,
                    &cwd,
                    allow_empty_input,
                    &globby_options,
                )?;
                let mut inputs = Vec::with_capacity(matched.len());
                for path in matched {
                    let index = if inline.is_some() {
                        0
                    } else {
                        pool.config_index(path.parent().unwrap_or(&cwd), &path)?
                    };
                    if FileKind::from_path(&path).is_some_and(FileKind::is_script) {
                        let enabled = match &inline {
                            Some(config) => config.resolve(Some(&path)).css_in_js.is_some(),
                            None => pool.configs()[index]
                                .resolve(Some(&path))
                                .css_in_js
                                .is_some(),
                        };
                        if !enabled {
                            continue;
                        }
                    }
                    inputs.push((path, index));
                }
                reported_issues = config_issues(inline.as_ref(), &pool);
                config_error_path =
                    first_config_error(&reported_issues, validate, abort_on_config_error);
                if config_error_path.is_none() {
                    let configs: &[LoadedConfig] = match &inline {
                        Some(config) => std::slice::from_ref(config),
                        None => pool.configs(),
                    };
                    let statuses: Vec<Vec<RunConfigIssue>> = if validate {
                        configs
                            .iter()
                            .map(|config| invalid_warnings(config, validate))
                            .collect()
                    } else {
                        Vec::new()
                    };
                    let linted =
                        lint_files_cached(&inputs, configs, settings, &mut file_cache, use_cache)?;
                    for ((path, index), linted) in inputs.into_iter().zip(linted) {
                        let quiet = settings.quiet
                            || configs
                                .get(index)
                                .is_some_and(|config| config.resolve(Some(&path)).options.quiet);
                        let source = path.display().to_string();
                        match linted {
                            Some(linted) => files.push(RunFile {
                                source,
                                linted: Some(linted),
                                invalid_option_warnings: if validate {
                                    statuses.get(index).cloned().unwrap_or_default()
                                } else {
                                    Vec::new()
                                },
                            }),
                            None => files.push(RunFile {
                                source,
                                linted: None,
                                invalid_option_warnings: Vec::new(),
                            }),
                        }
                        file_quiet.push(quiet);
                    }
                }
            }
        }
    }

    let mut suppressions_active = false;
    if file_input {
        suppressions_active = apply_suppressions(
            &mut files,
            &cwd,
            &suppressions,
            &suppression_targets,
            &file_quiet,
        )?;
    }

    let found_warnings = files
        .iter()
        .filter_map(|file| file.linted.as_ref())
        .map(|linted| {
            linted
                .warnings
                .iter()
                .filter(|warning| warning.rule != STALE_SUPPRESSION_RULE)
                .count()
        })
        .sum();
    let max_warnings_exceeded = max_warnings.and_then(|max| {
        (found_warnings > max).then_some(MaxWarningsExceeded {
            max_warnings: max,
            found_warnings,
        })
    });

    Ok(RunOutput {
        cwd,
        formatter,
        files,
        fixed_code,
        config_issues: reported_issues,
        suppressions_active,
        config_error_path,
        max_warnings_exceeded,
    })
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        path::{Path, PathBuf},
    };

    use serde_json::json;

    use super::*;
    use crate::project::walk::GlobOptions;
    use crate::{lint::LintPatch, project::runner::FixMode};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("oxstyle-run-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn request(cwd: &Path, input: RunInput, config: RunConfig) -> RunRequest {
        RunRequest {
            cwd: cwd.to_path_buf(),
            input,
            config,
            patch: LintPatch::default(),
            settings: LintSettings::default(),
            overrides: RunOverrides::default(),
            default_formatter: Formatter::String,
            ignores: RunIgnores::default(),
            globby_options: GlobOptions::default(),
            suppressions: SuppressionOptions::default(),
            cache: RunCache::default(),
            disable_nested_config: false,
            abort_on_config_error: false,
        }
    }

    #[test]
    fn run_code_lints_fixes_and_returns_labels() {
        let dir = TempDir::new("code");
        let mut request = request(
            dir.path(),
            RunInput::Code {
                text: "a { color: #ffffff; }".into(),
                filename: None,
            },
            RunConfig::Inline {
                value: json!({"rules": {"color-hex-length": "short"}}),
                basedir: None,
            },
        );
        request.settings.fix = Some(FixMode::Strict);

        let output = run(request).unwrap();
        assert_eq!(output.files.len(), 1);
        let file = &output.files[0];
        assert_eq!(file.source, "<input css 1>");
        let linted = file.linted.as_ref().unwrap();
        assert!(linted.autofixed);
        assert!(linted.warnings.is_empty());
        assert_eq!(output.fixed_code.as_deref(), Some("a { color: #fff; }"));
    }

    #[test]
    fn run_files_uses_adjacent_config_and_marks_config_ignored_files() {
        let dir = TempDir::new("files");
        fs::write(
            dir.path().join(".oxstylerc.json"),
            r#"{"rules":{"color-no-hex":true},"ignoreFiles":["ignored.css"]}"#,
        )
        .unwrap();
        fs::write(dir.path().join("a.css"), "a { color: #fff; }").unwrap();
        fs::write(dir.path().join("ignored.css"), "a { color: #fff; }").unwrap();

        let output = run(request(
            dir.path(),
            RunInput::Files(vec![PathBuf::from("*.css")]),
            RunConfig::File {
                path: None,
                basedir: None,
            },
        ))
        .unwrap();

        assert_eq!(output.files.len(), 2);
        let file = |name: &str| {
            output
                .files
                .iter()
                .find(|file| file.source == dir.path().join(name).display().to_string())
                .unwrap_or_else(|| panic!("missing result for {name}"))
        };
        let ignored = file("ignored.css");
        assert!(ignored.linted.is_none());
        let linted = file("a.css").linted.as_ref().unwrap();
        assert_eq!(linted.warnings.len(), 1);
        assert_eq!(linted.warnings[0].rule, "color-no-hex");
    }

    #[test]
    fn config_custom_syntax_applies_from_config_and_overrides() {
        let dir = TempDir::new("custom-syntax");
        fs::write(dir.path().join("a.css"), "$x: 1; a {}").unwrap();
        let output = run(request(
            dir.path(),
            RunInput::Files(vec![dir.path().join("a.css")]),
            RunConfig::Inline {
                value: json!({
                    "customSyntax": "scss",
                    "rules": { "block-no-empty": true }
                }),
                basedir: Some(dir.path().to_path_buf()),
            },
        ))
        .unwrap();
        let linted = output.files[0].linted.as_ref().unwrap();
        assert_eq!(linted.warnings.len(), 1);
        assert_eq!(linted.warnings[0].rule, "block-no-empty");

        let output = run(request(
            dir.path(),
            RunInput::Files(vec![dir.path().join("a.css")]),
            RunConfig::Inline {
                value: json!({
                    "customSyntax": "css",
                    "overrides": [{
                        "files": ["*.css"],
                        "customSyntax": "postcss-scss"
                    }],
                    "rules": { "block-no-empty": true }
                }),
                basedir: Some(dir.path().to_path_buf()),
            },
        ))
        .unwrap();
        let linted = output.files[0].linted.as_ref().unwrap();
        assert_eq!(linted.warnings.len(), 1);
        assert_eq!(linted.warnings[0].rule, "block-no-empty");
    }

    #[test]
    fn language_options_wire_into_rules() {
        let dir = TempDir::new("language-options");
        let config = json!({
            "languageOptions": {
                "syntax": {
                    "atRules": {
                        "example": {
                            "comment": "Example at-rule",
                            "prelude": "<custom-ident>",
                            "descriptors": { "foo": "<number>", "bar": "<color>" }
                        }
                    },
                    "cssWideKeywords": ["my-global-value"],
                    "properties": { "top": "| <--foo()>", "bar": "<color>" },
                    "types": { "--foo()": "--foo( <length-percentage> )" },
                    "units": { "length": ["--foo"] }
                }
            },
            "rules": {
                "at-rule-descriptor-no-unknown": true,
                "at-rule-descriptor-value-no-unknown": true,
                "at-rule-no-unknown": true,
                "at-rule-prelude-no-invalid": true,
                "declaration-property-value-no-unknown": true,
                "property-no-unknown": true,
                "unit-no-unknown": true
            }
        });
        let check = |code: &str| {
            let output = run(request(
                dir.path(),
                RunInput::Code {
                    text: code.into(),
                    filename: None,
                },
                RunConfig::Inline {
                    value: config.clone(),
                    basedir: Some(dir.path().to_path_buf()),
                },
            ))
            .unwrap();
            output.files[0].linted.as_ref().unwrap().warnings.clone()
        };

        let warnings = check(
            "@example custom-ident {\n  foo: 10;\n  bar: red;\n}\na { color: my-global-value; bar: red; top: var(--foo); top: --foo(5px); }\na { top: 10--foo; }",
        );
        assert!(warnings.is_empty(), "{warnings:?}");

        let rules = |code: &str| -> Vec<&'static str> {
            check(code).iter().map(|warning| warning.rule).collect()
        };
        assert_eq!(rules("@foo { foo: bar; }"), ["at-rule-no-unknown"]);
        assert_eq!(
            rules("@example custom-ident { baz: red; }"),
            ["at-rule-descriptor-no-unknown"]
        );
        assert_eq!(
            rules("@example custom-ident { foo: red; }"),
            ["at-rule-descriptor-value-no-unknown"]
        );
        assert_eq!(rules("@example 123 {}"), ["at-rule-prelude-no-invalid"]);
        assert!(rules("a { color: foo; }").contains(&"declaration-property-value-no-unknown"));
        assert!(rules("a { bar: 10px; }").contains(&"declaration-property-value-no-unknown"));
        assert!(rules("a { top: --foo(red); }").contains(&"declaration-property-value-no-unknown"));
        assert!(rules("a { foo: 10px; }").contains(&"property-no-unknown"));
        assert!(rules("a { top: 10--bar; }").contains(&"unit-no-unknown"));
        assert!(rules("a { top: --foo(red); }").contains(&"declaration-property-value-no-unknown"));
    }

    #[test]
    fn custom_grammar_fixture_works_across_syntaxes_and_embedded_styles() {
        let dir = TempDir::new("custom-grammar");
        let base_config = json!({
            "rules": {
                "at-rule-prelude-no-invalid": true,
                "declaration-property-value-no-unknown": true
            },
            "languageOptions": {
                "syntax": {
                    "types": {
                        "--alpha()": "--alpha( <color> / <percentage> )",
                        "tailwindcss-color": "<color> | <--alpha()>"
                    },
                    "properties": { "color": "<tailwindcss-color>" },
                    "atRules": {
                        "source": { "prelude": "not? [ <string> | inline( <string> ) ]" },
                        "apply": { "prelude": "<any-value>+" }
                    }
                }
            }
        });
        let css = r#":root {
  --color-brand: red;
}

@source "../src";

.button {
  @apply px-4;
  color: var(--color-brand);
}
"#;
        let indented_sass = r#":root
  --color-brand: red

@source "../src"

.button
  @apply px-4
  color: var(--color-brand)
"#;
        let embedded = |tag: &str| {
            format!("<template><div class=\"button\"></div></template>\n<{tag}>\n{css}</{tag}>\n")
        };
        let bad_css = r#":root {
  --color-brand: 10px;
}

@source inline();

.button {
  @apply px-4;
  color: var(--color-brand);
}
"#;
        let bad_indented_sass = r#":root
  --color-brand: 10px

@source inline()

.button
  @apply px-4
  color: var(--color-brand)
"#;
        let lint = |name: &str, text: &str, custom_syntax: Option<&str>| {
            let mut config = base_config.clone();
            if let Some(syntax) = custom_syntax {
                config["customSyntax"] = json!(syntax);
            }
            let output = run(request(
                dir.path(),
                RunInput::Code {
                    text: text.into(),
                    filename: Some(dir.path().join(name)),
                },
                RunConfig::Inline {
                    value: config,
                    basedir: Some(dir.path().to_path_buf()),
                },
            ))
            .unwrap();
            output.files[0].linted.as_ref().unwrap().warnings.clone()
        };

        for name in ["fixture.css", "fixture.scss", "fixture.less"] {
            let warnings = lint(name, css, None);
            assert!(warnings.is_empty(), "{name}: {warnings:?}");
        }
        for alias in [
            "css",
            "postcss",
            "postcss-safe-parser",
            "scss",
            "postcss-scss",
            "less",
            "postcss-less",
        ] {
            let warnings = lint("fixture.css", css, Some(alias));
            assert!(warnings.is_empty(), "{alias}: {warnings:?}");
        }
        for alias in ["sass", "sugarss", "postcss-sass"] {
            let warnings = lint("fixture.css", indented_sass, Some(alias));
            assert!(warnings.is_empty(), "{alias}: {warnings:?}");
        }
        for name in ["fixture.sass", "fixture.sss", "fixture.sugarss"] {
            let warnings = lint(name, indented_sass, None);
            assert!(warnings.is_empty(), "{name}: {warnings:?}");
        }
        for (name, tag) in [
            ("fixture.vue", "style"),
            ("fixture.svelte", "style"),
            ("fixture.astro", "style"),
            ("fixture.html", "style"),
        ] {
            let warnings = lint(name, &embedded(tag), None);
            assert!(warnings.is_empty(), "{name}: {warnings:?}");
        }

        let assert_bad = |label: &str, warnings: &[crate::diagnostic::StylelintWarning]| {
            let rules: Vec<&str> = warnings.iter().map(|warning| warning.rule).collect();
            assert!(
                rules.contains(&"at-rule-prelude-no-invalid"),
                "{label}: {warnings:?}"
            );
            assert!(
                rules.contains(&"declaration-property-value-no-unknown"),
                "{label}: {warnings:?}"
            );
        };
        for name in ["bad.css", "bad.scss", "bad.less"] {
            assert_bad(name, &lint(name, bad_css, None));
        }
        for alias in [
            "css",
            "postcss",
            "postcss-safe-parser",
            "scss",
            "postcss-scss",
            "less",
            "postcss-less",
        ] {
            assert_bad(alias, &lint("bad.css", bad_css, Some(alias)));
        }
        for alias in ["sass", "sugarss", "postcss-sass"] {
            assert_bad(alias, &lint("bad.css", bad_indented_sass, Some(alias)));
        }
        for name in ["bad.sass", "bad.sss", "bad.sugarss"] {
            assert_bad(name, &lint(name, bad_indented_sass, None));
        }
        for name in ["bad.vue", "bad.svelte", "bad.astro", "bad.html"] {
            assert_bad(
                name,
                &lint(name, &embedded("style").replace(css, bad_css), None),
            );
        }
    }

    #[test]
    fn custom_at_rule_descriptor_rules_cover_supported_file_kinds() {
        let dir = TempDir::new("custom-descriptors");
        let config = json!({
            "rules": {
                "at-rule-descriptor-no-unknown": true,
                "at-rule-descriptor-value-no-unknown": true
            },
            "languageOptions": {
                "syntax": {
                    "atRules": {
                        "theme": { "prelude": "inline | static" },
                        "utility": { "prelude": "<any-value>" },
                        "variant": { "prelude": "<any-value>" },
                        "example": {
                            "prelude": "<any-value>",
                            "descriptors": { "known": "<number>" }
                        }
                    }
                }
            }
        });
        let css = r#"@theme {
  --color-brand: red;
}

@utility tab {
  tab-size: 4;
}

@variant dark {
  .card {
    color: var(--color-brand);
  }
}

@font-face {
  font-family: "Inter";
  src: url(inter.woff2);
}

@counter-style foo {
  system: cyclic;
  symbols: url(bar.svg);
}

@property --foo {
  syntax: "<integer>";
  inherits: false;
  initial-value: 0;
}

@page {
  size: landscape;
  color: red;
}

@page {
  @top-center {
    content: "foo";
  }
}
"#;
        let indented_sass = r#"@theme
  --color-brand: red

@utility tab
  tab-size: 4

@variant dark
  .card
    color: var(--color-brand)

@font-face
  font-family: "Inter"
  src: url(inter.woff2)

@counter-style foo
  system: cyclic
  symbols: url(bar.svg)

@property --foo
  syntax: "<integer>"
  inherits: false
  initial-value: 0

@page
  size: landscape
  color: red
"#;
        let bad_css = format!(
            "{css}\n@example foo {{\n  unknown: 0;\n}}\n\n@font-face {{\n  unknown-descriptor: 0;\n}}\n\n@counter-style bad {{\n  system: bogus;\n}}\n"
        );
        let bad_indented_sass = format!(
            "{indented_sass}\n@example foo\n  unknown: 0\n\n@font-face\n  unknown-descriptor: 0\n\n@counter-style bad\n  system: bogus\n"
        );
        let embedded = |css: &str| {
            format!("<template><div class=\"card\"></div></template>\n<style>\n{css}</style>\n")
        };
        let lint = |name: &str, text: &str, custom_syntax: Option<&str>| {
            let mut config = config.clone();
            if let Some(syntax) = custom_syntax {
                config["customSyntax"] = json!(syntax);
            }
            let output = run(request(
                dir.path(),
                RunInput::Code {
                    text: text.into(),
                    filename: Some(dir.path().join(name)),
                },
                RunConfig::Inline {
                    value: config,
                    basedir: Some(dir.path().to_path_buf()),
                },
            ))
            .unwrap();
            output.files[0].linted.as_ref().unwrap().warnings.clone()
        };

        for name in ["fixture.css", "fixture.scss", "fixture.less"] {
            let warnings = lint(name, css, None);
            assert!(warnings.is_empty(), "{name}: {warnings:?}");
        }
        for alias in [
            "css",
            "postcss",
            "postcss-safe-parser",
            "scss",
            "postcss-scss",
            "less",
            "postcss-less",
        ] {
            let warnings = lint("fixture.css", css, Some(alias));
            assert!(warnings.is_empty(), "{alias}: {warnings:?}");
        }
        for alias in ["sass", "sugarss", "postcss-sass"] {
            let warnings = lint("fixture.css", indented_sass, Some(alias));
            assert!(warnings.is_empty(), "{alias}: {warnings:?}");
        }
        for name in ["fixture.sass", "fixture.sss", "fixture.sugarss"] {
            let warnings = lint(name, indented_sass, None);
            assert!(warnings.is_empty(), "{name}: {warnings:?}");
        }
        for name in [
            "fixture.vue",
            "fixture.svelte",
            "fixture.astro",
            "fixture.html",
        ] {
            let warnings = lint(name, &embedded(css), None);
            assert!(warnings.is_empty(), "{name}: {warnings:?}");
        }

        let assert_bad = |label: &str, warnings: &[crate::diagnostic::StylelintWarning]| {
            let rules: Vec<&str> = warnings.iter().map(|warning| warning.rule).collect();
            assert_eq!(
                rules
                    .iter()
                    .filter(|&&rule| rule == "at-rule-descriptor-no-unknown")
                    .count(),
                2,
                "{label}: {warnings:?}"
            );
            assert_eq!(
                rules
                    .iter()
                    .filter(|&&rule| rule == "at-rule-descriptor-value-no-unknown")
                    .count(),
                1,
                "{label}: {warnings:?}"
            );
            assert_eq!(warnings.len(), 3, "{label}: {warnings:?}");
        };
        for name in ["bad.css", "bad.scss", "bad.less"] {
            assert_bad(name, &lint(name, &bad_css, None));
        }
        for alias in [
            "css",
            "postcss",
            "postcss-safe-parser",
            "scss",
            "postcss-scss",
            "less",
            "postcss-less",
        ] {
            assert_bad(alias, &lint("bad.css", &bad_css, Some(alias)));
        }
        for alias in ["sass", "sugarss", "postcss-sass"] {
            assert_bad(alias, &lint("bad.css", &bad_indented_sass, Some(alias)));
        }
        for name in ["bad.sass", "bad.sss", "bad.sugarss"] {
            assert_bad(name, &lint(name, &bad_indented_sass, None));
        }
        for name in ["bad.vue", "bad.svelte", "bad.astro", "bad.html"] {
            assert_bad(name, &lint(name, &embedded(&bad_css), None));
        }
    }

    #[test]
    fn indented_sass_at_rule_rules_work_across_file_kinds() {
        let dir = TempDir::new("sass-at-rules");
        let config = json!({
            "rules": {
                "at-rule-prelude-no-invalid": true,
                "at-rule-no-unknown": true,
                "at-rule-property-required-list": {
                    "font-face": ["font-family", "src"]
                },
                "at-rule-descriptor-no-unknown": true,
                "at-rule-descriptor-value-no-unknown": true
            },
            "languageOptions": {
                "syntax": {
                    "atRules": {
                        "theme": {
                            "prelude": "inline | static",
                            "descriptors": { "--color-brand": "*" }
                        },
                        "utility": {
                            "prelude": "<any-value>",
                            "descriptors": { "tab-size": "*" }
                        }
                    }
                }
            }
        });
        let pass_fixture = "@theme\n  --color-brand: red\n\n@utility tab\n  tab-size: 4\n\n@media screen\n  a\n    color: red\n\n@font-face\n  font-family: Foo\n  src: url(x.woff)\n\n@counter-style cycle\n  system: cyclic\n";
        let bad_fixture = "@theme bogus\n  --color-brand: red\n\n@utility tab\n  tab-size: 4";
        for name in ["fixture.sass", "fixture.sss", "fixture.sugarss"] {
            let lint = |text: &str| {
                let output = run(request(
                    dir.path(),
                    RunInput::Code {
                        text: text.into(),
                        filename: Some(dir.path().join(name)),
                    },
                    RunConfig::Inline {
                        value: config.clone(),
                        basedir: Some(dir.path().to_path_buf()),
                    },
                ))
                .unwrap();
                output.files[0].linted.as_ref().unwrap().warnings.clone()
            };
            let warnings = lint(pass_fixture);
            assert!(warnings.is_empty(), "{name}: {warnings:?}");

            let warnings = lint(bad_fixture);
            assert_eq!(warnings.len(), 1, "{name}: {warnings:?}");
            let warning = &warnings[0];
            assert_eq!(warning.rule, "at-rule-prelude-no-invalid", "{name}");
            assert_eq!(
                (
                    warning.line,
                    warning.column,
                    warning.end_line,
                    warning.end_column
                ),
                (1, 8, 1, 13),
                "{name}"
            );
            assert!(
                warning.text.contains("\"bogus\""),
                "{name}: {}",
                warning.text
            );
        }
    }

    const TAILWIND_RULES: [&str; 7] = [
        "at-rule-no-unknown",
        "at-rule-descriptor-no-unknown",
        "at-rule-descriptor-value-no-unknown",
        "at-rule-prelude-no-invalid",
        "property-no-unknown",
        "function-no-unknown",
        "declaration-property-value-no-unknown",
    ];

    const TAILWIND_ACTIVE_CSS: &str = r#"@import "tailwindcss";
@reference "./theme.css";
@source "../src";
@source not "../src/vendor";
@source inline("underline");

@theme inline {
  --color-mint-500: oklch(0.72 0.11 178);
  --spacing: 0.25rem;
}

@theme static {
  --font-display: "Satoshi", sans-serif;
  --ease-fluid: cubic-bezier(0.3, 0, 0, 1);
  --animate-fade-in-scale: fade-in-scale 0.3s ease-out;

  @keyframes fade-in-scale {
    0% {
      opacity: 0;
      transform: scale(0.95);
    }

    100% {
      opacity: 1;
      transform: scale(1);
    }
  }
}

@custom-variant dark (&:where(.dark, .dark *));

@utility tab-4 {
  tab-size: 4;
}

@utility content-auto {
  content-visibility: auto;
}

@layer utilities {
  .button {
    @apply rounded-md bg-mint-500 px-4 py-2;
    color: --alpha(var(--color-mint-500) / 50%);
    padding: --spacing(4);
    border-color: var(--color-mint-500);
    background-color: --alpha(var(--color-mint-500) / 80%);
    scroll-margin: --spacing(2);
  }
}

@variant dark {
  .button {
    color: var(--color-mint-500);
  }
}

@font-face {
  font-family: "Inter";
  font-weight: 400;
  src: url("inter.woff2");
}
"#;

    const TAILWIND_ACTIVE_INDENTED_SASS: &str = r#"@import "tailwindcss"
@reference "./theme.css"
@source "../src"
@source not "../src/vendor"
@source inline("underline")

@theme inline
  --color-mint-500: oklch(0.72 0.11 178)
  --spacing: 0.25rem

@theme static
  --font-display: "Satoshi", sans-serif
  --ease-fluid: cubic-bezier(0.3, 0, 0, 1)
  --animate-fade-in-scale: fade-in-scale 0.3s ease-out

  @keyframes fade-in-scale
    0%
      opacity: 0
      transform: scale(0.95)

    100%
      opacity: 1
      transform: scale(1)

@custom-variant dark (&:where(.dark, .dark *))

@utility tab-4
  tab-size: 4

@utility content-auto
  content-visibility: auto

@layer utilities
  .button
    @apply rounded-md bg-mint-500 px-4 py-2
    color: --alpha(var(--color-mint-500) / 50%)
    padding: --spacing(4)
    border-color: var(--color-mint-500)
    background-color: --alpha(var(--color-mint-500) / 80%)
    scroll-margin: --spacing(2)

@variant dark
  .button
    color: var(--color-mint-500)

@font-face
  font-family: "Inter"
  font-weight: 400
  src: url("inter.woff2")
"#;

    const TAILWIND_COMPAT_CSS: &str = r#"@import "tailwindcss";

@config "../../tailwind.config.js";
@plugin "./plugin.js";
@plugin "@tailwindcss/typography";

@theme {
  --color-brand: oklch(0.72 0.11 178);
}

.button {
  color: theme(--color-brand);
  padding: theme(spacing.4);
  margin: theme(--spacing-4);
  font-family: theme(--font-display);
}
"#;

    const TAILWIND_COMPAT_INDENTED_SASS: &str = r#"@import "tailwindcss"

@config "../../tailwind.config.js"
@plugin "./plugin.js"

@theme
  --color-brand: oklch(0.72 0.11 178)

.button
  color: theme(--color-brand)
  padding: theme(spacing.4)
  margin: theme(--spacing-4)
  font-family: theme(--font-display)
"#;

    const TAILWIND_NEGATIVE_CSS: &str = r#":root {
  --color-brand: red;
}

@them {
  --color-mint-500: oklch(0.72 0.11 178);
}

@import "tailwindcss";

.button {
  @appply px-4;
  color: --alph(var(--color-brand) / 50%);
  line-height: them(--leading-tight);
}
"#;

    const TAILWIND_NEGATIVE_INDENTED_SASS: &str = r#":root
  --color-brand: red

@them
  --color-mint-500: oklch(0.72 0.11 178)

@import "tailwindcss"

.button
  @appply px-4
  color: --alph(var(--color-brand) / 50%)
  line-height: them(--leading-tight)
"#;

    fn lint_with_config(
        dir: &Path,
        name: &str,
        text: &str,
        config: &serde_json::Value,
        custom_syntax: Option<&str>,
    ) -> Vec<crate::diagnostic::StylelintWarning> {
        let mut value = config.clone();
        if let Some(syntax) = custom_syntax {
            value["customSyntax"] = json!(syntax);
        }
        let output = run(request(
            dir,
            RunInput::Code {
                text: text.into(),
                filename: Some(dir.join(name)),
            },
            RunConfig::Inline {
                value,
                basedir: Some(dir.to_path_buf()),
            },
        ))
        .unwrap();
        assert!(
            output.config_issues.is_empty(),
            "{name}: {:?}",
            output.config_issues
        );
        output.files[0].linted.as_ref().unwrap().warnings.clone()
    }

    fn tailwind_false_positives(
        warnings: &[crate::diagnostic::StylelintWarning],
    ) -> Vec<(&'static str, String)> {
        warnings
            .iter()
            .filter(|warning| {
                TAILWIND_RULES.contains(&warning.rule) || warning.rule == "CssSyntaxError"
            })
            .map(|warning| (warning.rule, warning.text.clone()))
            .collect()
    }

    #[test]
    fn tailwind_preset_accepts_active_and_compatibility_syntax_across_file_kinds() {
        let dir = TempDir::new("tailwind-positive");
        let config = json!({
            "extends": ["stylelint-config-standard", "oxstyle:tailwind"],
            "rules": { "function-no-unknown": true }
        });
        let embedded = |css: &str| {
            format!("<template><div class=\"button\"></div></template>\n<style>\n{css}</style>\n")
        };
        let lint = |name: &str, text: &str, custom_syntax: Option<&str>| {
            lint_with_config(dir.path(), name, text, &config, custom_syntax)
        };
        let assert_clean = |label: &str, warnings: &[crate::diagnostic::StylelintWarning]| {
            let false_positives = tailwind_false_positives(warnings);
            assert!(
                false_positives.is_empty(),
                "{label}: {false_positives:?} all={warnings:?}"
            );
        };

        for (fixture, css, indented) in [
            ("active", TAILWIND_ACTIVE_CSS, TAILWIND_ACTIVE_INDENTED_SASS),
            ("compat", TAILWIND_COMPAT_CSS, TAILWIND_COMPAT_INDENTED_SASS),
        ] {
            for name in ["fixture.css", "fixture.scss", "fixture.less"] {
                let warnings = lint(name, css, None);
                assert_clean(&format!("{fixture} {name}"), &warnings);
            }
            for alias in [
                "css",
                "postcss",
                "postcss-safe-parser",
                "scss",
                "postcss-scss",
                "less",
                "postcss-less",
            ] {
                let warnings = lint("fixture.css", css, Some(alias));
                assert_clean(&format!("{fixture} {alias}"), &warnings);
            }
            for alias in ["sass", "sugarss", "postcss-sass"] {
                let warnings = lint("fixture.css", indented, Some(alias));
                assert_clean(&format!("{fixture} {alias}"), &warnings);
            }
            for name in ["fixture.sass", "fixture.sss", "fixture.sugarss"] {
                let warnings = lint(name, indented, None);
                assert_clean(&format!("{fixture} {name}"), &warnings);
            }
            for name in [
                "fixture.vue",
                "fixture.svelte",
                "fixture.astro",
                "fixture.html",
            ] {
                let warnings = lint(name, &embedded(css), None);
                assert_clean(&format!("{fixture} {name}"), &warnings);
            }
        }
    }

    #[test]
    fn tailwind_preset_still_reports_typos_across_file_kinds() {
        let dir = TempDir::new("tailwind-negative");
        let config = json!({
            "extends": ["stylelint-config-standard", "oxstyle:tailwind"],
            "rules": { "function-no-unknown": true }
        });
        let embedded = |css: &str| {
            format!("<template><div class=\"button\"></div></template>\n<style>\n{css}</style>\n")
        };
        let lint = |name: &str, text: &str, custom_syntax: Option<&str>| {
            lint_with_config(dir.path(), name, text, &config, custom_syntax)
        };
        let assert_typos = |label: &str, warnings: &[crate::diagnostic::StylelintWarning]| {
            let rules: Vec<&str> = warnings.iter().map(|warning| warning.rule).collect();
            assert!(
                rules
                    .iter()
                    .filter(|&&rule| rule == "at-rule-no-unknown")
                    .count()
                    >= 2,
                "{label}: {warnings:?}"
            );
            assert!(
                rules.contains(&"declaration-property-value-no-unknown"),
                "{label}: {warnings:?}"
            );
            assert!(
                rules.contains(&"function-no-unknown"),
                "{label}: {warnings:?}"
            );
        };

        for name in ["bad.css", "bad.scss", "bad.less"] {
            assert_typos(name, &lint(name, TAILWIND_NEGATIVE_CSS, None));
        }
        for alias in [
            "css",
            "postcss",
            "postcss-safe-parser",
            "scss",
            "postcss-scss",
            "less",
            "postcss-less",
        ] {
            assert_typos(alias, &lint("bad.css", TAILWIND_NEGATIVE_CSS, Some(alias)));
        }
        for alias in ["sass", "sugarss", "postcss-sass"] {
            assert_typos(
                alias,
                &lint("bad.css", TAILWIND_NEGATIVE_INDENTED_SASS, Some(alias)),
            );
        }
        for name in ["bad.sass", "bad.sss", "bad.sugarss"] {
            assert_typos(name, &lint(name, TAILWIND_NEGATIVE_INDENTED_SASS, None));
        }
        for name in ["bad.vue", "bad.svelte", "bad.astro", "bad.html"] {
            assert_typos(name, &lint(name, &embedded(TAILWIND_NEGATIVE_CSS), None));
        }
    }

    #[test]
    fn tailwind_preset_leaves_v3_only_syntax_unknown() {
        let dir = TempDir::new("tailwind-v3-only");
        let config = json!({
            "extends": ["stylelint-config-standard", "oxstyle:tailwind"],
            "rules": { "function-no-unknown": true }
        });
        let warnings = lint_with_config(
            dir.path(),
            "v3.css",
            "@tailwind utilities;\n.a { color: screen(md); }\n",
            &config,
            None,
        );
        let rules: Vec<&str> = warnings.iter().map(|warning| warning.rule).collect();
        assert!(rules.contains(&"at-rule-no-unknown"), "{warnings:?}");
        assert!(rules.contains(&"function-no-unknown"), "{warnings:?}");
    }

    #[test]
    fn tailwind_preset_merges_language_options_and_overrides() {
        let dir = TempDir::new("tailwind-language-options");
        let config = json!({
            "extends": ["oxstyle:tailwind"],
            "languageOptions": {
                "syntax": {
                    "atRules": {
                        "custom-at": {
                            "prelude": "<string>",
                            "descriptors": { "custom-desc": "<color>" }
                        }
                    },
                    "cssWideKeywords": ["my-global"],
                    "properties": { "custom-prop": "<length>" },
                    "types": { "custom-type()": "custom-type( <length> )" },
                    "units": { "length": ["rpx"] }
                }
            },
            "rules": {
                "at-rule-no-unknown": true,
                "at-rule-descriptor-no-unknown": true,
                "at-rule-descriptor-value-no-unknown": true,
                "at-rule-prelude-no-invalid": true,
                "property-no-unknown": true,
                "function-no-unknown": true,
                "declaration-property-value-no-unknown": true,
                "unit-no-unknown": true
            },
            "overrides": [{
                "files": ["*.override.css"],
                "languageOptions": {
                    "syntax": {
                        "atRules": {
                            "override-at": { "prelude": "inline" }
                        },
                        "properties": { "override-prop": "<color>" },
                        "units": { "length": ["rpx2"] }
                    }
                }
            }]
        });
        let base = r#"@theme {
  --color-brand: oklch(0.72 0.11 178);
}

@custom-at "custom" {
  custom-desc: oklch(0.72 0.11 178);
}

.button {
  @apply px-4;
  color: --alpha(var(--color-brand) / 50%);
  padding: --spacing(4);
  custom-prop: 10rpx;
  outline: custom-type(10rpx);
  margin: my-global;
}
"#;
        let base_warnings = lint_with_config(dir.path(), "base.css", base, &config, None);
        assert!(base_warnings.is_empty(), "{base_warnings:?}");

        let overridden = format!(
            "{base}\n@override-at inline;\n\n.override {{\n  margin: 10rpx2;\n  override-prop: red;\n}}\n"
        );
        let override_warnings =
            lint_with_config(dir.path(), "base.override.css", &overridden, &config, None);
        assert!(override_warnings.is_empty(), "{override_warnings:?}");
    }

    #[test]
    fn external_tailwind_config_loads_through_node_and_matches_the_preset() {
        let dir = TempDir::new("tailwind-external");
        let package_dir = dir
            .path()
            .join("node_modules")
            .join("@dreamsicle.io")
            .join("stylelint-config-tailwindcss");
        fs::create_dir_all(package_dir.join("dist")).unwrap();
        fs::write(
            package_dir.join("package.json"),
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/fixtures/tailwind-config-tailwindcss-1.3.2/package.json"
            )),
        )
        .unwrap();
        fs::write(
            package_dir.join("dist/stylelint.config.mjs"),
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/fixtures/tailwind-config-tailwindcss-1.3.2/dist/stylelint.config.mjs"
            )),
        )
        .unwrap();
        let config_path = dir.path().join("oxstyle.config.mjs");
        fs::write(
            &config_path,
            r#"export default {
  extends: ["stylelint-config-standard", "@dreamsicle.io/stylelint-config-tailwindcss"],
  rules: { "function-no-unknown": true },
};
"#,
        )
        .unwrap();

        let (loaded, issues) =
            crate::config::Config::from_file(&config_path).expect("loads external config");
        assert!(issues.is_empty(), "{issues:?}");
        let printed = loaded.print_value(&dir.path().join("active.css"));
        assert_eq!(printed["rules"]["import-notation"], json!(["string"]));
        assert_eq!(
            printed["rules"]["nesting-selector-no-missing-scoping-root"],
            json!([true, { "ignoreAtRules": ["custom-variant", "utility"] }])
        );
        assert_eq!(
            printed["rules"]["no-invalid-position-declaration"],
            json!([true, { "ignoreAtRules": ["utility"] }])
        );

        let warnings = lint_with_config(
            dir.path(),
            "active.css",
            TAILWIND_ACTIVE_CSS,
            &json!({
                "extends": ["stylelint-config-standard", "oxstyle:tailwind"],
                "rules": { "function-no-unknown": true }
            }),
            None,
        );
        let external_output = run(request(
            dir.path(),
            RunInput::Code {
                text: TAILWIND_ACTIVE_CSS.into(),
                filename: Some(dir.path().join("active.css")),
            },
            RunConfig::File {
                path: Some(config_path),
                basedir: Some(dir.path().to_path_buf()),
            },
        ))
        .unwrap();
        assert!(
            external_output.config_issues.is_empty(),
            "{:?}",
            external_output.config_issues
        );
        let external_warnings = &external_output.files[0].linted.as_ref().unwrap().warnings;
        let signature = |warnings: &[crate::diagnostic::StylelintWarning]| {
            warnings
                .iter()
                .map(|warning| {
                    (
                        warning.line,
                        warning.column,
                        warning.end_line,
                        warning.end_column,
                        warning.rule,
                        warning.severity,
                        warning.text.clone(),
                    )
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(signature(external_warnings), signature(&warnings));
        assert!(
            tailwind_false_positives(external_warnings).is_empty(),
            "{external_warnings:?}"
        );
    }

    #[test]
    fn reference_files_are_loaded_for_rules_and_follow_overrides() {
        let dir = TempDir::new("reference-files");
        fs::write(
            dir.path().join("tokens.css"),
            "@keyframes foo {}\n:root { --bar: red; }\n@property --baz { syntax: \"<color>\"; inherits: false; initial-value: red; }\n@custom-media --qux (width > 10em);\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("tokens.scss"),
            ".#{$foo} {}\n@keyframes baz {}\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("document.html"),
            "<style>@keyframes bar {}</style><style>@keyframes baz {}</style>",
        )
        .unwrap();
        fs::write(
            dir.path().join("entrypoint.css"),
            "@import url(\"./tokens/animations.css\");\n",
        )
        .unwrap();
        fs::create_dir_all(dir.path().join("tokens")).unwrap();
        fs::write(
            dir.path().join("tokens/animations.css"),
            "@keyframes bar {}",
        )
        .unwrap();
        fs::write(
            dir.path().join("entrypoint-ordered.css"),
            "@import url(\"./ordered/a.css\");\n@import url(\"./ordered/b.css\");\n",
        )
        .unwrap();
        fs::create_dir_all(dir.path().join("ordered")).unwrap();
        fs::write(
            dir.path().join("ordered/a.css"),
            "@property --foo { syntax: \"<color>\"; }\n:root { --foo: red; }\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("ordered/b.css"),
            "@property --foo { syntax: \"<number>\"; }\n",
        )
        .unwrap();

        let lint = |code: &str, rules: serde_json::Value, reference: serde_json::Value| {
            let value = json!({ "rules": rules, "referenceFiles": reference });
            run(request(
                dir.path(),
                RunInput::Code {
                    text: code.into(),
                    filename: None,
                },
                RunConfig::Inline {
                    value,
                    basedir: Some(dir.path().to_path_buf()),
                },
            ))
            .unwrap()
        };

        for (code, rule) in [
            ("a { animation-name: foo; }", "no-unknown-animations"),
            (
                "@media (--qux) { a { color: red; } }",
                "no-unknown-custom-media",
            ),
            ("a { color: var(--bar); }", "no-unknown-custom-properties"),
            ("a { color: var(--baz); }", "no-unknown-custom-properties"),
        ] {
            let output = lint(
                code,
                json!({ rule: true }),
                json!([{ "files": ["tokens.css"] }]),
            );
            let linted = output.files[0].linted.as_ref().unwrap();
            assert!(
                linted.warnings.is_empty(),
                "{rule}: {code}: {:?}",
                linted.warnings
            );
        }

        let output = lint(
            "a { color: --bar; }",
            json!({ "custom-property-no-missing-var-function": true }),
            json!([{ "files": ["tokens.css"] }]),
        );
        assert_eq!(
            output.files[0].linted.as_ref().unwrap().warnings[0].text,
            "Missing var function for \"--bar\" (custom-property-no-missing-var-function)"
        );
        let output = lint(
            "a { color: --bar; }",
            json!({ "custom-property-no-missing-var-function": true }),
            json!([]),
        );
        assert!(output.files[0].linted.as_ref().unwrap().warnings.is_empty());

        let output = lint(
            "a { color: var(--unknown); }",
            json!({ "no-unknown-custom-properties": true }),
            json!([{ "files": ["tokens.css"] }]),
        );
        assert_eq!(output.files[0].linted.as_ref().unwrap().warnings.len(), 1);

        let output = lint(
            "a { top: var(--bar); }",
            json!({ "declaration-property-value-no-unknown": true }),
            json!([{ "files": ["tokens.css"] }]),
        );
        assert_eq!(
            output.files[0].linted.as_ref().unwrap().warnings[0].text,
            "Unknown value \"red\" for property \"top\", via \"var(--bar)\" (declaration-property-value-no-unknown)"
        );

        let output = lint(
            "a { border: 1px solid var(--bar); }",
            json!({ "value-type-custom-property-required-list": ["color", "length"] }),
            json!([{ "files": ["tokens.css"] }]),
        );
        assert_eq!(
            output.files[0].linted.as_ref().unwrap().warnings[0].text,
            "Expected \"1px\" to be a custom property, as of type \"<length>\" (value-type-custom-property-required-list)"
        );

        let output = lint(
            "a { border: 1px solid var(--missing); }",
            json!({ "value-type-custom-property-required-list": ["color", "length"] }),
            json!([{ "files": ["tokens.css"] }]),
        );
        assert!(output.files[0].linted.as_ref().unwrap().warnings.is_empty());

        let output = lint(
            "a { animation-name: baz; }",
            json!({ "no-unknown-animations": true }),
            json!(["tokens.css", { "files": ["tokens.scss"], "customSyntax": "postcss-scss" }]),
        );
        assert!(output.files[0].linted.as_ref().unwrap().warnings.is_empty());

        let output = lint(
            "a { animation-name: baz; } b { animation-name: bar; }",
            json!({ "no-unknown-animations": true }),
            json!([{ "files": ["document.html"], "customSyntax": "postcss-html" }]),
        );
        assert!(output.files[0].linted.as_ref().unwrap().warnings.is_empty());

        let output = lint(
            "a { animation-name: bar; }",
            json!({ "no-unknown-animations": true }),
            json!([{ "files": ["entrypoint.css"], "loader": "postcss-import" }]),
        );
        assert!(output.files[0].linted.as_ref().unwrap().warnings.is_empty());

        let output = run(request(
            dir.path(),
            RunInput::Code {
                text: "@property --foo { syntax: \"<color>\"; }\n:root { --foo: red; }\n".into(),
                filename: Some(dir.path().join("ordered/a.css")),
            },
            RunConfig::Inline {
                value: json!({
                    "rules": { "declaration-property-value-no-unknown": true },
                    "referenceFiles": [{ "files": ["entrypoint-ordered.css"], "loader": "postcss-import" }]
                }),
                basedir: Some(dir.path().to_path_buf()),
            },
        ))
        .unwrap();
        assert_eq!(
            output.files[0].linted.as_ref().unwrap().warnings[0].text,
            "Unknown value \"red\" for property \"--foo\", registered as \"<number>\" (declaration-property-value-no-unknown)"
        );

        let output = run(request(
            dir.path(),
            RunInput::Code {
                text: "a { animation-name: foo; }".into(),
                filename: None,
            },
            RunConfig::Inline {
                value: json!({
                    "rules": { "no-unknown-animations": true },
                    "referenceFiles": ["tokens.css"],
                    "overrides": [{
                        "files": ["*.module.css"],
                        "referenceFiles": ["entrypoint.css"]
                    }]
                }),
                basedir: Some(dir.path().to_path_buf()),
            },
        ))
        .unwrap();
        assert!(output.files[0].linted.as_ref().unwrap().warnings.is_empty());

        for reference in [
            json!(["missing.css"]),
            json!([{ "files": ["none-*.css"] }]),
            json!([{}]),
        ] {
            let error = run(request(
                dir.path(),
                RunInput::Code {
                    text: "a {}".into(),
                    filename: None,
                },
                RunConfig::Inline {
                    value: json!({ "referenceFiles": reference }),
                    basedir: Some(dir.path().to_path_buf()),
                },
            ))
            .unwrap_err();
            assert_eq!(error.kind(), crate::ErrorKind::Config, "{reference}");
        }

        fs::write(dir.path().join("malformed.css"), "{").unwrap();
        let error = run(request(
            dir.path(),
            RunInput::Code {
                text: "a {}".into(),
                filename: None,
            },
            RunConfig::Inline {
                value: json!({ "referenceFiles": ["malformed.css"] }),
                basedir: Some(dir.path().to_path_buf()),
            },
        ))
        .unwrap_err();
        assert_eq!(error.kind(), crate::ErrorKind::Config);
    }

    fn write_project_file(dir: &TempDir, name: &str, text: &str) {
        let path = dir.path().join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, text).unwrap();
    }

    fn lint_project(
        dir: &TempDir,
        file: &str,
        config: serde_json::Value,
        patch: LintPatch,
    ) -> Vec<crate::diagnostic::StylelintWarning> {
        let mut request = request(
            dir.path(),
            RunInput::Files(vec![PathBuf::from(file)]),
            RunConfig::Inline {
                value: config,
                basedir: Some(dir.path().to_path_buf()),
            },
        );
        request.patch = patch;
        let output = run(request).unwrap();
        output.files[0]
            .linted
            .as_ref()
            .expect("file is linted")
            .warnings
            .clone()
    }

    #[test]
    fn project_analysis_is_opt_in_for_cross_file_definitions() {
        let dir = TempDir::new("project-opt-in");
        write_project_file(
            &dir,
            "tokens.css",
            ":root { --brand: red; }\n@keyframes fade {}\n@custom-media --narrow (max-width: 30em);\n",
        );
        write_project_file(
            &dir,
            "entry.css",
            "@import \"./tokens.css\";\n.a { color: var(--brand); animation: fade 1s; }\n@media (--narrow) { .b {} }\n",
        );
        let rules = json!({
            "no-unknown-custom-properties": true,
            "no-unknown-animations": true,
            "no-unknown-custom-media": true,
        });

        let default_warnings = lint_project(
            &dir,
            "entry.css",
            json!({ "rules": rules }),
            LintPatch::default(),
        );
        let mut default_rules: Vec<_> = default_warnings
            .iter()
            .map(|warning| warning.rule)
            .collect();
        default_rules.sort_unstable();
        assert_eq!(
            default_rules,
            [
                "no-unknown-animations",
                "no-unknown-custom-media",
                "no-unknown-custom-properties",
            ]
        );

        let config_warnings = lint_project(
            &dir,
            "entry.css",
            json!({ "projectAnalysis": true, "rules": rules }),
            LintPatch::default(),
        );
        assert!(config_warnings.is_empty(), "{config_warnings:?}");

        let flag_warnings = lint_project(
            &dir,
            "entry.css",
            json!({ "projectAnalysis": false, "rules": rules }),
            LintPatch {
                project_analysis: Some(true),
                ..LintPatch::default()
            },
        );
        assert!(flag_warnings.is_empty(), "{flag_warnings:?}");
    }

    #[test]
    fn project_analysis_resolves_use_forward_partials_and_index_files() {
        let dir = TempDir::new("project-resolution");
        write_project_file(
            &dir,
            "entry.scss",
            "@use \"./theme\";\n.a { color: var(--brand); animation: fade 1s; }\n@media (--narrow) { .b {} }\n",
        );
        write_project_file(
            &dir,
            "_theme.scss",
            "@forward \"tokens\";\n@use \"./anim\";\n",
        );
        write_project_file(&dir, "tokens/_index.scss", "@forward \"./colors\";\n");
        write_project_file(&dir, "tokens/_colors.scss", ":root { --brand: red; }\n");
        write_project_file(
            &dir,
            "anim.scss",
            "@keyframes fade {}\n@custom-media --narrow (max-width: 30em);\n",
        );
        let warnings = lint_project(
            &dir,
            "entry.scss",
            json!({
                "projectAnalysis": true,
                "rules": {
                    "no-unknown-custom-properties": true,
                    "no-unknown-animations": true,
                    "no-unknown-custom-media": true,
                }
            }),
            LintPatch::default(),
        );
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    #[test]
    fn project_analysis_supports_sass_less_and_css_partial_imports() {
        let sass = TempDir::new("project-sass");
        write_project_file(&sass, "_tokens.sass", ":root\n  --brand: red\n");
        write_project_file(
            &sass,
            "entry.sass",
            "@use \"tokens\"\n.a\n  color: var(--brand)\n",
        );
        let warnings = lint_project(
            &sass,
            "entry.sass",
            json!({
                "projectAnalysis": true,
                "rules": { "no-unknown-custom-properties": true }
            }),
            LintPatch::default(),
        );
        assert!(warnings.is_empty(), "{warnings:?}");

        let less = TempDir::new("project-less");
        write_project_file(&less, "_tokens.less", ":root { --brand: red; }\n");
        write_project_file(
            &less,
            "entry.less",
            "@import (reference) \"tokens\";\n.a { color: var(--brand); }\n",
        );
        let warnings = lint_project(
            &less,
            "entry.less",
            json!({
                "projectAnalysis": true,
                "rules": { "no-unknown-custom-properties": true }
            }),
            LintPatch::default(),
        );
        assert!(warnings.is_empty(), "{warnings:?}");

        let css = TempDir::new("project-css");
        write_project_file(&css, "_tokens.css", ":root { --brand: red; }\n");
        write_project_file(
            &css,
            "entry.css",
            "@import url(\"./tokens\");\n.a { color: var(--brand); }\n",
        );
        let warnings = lint_project(
            &css,
            "entry.css",
            json!({
                "projectAnalysis": true,
                "rules": { "no-unknown-custom-properties": true }
            }),
            LintPatch::default(),
        );
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    #[test]
    fn project_analysis_ignores_cycles_missing_and_nonlocal_imports() {
        let dir = TempDir::new("project-cycles");
        write_project_file(
            &dir,
            "a.css",
            "@import \"./b.css\";\n@import \"./missing.css\";\n@import \"https://example.com/x.css\";\n@import \"~pkg/x.css\";\n.a { color: var(--brand); animation: fade 1s; }\n",
        );
        write_project_file(
            &dir,
            "b.css",
            "@import \"./a.css\";\n:root { --brand: red; }\n@keyframes fade {}\n",
        );
        let warnings = lint_project(
            &dir,
            "a.css",
            json!({
                "projectAnalysis": true,
                "rules": {
                    "no-unknown-custom-properties": true,
                    "no-unknown-animations": true
                }
            }),
            LintPatch::default(),
        );
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    #[test]
    fn project_analysis_combines_reference_files_and_keeps_roots_per_file() {
        let dir = TempDir::new("project-reference-files");
        write_project_file(&dir, "base.css", ":root { --base: blue; }\n");
        write_project_file(&dir, "tokens.css", ":root { --brand: red; }\n");
        write_project_file(
            &dir,
            "a.css",
            "@import \"./tokens.css\";\n.a { --own: green; color: var(--base); background: var(--brand); border-color: var(--own); }\n",
        );
        write_project_file(
            &dir,
            "b.css",
            ".b { color: var(--base); background: var(--brand); }\n",
        );
        let config = json!({
            "projectAnalysis": true,
            "referenceFiles": ["base.css"],
            "rules": { "no-unknown-custom-properties": true }
        });
        let a = lint_project(&dir, "a.css", config.clone(), LintPatch::default());
        assert!(a.is_empty(), "{a:?}");
        let b = lint_project(&dir, "b.css", config, LintPatch::default());
        assert_eq!(b.len(), 1);
        assert_eq!(b[0].rule, "no-unknown-custom-properties");
        assert!(b[0].text.contains("--brand"), "{:?}", b[0]);
    }

    #[test]
    fn project_analysis_scans_embedded_style_sections() {
        let dir = TempDir::new("project-embedded");
        write_project_file(
            &dir,
            "tokens.scss",
            ":root { --brand: red; }\n@keyframes fade {}\n",
        );
        write_project_file(
            &dir,
            "component.vue",
            "<template><p/></template>\n<style lang=\"scss\">\n@use \"./tokens\";\n.a { color: var(--brand); animation: fade 1s; }\n</style>\n",
        );
        write_project_file(
            &dir,
            "page.html",
            "<style>@import \"./tokens.scss\"; a { animation: fade 1s; }</style>\n",
        );
        let config = json!({
            "projectAnalysis": true,
            "rules": {
                "no-unknown-custom-properties": true,
                "no-unknown-animations": true
            }
        });
        let vue = lint_project(&dir, "component.vue", config.clone(), LintPatch::default());
        assert!(vue.is_empty(), "{vue:?}");
        let html = lint_project(&dir, "page.html", config, LintPatch::default());
        assert!(html.is_empty(), "{html:?}");
    }

    #[test]
    fn project_analysis_cache_invalidates_when_an_imported_file_changes() {
        let dir = TempDir::new("project-cache");
        write_project_file(&dir, "tokens.css", ":root { --brand: red; }\n");
        write_project_file(
            &dir,
            "entry.css",
            "@import \"./tokens.css\";\n.a { color: var(--brand); }\n",
        );
        let config = json!({
            "projectAnalysis": true,
            "cache": true,
            "rules": { "no-unknown-custom-properties": true }
        });
        let lint_once = |strategy: &str| {
            let mut request = request(
                dir.path(),
                RunInput::Files(vec![PathBuf::from("entry.css")]),
                RunConfig::Inline {
                    value: config.clone(),
                    basedir: Some(dir.path().to_path_buf()),
                },
            );
            request.cache.strategy = Some(strategy.to_owned());
            let output = run(request).unwrap();
            let linted = output.files[0].linted.as_ref().unwrap();
            (linted.cached, linted.warnings.len())
        };
        assert_eq!(lint_once("content"), (false, 0));
        assert_eq!(lint_once("content"), (true, 0));
        write_project_file(&dir, "tokens.css", ":root { --other: blue; }\n");
        assert_eq!(lint_once("content"), (false, 1));

        // Metadata strategy also invalidates when the imported file changes.
        assert_eq!(lint_once("metadata"), (false, 1));
        write_project_file(&dir, "tokens.css", ":root { --brand: red; }\n");
        assert_eq!(lint_once("metadata"), (false, 0));
        assert_eq!(lint_once("metadata"), (true, 0));
        write_project_file(
            &dir,
            "tokens.css",
            ":root { --brand: red; --extra: blue; }\n",
        );
        assert_eq!(lint_once("metadata"), (false, 0));
    }

    #[test]
    fn override_ignore_files_and_stylelint_only_keys_are_accepted() {
        let dir = TempDir::new("override-ignore-files");
        fs::write(dir.path().join("a.css"), "a {}").unwrap();
        fs::write(dir.path().join("b.css"), "b {}").unwrap();
        let output = run(request(
            dir.path(),
            RunInput::Files(vec![PathBuf::from("*.css")]),
            RunConfig::Inline {
                value: json!({
                    "rules": { "block-no-empty": true },
                    "overrides": [{
                        "files": ["b.css"],
                        "ignoreFiles": ["b.css"],
                        "plugins": ["stylelint-order"],
                        "customSyntax": "scss",
                        "processors": [],
                        "validate": true
                    }]
                }),
                basedir: Some(dir.path().to_path_buf()),
            },
        ))
        .unwrap();
        let file = |name: &str| {
            output
                .files
                .iter()
                .find(|file| file.source.ends_with(name))
                .unwrap()
        };
        let a = file("a.css").linted.as_ref().unwrap();
        assert_eq!(a.warnings.len(), 1);
        assert!(file("b.css").linted.is_none());
        assert!(
            output
                .config_issues
                .iter()
                .all(|entry| !entry.issue.is_error()),
            "{:?}",
            output.config_issues
        );
    }

    #[test]
    fn suppressions_apply_create_prune_and_report_errors() {
        let dir = TempDir::new("suppressions");
        fs::write(dir.path().join("a.css"), "a {}").unwrap();
        fs::write(dir.path().join("b.css"), "b {}").unwrap();
        let lint = |options: SuppressionOptions, files: Vec<PathBuf>| {
            let mut request = request(
                dir.path(),
                RunInput::Files(files),
                RunConfig::Inline {
                    value: json!({
                        "rules": {
                            "block-no-empty": true,
                            "color-no-invalid-hex": true
                        }
                    }),
                    basedir: Some(dir.path().to_path_buf()),
                },
            );
            request.suppressions = options;
            run(request)
        };

        let location = dir.path().join("custom-suppressions.json");
        let output = lint(
            SuppressionOptions {
                all: true,
                location: Some(location.display().to_string()),
                rules: Vec::new(),
                prune: false,
            },
            vec![dir.path().join("a.css")],
        )
        .unwrap();
        assert!(output.files[0].linted.as_ref().unwrap().warnings.is_empty());
        let saved: Value = serde_json::from_str(&fs::read_to_string(&location).unwrap()).unwrap();
        assert_eq!(saved["a.css"]["block-no-empty"]["count"], 1);

        fs::write(dir.path().join("c.css"), "c { color: #12; }").unwrap();
        let output = lint(
            SuppressionOptions {
                all: false,
                location: Some(location.display().to_string()),
                rules: vec!["color-no-invalid-hex".into()],
                prune: false,
            },
            vec![dir.path().join("c.css")],
        )
        .unwrap();
        assert!(output.files[0].linted.as_ref().unwrap().warnings.is_empty());

        fs::write(dir.path().join("b.css"), "b { color: #12; }").unwrap();
        let output = lint(
            SuppressionOptions {
                all: false,
                location: Some(location.display().to_string()),
                rules: vec!["block-no-empty".into()],
                prune: false,
            },
            vec![dir.path().join("b.css")],
        )
        .unwrap();
        let rules: Vec<_> = output.files[0]
            .linted
            .as_ref()
            .unwrap()
            .warnings
            .iter()
            .map(|warning| warning.rule)
            .collect();
        assert_eq!(rules, ["color-no-invalid-hex"]);
        let saved: Value = serde_json::from_str(&fs::read_to_string(&location).unwrap()).unwrap();
        assert_eq!(saved.as_object().unwrap().len(), 2);

        let default_location = dir.path().join("oxstyle-suppressions.json");
        let output = lint(
            SuppressionOptions {
                all: true,
                location: None,
                rules: Vec::new(),
                prune: false,
            },
            vec![dir.path().join("a.css")],
        )
        .unwrap();
        assert!(output.files[0].linted.as_ref().unwrap().warnings.is_empty());
        let saved: Value =
            serde_json::from_str(&fs::read_to_string(&default_location).unwrap()).unwrap();
        assert_eq!(saved["a.css"]["block-no-empty"]["count"], 1);
        let output = lint(
            SuppressionOptions::default(),
            vec![dir.path().join("a.css")],
        )
        .unwrap();
        assert!(output.files[0].linted.as_ref().unwrap().warnings.is_empty());
        fs::remove_file(&default_location).unwrap();

        let missing = dir.path().join("missing-suppressions.json");
        let error = lint(
            SuppressionOptions {
                all: false,
                location: Some(missing.display().to_string()),
                rules: Vec::new(),
                prune: false,
            },
            vec![dir.path().join("a.css")],
        )
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("suppressions file does not exist")
        );

        fs::write(&location, "not json").unwrap();
        let error = lint(
            SuppressionOptions {
                all: false,
                location: Some(location.display().to_string()),
                rules: Vec::new(),
                prune: false,
            },
            vec![dir.path().join("a.css")],
        )
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("Failed to parse suppressions file at")
        );
    }

    #[test]
    fn suppressions_normal_run_reports_stale_entries_without_pruning() {
        let dir = TempDir::new("suppressions-stale");
        fs::write(dir.path().join("a.css"), "a {}").unwrap();
        let location = dir.path().join("suppressions.json");
        let original = r#"{
  "a.css": {
    "block-no-empty": { "count": 2 },
    "color-no-invalid-hex": { "count": 1 }
  }
}
"#;
        fs::write(&location, original).unwrap();
        let build_request = || {
            let mut request = request(
                dir.path(),
                RunInput::Files(vec![dir.path().join("a.css")]),
                RunConfig::Inline {
                    value: json!({
                        "rules": {
                            "block-no-empty": true,
                            "color-no-invalid-hex": true
                        }
                    }),
                    basedir: Some(dir.path().to_path_buf()),
                },
            );
            request.suppressions = SuppressionOptions {
                all: false,
                location: Some(location.display().to_string()),
                rules: Vec::new(),
                prune: false,
            };
            request
        };

        let output = run(build_request()).unwrap();
        let warnings = &output.files[0].linted.as_ref().unwrap().warnings;
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        let stale = &warnings[0];
        assert_eq!(stale.rule, "suppressions");
        assert_eq!(stale.severity, "warning");
        assert!(
            stale.text.contains("Stale suppressions in 1 file"),
            "{}",
            stale.text
        );
        assert!(
            stale.text.contains("color-no-invalid-hex"),
            "{}",
            stale.text
        );
        assert!(
            stale.text.contains("--prune-suppressions"),
            "{}",
            stale.text
        );
        assert_eq!(fs::read_to_string(&location).unwrap(), original);
    }

    #[test]
    fn prune_suppressions_removes_stale_entries_and_preserves_active_counts() {
        let dir = TempDir::new("suppressions-prune");
        fs::write(dir.path().join("a.css"), "a {}").unwrap();
        fs::write(dir.path().join("clean.css"), "a { color: red; }").unwrap();
        let location = dir.path().join("oxstyle-suppressions.json");
        fs::write(
            &location,
            r#"{
  "a.css": {
    "block-no-empty": { "count": 2 },
    "color-no-invalid-hex": { "count": 1 }
  },
  "clean.css": {},
  "gone.css": { "block-no-empty": { "count": 1 } }
}"#,
        )
        .unwrap();
        let build_request = || {
            let mut request = request(
                dir.path(),
                RunInput::Files(vec![dir.path().join("a.css"), dir.path().join("clean.css")]),
                RunConfig::Inline {
                    value: json!({
                        "rules": {
                            "block-no-empty": true,
                            "color-no-invalid-hex": true
                        }
                    }),
                    basedir: Some(dir.path().to_path_buf()),
                },
            );
            request.suppressions = SuppressionOptions {
                all: false,
                location: None,
                rules: Vec::new(),
                prune: true,
            };
            request
        };

        let output = run(build_request()).unwrap();
        assert!(output.suppressions_active);
        assert!(output.files[0].linted.as_ref().unwrap().warnings.is_empty());
        let saved: Value = serde_json::from_str(&fs::read_to_string(&location).unwrap()).unwrap();
        assert_eq!(
            saved,
            json!({
                "a.css": {
                    "block-no-empty": { "count": 2 }
                }
            })
        );
        let after_first = fs::read_to_string(&location).unwrap();
        let output = run(build_request()).unwrap();
        assert!(output.files[0].linted.as_ref().unwrap().warnings.is_empty());
        assert_eq!(fs::read_to_string(&location).unwrap(), after_first);
    }

    #[test]
    fn prune_suppressions_cleans_empty_root_and_rejects_missing_or_malformed_files() {
        let dir = TempDir::new("suppressions-prune-errors");
        fs::write(dir.path().join("a.css"), "a { color: red; }").unwrap();
        let default_location = dir.path().join("oxstyle-suppressions.json");
        fs::write(
            &default_location,
            r#"{"a.css":{"block-no-empty":{"count":1}}}"#,
        )
        .unwrap();
        let lint = |options: SuppressionOptions, files: Vec<PathBuf>| {
            let mut request = request(
                dir.path(),
                RunInput::Files(files),
                RunConfig::Inline {
                    value: json!({"rules": {"block-no-empty": true}}),
                    basedir: Some(dir.path().to_path_buf()),
                },
            );
            request.suppressions = options;
            run(request)
        };
        let prune_default = || {
            lint(
                SuppressionOptions {
                    all: false,
                    location: None,
                    rules: Vec::new(),
                    prune: true,
                },
                vec![dir.path().join("a.css")],
            )
        };
        prune_default().unwrap();
        let saved: Value =
            serde_json::from_str(&fs::read_to_string(&default_location).unwrap()).unwrap();
        assert_eq!(saved, json!({}));

        let missing = dir.path().join("missing.json");
        let error = lint(
            SuppressionOptions {
                all: false,
                location: Some(missing.display().to_string()),
                rules: Vec::new(),
                prune: true,
            },
            vec![dir.path().join("a.css")],
        )
        .unwrap_err();
        assert_eq!(error.kind(), crate::ErrorKind::Usage);
        assert!(
            error
                .to_string()
                .contains("suppressions file does not exist")
        );
        assert!(!missing.exists());

        fs::write(&default_location, "not json").unwrap();
        let error = prune_default().unwrap_err();
        assert_eq!(error.kind(), crate::ErrorKind::Lint);
        assert!(
            error
                .to_string()
                .contains("Failed to parse suppressions file at")
        );
        assert_eq!(fs::read_to_string(&default_location).unwrap(), "not json");
    }

    #[test]
    fn suppressions_keep_reporting_new_and_increased_violations() {
        let dir = TempDir::new("suppressions-increased");
        fs::write(dir.path().join("a.css"), "a {}\nb {}\nc { color: #12; }").unwrap();
        let location = dir.path().join("oxstyle-suppressions.json");
        let original = r#"{"a.css":{"block-no-empty":{"count":1}}}"#;
        fs::write(&location, original).unwrap();
        let mut request = request(
            dir.path(),
            RunInput::Files(vec![dir.path().join("a.css")]),
            RunConfig::Inline {
                value: json!({
                    "rules": {
                        "block-no-empty": true,
                        "color-no-invalid-hex": true
                    }
                }),
                basedir: Some(dir.path().to_path_buf()),
            },
        );
        request.suppressions = SuppressionOptions {
            all: false,
            location: None,
            rules: Vec::new(),
            prune: false,
        };

        let output = run(request).unwrap();
        let rules: Vec<_> = output.files[0]
            .linted
            .as_ref()
            .unwrap()
            .warnings
            .iter()
            .map(|warning| warning.rule)
            .collect();
        assert_eq!(
            rules,
            ["block-no-empty", "block-no-empty", "color-no-invalid-hex"]
        );
        assert_eq!(fs::read_to_string(&location).unwrap(), original);
    }

    #[test]
    fn fix_does_not_prune_suppressions_and_warnings_are_not_tracked() {
        let dir = TempDir::new("suppressions-fix-warning");
        fs::write(dir.path().join("a.css"), "a { color: #ffffff; }").unwrap();
        let location = dir.path().join("oxstyle-suppressions.json");
        let original = r#"{"a.css":{"color-hex-length":{"count":1}}}"#;
        fs::write(&location, original).unwrap();
        let mut fix_request = request(
            dir.path(),
            RunInput::Files(vec![dir.path().join("a.css")]),
            RunConfig::Inline {
                value: json!({"rules": {"color-hex-length": "short"}}),
                basedir: Some(dir.path().to_path_buf()),
            },
        );
        fix_request.settings.fix = Some(crate::project::runner::FixMode::Strict);
        let output = run(fix_request).unwrap();
        assert!(output.files[0].linted.as_ref().unwrap().autofixed);
        assert_eq!(fs::read_to_string(&location).unwrap(), original);
        assert!(
            output.files[0]
                .linted
                .as_ref()
                .unwrap()
                .warnings
                .iter()
                .any(|warning| warning.rule == "suppressions"
                    && warning.text.contains("--prune-suppressions"))
        );

        fs::write(dir.path().join("warning.css"), "a {}").unwrap();
        fs::write(
            &location,
            r#"{"warning.css":{"block-no-empty":{"count":1}}}"#,
        )
        .unwrap();
        let warning_request = |options: SuppressionOptions| {
            let mut request = request(
                dir.path(),
                RunInput::Files(vec![dir.path().join("warning.css")]),
                RunConfig::Inline {
                    value: json!({
                        "defaultSeverity": "warning",
                        "rules": {"block-no-empty": true}
                    }),
                    basedir: Some(dir.path().to_path_buf()),
                },
            );
            request.suppressions = options;
            request
        };
        let output = run(warning_request(SuppressionOptions {
            all: false,
            location: None,
            rules: Vec::new(),
            prune: false,
        }))
        .unwrap();
        let warnings = &output.files[0].linted.as_ref().unwrap().warnings;
        assert!(
            warnings
                .iter()
                .any(|warning| warning.rule == "block-no-empty" && warning.severity == "warning"),
            "{warnings:?}"
        );
        assert!(
            warnings
                .iter()
                .any(|warning| warning.rule == "suppressions"),
            "{warnings:?}"
        );

        let output = run(warning_request(SuppressionOptions {
            all: false,
            location: None,
            rules: Vec::new(),
            prune: true,
        }))
        .unwrap();
        let warnings = &output.files[0].linted.as_ref().unwrap().warnings;
        assert!(
            warnings
                .iter()
                .any(|warning| warning.rule == "block-no-empty"),
            "{warnings:?}"
        );
        let saved: Value = serde_json::from_str(&fs::read_to_string(&location).unwrap()).unwrap();
        assert_eq!(saved, json!({}));

        let output = run(warning_request(SuppressionOptions {
            all: true,
            location: None,
            rules: Vec::new(),
            prune: false,
        }))
        .unwrap();
        assert!(
            output.files[0]
                .linted
                .as_ref()
                .unwrap()
                .warnings
                .iter()
                .any(|warning| warning.rule == "block-no-empty")
        );
        let saved: Value = serde_json::from_str(&fs::read_to_string(&location).unwrap()).unwrap();
        assert_eq!(saved, json!({}));
    }

    #[test]
    fn stale_suppressions_name_entries_and_suggest_a_runnable_prune_command() {
        let dir = TempDir::new("suppressions-stale-multiple");
        fs::write(dir.path().join("a.css"), "a {}").unwrap();
        fs::write(dir.path().join("b.css"), "b { color: red; }").unwrap();
        fs::write(dir.path().join("clean.css"), "c { color: red; }").unwrap();
        let location = dir.path().join("custom-suppressions.json");
        let original = r#"{
  "a.css": {
    "block-no-empty": { "count": 2 },
    "color-no-invalid-hex": { "count": 1 }
  },
  "b.css": { "block-no-empty": { "count": 1 } },
  "clean.css": {},
  "gone.css": { "block-no-empty": { "count": 1 } }
}"#;
        fs::write(&location, original).unwrap();
        let sources = vec![
            dir.path().join("a.css"),
            dir.path().join("b.css"),
            dir.path().join("clean.css"),
        ];
        let mut request = request(
            dir.path(),
            RunInput::Files(sources),
            RunConfig::Inline {
                value: json!({
                    "rules": {
                        "block-no-empty": true,
                        "color-no-invalid-hex": true
                    }
                }),
                basedir: Some(dir.path().to_path_buf()),
            },
        );
        request.suppressions = SuppressionOptions {
            all: false,
            location: Some(location.display().to_string()),
            rules: Vec::new(),
            prune: false,
        };
        let output = run(request).unwrap();
        for file in output.files.iter().take(3) {
            let warnings = &file.linted.as_ref().unwrap().warnings;
            assert_eq!(warnings.len(), 1, "{warnings:?}");
            let text = &warnings[0].text;
            assert_eq!(warnings[0].rule, "suppressions");
            assert_eq!(warnings[0].severity, "warning");
            assert!(text.contains("Stale suppressions in 4 files"), "{text}");
            for expected in [
                "a.css (color-no-invalid-hex)",
                "b.css (block-no-empty)",
                "clean.css (empty rule map)",
                "gone.css (block-no-empty)",
                "--prune-suppressions",
                &format!("--suppress-location={}", location.display()),
            ] {
                assert!(text.contains(expected), "missing {expected:?} in {text}");
            }
            assert!(text.contains("a.css"), "{text}");
            assert!(text.contains("b.css"), "{text}");
            assert!(text.contains("clean.css"), "{text}");
        }
        assert_eq!(fs::read_to_string(&location).unwrap(), original);
    }

    #[test]
    fn stale_deleted_file_uses_the_suppressions_file_not_an_unrelated_css_file() {
        let dir = TempDir::new("suppressions-stale-deleted");
        fs::write(dir.path().join("clean.css"), "a { color: red; }").unwrap();
        let location = dir.path().join("oxstyle-suppressions.json");
        fs::write(&location, r#"{"gone.css":{"block-no-empty":{"count":2}}}"#).unwrap();
        let mut request = request(
            dir.path(),
            RunInput::Files(vec![dir.path().join("clean.css")]),
            RunConfig::Inline {
                value: json!({"rules": {"block-no-empty": true}}),
                basedir: Some(dir.path().to_path_buf()),
            },
        );
        request.suppressions = SuppressionOptions::default();
        let output = run(request).unwrap();
        assert_eq!(output.files.len(), 2);
        assert!(output.files[0].linted.as_ref().unwrap().warnings.is_empty());
        let source = &output.files[1].source;
        assert!(source.ends_with("oxstyle-suppressions.json"), "{source}");
        let warnings = &output.files[1].linted.as_ref().unwrap().warnings;
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        let text = &warnings[0].text;
        assert!(text.contains("Stale suppressions in 1 file"), "{text}");
        assert!(text.contains("gone.css (block-no-empty)"), "{text}");
        assert!(text.contains("clean.css"), "{text}");
        assert!(text.contains("--prune-suppressions"), "{text}");
    }

    #[test]
    fn stale_diagnostics_honor_quiet_and_do_not_count_for_max_warnings() {
        let dir = TempDir::new("suppressions-stale-quiet");
        fs::write(dir.path().join("a.css"), "a {}").unwrap();
        fs::write(
            dir.path().join("oxstyle-suppressions.json"),
            r#"{"a.css":{"color-no-invalid-hex":{"count":1}}}"#,
        )
        .unwrap();
        let build = |quiet: bool, config_quiet: bool| {
            let mut request = request(
                dir.path(),
                RunInput::Files(vec![dir.path().join("a.css")]),
                RunConfig::Inline {
                    value: json!({
                        "quiet": config_quiet,
                        "rules": {"color-no-invalid-hex": true}
                    }),
                    basedir: Some(dir.path().to_path_buf()),
                },
            );
            request.settings.quiet = quiet;
            request.overrides.max_warnings = Some(0);
            request
        };
        let output = run(build(false, false)).unwrap();
        let warnings = &output.files[0].linted.as_ref().unwrap().warnings;
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert_eq!(warnings[0].rule, "suppressions");
        assert_eq!(
            output.max_warnings_exceeded, None,
            "a stale-entry diagnostic alone must not exceed maxWarnings"
        );
        assert!(
            run(build(true, false)).unwrap().files[0]
                .linted
                .as_ref()
                .unwrap()
                .warnings
                .is_empty()
        );
        assert!(
            run(build(false, true)).unwrap().files[0]
                .linted
                .as_ref()
                .unwrap()
                .warnings
                .is_empty()
        );
    }

    #[test]
    fn malformed_and_missing_suppressions_report_paths_details_and_unchanged_files() {
        let dir = TempDir::new("suppressions-errors-detail");
        fs::write(dir.path().join("a.css"), "a {}").unwrap();
        let location = dir.path().join("custom.json");
        let missing = dir.path().join("missing.json");
        let lint = |options: SuppressionOptions| {
            let mut request = request(
                dir.path(),
                RunInput::Files(vec![dir.path().join("a.css")]),
                RunConfig::Inline {
                    value: json!({"rules": {"block-no-empty": true}}),
                    basedir: Some(dir.path().to_path_buf()),
                },
            );
            request.suppressions = options;
            run(request)
        };
        let missing_error = lint(SuppressionOptions {
            all: false,
            location: Some(missing.display().to_string()),
            rules: Vec::new(),
            prune: true,
        })
        .unwrap_err();
        let missing_text = missing_error.to_string();
        assert!(
            missing_text.contains(&missing.display().to_string()),
            "{missing_text}"
        );
        assert!(
            missing_text.contains("suppressions file does not exist"),
            "{missing_text}"
        );
        assert!(
            missing_text.contains("Choose an existing file or directory"),
            "{missing_text}"
        );
        assert!(missing_text.contains("\"{}\""), "{missing_text}");
        assert!(!missing_text.contains("Please run"), "{missing_text}");
        assert!(!missing.exists());

        fs::write(&location, "not json").unwrap();
        let parse_error = lint(SuppressionOptions {
            all: false,
            location: Some(location.display().to_string()),
            rules: Vec::new(),
            prune: true,
        })
        .unwrap_err();
        let parse_text = parse_error.to_string();
        assert!(
            parse_text.contains(&location.display().to_string()),
            "{parse_text}"
        );
        assert!(parse_text.contains("line 1"), "{parse_text}");
        assert!(parse_text.contains("left unchanged"), "{parse_text}");
        assert_eq!(fs::read_to_string(&location).unwrap(), "not json");

        let invalid = r#"{"a.css":{"block-no-empty":{"count":"many"}}}"#;
        fs::write(&location, invalid).unwrap();
        let schema_error = lint(SuppressionOptions {
            all: false,
            location: Some(location.display().to_string()),
            rules: Vec::new(),
            prune: true,
        })
        .unwrap_err();
        let schema_text = schema_error.to_string();
        assert!(
            schema_text.contains(&location.display().to_string()),
            "{schema_text}"
        );
        assert!(
            schema_text.contains(r#"$["a.css"]["block-no-empty"].count"#),
            "{schema_text}"
        );
        assert!(schema_text.contains("left unchanged"), "{schema_text}");
        assert_eq!(fs::read_to_string(&location).unwrap(), invalid);
    }

    #[test]
    fn run_errors_carry_the_domain_kind() {
        use crate::ErrorKind;

        let dir = TempDir::new("error-kinds");
        let code = || RunInput::Code {
            text: "a {}".into(),
            filename: None,
        };
        let inline = || RunConfig::Inline {
            value: json!({}),
            basedir: None,
        };

        let error = run(request(
            dir.path(),
            code(),
            RunConfig::Inline {
                value: json!([]),
                basedir: None,
            },
        ))
        .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Usage);

        let error = run(request(dir.path(), RunInput::Files(Vec::new()), inline())).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Usage);

        let mut unknown_formatter = request(dir.path(), code(), inline());
        unknown_formatter.overrides.formatter = Some("nope".into());
        let error = run(unknown_formatter).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Lint);
        assert_eq!(
            error.to_string(),
            crate::project::Formatter::invalid_option_message()
        );

        let output = run(request(
            dir.path(),
            code(),
            RunConfig::File {
                path: None,
                basedir: None,
            },
        ))
        .unwrap();
        assert_eq!(output.files.len(), 1);
        let linted = output.files[0].linted.as_ref().unwrap();
        assert!(
            linted
                .warnings
                .iter()
                .any(|warning| warning.rule == "block-no-empty")
        );
    }

    #[test]
    fn run_config_errors_abort_or_become_invalid_option_warnings() {
        let dir = TempDir::new("config-errors");
        let config = dir.path().join(".oxstylerc.json");
        fs::write(&config, r#"{"rules":{"not-a-rule":true}}"#).unwrap();
        let code = || RunInput::Code {
            text: "a {}".into(),
            filename: None,
        };
        let config_input = || RunConfig::File {
            path: None,
            basedir: None,
        };

        let mut abort = request(dir.path(), code(), config_input());
        abort.abort_on_config_error = true;
        let output = run(abort).unwrap();
        assert_eq!(output.config_error_path.as_deref(), Some(config.as_path()));
        assert!(output.files.is_empty());
        assert!(output.config_issues.iter().any(
            |entry| entry.issue.is_error() && entry.issue.to_string().contains("Unknown rule")
        ));

        let output = run(request(dir.path(), code(), config_input())).unwrap();
        assert!(output.config_error_path.is_none());
        assert_eq!(output.files.len(), 1);
        assert!(
            output.files[0]
                .invalid_option_warnings
                .iter()
                .any(|warning| warning.text().contains("Unknown rule"))
        );
    }

    fn nested_fixture(name: &str) -> TempDir {
        let dir = TempDir::new(name);
        fs::write(
            dir.path().join(".oxstylerc.json"),
            r#"{"rules":{"block-no-empty":true}}"#,
        )
        .unwrap();
        fs::create_dir_all(dir.path().join("nested")).unwrap();
        fs::write(
            dir.path().join("nested/.oxstylerc.json"),
            r#"{"rules":{"color-hex-length":"short"}}"#,
        )
        .unwrap();
        dir
    }

    fn warning_rules(output: &RunOutput) -> Vec<&'static str> {
        output
            .files
            .iter()
            .filter_map(|file| file.linted.as_ref())
            .flat_map(|linted| linted.warnings.iter().map(|warning| warning.rule))
            .collect()
    }

    #[test]
    fn disable_nested_config_uses_the_root_config_for_files_embedded_styles_and_stdin() {
        let dir = nested_fixture("nested-flag-inputs");
        let css = dir.path().join("nested/a.css");
        fs::write(&css, "a { color: #FFFFFF; } b {}").unwrap();
        let vue = dir.path().join("nested/page.vue");
        fs::write(
            &vue,
            "<template><p/></template>\n<style>\na { color: #FFFFFF; }\nb {}\n</style>\n",
        )
        .unwrap();

        let run_files = |paths: Vec<PathBuf>, disable_nested_config: bool| {
            let mut request = request(
                dir.path(),
                RunInput::Files(paths),
                RunConfig::File {
                    path: None,
                    basedir: None,
                },
            );
            request.disable_nested_config = disable_nested_config;
            run(request).unwrap()
        };

        let default_css = run_files(vec![css.clone()], false);
        assert_ne!(warning_rules(&default_css), ["block-no-empty"]);
        assert_eq!(warning_rules(&default_css), ["color-hex-length"]);
        let root_css = run_files(vec![css], true);
        assert!(!warning_rules(&root_css).contains(&"color-hex-length"));
        assert_eq!(warning_rules(&root_css), ["block-no-empty"]);

        let default_vue = run_files(vec![vue.clone()], false);
        assert_eq!(warning_rules(&default_vue), ["color-hex-length"]);
        let root_vue = run_files(vec![vue], true);
        assert_eq!(warning_rules(&root_vue), ["block-no-empty"]);

        let run_code = |disable_nested_config: bool| {
            let mut request = request(
                dir.path(),
                RunInput::Code {
                    text: "a { color: #FFFFFF; } b {}".into(),
                    filename: Some(dir.path().join("nested/stdin.css")),
                },
                RunConfig::File {
                    path: None,
                    basedir: None,
                },
            );
            request.disable_nested_config = disable_nested_config;
            run(request).unwrap()
        };
        assert_eq!(warning_rules(&run_code(false)), ["color-hex-length"]);
        assert_eq!(warning_rules(&run_code(true)), ["block-no-empty"]);
    }

    #[test]
    fn disable_nested_config_keeps_explicit_config_precedence() {
        let dir = nested_fixture("nested-flag-explicit");
        fs::write(
            dir.path().join("custom.json"),
            r#"{"rules":{"length-zero-no-unit":true}}"#,
        )
        .unwrap();
        let css = dir.path().join("nested/a.css");
        fs::write(&css, "a { top: 0px; } b {}").unwrap();

        let mut request = request(
            dir.path(),
            RunInput::Files(vec![css]),
            RunConfig::File {
                path: Some(PathBuf::from("custom.json")),
                basedir: None,
            },
        );
        request.disable_nested_config = true;
        let output = run(request).unwrap();
        let rules = warning_rules(&output);
        assert_eq!(rules, ["length-zero-no-unit"]);
    }

    #[test]
    fn disable_nested_config_applies_extends_overrides_ignore_files_and_syntax() {
        let dir = TempDir::new("nested-flag-config-features");
        fs::write(
            dir.path().join("base.json"),
            r#"{"rules":{"color-hex-length":"short"}}"#,
        )
        .unwrap();
        fs::write(
            dir.path().join(".oxstylerc.json"),
            r#"{
                "extends": ["./base.json"],
                "ignoreFiles": ["nested/ignored.css"],
                "overrides": [
                    { "files": ["nested/**/*.css"], "rules": { "color-hex-length": "long" } },
                    { "files": ["nested/**/*.scss"], "rules": { "block-no-empty": true } }
                ]
            }"#,
        )
        .unwrap();
        fs::create_dir_all(dir.path().join("nested")).unwrap();
        fs::write(
            dir.path().join("nested/.oxstylerc.json"),
            r#"{"rules":{"block-no-empty":true}}"#,
        )
        .unwrap();
        let styled = dir.path().join("nested").join("styled.css");
        let ignored = dir.path().join("nested").join("ignored.css");
        let scss = dir.path().join("nested").join("styled.scss");
        fs::write(&styled, "a { color: #fff; }").unwrap();
        fs::write(&ignored, "a {}").unwrap();
        fs::write(&scss, "$x: 1; a {}").unwrap();

        let mut request = request(
            dir.path(),
            RunInput::Files(vec![styled.clone(), ignored.clone(), scss.clone()]),
            RunConfig::File {
                path: None,
                basedir: None,
            },
        );
        request.disable_nested_config = true;
        let output = run(request).unwrap();
        let file = |path: &Path| {
            output
                .files
                .iter()
                .find(|file| file.source == path.display().to_string())
                .unwrap_or_else(|| panic!("missing result for {}", path.display()))
        };
        let styled_warnings: Vec<_> = file(&styled)
            .linted
            .as_ref()
            .unwrap()
            .warnings
            .iter()
            .map(|warning| warning.rule)
            .collect();
        assert_eq!(styled_warnings, ["color-hex-length"]);
        assert!(file(&ignored).linted.is_none());
        let scss_warnings: Vec<_> = file(&scss)
            .linted
            .as_ref()
            .unwrap()
            .warnings
            .iter()
            .map(|warning| warning.rule)
            .collect();
        assert_eq!(scss_warnings, ["block-no-empty"]);
    }

    #[test]
    fn disable_nested_config_does_not_load_broken_nested_configs() {
        let dir = TempDir::new("nested-flag-broken");
        let root = dir.path().join(".oxstylerc.json");
        fs::write(&root, r#"{"rules":{"block-no-empty":true}}"#).unwrap();
        fs::create_dir_all(dir.path().join("nested")).unwrap();
        let nested = dir.path().join("nested").join(".oxstylerc.json");
        fs::write(&nested, r#"{"rules":"#).unwrap();
        let css = dir.path().join("nested").join("a.css");
        fs::write(&css, "a {}").unwrap();
        let input = || RunInput::Files(vec![css.clone()]);
        let config = || RunConfig::File {
            path: None,
            basedir: None,
        };

        let mut default_request = request(dir.path(), input(), config());
        default_request.abort_on_config_error = true;
        let error = run(default_request).unwrap_err();
        assert_eq!(error.kind(), crate::ErrorKind::Config);
        assert!(
            error.to_string().contains(&nested.display().to_string()),
            "{error}"
        );

        let mut root_request = request(dir.path(), input(), config());
        root_request.disable_nested_config = true;
        root_request.abort_on_config_error = true;
        let root_output = run(root_request).unwrap();
        assert!(root_output.config_error_path.is_none());
        assert_eq!(warning_rules(&root_output), ["block-no-empty"]);
        assert!(
            root_output
                .config_issues
                .iter()
                .all(|entry| !entry.issue.is_error())
        );
    }

    #[test]
    fn disable_nested_config_uses_the_selected_config_for_cache_identity() {
        let dir = TempDir::new("nested-flag-cache-root-warns");
        fs::write(
            dir.path().join(".oxstylerc.json"),
            r#"{"rules":{"color-no-hex":true}}"#,
        )
        .unwrap();
        fs::create_dir_all(dir.path().join("nested")).unwrap();
        fs::write(dir.path().join("nested/.oxstylerc.json"), r#"{"rules":{}}"#).unwrap();
        let css = dir.path().join("nested/a.css");
        fs::write(&css, "a { color: #fff; }").unwrap();
        let run_with = |disable_nested_config: bool| {
            let mut request = request(
                dir.path(),
                RunInput::Files(vec![css.clone()]),
                RunConfig::File {
                    path: None,
                    basedir: None,
                },
            );
            request.disable_nested_config = disable_nested_config;
            request.overrides.cache = Some(true);
            run(request).unwrap()
        };
        assert!(warning_rules(&run_with(false)).is_empty());
        assert_eq!(warning_rules(&run_with(true)), ["color-no-hex"]);

        let dir = TempDir::new("nested-flag-cache-nested-warns");
        fs::write(dir.path().join(".oxstylerc.json"), r#"{"rules":{}}"#).unwrap();
        fs::create_dir_all(dir.path().join("nested")).unwrap();
        fs::write(
            dir.path().join("nested/.oxstylerc.json"),
            r#"{"rules":{"block-no-empty":true}}"#,
        )
        .unwrap();
        let css = dir.path().join("nested/a.css");
        fs::write(&css, "a {}").unwrap();
        let run_with = |disable_nested_config: bool| {
            let mut request = request(
                dir.path(),
                RunInput::Files(vec![css.clone()]),
                RunConfig::File {
                    path: None,
                    basedir: None,
                },
            );
            request.disable_nested_config = disable_nested_config;
            request.overrides.cache = Some(true);
            run(request).unwrap()
        };
        assert!(warning_rules(&run_with(true)).is_empty());
        assert_eq!(warning_rules(&run_with(false)), ["block-no-empty"]);
    }
}
