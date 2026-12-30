//! Report model and conversion from engine results.

use oxstyle_diagnostics::{ConfigIssue, Linted, RunFile, RunRule, is_synthetic_rule_id};
pub use oxstyle_diagnostics::{
    Deprecation, Fixable, FixedRule, InvalidOptionWarning, LintResult, ParseError, RuleDescriptor,
    RuleMetadata, Severity, Warning, WarningFix,
};
use rustc_hash::FxHashMap;

/// The results of one run plus the rule metadata their formatters need.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub results: Vec<LintResult>,
    pub rule_metadata: FxHashMap<String, RuleMetadata>,
}

impl Report {
    /// Converts engine results into the canonical model, keeping config issues in
    /// `invalidOptionWarnings`.
    pub fn from_run_files<F, I: ConfigIssue>(
        files: impl IntoIterator<Item = RunFile<F, I>>,
    ) -> Self {
        Self::from_run_files_with_mode(files, true)
    }

    /// Converts engine results for the CLI, which prints config issues separately and
    /// leaves `invalidOptionWarnings` out of formatter results.
    pub fn from_run_files_without_config_issues<F, I: ConfigIssue>(
        files: impl IntoIterator<Item = RunFile<F, I>>,
    ) -> Self {
        Self::from_run_files_with_mode(files, false)
    }

    fn from_run_files_with_mode<F, I: ConfigIssue>(
        files: impl IntoIterator<Item = RunFile<F, I>>,
        include_config_issues: bool,
    ) -> Self {
        let files = files.into_iter();
        let mut results = Vec::with_capacity(files.size_hint().0);
        let mut rule_metadata: FxHashMap<String, RuleMetadata> = FxHashMap::default();
        for file in files {
            let (result, rules) = from_run_file(file, include_config_issues);
            for rule in rules {
                if is_synthetic_rule_id(&rule.name) {
                    continue;
                }
                let fixable = if rule.fixable {
                    Fixable::Yes
                } else {
                    Fixable::No
                };
                let metadata_url = rule.metadata_url;
                let metadata = rule_metadata.entry(rule.name).or_insert_with_key(|name| {
                    let mut metadata = RuleMetadata::new(name, fixable);
                    if let Some(url) = metadata_url {
                        metadata.url = Some(url);
                    }
                    metadata
                });
                metadata.fixable = fixable;
                if let Some(descriptor) = rule.descriptor {
                    metadata.descriptor = Some(descriptor);
                }
            }
            results.push(result);
        }
        Self {
            results,
            rule_metadata,
        }
    }

    /// Wraps already-converted results with empty rule metadata.
    #[must_use]
    pub fn from_results(results: Vec<LintResult>) -> Self {
        Self {
            results,
            rule_metadata: FxHashMap::default(),
        }
    }

    /// Whether any result is errored.
    #[must_use]
    pub fn errored(&self) -> bool {
        self.results.iter().any(|result| result.errored)
    }

    /// Total number of warnings across all results.
    #[must_use]
    pub fn warning_count(&self) -> usize {
        self.results
            .iter()
            .map(|result| result.warnings.len())
            .sum()
    }
}

fn from_run_file<F, I: ConfigIssue>(
    file: RunFile<F, I>,
    include_config_issues: bool,
) -> (LintResult, Vec<RunRule>) {
    let Some(linted) = file.linted else {
        return (
            LintResult {
                source: Some(file.source),
                ignored: true,
                ..LintResult::default()
            },
            Vec::new(),
        );
    };
    let Linted {
        warnings,
        edit_infos,
        fixed: _,
        autofixed,
        fixed_rules,
        rules,
        cached,
        rule_timings: _,
    } = linted;
    let config_errored = include_config_issues
        && file
            .invalid_option_warnings
            .iter()
            .any(ConfigIssue::is_error);
    let invalid_option_warnings: Vec<InvalidOptionWarning> = if include_config_issues {
        file.invalid_option_warnings
            .into_iter()
            .map(|entry| InvalidOptionWarning { text: entry.text() })
            .collect()
    } else {
        Vec::new()
    };
    let custom_urls: Option<FxHashMap<&str, &str>> = if rules
        .iter()
        .any(|rule| !is_synthetic_rule_id(&rule.name) && rule.url.is_some())
    {
        Some(
            rules
                .iter()
                .filter(|rule| !is_synthetic_rule_id(&rule.name))
                .filter_map(|rule| rule.url.as_deref().map(|url| (rule.name.as_str(), url)))
                .collect(),
        )
    } else {
        None
    };
    let mut infos = edit_infos.into_iter();
    let warnings: Vec<Warning> = warnings
        .into_iter()
        .map(|warning| {
            let fix = infos.next().flatten().map(|info| WarningFix {
                range: info.range,
                text: info.text,
            });
            let url = custom_urls
                .as_ref()
                .and_then(|urls| urls.get(warning.rule))
                .map(|url| (*url).to_owned());
            Warning {
                line: Some(warning.line),
                column: Some(warning.column),
                end_line: Some(warning.end_line),
                end_column: Some(warning.end_column),
                fix,
                rule: Some(warning.rule.to_owned()),
                severity: Some(Severity::from_name(warning.severity)),
                text: warning.text,
                url,
            }
        })
        .collect();
    let fixed_rules = fixed_rules
        .into_iter()
        .map(|(rule, count)| FixedRule { rule, count })
        .collect();
    // Only error-level config issues error the result; warning-only config
    // capability notices match the CLI's non-fatal behavior.
    let errored = config_errored
        || warnings
            .iter()
            .any(|warning| warning.severity == Some(Severity::Error));
    (
        LintResult {
            source: Some(file.source),
            errored,
            warnings,
            parse_errors: Vec::new(),
            deprecations: Vec::new(),
            invalid_option_warnings,
            fixed_rules,
            ignored: cached,
            autofixed,
        },
        rules,
    )
}

#[cfg(test)]
mod tests {
    use oxstyle_diagnostics::{EditInfo, Linted, RunFile, RunRule, StylelintWarning};

    use super::*;

    #[derive(Clone, Debug)]
    struct TestConfigIssue {
        text: String,
        error: bool,
    }

    impl TestConfigIssue {
        fn warning(text: &str) -> Self {
            Self {
                text: text.into(),
                error: false,
            }
        }

        fn error(text: &str) -> Self {
            Self {
                text: text.into(),
                error: true,
            }
        }
    }

    impl ConfigIssue for TestConfigIssue {
        fn text(&self) -> String {
            self.text.clone()
        }

        fn is_error(&self) -> bool {
            self.error
        }
    }

    const DESCRIPTOR: RuleDescriptor = RuleDescriptor {
        description: "Enforce short hex colors.",
        category: "style",
        fix: "fixable",
    };

    fn file(severity: &'static str) -> RunFile<(), TestConfigIssue> {
        RunFile {
            source: "a.css".into(),
            linted: Some(Linted {
                warnings: vec![StylelintWarning {
                    line: 1,
                    column: 2,
                    end_line: 1,
                    end_column: 5,
                    rule: "color-hex-length",
                    severity,
                    text: "Expected \"#ffffff\" to be \"#fff\" (color-hex-length)".into(),
                    fix: None,
                }],
                edit_infos: vec![Some(EditInfo {
                    range: [0, 3],
                    text: "new".into(),
                })],
                fixed: None,
                autofixed: false,
                fixed_rules: vec![("color-hex-length".into(), 1)],
                rules: vec![RunRule {
                    name: "color-hex-length".into(),
                    fixable: true,
                    url: Some("https://example.com/hex".into()),
                    metadata_url: None,
                    descriptor: Some(DESCRIPTOR),
                }],
                cached: false,
                rule_timings: Vec::new(),
            }),
            invalid_option_warnings: vec![TestConfigIssue::warning(
                "stylelint.config.json: rules.x: config warning",
            )],
        }
    }

    #[test]
    fn report_converts_linted_results_and_rule_metadata() {
        let report = Report::from_run_files([file("error")]);
        let result = &report.results[0];
        assert_eq!(result.source.as_deref(), Some("a.css"));
        assert!(result.errored);
        assert!(!result.ignored);
        assert!(!result.autofixed);
        assert_eq!(result.invalid_option_warnings.len(), 1);
        assert_eq!(
            result.invalid_option_warnings[0].text,
            "stylelint.config.json: rules.x: config warning"
        );
        assert_eq!(result.warnings.len(), 1);
        let warning = &result.warnings[0];
        assert_eq!(warning.line, Some(1));
        assert_eq!(warning.column, Some(2));
        assert_eq!(warning.end_line, Some(1));
        assert_eq!(warning.end_column, Some(5));
        assert_eq!(
            warning.text,
            "Expected \"#ffffff\" to be \"#fff\" (color-hex-length)"
        );
        assert_eq!(warning.severity, Some(Severity::Error));
        assert_eq!(warning.rule.as_deref(), Some("color-hex-length"));
        assert_eq!(warning.url.as_deref(), Some("https://example.com/hex"));
        let fix = warning.fix.as_ref().expect("edit info is mapped to a fix");
        assert_eq!(fix.range, [0, 3]);
        assert_eq!(fix.text, "new");
        assert_eq!(result.fixed_rules.len(), 1);
        assert_eq!(result.fixed_rules[0].rule, "color-hex-length");
        assert_eq!(result.fixed_rules[0].count, 1);
        assert_eq!(report.rule_metadata.len(), 1);
        let metadata = &report.rule_metadata["color-hex-length"];
        assert_eq!(metadata.fixable, Fixable::Yes);
        assert_eq!(
            metadata.url.as_deref(),
            Some("https://stylelint.io/user-guide/rules/color-hex-length/")
        );
        assert_eq!(metadata.descriptor, Some(DESCRIPTOR));
        assert!(!metadata.deprecated);

        let without_config = Report::from_run_files_without_config_issues([file("error")]);
        assert!(
            without_config.results[0].errored,
            "an error warning errors the result even without config issues"
        );
    }

    #[test]
    fn cli_results_omit_config_issues_and_convert_ignored_files() {
        let report = Report::from_run_files_without_config_issues([file("warning")]);
        assert!(!report.results[0].errored);
        assert!(report.results[0].invalid_option_warnings.is_empty());

        let ignored = Report::from_run_files([RunFile::<(), TestConfigIssue> {
            source: "ignored.css".into(),
            linted: None,
            invalid_option_warnings: Vec::new(),
        }]);
        assert!(ignored.results[0].ignored);
        assert_eq!(ignored.results[0].source.as_deref(), Some("ignored.css"));
        assert!(ignored.results[0].warnings.is_empty());
    }
    #[test]
    fn cached_linted_is_marked_ignored_like_stylelint() {
        let report = Report::from_run_files([RunFile::<(), TestConfigIssue> {
            source: "clean.css".into(),
            linted: Some(Linted::cached()),
            invalid_option_warnings: Vec::new(),
        }]);
        let result = &report.results[0];
        assert!(
            result.ignored,
            "Stylelint maps a cached clean file to ignored"
        );
        assert_eq!(result.source.as_deref(), Some("clean.css"));
        assert!(!result.errored);
        assert!(result.warnings.is_empty());
        assert_eq!(report.warning_count(), 0);
        assert!(!report.errored());
    }

    #[test]
    fn report_converts_unknown_severity_and_empty_edit_infos() {
        let report = Report::from_run_files_without_config_issues([file("fatal")]);
        assert_eq!(
            report.results[0].warnings[0].severity,
            Some(Severity::Unknown("fatal".to_owned()))
        );
        assert!(!report.results[0].errored);

        let mut run = file("warning");
        run.linted.as_mut().expect("linted").edit_infos.clear();
        let report = Report::from_run_files_without_config_issues([run]);
        assert!(report.results[0].warnings[0].fix.is_none());
    }

    #[test]
    fn report_helpers_count_warnings_and_errors_across_results() {
        let report = Report::from_run_files_without_config_issues([file("warning"), file("error")]);
        assert_eq!(report.warning_count(), 2);
        assert!(report.errored());

        let empty = Report::from_results(vec![LintResult::default()]);
        assert_eq!(empty.warning_count(), 0);
        assert!(!empty.errored());
    }
    #[test]
    fn config_warnings_do_not_error_but_config_errors_do() {
        let mut warning_only = file("warning");
        warning_only
            .linted
            .as_mut()
            .expect("linted")
            .warnings
            .clear();
        let report = Report::from_run_files([warning_only]);
        assert!(!report.results[0].errored);
        assert!(!report.errored());
        assert_eq!(report.results[0].invalid_option_warnings.len(), 1);
        assert!(
            report.results[0].invalid_option_warnings[0]
                .text
                .contains("stylelint.config.json")
        );

        let mut error_only = file("warning");
        {
            let linted = error_only.linted.as_mut().expect("linted");
            linted.warnings.clear();
            error_only.invalid_option_warnings[0] =
                TestConfigIssue::error("stylelint.config.json: rules.x: broken");
        }
        let report = Report::from_run_files([error_only]);
        assert!(report.results[0].errored);
        assert!(report.errored());
        assert!(
            report.results[0].invalid_option_warnings[0]
                .text
                .contains("broken")
        );
    }

    #[test]
    fn synthetic_rule_ids_do_not_create_metadata_or_urls() {
        for name in ["configuration", "suppressions", "CssSyntaxError"] {
            assert_eq!(RuleMetadata::new(name, Fixable::No).url, None, "{name}");
        }
        let mut run = file("warning");
        {
            let linted = run.linted.as_mut().expect("linted");
            linted.warnings.clear();
            linted.rules = vec![
                RunRule {
                    name: "suppressions".into(),
                    fixable: false,
                    url: Some("https://example.com/dead".into()),
                    metadata_url: None,
                    descriptor: None,
                },
                RunRule {
                    name: "configuration".into(),
                    fixable: false,
                    url: Some("https://example.com/dead".into()),
                    metadata_url: None,
                    descriptor: None,
                },
            ];
        }
        let report = Report::from_run_files([run]);
        assert!(report.rule_metadata.is_empty());
    }

    #[test]
    fn report_merges_rule_metadata_from_later_files_and_omits_missing_urls() {
        let first = file("error");
        let mut second = file("warning");
        {
            let linted = second.linted.as_mut().expect("linted");
            linted.rules[0].fixable = false;
            linted.rules[0].url = None;
        }
        let report = Report::from_run_files_without_config_issues([first, second]);
        assert_eq!(report.rule_metadata.len(), 1);
        assert_eq!(
            report.rule_metadata["color-hex-length"].fixable,
            Fixable::No
        );
        assert_eq!(report.results[1].warnings[0].url, None);
        assert_eq!(
            report.rule_metadata["color-hex-length"].url.as_deref(),
            Some("https://stylelint.io/user-guide/rules/color-hex-length/")
        );
    }
}
