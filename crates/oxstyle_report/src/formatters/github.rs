use std::fmt::Write as _;

use crate::format::Context;
use crate::result::{LintResult, Severity};

use super::path::display_source;
use super::{append_prepared_warnings, max_entry_warnings, plural, warning_without_rule_suffix};

fn github_escape_data(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '\r' => escaped.push_str("%0D"),
            '\n' => escaped.push_str("%0A"),
            '%' => escaped.push_str("%25"),
            _ => escaped.push(character),
        }
    }
    escaped
}

fn github_escape_property(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '\r' => escaped.push_str("%0D"),
            '\n' => escaped.push_str("%0A"),
            ':' => escaped.push_str("%3A"),
            ',' => escaped.push_str("%2C"),
            '%' => escaped.push_str("%25"),
            _ => escaped.push(character),
        }
    }
    escaped
}

fn github_severity(severity: &Severity) -> &'static str {
    match severity {
        Severity::Error => "error",
        _ => "warning",
    }
}

/// Outputs GitHub Actions annotations and a result summary.
pub(crate) fn github_report<'context>(entries: &[LintResult], ctx: &Context<'context>) -> String {
    let mut output = String::new();
    let mut warnings_count = 0usize;
    let mut errors_count = 0usize;
    let mut prepared_warnings = Vec::with_capacity(max_entry_warnings(entries));
    for entry in entries {
        let source = display_source(entry.source.as_deref(), ctx);
        prepared_warnings.clear();
        append_prepared_warnings(entry, &mut prepared_warnings);
        for warning in &prepared_warnings {
            let severity = github_severity(warning.severity);
            if matches!(warning.severity, Severity::Error) {
                errors_count += 1;
            } else {
                warnings_count += 1;
            }
            let rule = warning.rule.filter(|rule| !rule.is_empty());
            let title = github_escape_property(rule.unwrap_or("oxstyle"));
            let message = github_escape_data(warning_without_rule_suffix(
                warning.rule,
                warning.text.as_ref(),
            ));
            if source.is_empty() {
                writeln!(output, "::{severity} title={title}::{message}")
                    .expect("writing to a String cannot fail");
            } else {
                let line = warning.line.unwrap_or(0);
                let column = warning.column.unwrap_or(0);
                let end_line = warning.end_line.unwrap_or(line);
                let end_column = warning.end_column.unwrap_or(column);
                let escaped_filename = github_escape_property(&source);
                let filename_data = github_escape_data(&source);
                writeln!(
                    output,
                    "::{severity} file={escaped_filename},line={line},endLine={end_line},col={column},endColumn={end_column},title={title}::{filename_data}:{line}:{column}: {message}"
                )
                .expect("writing to a String cannot fail");
            }
        }
    }
    let total = warnings_count + errors_count;
    if total > 0 {
        output.push('\n');
    }
    writeln!(
        output,
        "Found {} warning{} and {} error{}.",
        warnings_count,
        plural(warnings_count),
        errors_count,
        plural(errors_count),
    )
    .expect("writing to a String cannot fail");
    output
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::Path;

    use super::*;
    use crate::formatters::test_support::{context, context_at, entry, warning};
    use crate::result::Severity;

    #[test]
    fn github_report_prints_annotations_and_summary() {
        let metadata = BTreeMap::default();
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
        let metadata = BTreeMap::default();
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
}
