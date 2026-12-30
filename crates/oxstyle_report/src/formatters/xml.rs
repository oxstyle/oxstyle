use std::fmt::Write as _;

use crate::format::Context;
use crate::result::{LintResult, Severity};

use super::path::display_source;
use super::{append_prepared_warnings, warning_without_rule_suffix};

fn xml_escape(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            '\t' | '\n' | '\r' => escaped.push(character),
            character if character.is_control() => escaped.push(' '),
            character => escaped.push(character),
        }
    }
    escaped
}

fn xml_severity(severity: &Severity) -> &'static str {
    match severity {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Info | Severity::Success | Severity::Unknown(_) => "info",
    }
}

/// Outputs a Checkstyle XML report.
pub(crate) fn checkstyle_report<'context>(
    entries: &[LintResult],
    ctx: &Context<'context>,
) -> String {
    let mut output =
        String::from("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<checkstyle version=\"4.3\">\n");
    let mut prepared_warnings = Vec::new();
    for entry in entries {
        prepared_warnings.clear();
        append_prepared_warnings(entry, &mut prepared_warnings);
        if prepared_warnings.is_empty() {
            continue;
        }
        let source = display_source(entry.source.as_deref(), ctx);
        let _ = writeln!(output, "  <file name=\"{}\">", xml_escape(&source));
        for warning in &prepared_warnings {
            let line = warning.line.unwrap_or(0);
            let column = warning.column.unwrap_or(0);
            let severity = xml_severity(warning.severity);
            let message = warning_without_rule_suffix(warning.rule, warning.text.as_ref());
            let rule = warning.rule.unwrap_or("");
            let _ = writeln!(
                output,
                "    <error line=\"{line}\" column=\"{column}\" severity=\"{severity}\" message=\"{}\" source=\"{}\" />",
                xml_escape(message),
                xml_escape(rule)
            );
        }
        output.push_str("  </file>\n");
    }
    output.push_str("</checkstyle>\n");
    output
}

/// Outputs a JUnit XML report.
pub(crate) fn junit_report<'context>(entries: &[LintResult], ctx: &Context<'context>) -> String {
    let mut suites = String::new();
    let mut total_errors = 0usize;
    let mut total_failures = 0usize;
    let mut prepared_warnings = Vec::new();
    for entry in entries {
        prepared_warnings.clear();
        append_prepared_warnings(entry, &mut prepared_warnings);
        if prepared_warnings.is_empty() {
            continue;
        }
        let source = display_source(entry.source.as_deref(), ctx);
        let mut cases = String::new();
        let mut errors = 0usize;
        let mut failures = 0usize;
        for warning in &prepared_warnings {
            let is_error = matches!(warning.severity, Severity::Error);
            if is_error {
                errors += 1;
            } else {
                failures += 1;
            }
            let tag = if is_error { "error" } else { "failure" };
            let rule = xml_escape(warning.rule.unwrap_or(""));
            let message = warning_without_rule_suffix(warning.rule, warning.text.as_ref());
            let escaped_message = xml_escape(message);
            let line = warning.line.unwrap_or(0);
            let column = warning.column.unwrap_or(0);
            let _ = write!(
                cases,
                "\n    <testcase name=\"{rule}\">\n      <{tag} message=\"{escaped_message}\">line {line}, column {column}, {escaped_message}</{tag}>\n    </testcase>",
            );
        }
        total_errors += errors;
        total_failures += failures;
        let _ = writeln!(
            suites,
            "  <testsuite name=\"{}\" tests=\"{}\" disabled=\"0\" errors=\"{errors}\" failures=\"{failures}\">{cases}\n  </testsuite>",
            xml_escape(&source),
            prepared_warnings.len()
        );
    }
    let tests = total_errors + total_failures;
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<testsuites name=\"Oxstyle\" tests=\"{tests}\" failures=\"{total_failures}\" errors=\"{total_errors}\">\n{suites}</testsuites>\n"
    )
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::Path;

    use super::*;
    use crate::formatters::test_support::{context_at, entry, warning};
    use crate::result::{ParseError, Severity};

    #[test]
    fn checkstyle_report_groups_files_and_escapes_xml() {
        let metadata = BTreeMap::default();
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
        let metadata = BTreeMap::default();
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
}
