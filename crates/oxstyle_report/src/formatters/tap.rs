use std::borrow::Cow;
use std::fmt::Write as _;

use crate::result::LintResult;

use super::{OptionalNumber, PreparedWarning, append_prepared_warnings, max_entry_warnings};

pub(crate) fn tap_report(entries: &[LintResult]) -> String {
    let mut output = String::new();
    let max_warnings = max_entry_warnings(entries);
    let mut groups = TapRuleGroups::with_capacity(max_warnings);
    let mut prepared_warnings = Vec::with_capacity(max_warnings);
    writeln!(output, "TAP version 14\n1..{}", entries.len())
        .expect("writing to a String cannot fail");
    for (index, entry) in entries.iter().enumerate() {
        // An ignored file is never treated as a failure, so `errored` is false.
        let skip = if entry.ignored { " # SKIP ignored" } else { "" };
        let status = if entry.errored { "not " } else { "" };
        let source = tap_escape(entry.source.as_deref().unwrap_or("undefined"));
        writeln!(output, "{status}ok {} - {source}{skip}", index + 1)
            .expect("writing to a String cannot fail");
        if !entry.errored {
            continue;
        }
        prepared_warnings.clear();
        append_prepared_warnings(entry, &mut prepared_warnings);
        output.push_str("  ---\n");
        write_tap_warnings(&mut output, &prepared_warnings, &mut groups);
        output.push_str("  ...\n");
    }
    output
}

fn tap_rule<'entry>(warning: &'entry PreparedWarning<'entry>) -> &'entry str {
    match warning.rule {
        Some(rule) if !rule.is_empty() => rule,
        _ => "unknown",
    }
}

struct TapRuleGroups {
    /// Index of the first warning of each rule group, in insertion order.
    first_warning_indices: Vec<usize>,
    /// Number of warnings in each rule group.
    group_counts: Vec<usize>,
    /// Insertion indices of the groups in `Object.entries` order.
    group_order: Vec<usize>,
    /// Start position of each rule group in `sorted_warnings`.
    warning_starts: Vec<usize>,
    /// Number of warnings already placed in each rule group while merging.
    filled_counts: Vec<usize>,
    /// Warning indices grouped by rule in output order.
    sorted_warnings: Vec<usize>,
}

impl TapRuleGroups {
    fn with_capacity(capacity: usize) -> Self {
        Self {
            first_warning_indices: Vec::with_capacity(capacity),
            group_counts: Vec::with_capacity(capacity),
            group_order: Vec::with_capacity(capacity),
            warning_starts: Vec::with_capacity(capacity),
            filled_counts: Vec::with_capacity(capacity),
            sorted_warnings: Vec::with_capacity(capacity),
        }
    }
}

fn write_tap_warnings(
    output: &mut String,
    warnings: &[PreparedWarning<'_>],
    groups: &mut TapRuleGroups,
) {
    if warnings.is_empty() {
        return;
    }
    groups.first_warning_indices.clear();
    groups.group_counts.clear();
    for (warning_index, warning) in warnings.iter().enumerate() {
        let rule = tap_rule(warning);
        let group_index = groups
            .first_warning_indices
            .iter()
            .position(|&first_warning_index| tap_rule(&warnings[first_warning_index]) == rule);
        match group_index {
            Some(group_index) => groups.group_counts[group_index] += 1,
            None => {
                groups.first_warning_indices.push(warning_index);
                groups.group_counts.push(1);
            }
        }
    }
    let group_count = groups.first_warning_indices.len();
    groups.group_order.clear();
    groups.group_order.extend(0..group_count);
    {
        let first_warning_indices = &groups.first_warning_indices;
        groups.group_order.sort_by_key(|&group_index| {
            array_index(tap_rule(&warnings[first_warning_indices[group_index]]))
                .map_or((1_u8, 0_u32), |index| (0, index))
        });
    }
    groups.warning_starts.resize(group_count, 0);
    groups.filled_counts.resize(group_count, 0);
    let mut offset = 0usize;
    for &group_index in &groups.group_order {
        groups.warning_starts[group_index] = offset;
        groups.filled_counts[group_index] = 0;
        offset += groups.group_counts[group_index];
    }
    groups.sorted_warnings.clear();
    groups.sorted_warnings.resize(warnings.len(), 0);
    for (warning_index, warning) in warnings.iter().enumerate() {
        let rule = tap_rule(warning);
        let group_index = groups
            .first_warning_indices
            .iter()
            .position(|&first_warning_index| tap_rule(&warnings[first_warning_index]) == rule)
            .expect("every warning has a group");
        let position = groups.warning_starts[group_index] + groups.filled_counts[group_index];
        groups.sorted_warnings[position] = warning_index;
        groups.filled_counts[group_index] += 1;
    }
    for &group_index in &groups.group_order {
        let rule = tap_rule(&warnings[groups.first_warning_indices[group_index]]);
        writeln!(output, "  {rule}:").expect("writing to a String cannot fail");
        let start = groups.warning_starts[group_index];
        let end = start + groups.group_counts[group_index];
        for &warning_index in &groups.sorted_warnings[start..end] {
            let warning = &warnings[warning_index];
            output.push_str("    - message: ");
            write_json_string(output, warning.text.as_ref());
            output.push('\n');
            writeln!(output, "      severity: {}", warning.severity.as_str())
                .expect("writing to a String cannot fail");
            writeln!(output, "      line: {}", OptionalNumber(warning.line),)
                .expect("writing to a String cannot fail");
            writeln!(output, "      column: {}", OptionalNumber(warning.column),)
                .expect("writing to a String cannot fail");
            // `isNumber()` is exactly `Option::is_some` here: `0` and `NaN`
            // cannot reach an `Option<usize>`.
            if let Some(end_line) = warning.end_line {
                writeln!(output, "      endLine: {end_line}")
                    .expect("writing to a String cannot fail");
            }
            if let Some(end_column) = warning.end_column {
                writeln!(output, "      endColumn: {end_column}")
                    .expect("writing to a String cannot fail");
            }
        }
    }
}

/// Writes `text` as a JSON string exactly as `serde_json::to_string` does:
/// only quotes, backslashes and C0 controls are escaped, with lowercase hex
/// digits for the generic control escape.
fn write_json_string(output: &mut String, text: &str) {
    let bytes = text.as_bytes();
    if !bytes
        .iter()
        .any(|byte| *byte < 0x20 || matches!(*byte, b'"' | b'\\'))
    {
        output.push('"');
        output.push_str(text);
        output.push('"');
        return;
    }

    const HEX: &[u8; 16] = b"0123456789abcdef";
    output.push('"');
    let mut run_start = 0usize;
    for (index, &byte) in bytes.iter().enumerate() {
        let escape = match byte {
            b'"' => Some("\\\""),
            b'\\' => Some("\\\\"),
            0x08 => Some("\\b"),
            0x09 => Some("\\t"),
            0x0a => Some("\\n"),
            0x0c => Some("\\f"),
            0x0d => Some("\\r"),
            0x00..=0x1f => None,
            _ => continue,
        };
        if run_start < index {
            output.push_str(&text[run_start..index]);
        }
        run_start = index + 1;
        if let Some(escape) = escape {
            output.push_str(escape);
        } else {
            output.push_str("\\u00");
            output.push(char::from(HEX[(byte >> 4) as usize]));
            output.push(char::from(HEX[(byte & 0x0f) as usize]));
        }
    }

    if run_start < bytes.len() {
        output.push_str(&text[run_start..]);
    }
    output.push('"');
}

/// Escapes the two characters TAP 14 reserves in a test point description.
fn tap_escape(text: &str) -> Cow<'_, str> {
    if !text.bytes().any(|byte| matches!(byte, b'\\' | b'#')) {
        return Cow::Borrowed(text);
    }
    let mut output = String::with_capacity(text.len() + 1);
    for character in text.chars() {
        if matches!(character, '\\' | '#') {
            output.push('\\');
        }
        output.push(character);
    }
    Cow::Owned(output)
}

/// The array index a property name denotes, if any.
///
/// `Object.entries` lists canonical array-index keys (`"0"`, `"7"`, up to
/// `2^32 - 2`, no leading zeros) first in ascending order, and every other key
/// after them in insertion order.
fn array_index(property_name: &str) -> Option<u32> {
    let canonical =
        property_name == "0" || (!property_name.is_empty() && !property_name.starts_with('0'));
    if !canonical || !property_name.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    property_name
        .parse::<u32>()
        .ok()
        .filter(|index| *index != u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formatters::test_support::{entry, warning};
    use crate::result::{ParseError, Severity, Warning};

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
            assert!(
                position > last,
                "group `{rule}` out of group_order: {grouped}"
            );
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
}
