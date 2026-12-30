use std::borrow::Cow;
use std::fmt::Write as _;

use crate::format::Context;
use crate::result::LintResult;

use super::path::display_source;
use super::{append_prepared_warnings, max_entry_warnings, warning_without_rule_suffix};

/// Outputs one compact line per problem for consumption by AI agents and similar tools.
pub(crate) fn agent_report<'context>(entries: &[LintResult], ctx: &Context<'context>) -> String {
    let mut output = String::new();
    let mut prepared_warnings = Vec::with_capacity(max_entry_warnings(entries));
    for entry in entries {
        let source = display_source(entry.source.as_deref(), ctx);
        let filename = if source.is_empty() {
            "<unknown>"
        } else {
            source.as_str()
        };
        prepared_warnings.clear();
        append_prepared_warnings(entry, &mut prepared_warnings);
        for warning in &prepared_warnings {
            write!(output, "{filename}").expect("writing to a String cannot fail");
            if let Some(line) = warning.line.filter(|line| *line != 0) {
                write!(output, ":{line}:{}", warning.column.unwrap_or(0))
                    .expect("writing to a String cannot fail");
            }
            write!(output, ": {}", warning.severity.as_str())
                .expect("writing to a String cannot fail");
            if let Some(rule) = warning.rule.filter(|rule| !rule.is_empty()) {
                write!(output, " {rule}").expect("writing to a String cannot fail");
            }
            let message = warning_without_rule_suffix(warning.rule, warning.text.as_ref());
            writeln!(output, ": {}", compact_message(message))
                .expect("writing to a String cannot fail");
        }
    }
    output
}

/// Collapses whitespace runs to single spaces and trims, borrowing when already compact.
fn compact_message(message: &str) -> Cow<'_, str> {
    if is_already_compact(message) {
        return Cow::Borrowed(message);
    }
    let mut compact = String::with_capacity(message.len());
    for word in message.split_whitespace() {
        if !compact.is_empty() {
            compact.push(' ');
        }
        compact.push_str(word);
    }
    Cow::Owned(compact)
}

fn is_already_compact(message: &str) -> bool {
    let mut after_space = true;
    for character in message.chars() {
        if character.is_whitespace() {
            if character != ' ' || after_space {
                return false;
            }
            after_space = true;
        } else {
            after_space = false;
        }
    }
    !after_space
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::Path;

    use super::*;
    use crate::formatters::test_support::{context, context_at, entry, warning};
    use crate::result::{ParseError, Severity};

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
        let metadata = BTreeMap::default();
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
        let metadata = BTreeMap::default();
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
        let metadata = BTreeMap::default();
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
}
