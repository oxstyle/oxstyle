//! Command line application and library entry point for `oxstyle`.
//!
//! Argument parsing, exit codes and the lint workflow live here, with output
//! writing and LSP dispatch in flat submodules. The lint run itself (configs,
//! ignores, linting, fixes) lives in the `oxstyle` library, and report
//! rendering lives in `oxstyle_report`.

mod error;
mod lsp;
mod output;
pub mod terminal;

use std::{
    ffi::OsString,
    fmt::Write as _,
    fs,
    io::{self, IsTerminal, Read as _, Write as _},
    path::{Path, PathBuf},
    str::FromStr,
};

use bpaf::{Bpaf, Parser, construct, long, short};

use oxstyle::{
    CONFIG_FILE_NAMES, ConfigPool, Ignores, LintFlags, LintPatch, LintSettings, MigrationFormat,
    ProjectError, RuleOverride, RuleOverrideAction, RuleTiming, RunCache, RunConfig,
    RunConfigIssue, RunFile, RunIgnores, RunInput, RunOutput, RunOverrides, RunRequest, SourceText,
    UsageError, absolute,
    diagnostic::Severity,
    file_kind::syntax_from_name,
    rules::{RuleCategory, all_rules},
    runner::FixMode,
};
use oxstyle_report::{Formatter, Report};

use self::{
    error::{CliError, CliResult},
    lsp::run_lsp,
    output::{
        LINE_ENDING, has_output, is_machine_formatter, max_warnings_exceeded_text,
        write_output_file, write_stdout,
    },
    terminal::{ColorChoice, Terminal, color_enabled},
};

/// Process exit codes.
const EXIT_OK: u8 = 0;
/// A runtime failure (I/O, nothing to lint, ...).
const EXIT_FAILURE: u8 = 1;
/// Lint errors were found, or `--max-warnings` was exceeded.
const EXIT_LINT: u8 = 2;
/// Bad command line.
const EXIT_USAGE: u8 = 64;
/// Configuration problems, including a missing config.
const EXIT_CONFIG: u8 = 78;

const SUPPRESSION_DIAGNOSTIC_RULE: &str = "suppressions";

/// Whether a formatter's output is prose that can be preceded or followed by human notices.
fn formats_prose(formatter: Formatter) -> bool {
    !is_machine_formatter(formatter)
}

/// Successful run outcome: clean or lint/migration review items found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Exit {
    Ok,
    Lint,
    /// Migration produced output but removed unsupported items or kept warnings.
    Review,
}

impl Exit {
    const fn exit_code(self) -> u8 {
        match self {
            Self::Ok => EXIT_OK,
            Self::Lint | Self::Review => EXIT_LINT,
        }
    }
}

/// Value of `--fix=<MODE>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FixArg {
    /// Fix only files without syntax errors (the default).
    Strict,
    /// Fix as much as possible, even when the file has syntax errors.
    Lax,
}

impl From<FixArg> for FixMode {
    fn from(arg: FixArg) -> Self {
        match arg {
            FixArg::Strict => Self::Strict,
            FixArg::Lax => Self::Lax,
        }
    }
}

impl FromStr for FixArg {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "strict" => Ok(Self::Strict),
            "lax" => Ok(Self::Lax),
            _ => Err(format!(
                "invalid value {value:?} for '--fix <MODE>', expected strict or lax"
            )),
        }
    }
}

/// Value of `--debug=<OPTIONS>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DebugOption {
    /// Print the files that will be linted, then exit.
    Files,
    /// Collect per-rule execution timings.
    Timings,
}

impl FromStr for DebugOption {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "files" => Ok(Self::Files),
            "timings" => Ok(Self::Timings),
            _ => Err(format!(
                "invalid value {value:?} for '--debug <OPTIONS>', expected files or timings"
            )),
        }
    }
}

/// Value of `--report-disable-severity <SEVERITY>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReportSeverityArg {
    Error,
    Warning,
}

impl From<ReportSeverityArg> for Severity {
    fn from(arg: ReportSeverityArg) -> Self {
        match arg {
            ReportSeverityArg::Error => Self::Error,
            ReportSeverityArg::Warning => Self::Warning,
        }
    }
}

impl FromStr for ReportSeverityArg {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "error" => Ok(Self::Error),
            "warning" => Ok(Self::Warning),
            _ => Err(format!(
                "invalid value {value:?} for '--report-disable-severity <SEVERITY>', expected error or warning"
            )),
        }
    }
}

/// Values accepted by `--no-ignore[=<KINDS>]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IgnoreKind {
    /// VCS ignore files (accepted; oxstyle does not read `.gitignore`).
    Vcs,
    /// Command-line ignore files and patterns (`.oxstyleignore`/`.stylelintignore`,
    /// `--ignore-path`, `--ignore-pattern`).
    Cli,
    /// Config `ignoreFiles`.
    Config,
    /// All ignore sources.
    All,
}

impl FromStr for IgnoreKind {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "vcs" => Ok(Self::Vcs),
            "cli" => Ok(Self::Cli),
            "config" => Ok(Self::Config),
            "all" => Ok(Self::All),
            _ => Err(format!(
                "invalid value {value:?} for '--no-ignore <KINDS>', expected vcs, cli, config or all"
            )),
        }
    }
}

fn validate_arg() -> impl Parser<bool> {
    let validate = long("validate")
        .help("Fail on config validation errors (default)")
        .req_flag(true);
    let no_validate = long("no-validate")
        .help("Do not fail on config validation errors")
        .req_flag(false);
    construct!([validate, no_validate]).last().fallback(true)
}

fn project_analysis_arg() -> impl Parser<Option<bool>> {
    let enable = long("project-analysis")
        .help("Follow local stylesheet imports as reference sources")
        .req_flag(true);
    let disable = long("no-project-analysis")
        .help("Disable following local stylesheet imports")
        .req_flag(false);
    construct!([enable, disable]).last().optional()
}

fn cache_arg() -> impl Parser<CacheChoice> {
    let enable = long("cache")
        .help("Store lint results in a cache file")
        .req_flag(CacheChoice::Enabled);
    let disable = long("no-cache")
        .help("Disable the cache and remove the cache file")
        .req_flag(CacheChoice::Disabled);
    construct!([enable, disable])
        .last()
        .fallback(CacheChoice::Auto)
}

fn rule_filter() -> impl Parser<RuleOverride> {
    let allow = short('A')
        .long("allow")
        .argument("NAME")
        .help("Disable a rule or category (repeatable, applied left to right)")
        .map(|target| RuleOverride {
            action: RuleOverrideAction::Allow,
            target,
        });
    let warn = short('W')
        .long("warn")
        .argument("NAME")
        .help("Enable a rule or category as a warning (repeatable, applied left to right)")
        .map(|target| RuleOverride {
            action: RuleOverrideAction::Warn,
            target,
        });
    let deny = short('D')
        .long("deny")
        .argument("NAME")
        .help("Enable a rule or category as an error (repeatable, applied left to right)")
        .map(|target| RuleOverride {
            action: RuleOverrideAction::Deny,
            target,
        });
    construct!([allow, warn, deny])
}

#[derive(Debug, Clone, Bpaf)]
#[bpaf(options, version)]
/// CSS, SCSS, Sass, and Less linter
struct Cli {
    /// Path to a JSON config file
    #[bpaf(short('c'), long("config"), argument("PATH"))]
    config: Option<PathBuf>,

    /// Base directory recorded in the config (relative extends/overrides)
    #[bpaf(long("config-basedir"), argument("DIR"))]
    config_basedir: Option<PathBuf>,

    /// Use one config discovered from the working directory (or --config) for every input instead of nested configs
    #[bpaf(long("no-nested-config"), long("disable-nested-config"), switch)]
    no_nested_config: bool,

    /// Fix safe problems in place, or write fixed stdin to stdout (--fix[=strict|lax])
    #[bpaf(long("fix"), argument("MODE"), adjacent, optional)]
    fix: Option<FixArg>,

    /// Also apply suggestion fixes (implies --fix; use with --fix=lax for lax syntax recovery)
    #[bpaf(long("fix-suggestions"), switch)]
    fix_suggestions: bool,

    /// Attach edit info to warnings in json output (ignored with --fix or --fix-suggestions)
    #[bpaf(long("compute-edit-info"), switch)]
    compute_edit_info: bool,

    /// Report format (written to stderr): agent, checkstyle, compact, github, gitlab, json, junit, sarif, string, tap, unix or verbose
    #[bpaf(short('f'), long("formatter"), long("format"), argument("FORMATTER"))]
    formatter: Option<String>,

    /// Force colored output
    #[bpaf(long("color"), switch)]
    color: bool,

    /// Disable colored output
    #[bpaf(long("no-color"), switch)]
    no_color: bool,

    /// Only report problems with error severity
    #[bpaf(short('q'), long("quiet"), switch)]
    quiet: bool,

    #[bpaf(external(project_analysis_arg))]
    project_analysis: Option<bool>,

    /// Do not print deprecation warnings
    #[bpaf(long("quiet-deprecation-warnings"), switch)]
    _quiet_deprecation_warnings: bool,

    #[bpaf(external(validate_arg))]
    validate: bool,

    /// Parse every file with this syntax (css, scss, sass, less, postcss-scss, …)
    #[bpaf(long("custom-syntax"), argument("NAME"))]
    custom_syntax: Option<String>,

    /// Options in JSON format used to match input globs (braceExpansion, caseSensitiveMatch, dot, extglob, followSymbolicLinks and ignore)
    #[bpaf(long("globby-options"), argument("JSON"))]
    globby_options: Option<String>,

    /// Accept stdin, even if empty
    #[bpaf(long("stdin"), switch)]
    stdin: bool,

    /// Virtual filename for stdin (used for syntax and config lookup)
    #[bpaf(long("stdin-filename"), argument("PATH"))]
    stdin_filename: Option<PathBuf>,

    /// Succeed when no files matched
    #[bpaf(long("allow-empty-input"), switch)]
    allow_empty_input: bool,

    #[bpaf(external(cache_arg))]
    cache: CacheChoice,

    /// Path to the cache file or directory
    #[bpaf(long("cache-location"), argument("PATH"))]
    cache_location: Option<String>,

    /// Cache strategy: metadata or content
    #[bpaf(long("cache-strategy"), argument("STRATEGY"))]
    cache_strategy: Option<String>,

    /// Print the configuration for the given input path
    #[bpaf(long("print-config"), switch)]
    print_config: bool,

    /// Create a starter .oxstylerc.json configuration file and exit
    #[bpaf(long("init"), switch)]
    init: bool,

    /// Migrate a Stylelint config to an oxstyle config (prints to stdout by default)
    #[bpaf(long("migrate"), argument("PATH"))]
    migrate: Option<PathBuf>,

    /// Write the migrated config to this file instead of stdout
    #[bpaf(long("migrate-output"), argument("PATH"))]
    migrate_output: Option<PathBuf>,

    /// Overwrite the --migrate-output file if it already exists
    #[bpaf(long("force"), switch)]
    force: bool,

    /// List all built-in rules and exit
    #[bpaf(long("rules"), switch)]
    rules: bool,

    /// Debug output options: files (print files, then exit) and timings (per-rule timings)
    #[bpaf(long("debug"), argument("OPTIONS"), many)]
    debug: Vec<DebugOption>,

    /// Ignore no files, or only disable cli, config, vcs or all (comma-separated)
    #[bpaf(long("no-ignore"), argument("KINDS"), adjacent, many)]
    no_ignore: Vec<IgnoreKind>,

    /// Read ignore patterns from this file instead of .oxstyleignore or .stylelintignore
    #[bpaf(short('i'), long("ignore-path"), argument("PATH"), many)]
    ignore_path: Vec<PathBuf>,

    /// Additional Git-ignore pattern
    #[bpaf(long("ignore-pattern"), argument("PATTERN"), many)]
    ignore_pattern: Vec<String>,

    /// Do not automatically ignore node_modules
    #[bpaf(long("disable-default-ignores"), switch)]
    disable_default_ignores: bool,

    /// Fail when the number of warnings exceeds this limit
    #[bpaf(long("max-warnings"), argument("MAX"))]
    max_warnings: Option<usize>,

    /// Ensure warnings produce a non-zero exit code
    #[bpaf(long("deny-warnings"), switch)]
    deny_warnings: bool,

    /// Do not display any diagnostics
    #[bpaf(long("silent"), switch)]
    silent: bool,

    /// Number of threads to use (0 uses the default)
    #[bpaf(long("threads"), argument("INT"))]
    threads: Option<usize>,

    #[bpaf(external(rule_filter), many, hide_usage)]
    rule_filters: Vec<RuleOverride>,

    /// Ignore oxstyle-disable and stylelint-disable comments
    #[bpaf(long("ignore-disables"), switch)]
    ignore_disables: bool,

    /// Report disable comments that suppress nothing
    #[bpaf(long("report-needless-disables"), switch)]
    report_needless_disables: bool,

    /// Report disable comments for rules that are not enabled
    #[bpaf(long("report-invalid-scope-disables"), switch)]
    report_invalid_scope_disables: bool,

    /// Report disable comments without a `-- description`
    #[bpaf(long("report-descriptionless-disables"), switch)]
    report_descriptionless_disables: bool,

    /// Report disable comments that are not scoped to a rule
    #[bpaf(long("report-unscoped-disables"), switch)]
    report_unscoped_disables: bool,

    /// Severity of reported disable comments: error or warning (overrides configured report severity)
    #[bpaf(long("report-disable-severity"), argument("SEVERITY"))]
    report_disable_severity: Option<ReportSeverityArg>,

    /// Suppress all problems, or problems for the given rule
    #[bpaf(long("suppress"), argument("RULE"), adjacent, many)]
    suppress: Vec<String>,

    /// Path to the suppressions file or its directory (default oxstyle-suppressions.json)
    #[bpaf(long("suppress-location"), argument("PATH"))]
    suppress_location: Option<String>,

    /// Remove stale entries from the suppressions file without recording new problems
    #[bpaf(long("prune-suppressions"), switch)]
    prune_suppressions: bool,

    /// Also write the (uncolored) report to this file
    #[bpaf(short('o'), long("output-file"), argument("PATH"))]
    output_file: Option<PathBuf>,

    /// Start the oxstyle language server over stdio
    #[bpaf(long("lsp"), switch)]
    lsp: bool,

    /// Files, directories, or quoted globs (prefix a glob with ! to exclude)
    #[bpaf(positional("PATH_OR_GLOB"), many)]
    paths: Vec<PathBuf>,
}

impl Cli {
    fn try_parse_from<I, T>(args: I) -> Result<Self, CliParseError>
    where
        I: IntoIterator<Item = T>,
        T: Into<OsString> + Clone,
    {
        let raw = args.into_iter().map(Into::into).collect();
        let normalized = normalize_cli_args(raw);
        let parser = cli().version_parser(long("version").short('v').help("Print the version"));
        let cli = parser
            .run_inner(bpaf::Args::from(normalized.as_slice()).set_name("oxstyle"))
            .map_err(CliParseError::Failure)?;
        validate_cli_options(&cli).map_err(CliParseError::Usage)?;
        Ok(cli)
    }

    fn validate(&self) -> bool {
        self.validate
    }

    fn no_ignore(&self, kind: IgnoreKind) -> bool {
        self.no_ignore
            .iter()
            .any(|selected| matches!(selected, IgnoreKind::All) || *selected == kind)
    }

    fn color_flag(&self) -> ColorChoice {
        if self.color {
            ColorChoice::Always
        } else if self.no_color {
            ColorChoice::Never
        } else {
            ColorChoice::Auto
        }
    }

    fn fix_mode(&self) -> Option<FixMode> {
        self.fix.map(FixMode::from)
    }

    #[cfg(test)]
    fn formatter_name(&self) -> &str {
        self.formatter.as_deref().unwrap_or("string")
    }

    fn cache_choice(&self) -> CacheChoice {
        self.cache
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum CacheChoice {
    #[default]
    Auto,
    Enabled,
    Disabled,
}

#[derive(Debug)]
enum CliParseError {
    Failure(bpaf::ParseFailure),
    Usage(String),
}

impl CliParseError {
    #[cfg(test)]
    fn is_stdout(&self) -> bool {
        matches!(
            self,
            Self::Failure(bpaf::ParseFailure::Stdout(..) | bpaf::ParseFailure::Completion(_))
        )
    }

    #[cfg(test)]
    fn is_stderr(&self) -> bool {
        matches!(
            self,
            Self::Failure(bpaf::ParseFailure::Stderr(_)) | Self::Usage(_)
        )
    }

    fn report(self) -> u8 {
        match self {
            Self::Usage(message) => {
                let _ = writeln!(io::stderr(), "Error: {message}");
                EXIT_USAGE
            }
            Self::Failure(failure) => {
                let success = matches!(
                    failure,
                    bpaf::ParseFailure::Stdout(..) | bpaf::ParseFailure::Completion(_)
                );
                failure.print_message(100);
                if success { EXIT_OK } else { EXIT_USAGE }
            }
        }
    }
}

/// Normalizes optional-value spellings into forms bpaf can parse.
fn normalize_cli_args(mut args: Vec<OsString>) -> Vec<OsString> {
    if !args.is_empty() {
        args.remove(0);
    }
    let mut output = Vec::with_capacity(args.len());
    let mut input = args.into_iter().peekable();
    let mut options_done = false;
    while let Some(argument) = input.next() {
        if options_done {
            output.push(argument);
            continue;
        }
        let Some(text) = argument.to_str() else {
            output.push(argument);
            continue;
        };
        if text == "--" {
            options_done = true;
            output.push(argument);
            continue;
        }
        match text {
            "--fix" => output.push("--fix=strict".into()),
            "--suppress" => output.push("--suppress=".into()),
            "--no-ignore" => output.push("--no-ignore=all".into()),
            _ if text.starts_with("--no-ignore=") => {
                let kinds = &text["--no-ignore=".len()..];
                for kind in kinds.split(',') {
                    output.push(format!("--no-ignore={kind}").into());
                }
            }
            "--debug" => {
                let split = input
                    .peek()
                    .and_then(|value| value.to_str())
                    .filter(|value| value.contains(','))
                    .map(str::to_owned);
                if let Some(value) = split {
                    input.next();
                    for option in value.split(',') {
                        output.push(format!("--debug={option}").into());
                    }
                } else {
                    output.push(argument);
                }
            }
            _ if text.starts_with("--debug=") => {
                let options = &text["--debug=".len()..];
                for option in options.split(',') {
                    output.push(format!("--debug={option}").into());
                }
            }
            _ => output.push(argument),
        }
    }
    output
}

fn validate_cli_options(cli: &Cli) -> Result<(), String> {
    if cli.color && cli.no_color {
        return Err("the argument '--color' cannot be used with '--no-color'".into());
    }
    if cli.migrate.is_some() {
        let conflict = if !cli.paths.is_empty() {
            Some("paths")
        } else if cli.init {
            Some("'--init'")
        } else if cli.rules {
            Some("'--rules'")
        } else if cli.print_config {
            Some("'--print-config'")
        } else if cli.lsp {
            Some("'--lsp'")
        } else {
            None
        };
        if let Some(conflict) = conflict {
            return Err(format!(
                "the argument '--migrate <PATH>' cannot be used with {conflict}"
            ));
        }
    }
    if cli.migrate_output.is_some() && cli.migrate.is_none() {
        return Err("the argument '--migrate-output <PATH>' requires '--migrate <PATH>'".into());
    }
    if cli.force && cli.migrate_output.is_none() {
        return Err("the argument '--force' requires '--migrate-output <PATH>'".into());
    }
    Ok(())
}

/// CLI flags that beat the config file (CLI > override > config > default).
/// A flag that is absent leaves the config's value alone.
fn cli_patch(cli: &Cli) -> LintPatch {
    let mut patch = LintFlags {
        ignore_disables: cli.ignore_disables.then_some(true),
        report_needless_disables: cli.report_needless_disables.then_some(true),
        report_invalid_scope_disables: cli.report_invalid_scope_disables.then_some(true),
        report_descriptionless_disables: cli.report_descriptionless_disables.then_some(true),
        report_unscoped_disables: cli.report_unscoped_disables.then_some(true),
        report_disable_severity: cli.report_disable_severity.map(Severity::from),
        compute_edit_info: cli.compute_edit_info.then_some(true),
    }
    .patch();
    patch.project_analysis = cli.project_analysis;
    patch.rule_overrides.clone_from(&cli.rule_filters);
    patch
}

const GLOBBY_OPTION_NAMES: [&str; 6] = [
    "braceExpansion",
    "caseSensitiveMatch",
    "dot",
    "extglob",
    "followSymbolicLinks",
    "ignore",
];

fn missing_suppression_paths_message(option: &str, verb: &str, piped_stdin: bool) -> String {
    if piped_stdin {
        format!("{option} {verb} file paths or globs and cannot be used with piped-in code.")
    } else {
        format!("{option} {verb} file paths or globs.")
    }
}

fn parse_globby_options(raw: &str) -> CliResult<oxstyle::GlobOptions> {
    let invalid = || {
        CliError::usage(format!(
            "Invalid option \"--globby-options\". The value \"{raw}\" is not valid JSON object."
        ))
    };
    let value: serde_json::Value = serde_json::from_str(raw).map_err(|_| invalid())?;
    let serde_json::Value::Object(map) = value else {
        return Err(invalid());
    };
    if let Some(unknown) = map
        .keys()
        .find(|name| !GLOBBY_OPTION_NAMES.contains(&name.as_str()))
    {
        let supported = GLOBBY_OPTION_NAMES
            .iter()
            .map(|name| format!("\"{name}\""))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(CliError::config(format!(
            "ConfigurationError: Invalid globbyOptions configuration: unknown option \"{unknown}\". Supported options: {supported}."
        )));
    }
    let flag = |name: &str, default: bool| {
        map.get(name)
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(default)
    };
    let ignore = match map.get("ignore") {
        Some(serde_json::Value::String(pattern)) => vec![pattern.clone()],
        Some(serde_json::Value::Array(patterns)) => patterns
            .iter()
            .filter_map(serde_json::Value::as_str)
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    };
    Ok(oxstyle::GlobOptions {
        brace_expansion: flag("braceExpansion", true),
        case_sensitive_match: flag("caseSensitiveMatch", true),
        dot: flag("dot", false),
        extglob: flag("extglob", true),
        follow_symbolic_links: flag("followSymbolicLinks", true),
        ignore,
    })
}

fn lint_settings(cli: &Cli) -> LintSettings {
    LintSettings {
        custom_syntax: cli.custom_syntax.as_deref().and_then(syntax_from_name),
        quiet: cli.quiet,
        // `--fix-suggestions` opts into suggestion fixes and implies strict fixing
        // unless `--fix=strict|lax` chooses the syntax mode.
        fix: cli
            .fix_mode()
            .or_else(|| cli.fix_suggestions.then_some(FixMode::Strict)),
        fix_suggestions: cli.fix_suggestions,
        compute_edit_info: cli.compute_edit_info,
        ignore_config_files: !cli.no_ignore(IgnoreKind::Config),
        collect_timings: cli.debug.contains(&DebugOption::Timings),
        file_kind: None,
    }
}

/// Prints config issues to stderr. Fails if any of them is an error and validation is on.
///
/// Machine formatters must keep stderr parseable, so their warning/note lines
/// are omitted unless a fatal config error is about to end the run. JSON
/// results carry warning-level issues in `invalidOptionWarnings` instead.
fn report_config_issues(
    issues: &[RunConfigIssue],
    config_error_path: Option<&Path>,
    silent: bool,
    formatter: Formatter,
) -> CliResult<()> {
    let print_entries =
        !silent && (config_error_path.is_some() || !is_machine_formatter(formatter));
    if print_entries {
        let mut stderr = io::stderr().lock();
        for entry in issues {
            let Some(path) = &entry.config_path else {
                continue;
            };
            let _ = writeln!(
                stderr,
                "oxstyle: {}: config {}: {}",
                path.display(),
                entry.issue.level.as_str(),
                entry.issue
            );
        }
    }
    match config_error_path {
        Some(path) => Err(CliError::config(format!(
            "{}: invalid configuration",
            path.display()
        ))),
        None => Ok(()),
    }
}

/// Prints the report and picks the exit code.
fn finish(
    cli: &Cli,
    cwd: &Path,
    report: &Report,
    code_printed: bool,
    formatter: Formatter,
    max_warnings: Option<usize>,
    rule_timings: &[RuleTiming],
) -> CliResult<Exit> {
    let warnings: usize = report
        .results()
        .iter()
        .map(|result| {
            result
                .warnings
                .iter()
                .filter(|warning| warning.rule.as_deref() != Some(SUPPRESSION_DIAGNOSTIC_RULE))
                .count()
        })
        .sum();

    // Stylelint decides on colour, links and wrapping from `process.stdout`, although the
    // report itself goes to stderr. Resolve the environment once per run.
    let terminal = Terminal::detect();
    let colored = color_enabled(cli.color_flag(), &terminal);
    let process_cwd = std::env::current_dir().unwrap_or_else(|_| cwd.to_path_buf());
    let context = terminal.render_context(Some(cwd), &process_cwd, colored);
    let text = report.render(formatter, &context);

    if !cli.silent {
        io::stderr()
            .lock()
            .write_all(text.as_bytes())
            .map_err(CliError::io)?;
        // The output file is written once there is a report or printed code.
        if let Some(path) = &cli.output_file
            && has_output(&text, code_printed)
        {
            write_output_file(path, &text)?;
        }
    }
    if !rule_timings.is_empty() && !cli.silent && formats_prose(formatter) {
        io::stderr()
            .lock()
            .write_all(rule_timings_text(rule_timings).as_bytes())
            .map_err(CliError::io)?;
    }

    if report.errored() || (cli.deny_warnings && warnings > 0) {
        Ok(Exit::Lint)
    } else if let Some(max) = max_warnings
        && warnings > max
    {
        if !cli.silent {
            let notice = max_warnings_exceeded_text(warnings, max, colored, LINE_ENDING);
            let _ = io::stderr().write_all(notice.as_bytes());
        }
        Ok(Exit::Lint)
    } else {
        Ok(Exit::Ok)
    }
}

fn rule_timings_text(timings: &[RuleTiming]) -> String {
    let mut output = String::from("\nRule timings:\n");
    let total: u128 = timings
        .iter()
        .map(|timing| timing.duration.as_nanos())
        .sum();
    let rule_width = timings
        .iter()
        .map(|timing| timing.rule.len())
        .max()
        .unwrap_or("Rule".len())
        .max("Rule".len());
    let _ = writeln!(
        output,
        "{:<rule_width$}  {:>10}  {:>8}  {:>5}",
        "Rule", "Time (ms)", "Relative", "Calls"
    );
    let _ = writeln!(
        output,
        "{:-<rule_width$}  {:-<10}  {:-<8}  {:-<5}",
        "", "", "", ""
    );
    for timing in timings {
        let millis = timing.duration.as_secs_f64() * 1000.0;
        let relative = if total > 0 {
            (timing.duration.as_nanos() as f64 / total as f64) * 100.0
        } else {
            0.0
        };
        let _ = writeln!(
            output,
            "{:<rule_width$}  {:>10.3}  {:>7.1}%  {:>5}",
            timing.rule, millis, relative, timing.calls
        );
    }
    output
}

fn collect_rule_timings(files: &[RunFile]) -> Vec<RuleTiming> {
    let mut merged: Vec<RuleTiming> = Vec::new();
    for file in files {
        let Some(linted) = &file.linted else {
            continue;
        };
        for timing in &linted.rule_timings {
            if let Some(existing) = merged.iter_mut().find(|entry| entry.rule == timing.rule) {
                existing.duration += timing.duration;
                existing.calls += timing.calls;
            } else {
                merged.push(timing.clone());
            }
        }
    }
    merged.sort_by(|left, right| {
        right
            .duration
            .cmp(&left.duration)
            .then_with(|| left.rule.cmp(&right.rule))
    });
    merged
}

fn run_with_threads(cli: &Cli, request: RunRequest) -> CliResult<RunOutput> {
    if let Some(threads) = cli.threads.filter(|threads| *threads > 0) {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .map_err(CliError::failure)?;
        pool.install(|| oxstyle::run(request))
            .map_err(CliError::from)
    } else {
        oxstyle::run(request).map_err(CliError::from)
    }
}

/// The formatter that `--formatter` names. Stylelint accepts any string and reports an
/// error when it is none of its built-in formatters, so the parser does not check the name.
#[cfg(test)]
fn checked_formatter(cli: &Cli) -> Result<Formatter, &'static str> {
    Formatter::from_name(cli.formatter_name()).ok_or_else(Formatter::invalid_option_message)
}

const INIT_CONFIG_NAME: &str = ".oxstylerc.json";

/// Creates a starter config that keeps the recommended preset enabled. Refuses to
/// replace any existing config file or directory, including a dangling symlink.
fn init_config(cwd: &Path) -> CliResult<Exit> {
    match create_init_config(cwd) {
        Ok(()) => {
            write_stdout("Configuration file created\n")?;
            Ok(Exit::Ok)
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Err(CliError::failure(
            "Oxstyle config file already exists.\nRemove it and re-run.",
        )),
        Err(_) => Err(CliError::failure("Failed to create configuration file")),
    }
}

fn create_init_config(cwd: &Path) -> io::Result<()> {
    for name in CONFIG_FILE_NAMES {
        match fs::symlink_metadata(cwd.join(name)) {
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "configuration file already exists",
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    let config = serde_json::json!({
        "$schema": "./node_modules/oxstyle/configuration_schema.json",
        "extends": ["oxstyle:recommended"],
        "rules": {},
    });
    let mut text = serde_json::to_string_pretty(&config).map_err(io::Error::other)?;
    text.push('\n');
    let mut file = fs::File::create_new(cwd.join(INIT_CONFIG_NAME))?;
    file.write_all(text.as_bytes())?;
    Ok(())
}

fn print_rules(cli: &Cli) -> CliResult<Exit> {
    let text = rules_text(cli)?;
    write_stdout(&text)?;
    Ok(Exit::Ok)
}

fn rules_text(cli: &Cli) -> CliResult<String> {
    let formatter = match cli.formatter.as_deref() {
        Some(name) => Formatter::from_name(name)
            .ok_or_else(|| CliError::failure(Formatter::invalid_option_message()))?,
        None => Formatter::String,
    };
    if formatter == Formatter::Json {
        rules_json()
    } else {
        Ok(rules_table())
    }
}

fn rule_docs_url(name: &str) -> String {
    oxstyle_report::RuleMetadata::new(name, oxstyle_report::Fixable::No)
        .url
        .unwrap_or_default()
}

fn rules_json() -> CliResult<String> {
    let mut rules = all_rules().to_vec();
    rules.sort_unstable_by_key(|rule| rule.name);
    let values: Vec<_> = rules
        .into_iter()
        .map(|rule| {
            let mut object = serde_json::Map::new();
            object.insert("name".into(), serde_json::Value::String(rule.name.into()));
            object.insert(
                "category".into(),
                serde_json::Value::String(rule.category.as_str().into()),
            );
            object.insert(
                "fix".into(),
                serde_json::Value::String(rule.fix.as_str().into()),
            );
            object.insert(
                "recommended".into(),
                serde_json::Value::Bool(rule.recommended),
            );
            object.insert(
                "description".into(),
                serde_json::Value::String(rule.description.into()),
            );
            object.insert(
                "docs_url".into(),
                serde_json::Value::String(rule_docs_url(rule.name)),
            );
            serde_json::Value::Object(object)
        })
        .collect();
    serde_json::to_string_pretty(&values).map_err(CliError::failure)
}

fn rules_table() -> String {
    let rules = all_rules();
    let mut out = String::new();
    for (category, title, description) in [
        (
            RuleCategory::Correctness,
            "Correctness",
            "Rules that catch invalid, unknown, or broken CSS.",
        ),
        (
            RuleCategory::Suspicious,
            "Suspicious",
            "Rules that catch likely mistakes, overrides, or duplicates.",
        ),
        (
            RuleCategory::Style,
            "Style",
            "Rules that enforce stylistic conventions and notations.",
        ),
        (
            RuleCategory::Restriction,
            "Restriction",
            "Rules that restrict specific CSS features.",
        ),
    ] {
        let mut rows: Vec<_> = rules
            .iter()
            .filter(|rule| rule.category == category)
            .collect();
        rows.sort_unstable_by_key(|rule| rule.name);
        let _ = writeln!(out, "## {title} ({})\n", rows.len());
        let _ = writeln!(out, "{description}\n");
        let _ = writeln!(out, "| Rule name | Fix | Recommended | Docs |");
        let _ = writeln!(out, "| --- | --- | --- | --- |");
        for rule in rows {
            let recommended = if rule.recommended { "yes" } else { "no" };
            let _ = writeln!(
                out,
                "| {} | {} | {recommended} | {} |",
                rule.name,
                rule.fix.as_str(),
                rule_docs_url(rule.name)
            );
        }
        out.push('\n');
    }
    let recommended = rules.iter().filter(|rule| rule.recommended).count();
    let _ = writeln!(out, "Recommended: {recommended}");
    let _ = writeln!(out, "Total: {}", rules.len());
    out
}

fn debug_file_paths(cli: &Cli, cwd: &Path) -> CliResult<Vec<PathBuf>> {
    let ignore_cli = cli.no_ignore(IgnoreKind::Cli);
    let ignores = if ignore_cli {
        Ignores::without_ignore_files(cwd, &[], !cli.disable_default_ignores)?
    } else {
        Ignores::new(
            cwd,
            &cli.ignore_path,
            &cli.ignore_pattern,
            !cli.disable_default_ignores,
        )?
    };
    let inputs: Vec<PathBuf> = if cli.paths.is_empty() {
        vec![PathBuf::from(".")]
    } else {
        cli.paths.clone()
    };
    let globby_options = match cli.globby_options.as_deref() {
        Some(raw) => parse_globby_options(raw)?,
        None => oxstyle::GlobOptions::default(),
    };
    let matched = ignores.list_files_with_glob_options(&inputs, cwd, true, &globby_options)?;
    let config_basedir = cli.config_basedir.as_deref().map(|dir| absolute(cwd, dir));
    let mut pool = ConfigPool::with_config_basedir(
        cli.config.as_deref(),
        cwd,
        cli_patch(cli),
        config_basedir.as_deref(),
    );
    if cli.no_nested_config {
        pool = pool.without_nested_config();
    }
    let ignore_config = !cli.no_ignore(IgnoreKind::Config);
    let mut files = Vec::with_capacity(matched.len());
    for path in matched {
        let directory = path.parent().unwrap_or(cwd);
        if let Some(index) = pool.maybe_config_index(directory, &path)?
            && ignore_config
            && pool.configs()[index].is_ignored(&path)
        {
            continue;
        }
        if oxstyle::file_kind::FileKind::from_path(&path).is_some_and(|kind| kind.is_script()) {
            let enabled = pool
                .maybe_config_index(directory, &path)
                .ok()
                .flatten()
                .is_some_and(|index| pool.configs()[index].uses_css_in_js(&path));
            if !enabled {
                continue;
            }
        }
        files.push(path);
    }
    Ok(files)
}

fn debug_files_output(cwd: &Path, files: &[PathBuf]) -> String {
    let mut out = String::new();
    for path in files {
        let relative = path.strip_prefix(cwd).unwrap_or(path);
        out.push_str(&relative.to_string_lossy().replace('\\', "/"));
        out.push('\n');
    }
    out
}

fn debug_files(cli: &Cli) -> CliResult<Exit> {
    let cwd = std::env::current_dir().map_err(CliError::io)?;
    let files = debug_file_paths(cli, &cwd)?;
    write_stdout(&debug_files_output(&cwd, &files))?;
    Ok(Exit::Ok)
}

// `--print-config` accepts exactly one non-glob path and writes the resolved
// JSON config for it (or `null` when no config applies).
fn print_config(cli: &Cli) -> CliResult<Exit> {
    if cli.paths.len() != 1 {
        return Err(CliError::failure(
            "The --print-config option must be used with exactly one file path.",
        ));
    }
    let raw = cli.paths[0].to_string_lossy();
    if raw.contains(['*', '?', '[', ']', '{', '}', '(', ')']) {
        return Err(CliError::failure(
            "The --print-config option does not support globs.",
        ));
    }
    let cwd = std::env::current_dir().map_err(CliError::io)?;
    let file = absolute(&cwd, &cli.paths[0]);
    let config_basedir = cli.config_basedir.as_deref().map(|dir| absolute(&cwd, dir));
    let mut pool = ConfigPool::with_config_basedir(
        cli.config.as_deref(),
        &cwd,
        LintPatch::default(),
        config_basedir.as_deref(),
    );
    if cli.no_nested_config {
        pool = pool.without_nested_config();
    }
    let directory = file.parent().map_or_else(|| cwd.clone(), Path::to_path_buf);
    let value = match pool.maybe_config_index(&directory, &file)? {
        Some(index) => pool.configs()[index].config().print_value(&file),
        None => serde_json::Value::Null,
    };
    let text = serde_json::to_string_pretty(&value).map_err(CliError::failure)?;
    write_stdout(&text)?;
    Ok(Exit::Ok)
}

fn migrate_format(source: &Path, destination: Option<&Path>) -> MigrationFormat {
    let chosen = destination.unwrap_or(source);
    match chosen
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("jsonc") => MigrationFormat::Jsonc,
        Some("js" | "mjs" | "ts" | "mts") => MigrationFormat::Esm,
        Some("cjs" | "cts") => MigrationFormat::Cjs,
        _ => MigrationFormat::Json,
    }
}

fn migrate_config(cli: &Cli, path: &Path) -> CliResult<Exit> {
    let destination = cli.migrate_output.as_deref();
    if let Some(output) = destination
        && !cli.force
    {
        match fs::symlink_metadata(output) {
            Ok(_) => {
                return Err(CliError::failure(format!(
                    "{}: already exists; pass --force to overwrite",
                    output.display()
                )));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(CliError::io_path(output, error)),
        }
    }
    let migration =
        oxstyle::migrate_file(path, migrate_format(path, destination)).map_err(CliError::from)?;
    {
        let mut stderr = io::stderr().lock();
        for issue in &migration.issues {
            let _ = writeln!(
                stderr,
                "oxstyle: migrate: {}: {}: {}",
                issue.path,
                issue.kind.as_str(),
                issue.message
            );
        }
    }
    if let Some(output) = destination {
        if let Some(parent) = output
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            fs::create_dir_all(parent).map_err(|error| CliError::io_path(parent, error))?;
        }
        if cli.force {
            fs::write(output, migration.text.as_bytes())
                .map_err(|error| CliError::io_path(output, error))?;
        } else {
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(output)
                .map_err(|error| {
                    if error.kind() == io::ErrorKind::AlreadyExists {
                        CliError::failure(format!(
                            "{}: already exists; pass --force to overwrite",
                            output.display()
                        ))
                    } else {
                        CliError::io_path(output, error)
                    }
                })?;
            file.write_all(migration.text.as_bytes())
                .map_err(|error| CliError::io_path(output, error))?;
        }
    } else {
        write_stdout(&migration.text)?;
    }
    if migration.requires_review() {
        Ok(Exit::Review)
    } else {
        Ok(Exit::Ok)
    }
}

fn lint(mut cli: Cli) -> CliResult<Exit> {
    if cli.debug.contains(&DebugOption::Files) && cli.debug.contains(&DebugOption::Timings) {
        return Err(CliError::usage(
            "debug option 'files' cannot be combined with other debug options",
        ));
    }
    if cli.init {
        let cwd = std::env::current_dir().map_err(CliError::io)?;
        return init_config(&cwd);
    }
    if let Some(path) = cli.migrate.take() {
        return migrate_config(&cli, &path);
    }
    if cli.print_config {
        return print_config(&cli);
    }
    if cli.rules {
        return print_rules(&cli);
    }
    let globby_options = match cli.globby_options.as_deref() {
        Some(raw) => parse_globby_options(raw)?,
        None => oxstyle::GlobOptions::default(),
    };
    let suppress_all = cli.suppress.iter().any(String::is_empty);
    let suppress_rules: Vec<String> = cli
        .suppress
        .iter()
        .filter(|value| !value.is_empty())
        .cloned()
        .collect();
    if suppress_all && !suppress_rules.is_empty() {
        return Err(CliError::usage(
            "The --suppress and --suppress=<rule> options cannot be used together.",
        ));
    }
    let piped_stdin = !io::stdin().is_terminal();
    if (suppress_all || !suppress_rules.is_empty()) && cli.paths.is_empty() {
        return Err(CliError::usage(missing_suppression_paths_message(
            "The --suppress and --suppress=<rule> options",
            "require",
            piped_stdin,
        )));
    }
    if cli.prune_suppressions && (suppress_all || !suppress_rules.is_empty()) {
        return Err(CliError::usage(
            "The --prune-suppressions option cannot be combined with --suppress or --suppress=<rule>.",
        ));
    }
    if cli.prune_suppressions && cli.paths.is_empty() {
        return Err(CliError::usage(missing_suppression_paths_message(
            "The --prune-suppressions option",
            "requires",
            piped_stdin,
        )));
    }
    if let Some(name) = cli.custom_syntax.as_deref()
        && syntax_from_name(name).is_none()
    {
        return Err(
            ProjectError::Usage(UsageError::UnsupportedCustomSyntax(name.to_owned())).into(),
        );
    }
    if cli.lsp {
        return run_lsp(&cli);
    }
    if cli.debug.contains(&DebugOption::Files) {
        return debug_files(&cli);
    }
    if cli.paths.is_empty() && io::stdin().is_terminal() {
        if cli.stdin {
            return Err(CliError::failure("No piped input for --stdin"));
        }
        print_help();
        return Ok(Exit::Ok);
    }
    let cwd = std::env::current_dir().map_err(CliError::io)?;
    let config_basedir = cli.config_basedir.as_deref().map(|dir| absolute(&cwd, dir));
    let patch = cli_patch(&cli);
    let settings = lint_settings(&cli);
    let validate = cli.validate();
    let cache_choice = cli.cache_choice();
    let (input, stdin_source) = if cli.paths.is_empty() {
        // Decode like a file: invalid UTF-8 is replaced and a BOM is stripped, so a stray
        // byte on stdin does not abort the run and positions match the file case.
        let mut bytes = Vec::new();
        io::stdin().read_to_end(&mut bytes).map_err(CliError::io)?;
        let mut source = SourceText::from_bytes(bytes);
        let text = source.take_text();
        (
            RunInput::Code {
                text,
                filename: cli.stdin_filename.take(),
            },
            Some(source),
        )
    } else {
        (RunInput::Files(std::mem::take(&mut cli.paths)), None)
    };
    let overrides = RunOverrides {
        formatter: cli.formatter.take(),
        max_warnings: cli.max_warnings,
        allow_empty_input: cli.allow_empty_input.then_some(true),
        cache: match cache_choice {
            CacheChoice::Enabled => Some(true),
            CacheChoice::Disabled => Some(false),
            CacheChoice::Auto => None,
        },
        validate: Some(validate),
    };
    let ignore_cli = cli.no_ignore(IgnoreKind::Cli);
    let request = RunRequest {
        cwd,
        input,
        config: RunConfig::File {
            path: cli.config.take(),
            basedir: config_basedir,
        },
        patch,
        settings,
        overrides,
        default_formatter: Formatter::String,
        ignores: RunIgnores {
            paths: if ignore_cli {
                Vec::new()
            } else {
                std::mem::take(&mut cli.ignore_path)
            },
            patterns: if ignore_cli {
                Vec::new()
            } else {
                std::mem::take(&mut cli.ignore_pattern)
            },
            default_ignores: !cli.disable_default_ignores,
            ignore_files: !ignore_cli,
        },
        globby_options,
        suppressions: oxstyle::SuppressionOptions {
            all: suppress_all,
            location: cli.suppress_location.take(),
            rules: suppress_rules,
            prune: cli.prune_suppressions,
        },
        cache: RunCache {
            location: cli.cache_location.take(),
            strategy: cli.cache_strategy.take(),
        },
        disable_nested_config: cli.no_nested_config,
        abort_on_config_error: true,
    };
    let RunOutput {
        cwd,
        formatter,
        files,
        fixed_code,
        config_issues,
        suppressions_active,
        config_error_path,
        ..
    } = run_with_threads(&cli, request)?;
    report_config_issues(
        &config_issues,
        config_error_path.as_deref(),
        cli.silent,
        formatter,
    )?;
    if suppressions_active && !cli.silent && formats_prose(formatter) {
        writeln!(
            io::stderr(),
            "The suppressions feature is experimental.\nSee https://oxstyle.vercel.app/guide/cli for more information."
        )
        .map_err(CliError::io)?;
    }
    let mut code_printed = false;
    if let Some(fixed) = fixed_code {
        // Fixed stdin loses the BOM when decoded for linting; restore it for the
        // stdout stream just as file fixes preserve it.
        let fixed = match stdin_source {
            Some(source) if source.has_bom() => source.restore_bom(&fixed),
            _ => fixed,
        };
        write_stdout(&fixed)?;
        // The `code` of Stylelint counts only when it is not empty.
        code_printed = !fixed.is_empty();
    }
    let rule_timings = if cli.debug.contains(&DebugOption::Timings) {
        collect_rule_timings(&files)
    } else {
        Vec::new()
    };
    let report = if formatter == Formatter::Json {
        Report::from_run_files(files)
    } else {
        Report::from_run_files_without_config_issues(files)
    };
    // Stylelint's CLI only prints the notice and exits 2 when `--max-warnings` was
    // passed; a `maxWarnings` in the config still fills `maxWarningsExceeded` in the
    // Node API result, but the CLI ignores it.
    finish(
        &cli,
        &cwd,
        &report,
        code_printed,
        formatter,
        cli.max_warnings,
        &rule_timings,
    )
}

fn print_help() {
    let parser = cli().version_parser(long("version").short('v').help("Print the version"));
    if let Err(failure) = parser.run_inner(bpaf::Args::from(&["--help"]).set_name("oxstyle")) {
        failure.print_message(100);
    }
}

/// Runs the CLI and returns the process exit code.
pub fn run(args: impl IntoIterator<Item = OsString>) -> u8 {
    match Cli::try_parse_from(args) {
        Ok(cli) => match lint(cli) {
            Ok(exit) => exit.exit_code(),
            Err(failure) => {
                let _ = writeln!(io::stderr(), "{failure}");
                failure.exit_code()
            }
        },
        Err(error) => error.report(),
    }
}

#[cfg(test)]
mod tests;
