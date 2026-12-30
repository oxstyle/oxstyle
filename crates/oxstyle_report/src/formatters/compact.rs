use std::fmt::Write as _;

use crate::result::LintResult;

use super::{
    OptionalNumber, SeverityCounts, append_prepared_warnings, max_entry_warnings, write_count,
};

pub(crate) fn compact_report(entries: &[LintResult]) -> String {
    let mut output = String::new();
    let mut prepared_warnings = Vec::with_capacity(max_entry_warnings(entries));
    for entry in entries {
        let source = entry.source.as_deref().unwrap_or("undefined");
        prepared_warnings.clear();
        append_prepared_warnings(entry, &mut prepared_warnings);
        for warning in &prepared_warnings {
            writeln!(
                output,
                "{source}: line {}, col {}, {} - {}",
                OptionalNumber(warning.line),
                OptionalNumber(warning.column),
                warning.severity.as_str(),
                warning.text,
            )
            .expect("writing to a String cannot fail");
        }
    }
    output
}

pub(crate) fn unix_report(entries: &[LintResult]) -> String {
    let mut output = String::new();
    let mut severity_counts = SeverityCounts::default();
    let mut prepared_warnings = Vec::with_capacity(max_entry_warnings(entries));
    for entry in entries {
        let source = entry.source.as_deref().unwrap_or("undefined");
        prepared_warnings.clear();
        append_prepared_warnings(entry, &mut prepared_warnings);
        for warning in &prepared_warnings {
            severity_counts.count(warning.severity);
            writeln!(
                output,
                "{source}:{}:{}: {} [{}]",
                OptionalNumber(warning.line),
                OptionalNumber(warning.column),
                warning.text,
                warning.severity.as_str(),
            )
            .expect("writing to a String cannot fail");
        }
    }
    if output.is_empty() {
        return output;
    }
    output.push('\n');
    let total = severity_counts.error + severity_counts.warning;
    write_count(&mut output, total, "problem");
    output.push_str(" (");
    write_count(&mut output, severity_counts.error, "error");
    output.push_str(", ");
    write_count(&mut output, severity_counts.warning, "warning");
    output.push_str(")\n");
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formatters::test_support::warning;
    use crate::result::{ParseError, Severity};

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
}
