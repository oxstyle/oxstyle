//! Implementations of the report formatters.
//!
//! The module implements `agent`, `checkstyle`, `compact`, `github`, `gitlab`, `json`,
//! `junit`, `sarif`, `string`, `tap`, `unix` and `verbose`. The Stylelint formatters are
//! byte-compatible with Stylelint's output; `checkstyle`, `junit` and `sarif` are
//! oxlint-style CI formats built on the same result model.
//!
//! Terminal capabilities come from the explicit [`RenderContext`](crate::RenderContext)
//! resolved by the caller; formatters do not read environment variables or
//! terminal state. Only the GitLab formatter checks for a `.git` directory on
//! disk to shorten paths.
//!
//! # Documented deviations
//!
//! - A TTY with unknown columns yields `NaN` widths in JavaScript; this port
//!   assumes [`RenderContext::DEFAULT_COLUMNS`](crate::RenderContext::DEFAULT_COLUMNS).
//! - `Severity::Info`, `Severity::Success` and `Severity::Unknown` panic where
//!   JavaScript throws; the first two are not reachable from real Stylelint rule
//!   output and an unknown value comes only from arbitrary formatter input.
//! - Windows `path.relative` (drive letters, case folding) is not modelled;
//!   POSIX paths are exact.
//! - The JavaScript location comparator is inconsistent for an `undefined`
//!   column; this port orders totally. The two differ only on inputs Stylelint
//!   never produces.

use std::borrow::Cow;
use std::fmt::{self, Write as _};

use crate::result::{LintResult, ParseError, Severity, Warning};

mod agent;
mod compact;
mod github;
mod gitlab;
mod json;
mod path;
mod sarif;
mod string;
mod tap;
mod xml;

pub(super) use agent::agent_report;
pub(super) use compact::{compact_report, unix_report};
pub(super) use github::github_report;
pub(super) use gitlab::gitlab_report;
pub(super) use json::json_report;
pub(super) use sarif::sarif_report;
pub(super) use string::{string_report, verbose_report};
pub(super) use tap::tap_report;
pub(super) use xml::{checkstyle_report, junit_report};

static DEFAULT_SEVERITY: Severity = Severity::Error;

struct PreparedWarning<'entries> {
    line: Option<usize>,
    column: Option<usize>,
    end_line: Option<usize>,
    end_column: Option<usize>,
    rule: Option<&'entries str>,
    severity: &'entries Severity,
    text: Cow<'entries, str>,
}

fn prepare_warning(warning: &Warning) -> PreparedWarning<'_> {
    let severity = warning
        .severity
        .as_ref()
        .filter(|severity| !severity.as_str().is_empty())
        .unwrap_or(&DEFAULT_SEVERITY);
    PreparedWarning {
        line: warning.line,
        column: warning.column,
        end_line: warning.end_line,
        end_column: warning.end_column,
        rule: warning.rule.as_deref(),
        severity,
        text: Cow::Borrowed(warning.text.as_str()),
    }
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct LocationKey {
    has_line: bool,
    line: usize,
    column: Option<usize>,
}

/// Sort key matching Stylelint's warning comparator: warnings with a line come
/// before positionless ones, ordered by line and then column.
fn location_key(line: Option<usize>, column: Option<usize>) -> LocationKey {
    let line = line.filter(|line| *line != 0);
    LocationKey {
        has_line: line.is_some(),
        line: line.unwrap_or(0),
        column,
    }
}

struct PreparedEntries<'entries> {
    warnings: Vec<PreparedWarning<'entries>>,
    warning_ranges: Vec<std::ops::Range<usize>>,
}

fn collect_prepared_warnings<'entries>(
    entries: &'entries [LintResult],
) -> PreparedEntries<'entries> {
    let warning_count = entries
        .iter()
        .map(|entry| entry.warnings.len() + entry.parse_errors.len())
        .sum();
    let mut warnings = Vec::with_capacity(warning_count);
    let mut warning_ranges = Vec::with_capacity(entries.len());
    for entry in entries {
        let start = warnings.len();
        append_prepared_warnings(entry, &mut warnings);
        warning_ranges.push(start..warnings.len());
    }
    PreparedEntries {
        warnings,
        warning_ranges,
    }
}

fn parse_error_text(error: &ParseError) -> String {
    let mut text = String::with_capacity(error.text.len() + error.stylelint_type.len() + 3);
    text.push_str(&error.text);
    text.push_str(" (");
    text.push_str(&error.stylelint_type);
    text.push(')');
    text
}

/// Folds parse errors into warnings, defaults the severity and sorts the newly
/// appended range by position, without cloning the warnings.
fn append_prepared_warnings<'entries>(
    entry: &'entries LintResult,
    warnings: &mut Vec<PreparedWarning<'entries>>,
) {
    let start = warnings.len();
    warnings.extend(entry.warnings.iter().map(prepare_warning));
    warnings.extend(entry.parse_errors.iter().map(|error| PreparedWarning {
        line: error.line,
        column: error.column,
        end_line: None,
        end_column: None,
        rule: Some(error.stylelint_type.as_str()),
        severity: &DEFAULT_SEVERITY,
        text: Cow::Owned(parse_error_text(error)),
    }));
    warnings[start..].sort_by_key(|warning| location_key(warning.line, warning.column));
}

/// Test-only wrapper around [`append_prepared_warnings`].
#[cfg(test)]
fn prepare_entry_warnings(entry: &LintResult) -> Vec<PreparedWarning<'_>> {
    let mut warnings = Vec::new();
    append_prepared_warnings(entry, &mut warnings);
    warnings
}

fn write_usize(output: &mut String, value: usize) {
    write!(output, "{value}").expect("writing to a String cannot fail");
}

/// Formats an optional report position, rendering `None` as `undefined`.
struct OptionalNumber(Option<usize>);

impl fmt::Display for OptionalNumber {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Some(value) => write!(formatter, "{value}"),
            None => formatter.write_str("undefined"),
        }
    }
}

fn max_entry_warnings(entries: &[LintResult]) -> usize {
    entries
        .iter()
        .map(|entry| entry.warnings.len() + entry.parse_errors.len())
        .max()
        .unwrap_or(0)
}

fn warning_without_rule_suffix<'text>(rule: Option<&str>, text: &'text str) -> &'text str {
    match rule.filter(|rule| !rule.is_empty()) {
        Some(rule) => {
            let end = strip_rule_suffix_end(text, text.len(), rule);
            &text[..end]
        }
        None => text,
    }
}

#[derive(Debug, Default)]
struct SeverityCounts {
    error: usize,
    warning: usize,
}

impl SeverityCounts {
    /// Counts one warning severity.
    ///
    /// # Panics
    ///
    /// Panics for [`Severity::Info`], [`Severity::Success`] and
    /// [`Severity::Unknown`]. Stylelint never produces the first two from a rule:
    /// its severities are `error` and `warning`, and a missing severity defaults to
    /// `error`. The two extra known variants exist because the formatter symbols
    /// and colors know how to render them; an unknown value is preserved for JSON
    /// and panics here just as Stylelint throws `Unknown severity`.
    fn count(&mut self, severity: &Severity) {
        match severity {
            Severity::Error => self.error += 1,
            Severity::Warning => self.warning += 1,
            Severity::Info | Severity::Success | Severity::Unknown(_) => {
                panic!("Unknown severity: \"{severity}\"")
            }
        }
    }
}

fn push_pluralized(output: &mut String, word: &str, count: usize) {
    output.push_str(word);
    output.push_str(plural(count));
}

fn write_count(output: &mut String, count: usize, noun: &str) {
    write_usize(output, count);
    output.push(' ');
    push_pluralized(output, noun, count);
}

const fn plural(count: usize) -> &'static str {
    if count == 1 { "" } else { "s" }
}

/// Index of `text` after removing a trailing `" (rule)"` suffix, if present.
fn strip_rule_suffix_end(text: &str, mut end: usize, rule: &str) -> usize {
    let suffix_len = rule.len() + 3; // " (" + rule + ")"
    if end < suffix_len {
        return end;
    }
    let bytes = text.as_bytes();
    let start = end - suffix_len;
    if bytes[start] == b' '
        && bytes[start + 1] == b'('
        && bytes[end - 1] == b')'
        && &bytes[start + 2..end - 1] == rule.as_bytes()
    {
        end = start;
    }
    end
}

#[cfg(test)]
mod test_support {
    use std::{collections::BTreeMap, path::Path};

    use crate::format::Context;
    use crate::render::RenderContext;
    use crate::result::{LintResult, RuleMetadata, Severity, Warning};

    pub(super) fn warning(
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

    pub(super) fn entry(source: &str, warnings: Vec<Warning>) -> LintResult {
        LintResult {
            source: Some(source.to_owned()),
            errored: !warnings.is_empty(),
            warnings,
            ..LintResult::default()
        }
    }

    pub(super) fn context_at<'context>(
        cwd: &'context Path,
        process_cwd: &'context Path,
        rule_metadata: &'context BTreeMap<String, RuleMetadata>,
    ) -> Context<'context> {
        Context {
            render: RenderContext::new(Some(cwd), process_cwd),
            rule_metadata,
        }
    }

    pub(super) fn context<'context>(
        rule_metadata: &'context BTreeMap<String, RuleMetadata>,
    ) -> Context<'context> {
        context_at(Path::new("."), Path::new("."), rule_metadata)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::test_support::{context, entry, warning};
    use super::*;
    use crate::result::Severity;

    #[test]
    fn prepare_places_positionless_warnings_first() {
        let entry = entry(
            "a.css",
            vec![
                warning(Some(2), Some(1), "b", Severity::Error, "second line"),
                warning(None, None, "c", Severity::Error, "no position"),
                warning(Some(1), Some(5), "a", Severity::Error, "first line"),
            ],
        );
        let texts: Vec<String> = prepare_entry_warnings(&entry)
            .into_iter()
            .map(|warning| warning.text.into_owned())
            .collect();
        assert_eq!(texts, ["no position", "first line", "second line"]);
    }

    #[test]
    fn prepare_defaults_a_missing_severity_to_error() {
        let entry = entry(
            "a.css",
            vec![Warning {
                text: "Anonymous error".into(),
                ..Warning::default()
            }],
        );
        let warnings = prepare_entry_warnings(&entry);
        assert_eq!(warnings[0].severity, &Severity::Error);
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
        let texts: Vec<String> = prepare_entry_warnings(&entry)
            .into_iter()
            .map(|warning| warning.text.into_owned())
            .collect();
        assert_eq!(texts, ["missing", "two"]);
    }

    #[test]
    fn uncommon_severities_behave_consistently_across_formatters() {
        let report_for = |severity: Severity| {
            entry(
                "a.css",
                vec![warning(Some(1), Some(1), "r", severity, "Unexpected foo")],
            )
        };
        let metadata = BTreeMap::default();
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
}
