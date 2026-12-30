use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

use super::output::{has_output, max_warnings_exceeded_text, write_output_file};
use super::terminal::{ColorChoice, Terminal};
use super::{CacheChoice, Cli, FixMode, checked_formatter, lint_settings};
use oxstyle::RuleOverrideAction;
use oxstyle::{LintPatch, LoadedConfig};
use oxstyle_report::{
    Deprecation, Fixable, Formatter, InvalidOptionWarning, LintResult, ParseError, RenderContext,
    Report, RuleMetadata, Severity, Warning, WarningFix,
};
use serde_json::{Value, json};

fn lint_source(
    source: &str,
    path: Option<&Path>,
    config: &LoadedConfig,
    cli: &Cli,
) -> (Report, Option<String>) {
    let label = path.map_or_else(|| "<input css 1>".into(), |path| path.display().to_string());
    let linted = oxstyle::lint_source(source, path, config, lint_settings(cli));
    let fixed = linted.fixed.clone();
    let file = oxstyle::RunFile {
        source: label,
        linted: Some(linted),
        invalid_option_warnings: Vec::new(),
    };
    (Report::from_run_files_without_config_issues([file]), fixed)
}

fn loaded(config: Value) -> LoadedConfig {
    loaded_with(config, LintPatch::default())
}

fn loaded_with(config: Value, patch: LintPatch) -> LoadedConfig {
    LoadedConfig::from_json(config, &std::env::temp_dir(), patch).unwrap()
}

/// A terminal that is no tty, with Unicode symbols enabled.
fn terminal() -> Terminal {
    Terminal {
        stdout_is_tty: false,
        columns: RenderContext::DEFAULT_COLUMNS,
        hyperlinks: false,
        unicode: true,
    }
}

/// A plain render context with color disabled.
fn render_context(cwd: &Path) -> RenderContext<'_> {
    terminal().render_context(Some(cwd), cwd, false)
}

#[test]
fn cli_exit_codes_follow_error_kinds() {
    use super::error::CliError;
    use oxstyle::{
        CacheError, ConfigFailure, ErrorKind, IoError, LintError, ProjectError, UsageError,
    };

    let exit_code = |error: ProjectError| CliError::from(error).exit_code();
    assert_eq!(
        exit_code(ProjectError::Usage(UsageError::InvalidGlob("bad".into()))),
        64
    );
    assert_eq!(
        exit_code(ProjectError::Config(ConfigFailure::NoConfig {
            subject: PathBuf::from("a.css"),
        })),
        78
    );
    assert_eq!(
        exit_code(ProjectError::Io(IoError::from_source(
            std::io::Error::other("boom")
        ))),
        1
    );
    assert_eq!(
        exit_code(ProjectError::Lint(LintError::InvalidCacheStrategy(
            CacheError::UnsupportedStrategy("foo".into()),
        ))),
        1
    );
    assert_eq!(
        ProjectError::Lint(LintError::NoFilesMatched).kind(),
        ErrorKind::Lint
    );
}

#[test]
fn short_version_and_output_flags_match_stylelint() {
    for flag in ["-v", "--version"] {
        let error = Cli::try_parse_from(["oxstyle", flag])
            .err()
            .unwrap_or_else(|| panic!("{flag} stops parsing"));
        assert_eq!(error.kind(), clap::error::ErrorKind::DisplayVersion);
    }
    let cli = Cli::try_parse_from(["oxstyle"]).unwrap();
    assert_eq!(cli.output_file, None);
    for (flag, value) in [("-o", "short.txt"), ("--output-file", "long.txt")] {
        let cli = Cli::try_parse_from(["oxstyle", flag, value]).unwrap();
        assert_eq!(
            cli.output_file,
            Some(std::path::PathBuf::from(value)),
            "{flag}"
        );
    }
}

#[test]
fn cache_flags_parse_and_print_config_errors_match_stylelint() {
    let cli = Cli::try_parse_from(["oxstyle"]).unwrap();
    assert_eq!(cli.cache_choice(), CacheChoice::Auto);
    let cli = Cli::try_parse_from(["oxstyle", "--cache"]).unwrap();
    assert_eq!(cli.cache_choice(), CacheChoice::Enabled);
    let cli = Cli::try_parse_from(["oxstyle", "--no-cache"]).unwrap();
    assert_eq!(cli.cache_choice(), CacheChoice::Disabled);
    let cli = Cli::try_parse_from(["oxstyle", "--cache", "--no-cache"]).unwrap();
    assert_eq!(cli.cache_choice(), CacheChoice::Disabled);
    let cli = Cli::try_parse_from(["oxstyle", "--no-cache", "--cache"]).unwrap();
    assert_eq!(cli.cache_choice(), CacheChoice::Enabled);
    let cli = Cli::try_parse_from([
        "oxstyle",
        "--cache",
        "--cache-location",
        ".cache",
        "--cache-strategy",
        "content",
    ])
    .unwrap();
    assert_eq!(cli.cache_location.as_deref(), Some(".cache"));
    assert_eq!(cli.cache_strategy.as_deref(), Some("content"));

    let cli = Cli::try_parse_from(["oxstyle", "--print-config"]).unwrap();
    let error = super::print_config(&cli).unwrap_err();
    assert_eq!(
        error.to_string(),
        "The --print-config option must be used with exactly one file path."
    );
    let cli = Cli::try_parse_from(["oxstyle", "--print-config", "*.css"]).unwrap();
    let error = super::print_config(&cli).unwrap_err();
    assert_eq!(
        error.to_string(),
        "The --print-config option does not support globs."
    );
}

#[test]
fn project_analysis_flags_override_the_config() {
    let cli = Cli::try_parse_from(["oxstyle"]).unwrap();
    assert_eq!(super::cli_patch(&cli).project_analysis, None);
    let cli = Cli::try_parse_from(["oxstyle", "--project-analysis"]).unwrap();
    assert_eq!(super::cli_patch(&cli).project_analysis, Some(true));
    let cli = Cli::try_parse_from(["oxstyle", "--no-project-analysis"]).unwrap();
    assert_eq!(super::cli_patch(&cli).project_analysis, Some(false));
    let cli =
        Cli::try_parse_from(["oxstyle", "--project-analysis", "--no-project-analysis"]).unwrap();
    assert_eq!(super::cli_patch(&cli).project_analysis, Some(false));
    let cli =
        Cli::try_parse_from(["oxstyle", "--no-project-analysis", "--project-analysis"]).unwrap();
    assert_eq!(super::cli_patch(&cli).project_analysis, Some(true));
}

#[test]
fn no_nested_config_accepts_both_names() {
    let cli = Cli::try_parse_from(["oxstyle"]).unwrap();
    assert!(!cli.no_nested_config);
    for flag in ["--no-nested-config", "--disable-nested-config"] {
        let cli = Cli::try_parse_from(["oxstyle", flag]).unwrap();
        assert!(cli.no_nested_config, "{flag}");
    }
}

#[test]
fn builtin_formatters_are_accepted() {
    for name in [
        "agent",
        "checkstyle",
        "compact",
        "github",
        "gitlab",
        "json",
        "junit",
        "sarif",
        "string",
        "tap",
        "unix",
        "verbose",
    ] {
        let cli = Cli::try_parse_from(["oxstyle", "--formatter", name]).unwrap();
        assert!(format!("{:?}", checked_formatter(&cli).unwrap()).eq_ignore_ascii_case(name));
    }
    for name in ["text", "JSON", "nope", "unknown"] {
        assert!(
            checked_formatter(&Cli::try_parse_from(["oxstyle", "--formatter", name]).unwrap())
                .is_err(),
            "Expected formatter {name:?} to be rejected"
        );
    }
}

#[test]
fn rule_metadata_comes_from_the_rules_that_ran() {
    let config = loaded(json!({
        "rules": { "color-hex-length": "short", "color-no-hex": true }
    }));
    let cli = Cli::try_parse_from(["oxstyle"]).unwrap();
    let (report, _) = lint_source("a { color: #ffffff; }", None, &config, &cli);
    let metadata = report.rule_metadata();
    let mut names: Vec<&str> = metadata.keys().map(String::as_str).collect();
    names.sort_unstable();
    assert_eq!(names, ["color-hex-length", "color-no-hex"]);
    let short = &metadata["color-hex-length"];
    assert_eq!(
        short.url.as_deref(),
        Some("https://stylelint.io/user-guide/rules/color-hex-length/")
    );
    assert_eq!(short.fixable, Fixable::Yes);
    assert!(!short.deprecated);
    assert_eq!(metadata["color-no-hex"].fixable, Fixable::No);
}

#[test]
fn a_custom_url_is_put_on_the_warnings_of_its_rule_only() {
    // Stylelint copies the `url` secondary option of a rule to the warnings of that rule;
    // the warnings of other rules get none.
    let config = loaded(json!({
        "rules": {
            "color-hex-length": "short",
            "color-no-hex": [true, { "url": "https://example.com/hex" }]
        }
    }));
    let cli = Cli::try_parse_from(["oxstyle"]).unwrap();
    let (report, _) = lint_source("a { color: #ffffff; }", None, &config, &cli);
    let cwd = std::env::current_dir().unwrap();
    let text = report.render(Formatter::Json, &render_context(&cwd));
    let parsed: Value = serde_json::from_str(&text).unwrap();
    let warnings = parsed[0]["warnings"].as_array().unwrap();
    let url_of = |rule: &str| {
        warnings
            .iter()
            .find(|warning| warning["rule"] == rule)
            .map(|warning| warning["url"].clone())
    };
    assert_eq!(
        url_of("color-no-hex"),
        Some(json!("https://example.com/hex"))
    );
    assert_eq!(url_of("color-hex-length"), Some(Value::Null));
    // `url` is the last key of a warning, after `text`.
    assert!(
        text.contains(r#"(color-no-hex)","url":"https://example.com/hex"}"#),
        "{text}"
    );
}

#[test]
fn an_unknown_formatter_is_reported_without_a_stack_differs_from_stylelint() {
    let cli = Cli::try_parse_from(["oxstyle", "--formatter", "nope"]).unwrap();
    let message = checked_formatter(&cli).unwrap_err();
    assert_eq!(message, Formatter::invalid_option_message());
    assert!(!message.contains("\n    at "));
}

#[test]
fn the_verbose_formatter_reports_problems_fixed_like_stylelint() {
    let config = loaded(json!({ "rules": { "color-hex-length": "short" } }));
    let cli = Cli::try_parse_from(["oxstyle", "--fix"]).unwrap();
    let (report, fixed) = lint_source("a { color: #ffffff; }", None, &config, &cli);
    assert!(report.results()[0].autofixed);
    assert!(fixed.is_some());
    let cwd = std::env::current_dir().unwrap();
    let text = report.render(Formatter::Verbose, &render_context(&cwd));
    assert!(
        text.contains("1 problem fixed\n  color-hex-length: 1\n"),
        "{text}"
    );
}

#[test]
fn the_max_warnings_notice_branches_match_the_output() {
    for (found, max, colored, eol, expected) in [
        (
            5,
            3,
            false,
            "\n",
            "\nMax warnings exceeded: 5 found. 3 allowed\n\n",
        ),
        (
            1,
            0,
            false,
            "\r\n",
            "\r\nMax warnings exceeded: 1 found. 0 allowed\r\n\r\n",
        ),
        (
            5,
            3,
            true,
            "\n",
            "\n\u{1b}[31mMax warnings exceeded: \u{1b}[39m5 found. \u{1b}[2m3 allowed\n\n\u{1b}[22m",
        ),
        (
            1,
            0,
            true,
            "\r\n",
            "\r\n\u{1b}[31mMax warnings exceeded: \u{1b}[39m1 found. \u{1b}[2m0 allowed\r\n\r\n\u{1b}[22m",
        ),
    ] {
        assert_eq!(
            max_warnings_exceeded_text(found, max, colored, eol),
            expected
        );
    }
}

#[test]
fn the_output_file_gets_the_report_without_control_sequences_in_new_directories() {
    assert!(has_output("", true));
    assert!(has_output("report", false));
    assert!(has_output("report", true));
    assert!(!has_output("", false));
    let dir = std::env::temp_dir().join(format!("oxstyle-output-file-{}", std::process::id()));
    let path = dir.join("nested").join("report.txt");
    write_output_file(&path, "\u{1b}[31mred\u{1b}[39m text\n").unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "red text\n");
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn json_formatter_serializes_public_warning_fields_without_edit_data() {
    let cwd = Path::new("project");
    let cli = Cli::try_parse_from(["oxstyle", "--formatter", "json"]).unwrap();
    let config = loaded(json!({"rules": {"color-hex-length": "short"}}));
    let linted = oxstyle::lint_source("a { color: #ffffff; }", None, &config, lint_settings(&cli));
    assert!(linted.warnings[0].fix.is_some());
    let report = Report::from_run_files_without_config_issues([oxstyle::RunFile {
        source: "<input css 1>".into(),
        linted: Some(linted),
        invalid_option_warnings: Vec::new(),
    }]);
    let output = report.render(checked_formatter(&cli).unwrap(), &render_context(cwd));
    // `JSON.stringify` output: no trailing newline, no `ignored`/`autofixed` unless true.
    assert!(!output.ends_with('\n'));
    assert_eq!(
        output,
        r##"[{"source":"<input css 1>","deprecations":[],"invalidOptionWarnings":[],"parseErrors":[],"errored":true,"warnings":[{"line":1,"column":12,"endLine":1,"endColumn":19,"rule":"color-hex-length","severity":"error","text":"Expected \"#ffffff\" to be \"#fff\" (color-hex-length)"}]}]"##
    );
}

#[test]
fn compute_edit_info_adds_fix_to_json_output() {
    let cwd = Path::new("project");
    let cli =
        Cli::try_parse_from(["oxstyle", "--formatter", "json", "--compute-edit-info"]).unwrap();
    let config = loaded_with(
        json!({"rules": {"color-hex-length": "short"}}),
        super::cli_patch(&cli),
    );
    let source = "a { color: #ffffff; }";
    let (report, _) = lint_source(source, None, &config, &cli);
    let output = report.render(checked_formatter(&cli).unwrap(), &render_context(cwd));
    let value: Value = serde_json::from_str(&output).unwrap();
    let fix = &value[0]["warnings"][0]["fix"];
    let start = fix["range"][0].as_u64().unwrap() as usize;
    let end = fix["range"][1].as_u64().unwrap() as usize;
    let mut fixed = source.to_owned();
    fixed.replace_range(start..end, fix["text"].as_str().unwrap());
    assert_eq!(fixed, "a { color: #fff; }");
}

#[test]
fn fix_flag_parses_modes() {
    let mode = |args: &[&str]| Cli::try_parse_from(args).unwrap().fix_mode();
    assert_eq!(mode(&["oxstyle"]), None);
    assert_eq!(mode(&["oxstyle", "--fix"]), Some(FixMode::Strict));
    assert_eq!(mode(&["oxstyle", "--fix=strict"]), Some(FixMode::Strict));
    assert_eq!(mode(&["oxstyle", "--fix=lax"]), Some(FixMode::Lax));
    assert!(Cli::try_parse_from(["oxstyle", "--fix=bogus"]).is_err());
    // A bare `--fix` does not swallow the following path.
    let cli = Cli::try_parse_from(["oxstyle", "--fix", "a.css"]).unwrap();
    assert_eq!(cli.fix_mode(), Some(FixMode::Strict));
    assert_eq!(cli.paths, [std::path::PathBuf::from("a.css")]);
}

#[test]
fn fix_suggestions_flag_implies_fixing_and_composes_with_fix_modes() {
    let settings = |args: &[&str]| lint_settings(&Cli::try_parse_from(args).unwrap());
    let plain = settings(&["oxstyle"]);
    assert_eq!(plain.fix, None);
    assert!(!plain.fix_suggestions);

    let safe = settings(&["oxstyle", "--fix"]);
    assert_eq!(safe.fix, Some(FixMode::Strict));
    assert!(!safe.fix_suggestions);

    let suggestions = settings(&["oxstyle", "--fix-suggestions"]);
    assert_eq!(suggestions.fix, Some(FixMode::Strict));
    assert!(suggestions.fix_suggestions);

    let lax = settings(&["oxstyle", "--fix=lax", "--fix-suggestions"]);
    assert_eq!(lax.fix, Some(FixMode::Lax));
    assert!(lax.fix_suggestions);

    // The flag does not swallow the following path.
    let cli = Cli::try_parse_from(["oxstyle", "--fix-suggestions", "a.css"]).unwrap();
    assert!(cli.fix_suggestions);
    assert_eq!(cli.paths, [PathBuf::from("a.css")]);

    // `--compute-edit-info` stays ignored while fixing, as with `--fix`.
    let cli = Cli::try_parse_from(["oxstyle", "--fix-suggestions", "--compute-edit-info"]).unwrap();
    let config = loaded(json!({"rules": {"color-hex-length": "short"}}));
    let (report, fixed) = lint_source("a { color: #ffffff; }", None, &config, &cli);
    assert_eq!(fixed.as_deref(), Some("a { color: #fff; }"));
    assert!(report.results()[0].warnings.is_empty());
}

#[test]
fn fix_applies_safe_fixes_to_the_text() {
    let cli = Cli::try_parse_from(["oxstyle", "--fix=lax"]).unwrap();
    let config = loaded(json!({"rules": {"color-hex-length": "short"}}));
    let (report, fixed) = lint_source("a { color: #ffffff; }", None, &config, &cli);
    assert_eq!(fixed.as_deref(), Some("a { color: #fff; }"));
    assert!(report.results()[0].autofixed);
    assert!(
        report.results()[0]
            .warnings
            .iter()
            .all(|warning| warning.fix.is_none())
    );
}

#[test]
fn lax_fix_recovers_syntax_errors_like_safe_parse() {
    let cli = Cli::try_parse_from(["oxstyle", "--fix=lax"]).unwrap();
    let config = loaded(json!({"rules": {"length-zero-no-unit": true}}));
    let (report, fixed) = lint_source("a { top: 0px } a {", None, &config, &cli);
    assert_eq!(fixed.as_deref(), Some("a { top: 0 } a {}"));
    assert!(report.results()[0].autofixed);
    assert!(report.results()[0].warnings.is_empty());

    let (report, fixed) = lint_source("// comment", None, &config, &cli);
    assert_eq!(fixed.as_deref(), Some("// comment"));
    assert!(!report.results()[0].autofixed);
    assert!(report.results()[0].warnings.is_empty());

    let config_empty = loaded(json!({"rules": {"block-no-empty": true}}));
    let (report, fixed) = lint_source("a {", None, &config_empty, &cli);
    assert_eq!(fixed.as_deref(), Some("a {}"));
    assert_eq!(report.results()[0].warnings.len(), 1);
    assert_eq!(
        report.results()[0].warnings[0].rule.as_deref(),
        Some("block-no-empty")
    );
    assert_eq!(report.results()[0].warnings[0].line, Some(1));
    assert_eq!(report.results()[0].warnings[0].column, Some(3));

    let (report, fixed) = lint_source("a { color: red; /* unclosed", None, &config, &cli);
    assert_eq!(fixed.as_deref(), Some("a { color: red; /* unclosed*/}"));
    assert!(report.results()[0].warnings.is_empty());

    let (report, fixed) = lint_source("a { color: red } } b { top: 0px; }", None, &config, &cli);
    assert_eq!(fixed.as_deref(), Some("a { color: red } b { top: 0; } }"));
    assert!(report.results()[0].warnings.is_empty());
}

#[test]
fn disable_flags_reach_the_lint_run() {
    let cli = Cli::try_parse_from([
        "oxstyle",
        "--report-needless-disables",
        "--report-unscoped-disables",
    ])
    .unwrap();
    let config = loaded_with(
        json!({"rules": {"block-no-empty": true}}),
        super::cli_patch(&cli),
    );
    let source = "/* stylelint-disable */\na { color: red; }\n";
    let (report, _) = lint_source(source, None, &config, &cli);
    let rules: Vec<_> = report.results()[0]
        .warnings
        .iter()
        .map(|warning| warning.rule.as_deref())
        .collect();
    assert!(rules.contains(&Some("--report-needless-disables")));
    assert!(rules.contains(&Some("--report-unscoped-disables")));
}

#[test]
fn a_false_flag_leaves_the_configured_report_alone() {
    let cli = Cli::try_parse_from(["oxstyle"]).unwrap();
    let patch = super::cli_patch(&cli);
    assert!(
        patch.report_needless_disables.is_none(),
        "an absent flag must not patch the configured value"
    );
    let config = loaded_with(
        json!({"rules": {"block-no-empty": true}, "reportNeedlessDisables": true}),
        patch,
    );
    let source = "/* stylelint-disable */\na { color: red; }\n";
    let (report, _) = lint_source(source, None, &config, &cli);
    assert!(
        report.results()[0]
            .warnings
            .iter()
            .any(|warning| warning.rule.as_deref() == Some("--report-needless-disables"))
    );
}

#[test]
fn a_true_flag_replaces_the_configured_report_as_a_whole() {
    let cli = Cli::try_parse_from(["oxstyle", "--report-needless-disables"]).unwrap();
    let config_json = json!({
        "rules": {"block-no-empty": true},
        "reportNeedlessDisables": [true, {"except": ["block-no-empty"]}],
    });
    let source = "/* stylelint-disable block-no-empty */\na { color: red; }\n";
    let reports_needless = |patch: LintPatch| {
        let config = loaded_with(config_json.clone(), patch);
        let (report, _) = lint_source(source, None, &config, &cli);
        report.results()[0]
            .warnings
            .iter()
            .any(|warning| warning.rule.as_deref() == Some("--report-needless-disables"))
    };
    assert!(!reports_needless(LintPatch::default()));
    let patch = super::cli_patch(&cli);
    assert!(patch.report_needless_disables.is_some());
    assert!(reports_needless(patch));
}

#[test]
fn report_disable_severity_parses_error_and_warning_and_rejects_other_values() {
    let cli = Cli::try_parse_from(["oxstyle", "--report-disable-severity", "error"]).unwrap();
    assert_eq!(
        cli.report_disable_severity,
        Some(super::ReportSeverityArg::Error)
    );
    let cli = Cli::try_parse_from(["oxstyle", "--report-disable-severity", "warning"]).unwrap();
    assert_eq!(
        cli.report_disable_severity,
        Some(super::ReportSeverityArg::Warning)
    );

    let error = Cli::try_parse_from(["oxstyle", "--report-disable-severity", "loud"])
        .err()
        .expect("invalid severity is rejected");
    assert_eq!(error.kind(), clap::error::ErrorKind::InvalidValue);
    assert!(Cli::try_parse_from(["oxstyle", "--report-disable-severity"]).is_err());
}

#[test]
fn cli_report_severity_applies_to_every_report_check() {
    let cli = Cli::try_parse_from([
        "oxstyle",
        "--report-needless-disables",
        "--report-invalid-scope-disables",
        "--report-descriptionless-disables",
        "--report-unscoped-disables",
        "--report-disable-severity",
        "warning",
    ])
    .unwrap();
    let config = loaded_with(
        json!({"rules": {"block-no-empty": true}}),
        super::cli_patch(&cli),
    );
    let source = "/* stylelint-disable block-no-empty */\n/* stylelint-disable unknown-rule */\n/* stylelint-disable */\na { color: red; }\n";
    let (report, _) = lint_source(source, None, &config, &cli);
    let warnings = &report.results()[0].warnings;
    for rule in [
        "--report-needless-disables",
        "--report-invalid-scope-disables",
        "--report-descriptionless-disables",
        "--report-unscoped-disables",
    ] {
        assert!(
            warnings
                .iter()
                .any(|warning| warning.rule.as_deref() == Some(rule)),
            "missing {rule}: {warnings:?}"
        );
    }
    assert!(
        warnings
            .iter()
            .all(|warning| warning.severity == Some(Severity::Warning)),
        "{warnings:?}"
    );
}

fn report_severity(cli_args: &[&str], config: Value, source: &str, rule: &str) -> Option<Severity> {
    let cli = Cli::try_parse_from(cli_args).unwrap();
    let patched = loaded_with(config, super::cli_patch(&cli));
    let (report, _) = lint_source(source, None, &patched, &cli);
    report.results()[0]
        .warnings
        .iter()
        .find(|warning| warning.rule.as_deref() == Some(rule))
        .and_then(|warning| warning.severity.clone())
}

#[test]
fn cli_report_severity_overrides_config_and_default_severity() {
    let needless_source = "/* stylelint-disable block-no-empty */\na { color: red; }\n";
    let needless = "--report-needless-disables";
    let warning_config = json!({
        "rules": {"block-no-empty": true},
        "reportNeedlessDisables": [true, {"severity": "warning"}],
    });
    let error_config = json!({
        "rules": {"block-no-empty": true},
        "reportNeedlessDisables": [true, {"severity": "error"}],
    });
    let default_warning_config = json!({
        "rules": {"block-no-empty": true},
        "defaultSeverity": "warning",
        "reportNeedlessDisables": true,
    });

    assert_eq!(
        report_severity(
            &["oxstyle"],
            warning_config.clone(),
            needless_source,
            needless
        ),
        Some(Severity::Warning)
    );
    assert_eq!(
        report_severity(
            &["oxstyle", "--report-disable-severity", "error"],
            warning_config,
            needless_source,
            needless
        ),
        Some(Severity::Error)
    );
    assert_eq!(
        report_severity(
            &["oxstyle", "--report-disable-severity", "warning"],
            error_config,
            needless_source,
            needless
        ),
        Some(Severity::Warning)
    );
    assert_eq!(
        report_severity(
            &["oxstyle"],
            default_warning_config.clone(),
            needless_source,
            needless
        ),
        Some(Severity::Warning)
    );
    assert_eq!(
        report_severity(
            &["oxstyle", "--report-disable-severity", "error"],
            default_warning_config,
            needless_source,
            needless
        ),
        Some(Severity::Error)
    );
}

#[test]
fn cli_report_severity_keeps_config_enabled_except_and_disabled_settings() {
    let source = "/* stylelint-disable block-no-empty */\na { color: red; }\n";
    let needless = "--report-needless-disables";
    let except_config = json!({
        "rules": {"block-no-empty": true},
        "reportNeedlessDisables": [true, {"except": ["block-no-empty"]}],
    });
    assert_eq!(
        report_severity(
            &["oxstyle", "--report-disable-severity", "warning"],
            except_config,
            source,
            needless
        ),
        None
    );

    let disabled_config = json!({
        "rules": {"block-no-empty": true},
        "reportNeedlessDisables": false,
        "defaultSeverity": "warning",
    });
    assert_eq!(
        report_severity(
            &["oxstyle", "--report-disable-severity", "error"],
            disabled_config,
            source,
            needless
        ),
        None
    );

    let unset_config = json!({"rules": {"block-no-empty": true}});
    assert_eq!(
        report_severity(
            &["oxstyle", "--report-disable-severity", "warning"],
            unset_config,
            source,
            needless
        ),
        None
    );
}

#[test]
fn cli_report_flag_with_severity_enables_the_report_and_replaces_config_options() {
    let source = "/* stylelint-disable block-no-empty */\na { color: red; }\n";
    let config = json!({
        "rules": {"block-no-empty": true},
        "reportNeedlessDisables": [true, {"except": ["block-no-empty"], "severity": "error"}],
    });
    assert_eq!(
        report_severity(
            &["oxstyle"],
            config.clone(),
            source,
            "--report-needless-disables"
        ),
        None
    );
    assert_eq!(
        report_severity(
            &[
                "oxstyle",
                "--report-needless-disables",
                "--report-disable-severity",
                "warning",
            ],
            config,
            source,
            "--report-needless-disables"
        ),
        Some(Severity::Warning)
    );
}

#[test]
fn unchanged_defaults_keep_error_and_default_severity_fallback() {
    let source = "/* stylelint-disable block-no-empty */\na { color: red; }\n";
    let needless = "--report-needless-disables";
    let config = json!({"rules": {"block-no-empty": true}});
    assert_eq!(
        report_severity(
            &["oxstyle", "--report-needless-disables"],
            config.clone(),
            source,
            needless
        ),
        Some(Severity::Error)
    );
    let default_warning = json!({
        "rules": {"block-no-empty": true},
        "defaultSeverity": "warning",
    });
    assert_eq!(
        report_severity(
            &["oxstyle", "--report-needless-disables"],
            default_warning,
            source,
            needless
        ),
        Some(Severity::Warning)
    );
}

#[test]
fn colour_and_validate_flags_parse() {
    assert!(Cli::try_parse_from(["oxstyle", "--color", "--no-color"]).is_err());
    let cli = Cli::try_parse_from(["oxstyle", "--no-color"]).unwrap();
    assert_eq!(cli.color_flag(), ColorChoice::Never);
    let cli = Cli::try_parse_from(["oxstyle", "--color"]).unwrap();
    assert_eq!(cli.color_flag(), ColorChoice::Always);
    let cli = Cli::try_parse_from(["oxstyle"]).unwrap();
    assert_eq!(cli.color_flag(), ColorChoice::Auto);
    assert!(cli.validate());

    let cli = Cli::try_parse_from(["oxstyle", "--no-validate", "--validate"]).unwrap();
    assert!(cli.validate());
    let cli = Cli::try_parse_from(["oxstyle", "--validate", "--no-validate"]).unwrap();
    assert!(!cli.validate());
    let cli = Cli::try_parse_from(["oxstyle", "--no-validate"]).unwrap();
    assert!(!cli.validate());
}

#[test]
fn custom_syntax_overrides_the_extension() {
    let cli = Cli::try_parse_from(["oxstyle", "--custom-syntax", "postcss-scss"]).unwrap();
    let config = loaded(json!({"rules": {"block-no-empty": true}}));
    let (report, _) = lint_source("a { b { } }", None, &config, &cli);
    let warnings = &report.results()[0].warnings;
    assert!(
        warnings
            .iter()
            .any(|warning| warning.rule.as_deref() == Some("block-no-empty")),
        "the nested empty block is reported: {warnings:?}"
    );
    assert!(
        warnings
            .iter()
            .all(|warning| warning.rule.as_deref() != Some("CssSyntaxError")),
        "{warnings:?}"
    );
}

#[test]
fn css_in_js_config_lints_and_fixes_typescript_files() {
    let config = loaded(json!({
        "cssInJs": { "callees": ["styled", "styled.*"] },
        "rules": { "color-no-hex": true }
    }));
    let cli = Cli::try_parse_from(["oxstyle"]).unwrap();
    let source = "const Button = styled.button`\n  color: #fff;\n  padding: ${x}px;\n`;";
    let (report, _) = lint_source(source, Some(Path::new("Button.tsx")), &config, &cli);
    let warnings = &report.results()[0].warnings;
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_eq!(warnings[0].rule.as_deref(), Some("color-no-hex"));
    assert_eq!((warnings[0].line, warnings[0].column), (Some(2), Some(10)));

    let fix_cli = Cli::try_parse_from(["oxstyle", "--fix"]).unwrap();
    let fix_config = loaded(json!({
        "cssInJs": { "callees": ["styled.*"] },
        "rules": { "color-hex-length": "short" }
    }));
    let source = "const Button = styled.button`\n  color: #ffffff;\n  padding: ${x}px;\n`;";
    let (report, fixed) = lint_source(source, Some(Path::new("Button.tsx")), &fix_config, &fix_cli);
    assert!(report.results()[0].autofixed);
    assert_eq!(
        fixed.as_deref(),
        Some("const Button = styled.button`\n  color: #fff;\n  padding: ${x}px;\n`;")
    );
}

#[test]
fn rule_filters_preserve_order_and_override_rules() {
    let cli = Cli::try_parse_from([
        "oxstyle",
        "-A",
        "all",
        "-D",
        "block-no-empty",
        "-W",
        "color-hex-length",
        "--allow",
        "suspicious",
    ])
    .unwrap();
    let filters: Vec<_> = cli
        .rule_filters
        .iter()
        .map(|filter| (filter.action, filter.target.as_str()))
        .collect();
    assert_eq!(
        filters,
        [
            (RuleOverrideAction::Allow, "all"),
            (RuleOverrideAction::Deny, "block-no-empty"),
            (RuleOverrideAction::Warn, "color-hex-length"),
            (RuleOverrideAction::Allow, "suspicious"),
        ]
    );

    let cli = Cli::try_parse_from(["oxstyle", "-A", "all", "-D", "block-no-empty"]).unwrap();
    let config = loaded_with(
        json!({"rules": {"color-no-invalid-hex": true}}),
        super::cli_patch(&cli),
    );
    let (report, _) = lint_source("a { color: #12; } b {}", None, &config, &cli);
    let warnings = &report.results()[0].warnings;
    assert!(
        warnings
            .iter()
            .all(|warning| warning.rule.as_deref() != Some("color-no-invalid-hex")),
        "{warnings:?}"
    );
    assert!(
        warnings
            .iter()
            .any(|warning| warning.rule.as_deref() == Some("block-no-empty")
                && warning.severity == Some(Severity::Error)),
        "{warnings:?}"
    );

    let cli =
        Cli::try_parse_from(["oxstyle", "-D", "block-no-empty", "-A", "block-no-empty"]).unwrap();
    let config = loaded_with(json!({}), super::cli_patch(&cli));
    let (report, _) = lint_source("a {}", None, &config, &cli);
    assert!(report.results()[0].warnings.is_empty());

    let cli = Cli::try_parse_from(["oxstyle", "-W", "block-no-empty"]).unwrap();
    let config = loaded_with(json!({}), super::cli_patch(&cli));
    let (report, _) = lint_source("a {}", None, &config, &cli);
    assert_eq!(
        report.results()[0].warnings[0].severity,
        Some(Severity::Warning)
    );
}

#[test]
fn no_ignore_kinds_and_warning_flags_parse() {
    let cli = Cli::try_parse_from(["oxstyle", "--no-ignore", "a.css"]).unwrap();
    assert_eq!(cli.no_ignore, [super::IgnoreKind::All]);
    assert_eq!(cli.paths, [PathBuf::from("a.css")]);
    let cli = Cli::try_parse_from(["oxstyle", "--no-ignore=cli,config"]).unwrap();
    assert_eq!(
        cli.no_ignore,
        [super::IgnoreKind::Cli, super::IgnoreKind::Config]
    );
    let cli =
        Cli::try_parse_from(["oxstyle", "--threads", "2", "--silent", "--deny-warnings"]).unwrap();
    assert_eq!(cli.threads, Some(2));
    assert!(cli.silent);
    assert!(cli.deny_warnings);
}

struct TempDir(PathBuf);

static TEMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

impl TempDir {
    fn new(name: &str) -> Self {
        let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("oxstyle-cli-{}-{name}-{id}", std::process::id()));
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

#[test]
fn init_creates_starter_config_and_preserves_existing_configs() {
    let dir = TempDir::new("init");
    assert_eq!(super::init_config(dir.path()).unwrap(), super::Exit::Ok);
    let path = dir.path().join(".oxstylerc.json");
    let text = fs::read_to_string(&path).unwrap();
    let value: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        value["$schema"],
        "./node_modules/oxstyle/configuration_schema.json"
    );
    assert_eq!(value["extends"], json!(["oxstyle:recommended"]));
    assert_eq!(value["rules"], json!({}));

    let error = super::init_config(dir.path()).unwrap_err();
    assert_eq!(
        error.to_string(),
        "Oxstyle config file already exists.\nRemove it and re-run."
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), text);

    for name in oxstyle::CONFIG_FILE_NAMES {
        let dir = TempDir::new("init-existing");
        let existing = dir.path().join(name);
        if *name == "oxstyle.config.ts" {
            fs::create_dir(&existing).unwrap();
        } else {
            fs::write(&existing, "custom").unwrap();
        }
        let error = super::create_init_config(dir.path()).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists, "{name}");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1, "{name}");
        if existing.is_file() {
            assert_eq!(fs::read_to_string(&existing).unwrap(), "custom");
        }
    }
}

#[test]
fn init_handles_missing_directories_and_parent_configs() {
    let dir = TempDir::new("init-missing");
    let missing = dir.path().join("missing");
    let error = super::init_config(&missing).unwrap_err();
    assert_eq!(error.to_string(), "Failed to create configuration file");
    assert!(!missing.exists());

    let parent = TempDir::new("init-child");
    fs::write(parent.path().join(".oxstylerc.json"), r#"{"rules":{}}"#).unwrap();
    let child = parent.path().join("child");
    fs::create_dir(&child).unwrap();
    assert_eq!(super::init_config(&child).unwrap(), super::Exit::Ok);
    assert!(child.join(".oxstylerc.json").is_file());
}

#[test]
fn rules_lists_metadata_as_json_and_markdown() {
    let cli = Cli::try_parse_from(["oxstyle", "--rules", "--format", "json"]).unwrap();
    assert!(cli.rules);
    assert_eq!(cli.formatter.as_deref(), Some("json"));
    let text = super::rules_text(&cli).unwrap();
    let parsed: Value = serde_json::from_str(&text).unwrap();
    let rules = parsed.as_array().unwrap();
    assert_eq!(rules.len(), oxstyle::rules::all_rules().len());
    assert!(rules.len() > 300);
    let names: Vec<&str> = rules
        .iter()
        .map(|rule| rule["name"].as_str().unwrap())
        .collect();
    assert!(names.windows(2).all(|pair| pair[0] < pair[1]));
    let rule = rules
        .iter()
        .find(|rule| rule["name"] == "color-no-invalid-hex")
        .unwrap();
    assert_eq!(rule["category"], "correctness");
    assert_eq!(rule["fix"], "none");
    assert_eq!(rule["recommended"], true);
    assert_eq!(
        rule["docs_url"],
        "https://stylelint.io/user-guide/rules/color-no-invalid-hex/"
    );
    let fixable = rules
        .iter()
        .find(|rule| rule["name"] == "color-hex-length")
        .unwrap();
    assert_eq!(fixable["category"], "style");
    assert_eq!(fixable["fix"], "fixable");

    let cli = Cli::try_parse_from(["oxstyle", "--rules"]).unwrap();
    let table = super::rules_text(&cli).unwrap();
    assert!(table.contains("## Correctness ("), "{table}");
    assert!(
        table.contains(
            "| color-no-invalid-hex | none | yes | https://stylelint.io/user-guide/rules/color-no-invalid-hex/ |"
        ),
        "{table}"
    );
    let recommended = oxstyle::rules::all_rules()
        .iter()
        .filter(|rule| rule.recommended)
        .count();
    assert!(
        table.ends_with(&format!(
            "Recommended: {recommended}\nTotal: {}\n",
            oxstyle::rules::all_rules().len()
        )),
        "{table}"
    );

    let cli = Cli::try_parse_from(["oxstyle", "--rules", "--formatter", "nope"]).unwrap();
    assert_eq!(
        super::rules_text(&cli).unwrap_err().to_string(),
        Formatter::invalid_option_message()
    );
}

#[test]
fn debug_files_lists_resolved_paths_after_ignores_and_config_ignores() {
    let dir = TempDir::new("debug-files");
    for file in [
        "a.css",
        "ignored.css",
        "config-ignored.css",
        "sub/e.scss",
        "node_modules/c.css",
        "readme.txt",
    ] {
        let path = dir.path().join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "").unwrap();
    }
    fs::write(dir.path().join(".oxstyleignore"), "ignored.css\n").unwrap();
    fs::write(
        dir.path().join(".oxstylerc.json"),
        r#"{"ignoreFiles":["config-ignored.css"]}"#,
    )
    .unwrap();

    let cli = Cli::try_parse_from(["oxstyle", "--debug=files", "."]).unwrap();
    let files = super::debug_file_paths(&cli, dir.path()).unwrap();
    assert_eq!(
        super::debug_files_output(dir.path(), &files),
        "a.css\nsub/e.scss\n"
    );

    let cli = Cli::try_parse_from(["oxstyle", "--debug=files", "--disable-default-ignores", "."])
        .unwrap();
    let files = super::debug_file_paths(&cli, dir.path()).unwrap();
    let output = super::debug_files_output(dir.path(), &files);
    assert!(output.contains("node_modules/c.css\n"), "{output}");

    let cli = Cli::try_parse_from(["oxstyle", "--debug=files", "*.nope"]).unwrap();
    let files = super::debug_file_paths(&cli, dir.path()).unwrap();
    assert!(files.is_empty());

    let cli = Cli::try_parse_from(["oxstyle", "--debug=files", "--no-ignore=config", "."]).unwrap();
    let files = super::debug_file_paths(&cli, dir.path()).unwrap();
    let output = super::debug_files_output(dir.path(), &files);
    assert!(output.contains("config-ignored.css\n"), "{output}");

    let cli = Cli::try_parse_from(["oxstyle", "--debug=files", "--no-ignore=cli", "."]).unwrap();
    let files = super::debug_file_paths(&cli, dir.path()).unwrap();
    let output = super::debug_files_output(dir.path(), &files);
    assert!(output.contains("ignored.css\n"), "{output}");
}

#[test]
fn cli_error_constructors_map_to_messages_and_exit_codes() {
    use oxstyle::ResolveError;

    use super::error::CliError;

    let failure = CliError::failure("boom");
    assert_eq!(failure.exit_code(), 1);
    assert_eq!(failure.to_string(), "boom");
    let error: &dyn std::error::Error = &failure;
    assert!(error.source().is_none());

    let usage = CliError::usage("bad flag");
    assert_eq!(usage.exit_code(), 64);
    assert_eq!(usage.to_string(), "bad flag");

    let config = CliError::config(ResolveError::IgnoreFiles("bad ignore".into()));
    assert_eq!(config.exit_code(), 78);
    assert_eq!(config.to_string(), "bad ignore");
    let resolved = CliError::from(ResolveError::IgnoreFiles("broken".into()));
    assert_eq!(resolved.exit_code(), 78);
    assert_eq!(resolved.to_string(), "broken");

    let io = CliError::io(std::io::Error::new(std::io::ErrorKind::NotFound, "missing"));
    assert_eq!(io.exit_code(), 1);
    assert_eq!(io.to_string(), "missing");
    let path = CliError::io_path(Path::new("x.css"), std::io::Error::other("denied"));
    assert_eq!(path.exit_code(), 1);
    assert_eq!(path.to_string(), "x.css: denied");
}

#[test]
fn output_file_reports_directory_creation_and_write_errors() {
    let dir = TempDir::new("output-errors");
    let blocker = dir.path().join("blocker");
    fs::write(&blocker, "x").unwrap();
    let create_error =
        write_output_file(&blocker.join("nested").join("report.txt"), "x").unwrap_err();
    assert_eq!(create_error.exit_code(), 1);
    assert!(
        create_error
            .to_string()
            .starts_with(&blocker.join("nested").display().to_string()),
        "{create_error}"
    );

    let output_dir = dir.path().join("outdir");
    fs::create_dir(&output_dir).unwrap();
    let write_error = write_output_file(&output_dir, "x").unwrap_err();
    assert_eq!(write_error.exit_code(), 1);
    assert!(
        write_error
            .to_string()
            .starts_with(&output_dir.display().to_string()),
        "{write_error}"
    );
}

#[test]
fn rule_timings_merge_sort_and_render() {
    use std::time::Duration;

    use oxstyle::{Linted, RuleTiming, RunFile};

    let timing = |rule: &str, millis: u64, calls: usize| RuleTiming {
        rule: rule.to_owned(),
        duration: Duration::from_millis(millis),
        calls,
    };
    let file = |timings: Vec<RuleTiming>| RunFile {
        source: "a.css".into(),
        linted: Some(Linted {
            rule_timings: timings,
            ..Linted::cached()
        }),
        invalid_option_warnings: Vec::new(),
    };
    let ignored = RunFile {
        source: "ignored.css".into(),
        linted: None,
        invalid_option_warnings: Vec::new(),
    };
    let files = [
        ignored,
        file(vec![timing("b", 10, 2), timing("a", 5, 1)]),
        file(vec![timing("b", 5, 3), timing("c", 5, 4)]),
    ];
    let timings = super::collect_rule_timings(&files);
    let summary: Vec<_> = timings
        .iter()
        .map(|timing| {
            (
                timing.rule.as_str(),
                timing.duration.as_millis(),
                timing.calls,
            )
        })
        .collect();
    assert_eq!(summary, [("b", 15, 5), ("a", 5, 1), ("c", 5, 4)]);

    let text = super::rule_timings_text(&timings);
    assert!(text.starts_with("\nRule timings:\n"), "{text}");
    assert!(
        text.lines().any(|line| line.starts_with("b ")
            && line.contains("15.000")
            && line.contains("60.0%")),
        "{text}"
    );
    assert!(
        text.lines()
            .any(|line| line.starts_with("a ") && line.contains("5.000") && line.contains("20.0%")),
        "{text}"
    );

    let zero = super::rule_timings_text(&[timing("z", 0, 0)]);
    assert!(zero.contains("0.0%"), "{zero}");
    assert!(super::collect_rule_timings(&[]).is_empty());
}

#[test]
fn missing_suppression_paths_wording_distinguishes_terminal_and_piped_stdin() {
    assert_eq!(
        super::missing_suppression_paths_message(
            "The --prune-suppressions option",
            "requires",
            false
        ),
        "The --prune-suppressions option requires file paths or globs."
    );
    assert_eq!(
        super::missing_suppression_paths_message(
            "The --prune-suppressions option",
            "requires",
            true
        ),
        "The --prune-suppressions option requires file paths or globs and cannot be used with piped-in code."
    );
    assert_eq!(
        super::missing_suppression_paths_message(
            "The --suppress and --suppress=<rule> options",
            "require",
            false
        ),
        "The --suppress and --suppress=<rule> options require file paths or globs."
    );
    assert_eq!(
        super::missing_suppression_paths_message(
            "The --suppress and --suppress=<rule> options",
            "require",
            true
        ),
        "The --suppress and --suppress=<rule> options require file paths or globs and cannot be used with piped-in code."
    );
}

#[test]
fn report_config_issues_returns_the_config_error() {
    use oxstyle::{RunConfigIssue, diagnostic::Issue};

    let issues = [
        RunConfigIssue {
            config_path: None,
            issue: Issue::error("rules.ignored", "inline issues are not printed"),
        },
        RunConfigIssue {
            config_path: Some(PathBuf::from("a.json")),
            issue: Issue::warning("rules.warn", "warned"),
        },
        RunConfigIssue {
            config_path: Some(PathBuf::from("b.json")),
            issue: Issue::error("rules.bad", "broken"),
        },
    ];
    super::report_config_issues(&issues, None, false, Formatter::String).unwrap();
    super::report_config_issues(&[], None, false, Formatter::String).unwrap();
    super::report_config_issues(&issues, None, true, Formatter::String).unwrap();
    super::report_config_issues(&issues, None, false, Formatter::Json).unwrap();
    let error =
        super::report_config_issues(&issues, Some(Path::new("b.json")), false, Formatter::String)
            .unwrap_err();
    assert_eq!(error.exit_code(), 78);
    assert_eq!(error.to_string(), "b.json: invalid configuration");
}

#[test]
fn the_formatters_match_the_output_of_stylelint_for_every_case() {
    use std::collections::BTreeMap;

    // Expected outputs rendered by Stylelint for fixed inputs.
    const FORMATTERS: &str = include_str!("../../../tasks/conformance/snapshots/formatters.snap");

    struct Prepared {
        report: Report,
    }

    fn optional_number(value: &Value, key: &str) -> Option<usize> {
        value
            .get(key)
            .and_then(Value::as_u64)
            .and_then(|number| usize::try_from(number).ok())
    }

    fn clip(text: &str) -> String {
        format!("{:?}", text.chars().take(400).collect::<String>())
    }

    fn js_truthy(value: &Value) -> bool {
        match value {
            Value::Null => false,
            Value::Bool(value) => *value,
            Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
            Value::String(text) => !text.is_empty(),
            Value::Array(_) | Value::Object(_) => true,
        }
    }

    fn prepare(case: &Value) -> Prepared {
        let mut entries = Vec::new();
        for result in case["results"].as_array().expect("results") {
            let warnings = result["warnings"]
                .as_array()
                .expect("warnings")
                .iter()
                .map(|warning| Warning {
                    line: optional_number(warning, "line"),
                    column: optional_number(warning, "column"),
                    end_line: optional_number(warning, "endLine"),
                    end_column: optional_number(warning, "endColumn"),
                    fix: warning.get("fix").and_then(|fix| {
                        let range = fix.get("range")?.as_array()?;
                        Some(WarningFix {
                            range: [
                                u32::try_from(range.first()?.as_u64()?).ok()?,
                                u32::try_from(range.get(1)?.as_u64()?).ok()?,
                            ],
                            text: fix.get("text")?.as_str()?.to_owned(),
                        })
                    }),
                    rule: warning
                        .get("rule")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    severity: warning
                        .get("severity")
                        .and_then(Value::as_str)
                        .map(Severity::from_name),
                    text: warning
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    url: warning
                        .get("url")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                })
                .collect();
            let deprecations = result["deprecations"]
                .as_array()
                .expect("deprecations")
                .iter()
                .map(|deprecation| Deprecation {
                    text: deprecation["text"].as_str().expect("text").to_owned(),
                    reference: deprecation["reference"].as_str().map(str::to_owned),
                })
                .collect();
            let parse_errors = result["parseErrors"]
                .as_array()
                .expect("parseErrors")
                .iter()
                .map(|error| ParseError {
                    line: optional_number(error, "line"),
                    column: optional_number(error, "column"),
                    stylelint_type: error["stylelintType"]
                        .as_str()
                        .expect("stylelintType")
                        .to_owned(),
                    text: error["text"].as_str().expect("text").to_owned(),
                })
                .collect();
            let invalid_option_warnings = result["invalidOptionWarnings"]
                .as_array()
                .expect("invalidOptionWarnings")
                .iter()
                .map(|warning| InvalidOptionWarning {
                    text: warning["text"].as_str().expect("text").to_owned(),
                })
                .collect();
            entries.push(LintResult {
                source: result["source"].as_str().map(str::to_owned),
                errored: result["errored"].as_bool().expect("errored"),
                warnings,
                parse_errors,
                deprecations,
                invalid_option_warnings,
                ignored: result["ignored"].as_bool().unwrap_or(false),
                autofixed: result["autofixed"].as_bool().unwrap_or(false),
                ..LintResult::default()
            });
        }
        let mut rule_metadata: std::collections::HashMap<String, RuleMetadata> = Default::default();
        for (name, meta) in case["ruleMetadata"].as_object().expect("ruleMetadata") {
            let fixable = if meta["fixable"] == Value::Bool(true) {
                Fixable::Yes
            } else if js_truthy(&meta["fixable"]) {
                Fixable::TruthyOnly
            } else {
                Fixable::No
            };
            rule_metadata.insert(
                name.clone(),
                RuleMetadata {
                    url: meta["url"].as_str().map(str::to_owned),
                    deprecated: js_truthy(&meta["deprecated"]),
                    fixable,
                    descriptor: None,
                },
            );
        }
        let report = Report::from_results(entries).with_rule_metadata(rule_metadata);
        Prepared { report }
    }

    let recorded: Value = serde_json::from_str(FORMATTERS).expect("valid formatters JSON");
    let cwd = Path::new(recorded["cwd"].as_str().expect("cwd"));
    let cases = recorded["cases"].as_array().expect("cases");
    let variants = recorded["variants"].as_array().expect("variants");
    let outputs = recorded["outputs"].as_array().expect("outputs");
    assert_eq!(outputs.len(), cases.len() * variants.len() * 6);

    let prepared: std::collections::HashMap<&str, Prepared> = cases
        .iter()
        .map(|case| (case["name"].as_str().expect("case name"), prepare(case)))
        .collect();

    let mut mismatches = Vec::new();
    let mut tally: BTreeMap<&str, usize> = BTreeMap::new();
    for output in outputs {
        let case = output["case"].as_str().expect("case");
        let name = output["formatter"].as_str().expect("formatter");
        let variant = &output["variant"];
        let platform = variant["platform"].as_str().expect("platform");
        let env: std::collections::HashMap<&str, &str> = variant["env"]
            .as_object()
            .expect("env")
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str().expect("env value")))
            .collect();
        let lookup = |key: &str| env.get(key).map(|value| (*value).to_owned());
        let is_windows = platform == "win32";
        let unicode = super::terminal::unicode_supported_with(is_windows, &lookup);
        let data = &prepared[case];
        let color = super::terminal::use_color_with(ColorChoice::Auto, false, is_windows, &lookup);
        let hyperlinks = super::terminal::hyperlink_supported_with(false, is_windows, &lookup);
        let ctx = RenderContext {
            report_cwd: Some(cwd),
            process_cwd: Path::new("/"),
            columns: RenderContext::DEFAULT_COLUMNS,
            stdout_is_tty: false,
            color,
            unicode,
            hyperlinks,
        };
        let formatter = Formatter::from_name(name).expect("known formatter");
        let actual = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            data.report.render(formatter, &ctx)
        }));
        let expected = output.get("expected").and_then(Value::as_str);
        let thrown = output.get("thrown").and_then(Value::as_str);
        let mismatch = match (expected, thrown, actual) {
            (Some(expected), None, Ok(actual)) => (actual != expected).then(|| {
                format!(
                    "{case} / {name} / {platform} {}\n  expected {}\n  actual   {}",
                    variant["env"],
                    clip(expected),
                    clip(&actual),
                )
            }),
            (None, Some(thrown), Err(payload)) => {
                let message = payload
                    .downcast_ref::<String>()
                    .map(String::as_str)
                    .or_else(|| payload.downcast_ref::<&str>().copied())
                    .unwrap_or_default();
                (message != thrown).then(|| {
                    format!(
                        "{case} / {name} / {platform} {}\n  expected throw {}\n  actual throw   {}",
                        variant["env"],
                        clip(thrown),
                        clip(message),
                    )
                })
            }
            (Some(expected), None, Err(payload)) => {
                let message = payload
                    .downcast_ref::<String>()
                    .map(String::as_str)
                    .or_else(|| payload.downcast_ref::<&str>().copied())
                    .unwrap_or_default();
                Some(format!(
                    "{case} / {name} / {platform} {} panicked unexpectedly (expected {expected}): {message}",
                    variant["env"],
                ))
            }
            (None, Some(thrown), Ok(actual)) => Some(format!(
                "{case} / {name} / {platform} {} did not panic (Stylelint threw {thrown}): {}",
                variant["env"],
                clip(&actual),
            )),
            _ => Some(format!(
                "{case} / {name} / {platform} {} has no expected output or thrown error",
                variant["env"],
            )),
        };
        if let Some(mismatch) = mismatch {
            *tally.entry(name).or_default() += 1;
            mismatches.push(mismatch);
        }
    }
    assert!(
        mismatches.is_empty(),
        "{} of {} outputs differ, by formatter {tally:?}\n{}",
        mismatches.len(),
        outputs.len(),
        mismatches
            .iter()
            .take(24)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n"),
    );
}
