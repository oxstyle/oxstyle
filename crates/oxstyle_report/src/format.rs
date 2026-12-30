//! Byte-compatible ports of the Stylelint formatters.
//!
//! The module implements `agent`, `checkstyle`, `compact`, `github`, `gitlab`, `json`,
//! `junit`, `sarif`, `string`, `tap`, `unix` and `verbose`. The Stylelint formatters are
//! byte-compatible with Stylelint's output; `checkstyle`, `junit` and `sarif` are
//! oxlint-style CI formats built on the same result model.
//!
//! Terminal capabilities come from the explicit [`RenderContext`] resolved by the
//! frontend; formatters never probe the environment.
//!
//! # Documented deviations
//!
//! - A TTY with unknown columns yields `NaN` widths in JavaScript; this port
//!   assumes [`RenderContext::DEFAULT_COLUMNS`].
//! - `Severity::Info`, `Severity::Success` and `Severity::Unknown` panic where
//!   JavaScript throws; the first two are not reachable from real Stylelint rule
//!   output and an unknown value comes only from arbitrary formatter input.
//! - Windows `path.relative` (drive letters, case folding) is not modelled;
//!   POSIX paths are exact.
//! - The JavaScript location comparator is inconsistent for an `undefined`
//!   column; this port orders totally. The two differ only on inputs Stylelint
//!   never produces.
use rustc_hash::FxHashMap;

use crate::Formatter;
use crate::formatters::{
    agent_report, checkstyle_report, compact_report, github_report, gitlab_report, json_report,
    junit_report, sarif_report, string_report, tap_report, unix_report, verbose_report,
};
use crate::render::RenderContext;
use crate::result::{LintResult, RuleMetadata};
use crate::style::Style;

/// The resolved render context plus the rule metadata the formatters need.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Context<'a, 'b> {
    pub(crate) render: RenderContext<'a>,
    pub(crate) rule_metadata: &'b FxHashMap<String, RuleMetadata>,
}

impl<'a, 'b> Context<'a, 'b> {
    pub(crate) fn new(
        render: &RenderContext<'a>,
        rule_metadata: &'b FxHashMap<String, RuleMetadata>,
    ) -> Self {
        Self {
            render: *render,
            rule_metadata,
        }
    }

    pub(crate) fn style(&self) -> Style {
        Style::new(self.render.color)
    }
}

/// Renders lint results with the selected formatter.
///
/// # Panics
///
/// Panics for a [`Severity`](crate::Severity) other than `error` or `warning`
/// in the `string` and `verbose` formatters, as Stylelint throws for it.
#[must_use]
pub(crate) fn render(
    formatter: Formatter,
    entries: &[LintResult],
    ctx: &Context<'_, '_>,
) -> String {
    match formatter {
        Formatter::Agent => agent_report(entries, ctx),
        Formatter::Checkstyle => checkstyle_report(entries, ctx),
        Formatter::Compact => compact_report(entries),
        Formatter::Github => github_report(entries, ctx),
        Formatter::Gitlab => gitlab_report(entries, ctx),
        Formatter::Json => json_report(entries),
        Formatter::Junit => junit_report(entries, ctx),
        Formatter::Sarif => sarif_report(entries, ctx),
        Formatter::String => string_report(entries, ctx),
        Formatter::Tap => tap_report(entries),
        Formatter::Unix => unix_report(entries),
        Formatter::Verbose => verbose_report(entries, ctx),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::formatters::*;
    use crate::result::{
        Deprecation, Fixable, FixedRule, InvalidOptionWarning, ParseError, RuleDescriptor,
        Severity, Warning, WarningFix,
    };
    use crate::text::{ASSUMED_COLUMNS, trim_report_end};

    fn warning(
        line: Option<usize>,
        column: Option<usize>,
        rule: &str,
        severity: Severity,
        text: &str,
    ) -> Warning {
        Warning {
            line,
            column,
            rule: Some(rule.to_owned()),
            severity: Some(severity),
            text: text.to_owned(),
            ..Warning::default()
        }
    }

    fn entry(source: &str, warnings: Vec<Warning>) -> LintResult {
        LintResult {
            source: Some(source.to_owned()),
            errored: !warnings.is_empty(),
            warnings,
            ..LintResult::default()
        }
    }

    fn context_at<'a, 'b>(
        cwd: &'a Path,
        process_cwd: &'a Path,
        rule_metadata: &'b FxHashMap<String, RuleMetadata>,
    ) -> Context<'a, 'b> {
        Context {
            render: RenderContext::new(cwd, process_cwd),
            rule_metadata,
        }
    }

    fn context<'a>(rule_metadata: &'a FxHashMap<String, RuleMetadata>) -> Context<'static, 'a> {
        context_at(Path::new("."), Path::new("."), rule_metadata)
    }

    #[test]
    fn extra_formatters_are_accepted_differs_from_stylelint() {
        assert_eq!(Formatter::from_name("compact"), Some(Formatter::Compact));
        assert_eq!(Formatter::from_name("json"), Some(Formatter::Json));
        assert_eq!(Formatter::from_name("string"), Some(Formatter::String));
        assert_eq!(Formatter::from_name("tap"), Some(Formatter::Tap));
        assert_eq!(Formatter::from_name("unix"), Some(Formatter::Unix));
        assert_eq!(Formatter::from_name("verbose"), Some(Formatter::Verbose));
        assert_eq!(
            "tap".parse::<Formatter>(),
            Ok(Formatter::Tap),
            "`FromStr` and `from_name` must agree",
        );
        assert_eq!(Formatter::from_name("agent"), Some(Formatter::Agent));
        assert_eq!(
            Formatter::from_name("checkstyle"),
            Some(Formatter::Checkstyle)
        );
        assert_eq!(Formatter::from_name("github"), Some(Formatter::Github));
        assert_eq!(Formatter::from_name("gitlab"), Some(Formatter::Gitlab));
        assert_eq!(Formatter::from_name("junit"), Some(Formatter::Junit));
        assert_eq!(Formatter::from_name("sarif"), Some(Formatter::Sarif));
        assert_eq!(Formatter::from_name("nope"), None);
        assert_eq!(
            Formatter::invalid_option_message(),
            "You must use a valid formatter option: \"agent\", \"checkstyle\", \"compact\", \"github\", \"gitlab\", \"json\", \"junit\", \"sarif\", \"string\", \"tap\", \"unix\", \"verbose\" or a function"
        );
    }

    #[test]
    fn agent_report_prints_one_compact_line_per_warning() {
        let mut error = warning(
            Some(1),
            Some(13),
            "color-hex-length",
            Severity::Error,
            "Expected \"#ffffff\" to be \"#fff\" (color-hex-length)",
        );
        error.end_line = Some(1);
        error.end_column = Some(20);
        let warning = warning(
            Some(2),
            Some(3),
            "block-no-empty",
            Severity::Warning,
            "Unexpected  empty\nblock (block-no-empty)",
        );
        let data = entry("/work/src/app.css", vec![error, warning]);
        let metadata = FxHashMap::default();
        let ctx = context_at(Path::new("/work"), Path::new("/"), &metadata);
        assert_eq!(
            agent_report(&[data], &ctx),
            concat!(
                "src/app.css:1:13: error color-hex-length: Expected \"#ffffff\" to be \"#fff\"\n",
                "src/app.css:2:3: warning block-no-empty: Unexpected empty block\n",
            )
        );
    }

    #[test]
    fn agent_report_handles_missing_rules_positions_and_empty_input() {
        let metadata = FxHashMap::default();
        let ctx = context(&metadata);
        assert_eq!(agent_report(&[], &ctx), "");
        assert_eq!(agent_report(&[entry("clean.css", Vec::new())], &ctx), "");
        let mut warning = warning(None, None, "r", Severity::Error, "Bad\tmessage");
        warning.rule = None;
        let data = entry("<input css 1>", vec![warning]);
        assert_eq!(
            agent_report(&[data], &ctx),
            "<input css 1>: error: Bad message\n"
        );
    }

    #[test]
    fn agent_report_folds_parse_errors_into_warnings() {
        let metadata = FxHashMap::default();
        let ctx = context(&metadata);
        let mut data = entry("a.css", Vec::new());
        data.parse_errors.push(ParseError {
            line: Some(1),
            column: Some(2),
            stylelint_type: "CssSyntaxError".to_owned(),
            text: "Unknown word".to_owned(),
        });
        assert_eq!(
            agent_report(&[data], &ctx),
            "a.css:1:2: error CssSyntaxError: Unknown word\n"
        );
    }

    #[test]
    fn github_report_prints_annotations_and_summary() {
        let metadata = FxHashMap::default();
        let ctx = context_at(Path::new("/work"), Path::new("/"), &metadata);
        let mut error = warning(
            Some(1),
            Some(2),
            "r",
            Severity::Error,
            "Unexpected \"foo\"\nnext (r)",
        );
        error.end_line = Some(1);
        error.end_column = Some(4);
        let data = entry("/work/a,b%c.css", vec![error]);
        assert_eq!(
            github_report(&[data], &ctx),
            concat!(
                "::error file=a%2Cb%25c.css,line=1,endLine=1,col=2,endColumn=4,title=r::a,b%25c.css:1:2: Unexpected \"foo\"%0Anext\n",
                "\nFound 0 warnings and 1 error.\n",
            )
        );
    }

    #[test]
    fn github_report_handles_fileless_warnings_and_empty_results() {
        let metadata = FxHashMap::default();
        let ctx = context(&metadata);
        assert_eq!(github_report(&[], &ctx), "Found 0 warnings and 0 errors.\n");
        let fileless = warning(
            None,
            None,
            "scope/rule",
            Severity::Warning,
            "warning message",
        );
        let mut data = entry("clean.css", Vec::new());
        data.source = None;
        data.warnings.push(fileless);
        assert_eq!(
            github_report(&[data], &ctx),
            concat!(
                "::warning title=scope/rule::warning message\n",
                "\nFound 1 warning and 0 errors.\n",
            )
        );
        let mut fallback = entry("clean.css", Vec::new());
        fallback
            .warnings
            .push(warning(Some(1), Some(1), "", Severity::Error, "Oops"));
        fallback.warnings[0].rule = None;
        assert_eq!(
            github_report(&[fallback], &ctx),
            concat!(
                "::error file=clean.css,line=1,endLine=1,col=1,endColumn=1,title=oxstyle::clean.css:1:1: Oops\n",
                "\nFound 0 warnings and 1 error.\n",
            )
        );
    }

    #[test]
    fn gitlab_report_prints_code_quality_json() {
        let metadata = FxHashMap::default();
        let ctx = context(&metadata);
        assert_eq!(gitlab_report(&[], &ctx), "[]");
        let mut error = warning(
            Some(1),
            Some(2),
            "color-no-invalid-hex",
            Severity::Error,
            "Unexpected invalid hex color \"#00\" (color-no-invalid-hex)",
        );
        error.end_line = Some(1);
        error.end_column = Some(5);
        let data = entry("a.css", vec![error]);
        let text = gitlab_report(std::slice::from_ref(&data), &ctx);
        let value: serde_json::Value = serde_json::from_str(&text).expect("valid JSON");
        let issues = value.as_array().expect("array");
        assert_eq!(issues.len(), 1);
        let issue = issues[0].as_object().expect("issue object");
        assert_eq!(issue.len(), 5);
        assert_eq!(issue["description"], "Unexpected invalid hex color \"#00\"");
        assert_eq!(issue["check_name"], "color-no-invalid-hex");
        assert_eq!(issue["severity"], "critical");
        assert_eq!(issue["location"]["path"], "a.css");
        assert_eq!(issue["location"]["lines"]["begin"], 1);
        assert_eq!(issue["location"]["lines"]["end"], 1);
        let fingerprint = issue["fingerprint"].as_str().expect("fingerprint");
        assert!(!fingerprint.is_empty());
        assert!(
            fingerprint
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()),
            "fingerprint is lowercase hex: {fingerprint}"
        );
        assert_eq!(
            gitlab_report(std::slice::from_ref(&data), &ctx),
            text,
            "identical input produces the same fingerprint"
        );
    }

    #[test]
    fn gitlab_report_maps_severities_and_keeps_distinct_fingerprints() {
        let metadata = FxHashMap::default();
        let ctx = context(&metadata);
        let data = entry(
            "a.css",
            vec![
                warning(Some(1), Some(1), "error-rule", Severity::Error, "Error"),
                warning(Some(1), Some(1), "warning-rule", Severity::Warning, "Warn"),
                warning(Some(1), Some(1), "info-rule", Severity::Info, "Info"),
                warning(Some(1), Some(1), "success-rule", Severity::Success, "Ok"),
                warning(
                    Some(1),
                    Some(1),
                    "unknown-rule",
                    Severity::Unknown("fatal".to_owned()),
                    "Unknown",
                ),
            ],
        );
        let value: serde_json::Value =
            serde_json::from_str(&gitlab_report(&[data], &ctx)).expect("valid JSON");
        let severities: Vec<&str> = value
            .as_array()
            .expect("array")
            .iter()
            .map(|issue| issue["severity"].as_str().expect("severity"))
            .collect();
        assert_eq!(severities, ["critical", "major", "minor", "info", "major"]);
        let fingerprints: std::collections::BTreeSet<&str> = value
            .as_array()
            .expect("array")
            .iter()
            .map(|issue| issue["fingerprint"].as_str().expect("fingerprint"))
            .collect();
        assert_eq!(fingerprints.len(), 5);

        let fingerprint = |source: &str, warning: Warning| -> String {
            let report = gitlab_report(&[entry(source, vec![warning])], &ctx);
            let value: serde_json::Value = serde_json::from_str(&report).expect("valid JSON");
            value[0]["fingerprint"]
                .as_str()
                .expect("fingerprint")
                .to_owned()
        };
        let base = |rule: &str, line: Option<usize>, severity: Severity, text: &str| {
            warning(line, Some(1), rule, severity, text)
        };
        let baseline = fingerprint("a.css", base("rule-a", Some(1), Severity::Error, "Message"));
        assert_eq!(
            fingerprint("a.css", base("rule-a", Some(1), Severity::Error, "Message")),
            baseline,
            "same warning hashes identically"
        );
        assert_ne!(
            fingerprint("a.css", base("rule-b", Some(1), Severity::Error, "Message")),
            baseline,
            "rule changes the fingerprint"
        );
        assert_ne!(
            fingerprint("a.css", base("rule-a", Some(2), Severity::Error, "Message")),
            baseline,
            "location changes the fingerprint"
        );
        assert_ne!(
            fingerprint(
                "a.css",
                base("rule-a", Some(1), Severity::Warning, "Message")
            ),
            baseline,
            "severity changes the fingerprint"
        );
        assert_ne!(
            fingerprint("a.css", base("rule-a", Some(1), Severity::Error, "Other")),
            baseline,
            "description changes the fingerprint"
        );
        assert_ne!(
            fingerprint("b.css", base("rule-a", Some(1), Severity::Error, "Message")),
            baseline,
            "path changes the fingerprint"
        );
    }

    #[test]
    fn checkstyle_report_groups_files_and_escapes_xml() {
        let metadata = FxHashMap::default();
        let ctx = context_at(Path::new("/work"), Path::new("/"), &metadata);
        assert_eq!(
            checkstyle_report(&[], &ctx),
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<checkstyle version=\"4.3\">\n</checkstyle>\n"
        );
        let data = entry(
            "/work/a&b.css",
            vec![
                warning(
                    Some(1),
                    Some(2),
                    "color-no-invalid-hex",
                    Severity::Error,
                    "Expected <hex> & \"quoted\"",
                ),
                warning(
                    Some(2),
                    Some(1),
                    "block-no-empty",
                    Severity::Warning,
                    "Unexpected empty block",
                ),
            ],
        );
        let text = checkstyle_report(&[data], &ctx);
        assert!(text.contains("<file name=\"a&amp;b.css\">"), "{text}");
        assert!(
            text.contains(
                "<error line=\"1\" column=\"2\" severity=\"error\" message=\"Expected &lt;hex&gt; &amp; &quot;quoted&quot;\" source=\"color-no-invalid-hex\" />"
            ),
            "{text}"
        );
        assert!(
            text.contains(
                "<error line=\"2\" column=\"1\" severity=\"warning\" message=\"Unexpected empty block\" source=\"block-no-empty\" />"
            ),
            "{text}"
        );
        assert!(text.starts_with("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n"));
        assert!(text.ends_with("</checkstyle>\n"));
    }

    #[test]
    fn junit_report_groups_files_and_folds_parse_errors() {
        let metadata = FxHashMap::default();
        let ctx = context_at(Path::new("/work"), Path::new("/"), &metadata);
        let mut data = entry(
            "/work/a.css",
            vec![
                warning(
                    Some(1),
                    Some(2),
                    "color-no-invalid-hex",
                    Severity::Error,
                    "Unexpected <hex> & \"quoted\"",
                ),
                warning(
                    Some(2),
                    Some(1),
                    "block-no-empty",
                    Severity::Warning,
                    "Empty block",
                ),
            ],
        );
        data.parse_errors.push(ParseError {
            line: Some(3),
            column: Some(1),
            stylelint_type: "CssSyntaxError".into(),
            text: "Unclosed block".into(),
        });
        let text = junit_report(&[data], &ctx);
        assert!(
            text.contains("<testsuites name=\"Oxstyle\" tests=\"3\" failures=\"1\" errors=\"2\">"),
            "{text}"
        );
        assert!(
            text.contains(
                "<testsuite name=\"a.css\" tests=\"3\" disabled=\"0\" errors=\"2\" failures=\"1\">"
            ),
            "{text}"
        );
        assert!(
            text.contains(
                "<testcase name=\"color-no-invalid-hex\">\n      <error message=\"Unexpected &lt;hex&gt; &amp; &quot;quoted&quot;\">line 1, column 2, Unexpected &lt;hex&gt; &amp; &quot;quoted&quot;</error>\n    </testcase>"
            ),
            "{text}"
        );
        assert!(
            text.contains(
                "<testcase name=\"CssSyntaxError\">\n      <error message=\"Unclosed block\">line 3, column 1, Unclosed block</error>\n    </testcase>"
            ),
            "{text}"
        );
        assert!(
            text.contains(
                "<testcase name=\"block-no-empty\">\n      <failure message=\"Empty block\">line 2, column 1, Empty block</failure>\n    </testcase>"
            ),
            "{text}"
        );
    }

    #[test]
    fn sarif_report_includes_tool_rules_artifacts_and_utf16_locations() {
        let mut metadata = FxHashMap::default();
        metadata.insert(
            "color-no-invalid-hex".to_owned(),
            RuleMetadata {
                url: None,
                deprecated: false,
                fixable: Fixable::No,
                descriptor: Some(RuleDescriptor {
                    description: "Disallow invalid hex colors.",
                    category: "correctness",
                    fix: "none",
                }),
            },
        );
        metadata.insert(
            "block-no-empty".to_owned(),
            RuleMetadata {
                url: None,
                deprecated: false,
                fixable: Fixable::No,
                descriptor: Some(RuleDescriptor {
                    description: "Disallow empty blocks.",
                    category: "suspicious",
                    fix: "none",
                }),
            },
        );
        let ctx = context_at(Path::new("/work"), Path::new("/"), &metadata);
        let mut error = warning(
            Some(1),
            Some(2),
            "color-no-invalid-hex",
            Severity::Error,
            "Unexpected invalid hex color",
        );
        error.end_line = Some(1);
        error.end_column = Some(5);
        let data = entry(
            "/work/a.css",
            vec![
                error,
                warning(
                    Some(2),
                    Some(3),
                    "block-no-empty",
                    Severity::Warning,
                    "Unexpected empty block",
                ),
            ],
        );
        let text = sarif_report(&[data], &ctx);
        let value: serde_json::Value = serde_json::from_str(&text).expect("valid SARIF JSON");
        assert_eq!(value["version"], "2.1.0");
        assert_eq!(
            value["$schema"],
            "https://docs.oasis-open.org/sarif/sarif/v2.1.0/errata01/os/schemas/sarif-schema-2.1.0.json"
        );
        let run = &value["runs"][0];
        assert_eq!(run["tool"]["driver"]["name"], "oxstyle");
        assert_eq!(run["tool"]["driver"]["rules"].as_array().unwrap().len(), 2);
        assert_eq!(run["artifacts"].as_array().unwrap().len(), 1);
        assert_eq!(run["columnKind"], "utf16CodeUnits");
        let results = run["results"].as_array().unwrap();
        assert_eq!(results.len(), 2);
        assert_eq!(results[0]["ruleId"], "color-no-invalid-hex");
        assert_eq!(results[0]["ruleIndex"], 0);
        assert_eq!(results[0]["level"], "error");
        assert_eq!(
            results[0]["message"]["text"],
            "Unexpected invalid hex color"
        );
        let location = &results[0]["locations"][0]["physicalLocation"];
        assert_eq!(location["artifactLocation"]["uri"], "a.css");
        assert_eq!(location["artifactLocation"]["index"], 0);
        assert_eq!(location["region"]["startLine"], 1);
        assert_eq!(location["region"]["startColumn"], 2);
        assert_eq!(location["region"]["endLine"], 1);
        assert_eq!(location["region"]["endColumn"], 5);
        assert_eq!(results[1]["ruleId"], "block-no-empty");
        assert_eq!(results[1]["level"], "warning");
        let rule = &run["tool"]["driver"]["rules"][0];
        assert_eq!(rule["id"], "color-no-invalid-hex");
        assert_eq!(
            rule["shortDescription"]["text"],
            "Disallow invalid hex colors."
        );
        assert_eq!(rule["properties"]["category"], "correctness");
        assert_eq!(rule["properties"]["fix"], "none");
        let empty: serde_json::Value =
            serde_json::from_str(&sarif_report(&[], &ctx)).expect("valid SARIF JSON");
        assert!(empty["runs"][0].get("columnKind").is_none());
        assert!(empty["runs"][0]["results"].as_array().unwrap().is_empty());
    }

    #[test]
    fn gitlab_report_paths_are_relative_to_the_git_root() {
        let dir =
            std::env::temp_dir().join(format!("oxstyle-report-gitlab-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let repo = dir.join("repo");
        let subdir = repo.join("packages").join("foo");
        std::fs::create_dir_all(&subdir).expect("create temp dirs");
        std::fs::create_dir_all(repo.join(".git")).expect("create fake git dir");
        let metadata = FxHashMap::default();
        let ctx = context_at(&subdir, Path::new("/"), &metadata);
        let source = subdir.join("a.css").display().to_string();
        let data = entry(
            &source,
            vec![warning(Some(1), Some(1), "r", Severity::Error, "Oops")],
        );
        let value: serde_json::Value =
            serde_json::from_str(&gitlab_report(&[data], &ctx)).expect("valid JSON");
        assert_eq!(value[0]["location"]["path"], "packages/foo/a.css");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn compact_report_sorts_parse_errors_before_later_warnings() {
        let entry = LintResult {
            source: Some("a.css".into()),
            errored: true,
            warnings: vec![warning(
                Some(3),
                Some(2),
                "bar",
                Severity::Error,
                "Unexpected foo",
            )],
            parse_errors: vec![ParseError {
                line: Some(1),
                column: Some(1),
                stylelint_type: "parseError".into(),
                text: "Cannot parse selector".into(),
            }],
            ..LintResult::default()
        };
        assert_eq!(
            compact_report(&[entry]),
            concat!(
                "a.css: line 1, col 1, error - Cannot parse selector (parseError)\n",
                "a.css: line 3, col 2, error - Unexpected foo\n",
            ),
        );
    }

    #[test]
    fn tap_report_writes_yaml_bullets_not_a_json_object() {
        let report = tap_report(&[entry(
            "a.css",
            vec![warning(
                Some(1),
                Some(2),
                "baz",
                Severity::Error,
                "Unexpected bar",
            )],
        )]);
        assert_eq!(
            report,
            concat!(
                "TAP version 14\n",
                "1..1\n",
                "not ok 1 - a.css\n",
                "  ---\n",
                "  baz:\n",
                "    - message: \"Unexpected bar\"\n",
                "      severity: error\n",
                "      line: 1\n",
                "      column: 2\n",
                "  ...\n",
            ),
        );

        let grouped = tap_report(&[entry(
            "a.css",
            vec![
                warning(None, None, "b", Severity::Error, "1"),
                warning(None, None, "10", Severity::Error, "2"),
                warning(None, None, "2", Severity::Error, "3"),
                warning(None, None, "a", Severity::Error, "4"),
                warning(None, None, "02", Severity::Error, "5"),
            ],
        )]);
        let mut last = 0;
        for rule in ["2", "10", "b", "a", "02"] {
            let header = format!("\n  {rule}:\n");
            let position = grouped.find(&header).expect("rule group header");
            assert!(position > last, "group `{rule}` out of order: {grouped}");
            last = position;
        }
    }

    #[test]
    fn tap_report_json_escapes_messages_like_serde_json() {
        let text = "quote \" slash \\ backspace \u{8} tab \t lf \n ff \u{c} cr \r nul \0 unit \u{1f} unicode 中";
        let expected = serde_json::to_string(text).expect("serialisable");
        let report = tap_report(&[entry(
            "a.css",
            vec![warning(None, None, "rule", Severity::Error, text)],
        )]);
        assert!(
            report.contains(&format!("    - message: {expected}\n")),
            "{report}",
        );
    }

    #[test]
    fn tap_report_marks_ignored_sources_and_escapes_the_name() {
        let mut skipped = entry("octothorp/%23/file2.css#qux", Vec::new());
        skipped.errored = false;
        skipped.ignored = true;
        let mut escaped = entry("a\\b#c", Vec::new());
        escaped.errored = false;
        escaped.ignored = true;
        let report = tap_report(&[skipped, escaped]);
        assert!(
            report.contains("ok 1 - octothorp/%23/file2.css\\#qux # SKIP ignored\n"),
            "{report}",
        );
        assert!(
            report.contains("ok 2 - a\\\\b\\#c # SKIP ignored\n"),
            "{report}",
        );
    }

    #[test]
    fn tap_report_writes_parse_errors_under_the_stylelint_type() {
        let entry = LintResult {
            source: Some("a.css".into()),
            errored: true,
            warnings: vec![
                Warning {
                    line: Some(2),
                    column: Some(1),
                    text: "Unexpected foo".into(),
                    ..Warning::default()
                },
                Warning {
                    line: Some(3),
                    column: Some(1),
                    rule: Some(String::new()),
                    text: "Unexpected empty rule".into(),
                    ..Warning::default()
                },
            ],
            parse_errors: vec![ParseError {
                line: Some(1),
                column: Some(1),
                stylelint_type: "parseError".into(),
                text: "Cannot parse selector".into(),
            }],
            ..LintResult::default()
        };
        assert_eq!(
            tap_report(&[entry]),
            concat!(
                "TAP version 14\n",
                "1..1\n",
                "not ok 1 - a.css\n",
                "  ---\n",
                "  parseError:\n",
                "    - message: \"Cannot parse selector (parseError)\"\n",
                "      severity: error\n",
                "      line: 1\n",
                "      column: 1\n",
                "  unknown:\n",
                "    - message: \"Unexpected foo\"\n",
                "      severity: error\n",
                "      line: 2\n",
                "      column: 1\n",
                "    - message: \"Unexpected empty rule\"\n",
                "      severity: error\n",
                "      line: 3\n",
                "      column: 1\n",
                "  ...\n",
            ),
        );
    }

    #[test]
    fn verbose_report_skips_zero_fixed_counts() {
        let metadata = FxHashMap::default();
        let ctx = context(&metadata);
        let report = verbose_report(
            &[LintResult {
                source: Some("a.css".into()),
                fixed_rules: vec![
                    FixedRule {
                        rule: "block-no-empty".into(),
                        count: 0,
                    },
                    FixedRule {
                        rule: "color-hex-length".into(),
                        count: 1,
                    },
                ],
                ..LintResult::default()
            }],
            &ctx,
        );
        assert!(
            report.contains("1 problem fixed\n  color-hex-length: 1\n"),
            "{report}",
        );
        assert!(!report.contains("block-no-empty"), "{report}");
    }

    #[test]
    fn verbose_report_sums_fixed_counts_across_sources() {
        let metadata = FxHashMap::default();
        let ctx = context(&metadata);
        let report = verbose_report(
            &[
                LintResult {
                    source: Some("a.css".into()),
                    fixed_rules: vec![FixedRule {
                        rule: "color-hex-length".into(),
                        count: 2,
                    }],
                    ..LintResult::default()
                },
                LintResult {
                    source: Some("b.css".into()),
                    fixed_rules: vec![FixedRule {
                        rule: "function-name-case".into(),
                        count: 1,
                    }],
                    ..LintResult::default()
                },
            ],
            &ctx,
        );
        assert!(
            report.contains("3 problems fixed\n  color-hex-length: 2\n  function-name-case: 1\n"),
            "{report}",
        );
    }

    #[test]
    fn fixed_rules_keeps_the_first_position_and_the_last_count() {
        let entries = [
            LintResult {
                source: Some("a.css".into()),
                fixed_rules: vec![
                    FixedRule {
                        rule: "color-hex-length".into(),
                        count: 1,
                    },
                    FixedRule {
                        rule: "function-name-case".into(),
                        count: 1,
                    },
                ],
                ..LintResult::default()
            },
            LintResult {
                source: Some("b.css".into()),
                fixed_rules: vec![FixedRule {
                    rule: "color-hex-length".into(),
                    count: 5,
                }],
                ..LintResult::default()
            },
        ];
        let rules = fixed_rules(&entries);
        assert_eq!(rules.len(), 2, "rules are deduplicated");
        assert_eq!(rules[0].0, "color-hex-length", "first position wins");
        assert_eq!(rules[0].1, 5, "the last count wins");
        assert_eq!(rules[1].0, "function-name-case");
    }

    #[test]
    fn array_index_accepts_only_canonical_indices() {
        assert_eq!(array_index("0"), Some(0));
        assert_eq!(array_index("42"), Some(42));
        assert_eq!(array_index("4294967294"), Some(4_294_967_294));
        assert_eq!(array_index("4294967295"), None, "2^32 - 1 is not an index");
        assert_eq!(array_index("01"), None);
        assert_eq!(array_index(""), None);
        assert_eq!(array_index("-1"), None);
        assert_eq!(array_index("1.5"), None);
    }

    #[test]
    fn preprocess_places_positionless_warnings_first() {
        let entry = entry(
            "a.css",
            vec![
                warning(Some(2), Some(1), "b", Severity::Error, "second line"),
                warning(None, None, "c", Severity::Error, "no position"),
                warning(Some(1), Some(5), "a", Severity::Error, "first line"),
            ],
        );
        let texts: Vec<String> = preprocess_warnings(&entry)
            .into_iter()
            .map(|warning| warning.text.into_owned())
            .collect();
        assert_eq!(texts, ["no position", "first line", "second line"]);
    }

    #[test]
    fn preprocess_defaults_a_missing_severity_to_error() {
        let entry = entry(
            "a.css",
            vec![Warning {
                text: "Anonymous error".into(),
                ..Warning::default()
            }],
        );
        let warnings = preprocess_warnings(&entry);
        assert_eq!(warnings[0].severity, &Severity::Error);
    }

    #[test]
    fn message_width_respects_the_terminal_and_is_never_below_one() {
        let widths = Widths {
            line: 1,
            column: 1,
            symbol: 1,
            text: 50,
            rule: 5,
        };
        let metadata = FxHashMap::default();
        let ctx = context(&metadata);
        assert_eq!(message_width(&widths, &ctx), 50, "a non-TTY never wraps");

        let mut tty_ctx = context(&metadata);
        tty_ctx.render.stdout_is_tty = true;
        tty_ctx.render.columns = 200;
        assert_eq!(
            message_width(&widths, &tty_ctx),
            50,
            "a wide terminal leaves the text alone",
        );

        // `80 > 403 + 9` is false, so the clamp applies: 80 - 112 < 1.
        let clamped = Widths {
            line: 1,
            column: 1,
            symbol: 1,
            text: 300,
            rule: 100,
        };
        tty_ctx.render.columns = 0;
        assert_eq!(
            message_width(&clamped, &tty_ctx),
            1,
            "the message column never shrinks below one",
        );

        // 80 - (308 - 300 + 9) = 63.
        let long = Widths {
            line: 1,
            column: 1,
            symbol: 1,
            text: 300,
            rule: 5,
        };
        assert_eq!(message_width(&long, &tty_ctx), 63);
    }

    #[test]
    fn trim_report_excludes_next_line_and_includes_the_byte_order_mark() {
        assert_eq!(trim_report_end("x\u{feff}\n "), "x");
        assert_eq!(trim_report_end("x\u{85}"), "x\u{85}");

        let metadata = FxHashMap::default();
        let ctx = context(&metadata);
        let report = |source: &str| {
            string_report(
                &[entry(
                    source,
                    vec![warning(Some(1), Some(1), "r", Severity::Error, "Oops")],
                )],
                &ctx,
            )
        };
        assert!(
            report("\u{feff}a.css").starts_with("\na.css\n"),
            "a leading byte order mark is trimmed: {:?}",
            report("\u{feff}a.css"),
        );
        assert!(
            report("\u{85}a.css").starts_with("\n\u{85}a.css\n"),
            "a leading next-line character is kept: {:?}",
            report("\u{85}a.css"),
        );
    }

    #[test]
    fn log_from_falls_back_to_the_process_directory_for_an_empty_cwd() {
        let metadata = FxHashMap::default();
        let mut ctx = context(&metadata);
        ctx.render.cwd = Path::new("");
        ctx.render.process_cwd = Path::new("/work");
        let report = |source: &str| {
            string_report(
                &[entry(
                    source,
                    vec![warning(Some(1), Some(1), "r", Severity::Error, "Oops")],
                )],
                &ctx,
            )
        };
        assert!(
            report("/work/a/b.css").starts_with("\na/b.css\n"),
            "{:?}",
            report("/work/a/b.css"),
        );
        assert!(
            report("<input css 1>").starts_with("\n<input css 1>\n"),
            "{:?}",
            report("<input css 1>"),
        );
    }

    #[test]
    fn non_error_warning_severities_panic_differs_from_stylelint_they_throw() {
        let metadata = FxHashMap::default();
        let ctx = context(&metadata);
        for severity in [
            Severity::Info,
            Severity::Success,
            Severity::Unknown("fatal".to_owned()),
        ] {
            let label = severity.as_str().to_owned();
            let report = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _ = string_report(
                    &[entry(
                        "a.css",
                        vec![warning(Some(1), Some(1), "r", severity.clone(), "msg")],
                    )],
                    &ctx,
                );
            }));
            let payload = report.expect_err("string_report must panic");
            let message = payload
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| payload.downcast_ref::<&str>().copied())
                .unwrap_or_default();
            assert_eq!(message, format!("Unknown severity: \"{label}\""));
        }
    }

    #[test]
    fn unknown_terminal_columns_use_assumed_width_differs_from_stylelint() {
        let widths = Widths {
            line: 1,
            column: 1,
            symbol: 1,
            text: 100,
            rule: 5,
        };
        let metadata = FxHashMap::default();
        let mut ctx = context(&metadata);
        ctx.render.stdout_is_tty = true;
        ctx.render.columns = 0;
        assert_eq!(message_width(&widths, &ctx), 63);
        ctx.render.columns = ASSUMED_COLUMNS;
        assert_eq!(message_width(&widths, &ctx), 63);
    }

    #[test]
    fn warning_order_with_missing_column_differs_from_stylelint() {
        let entry = entry(
            "a.css",
            vec![
                warning(Some(1), Some(2), "two", Severity::Error, "two"),
                warning(Some(1), None, "missing", Severity::Error, "missing"),
            ],
        );
        let texts: Vec<String> = preprocess_warnings(&entry)
            .into_iter()
            .map(|warning| warning.text.into_owned())
            .collect();
        assert_eq!(texts, ["missing", "two"]);
    }

    #[test]
    fn relative_path_handles_root_parent_and_normalization_edges() {
        assert_eq!(
            relative_path(Path::new("/work/a"), Path::new("/work/a"), Path::new("/")),
            "",
        );
        assert_eq!(
            relative_path(Path::new("/work/a/b"), Path::new("/work/a"), Path::new("/")),
            "..",
        );
        assert_eq!(
            relative_path(Path::new("/"), Path::new("/work/a.css"), Path::new("/")),
            "work/a.css",
        );
        assert_eq!(
            relative_path(Path::new("/"), Path::new("/../a.css"), Path::new("/")),
            "a.css",
            "`..` above the root stays at the root",
        );
        assert_eq!(
            relative_path(
                Path::new("/work/a"),
                Path::new("/work/a/../c"),
                Path::new("/")
            ),
            "../c",
        );
        assert_eq!(
            relative_path(
                Path::new("/work/"),
                Path::new("/work/a.css"),
                Path::new("/")
            ),
            "a.css",
            "a trailing separator is ignored",
        );
        assert_eq!(
            relative_path(Path::new(""), Path::new("a.css"), Path::new("/work")),
            "a.css",
            "an empty base resolves against the process cwd",
        );
        assert_eq!(
            relative_path(
                Path::new("/work"),
                Path::new("/work/a/b.css"),
                Path::new("/work"),
            ),
            "a/b.css",
            "the common prefix is stripped",
        );
        assert_eq!(
            relative_path(
                Path::new("/work/a"),
                Path::new("/work/b.css"),
                Path::new("/")
            ),
            "../b.css",
            "a sibling path climbs out of the common prefix",
        );
        assert_eq!(
            relative_path(Path::new("."), Path::new("a.css"), Path::new("/work")),
            "a.css",
            "both sides resolve against the process cwd",
        );
        assert_eq!(
            relative_path(
                Path::new("/work"),
                Path::new("/work/./a.css"),
                Path::new("/")
            ),
            "a.css",
            "`.` components are resolved away",
        );
    }

    #[cfg(unix)]
    #[test]
    fn relative_path_replaces_non_utf8_components() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let target = Path::new("/work").join(OsStr::from_bytes(b"\xFF.css"));
        assert_eq!(
            relative_path(Path::new("/work"), &target, Path::new("/")),
            "\u{FFFD}.css",
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_relative_path_differs_from_stylelint_for_other_drives() {
        assert_eq!(
            relative_path(
                Path::new("C:\\work"),
                Path::new("C:\\work\\a.css"),
                Path::new("C:\\work")
            ),
            "a.css",
        );
        assert_eq!(
            relative_path(
                Path::new("C:\\work"),
                Path::new("D:\\x\\a.css"),
                Path::new("C:\\work")
            ),
            "../../../D:/\\/x/a.css",
        );
        assert_eq!(
            relative_path(
                Path::new("C:\\work"),
                Path::new("C:\\Work\\a.css"),
                Path::new("C:\\work")
            ),
            "../Work/a.css",
            "Windows path.relative folds case; this port compares components literally",
        );
    }
    #[test]
    fn format_message_text_handles_control_boundaries_and_literal_suffixes() {
        let cases = [
            (Some("r"), "\u{0}a\u{1B}b", "\u{0}a\u{1B}b"),
            (Some("r"), "a\u{1A}\u{1A}b", "a b"),
            (Some("r"), "\u{1}", " "),
            (Some("r"), "foo..", "foo."),
            (
                Some("bar"),
                "Unexpected\u{1}\u{1}foo (bar).",
                "Unexpected foo",
            ),
            (Some("bar"), "Unexpected foo.", "Unexpected foo"),
            (Some("a.b"), "msg (a.b)", "msg"),
            (Some("a.b"), "msg (a.b) x", "msg (a.b) x"),
            (Some("[x]+"), "msg ([x]+)", "msg"),
            (None, "msg (undefined)", "msg"),
            (Some(""), "msg ()", "msg"),
        ];
        for (rule, text, expected) in cases {
            let warning = Warning {
                rule: rule.map(str::to_owned),
                text: text.to_owned(),
                ..Warning::default()
            };
            assert_eq!(
                format_message_text(&warning),
                expected,
                "rule={rule:?} text={text:?}"
            );
        }
    }

    #[test]
    fn hyperlink_emits_osc8_with_bel() {
        let mut metadata = FxHashMap::default();
        metadata.insert(
            "r".to_owned(),
            RuleMetadata {
                url: Some("https://example.com/r".into()),
                deprecated: false,
                fixable: Fixable::No,
                descriptor: None,
            },
        );
        let mut ctx = context_at(Path::new("/work"), Path::new("/"), &metadata);
        ctx.render.stdout_is_tty = true;
        ctx.render.hyperlinks = true;
        let data = entry(
            "/work/a.css",
            vec![warning(Some(1), Some(1), "r", Severity::Error, "Oops")],
        );

        let string = string_report(std::slice::from_ref(&data), &ctx);
        assert!(
            string.contains("\u{1b}]8;;file:///work/a.css\u{7}a.css\u{1b}]8;;\u{7}"),
            "{string:?}",
        );
        let verbose = verbose_report(std::slice::from_ref(&data), &ctx);
        assert!(
            verbose.contains("\u{1b}]8;;file:///work/a.css\u{7}/work/a.css\u{1b}]8;;\u{7}"),
            "{verbose:?}",
        );
        assert!(
            verbose.contains("\u{1b}]8;;https://example.com/r\u{7}r\u{1b}]8;;\u{7}"),
            "{verbose:?}",
        );

        let mut plain_ctx = ctx;
        plain_ctx.render.hyperlinks = false;
        let plain_string = string_report(std::slice::from_ref(&data), &plain_ctx);
        assert!(plain_string.starts_with("\na.css\n"), "{plain_string:?}");
        assert!(!plain_string.contains("\u{1b}]8;;"), "{plain_string:?}");
        let plain_verbose = verbose_report(std::slice::from_ref(&data), &plain_ctx);
        assert!(
            plain_verbose.contains("  /work/a.css\n"),
            "{plain_verbose:?}"
        );
        assert!(plain_verbose.contains("  r: 1\n"), "{plain_verbose:?}");
        assert!(!plain_verbose.contains("\u{1b}]8;;"), "{plain_verbose:?}");
    }

    #[test]
    fn uncommon_severities_behave_consistently_across_formatters() {
        let report_for = |severity: Severity| {
            entry(
                "a.css",
                vec![warning(Some(1), Some(1), "r", severity, "Unexpected foo")],
            )
        };
        let metadata = FxHashMap::default();
        let ctx = context(&metadata);
        let panic_text = |result: std::thread::Result<String>| {
            let payload = result.expect_err("expected a panic");
            payload
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| payload.downcast_ref::<&str>().copied())
                .unwrap_or_default()
                .to_owned()
        };

        for (severity, name) in [
            (Severity::Info, "info"),
            (Severity::Success, "success"),
            (Severity::Unknown("fatal".to_owned()), "fatal"),
        ] {
            let label = severity.as_str().to_owned();
            assert_eq!(label, name);
            assert!(
                compact_report(&[report_for(severity.clone())])
                    .contains(&format!("{name} - Unexpected foo")),
                "compact severity {name}"
            );
            assert!(
                json_report(&[report_for(severity.clone())])
                    .contains(&format!(r#""severity":"{name}""#)),
                "json severity {name}"
            );
            assert!(
                tap_report(&[report_for(severity.clone())]).contains(&format!("severity: {name}")),
                "tap severity {name}"
            );
            assert!(
                agent_report(&[report_for(severity.clone())], &ctx)
                    .contains(&format!("a.css:1:1: {name} r: Unexpected foo")),
                "agent severity {name}"
            );
            assert!(
                github_report(&[report_for(severity.clone())], &ctx)
                    .contains("::warning file=a.css,line=1,endLine=1,col=1,endColumn=1,title=r::"),
                "github severity {name}"
            );
            let gitlab_severity = match name {
                "info" => "minor",
                "success" => "info",
                _ => "major",
            };
            assert!(
                gitlab_report(&[report_for(severity.clone())], &ctx)
                    .contains(&format!(r#""severity": "{gitlab_severity}""#)),
                "gitlab severity {name}"
            );
            assert_eq!(
                panic_text(std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                    || { unix_report(&[report_for(severity.clone())]) }
                ))),
                format!("Unknown severity: \"{name}\""),
                "unix severity {name}"
            );
            assert_eq!(
                panic_text(std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                    || { verbose_report(&[report_for(severity.clone())], &ctx) }
                ))),
                format!("Unknown severity: \"{name}\""),
                "verbose severity {name}"
            );
        }

        let empty = report_for(Severity::Unknown(String::new()));
        assert!(json_report(std::slice::from_ref(&empty)).contains(r#""severity":""#));
        assert!(compact_report(std::slice::from_ref(&empty)).contains("error - Unexpected foo"));
        assert!(tap_report(&[empty]).contains("severity: error"));
        assert!(
            string_report(&[report_for(Severity::Unknown(String::new()))], &ctx)
                .contains("(1 error, 0 warnings)")
        );
        let empty_unknown = report_for(Severity::Unknown(String::new()));
        assert!(
            agent_report(std::slice::from_ref(&empty_unknown), &ctx)
                .contains("a.css:1:1: error r: Unexpected foo")
        );
        assert!(github_report(&[empty_unknown], &ctx).contains("::error "));
    }
    #[test]
    fn json_report_serialises_every_optional_field_and_omits_false_flags() {
        let entry = LintResult {
            source: None,
            errored: true,
            warnings: vec![Warning {
                line: Some(1),
                column: Some(2),
                end_line: Some(1),
                end_column: Some(5),
                fix: Some(WarningFix {
                    range: [0, 3],
                    text: "x".to_owned(),
                }),
                rule: Some("r".to_owned()),
                severity: Some(Severity::Warning),
                text: "t".to_owned(),
                url: Some("u".to_owned()),
            }],
            parse_errors: vec![ParseError {
                line: None,
                column: Some(1),
                stylelint_type: "CssSyntaxError".to_owned(),
                text: "bad".to_owned(),
            }],
            deprecations: vec![Deprecation {
                text: "d".to_owned(),
                reference: Some("ref".to_owned()),
            }],
            invalid_option_warnings: vec![InvalidOptionWarning {
                text: "oops".to_owned(),
            }],
            ignored: true,
            autofixed: false,
            ..LintResult::default()
        };
        assert_eq!(
            json_report(&[entry]),
            concat!(
                r#"[{"deprecations":[{"text":"d","reference":"ref"}],"#,
                r#""invalidOptionWarnings":[{"text":"oops"}],"#,
                r#""parseErrors":[{"column":1,"stylelintType":"CssSyntaxError","text":"bad"}],"#,
                r#""errored":true,"warnings":[{"line":1,"column":2,"endLine":1,"endColumn":5,"#,
                r#""fix":{"range":[0,3],"text":"x"},"rule":"r","severity":"warning","#,
                r#""text":"t","url":"u"}],"ignored":true}]"#,
            ),
        );
    }

    #[test]
    fn verbose_report_colours_an_ignored_file_with_warnings_yellow() {
        let metadata = FxHashMap::default();
        let mut ctx = context(&metadata);
        ctx.render.color = true;
        let mut ignored = entry(
            "a.css",
            vec![warning(
                Some(1),
                Some(1),
                "r",
                Severity::Warning,
                "Unexpected foo",
            )],
        );
        ignored.errored = false;
        ignored.ignored = true;
        let report = verbose_report(&[ignored], &ctx);
        assert!(
            report.contains("\u{1b}[33m  a.css (ignored)\n\u{1b}[39m"),
            "{report}"
        );
    }
}
