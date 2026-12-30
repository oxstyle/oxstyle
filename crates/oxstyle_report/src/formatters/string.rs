use std::borrow::Cow;
use std::fmt::Write as _;
use std::path::Path;

use super::path::write_relative_path;
use crate::format::Context;
use crate::render::RenderContext;
#[cfg(test)]
use crate::result::Warning;
use crate::result::{Fixable, LintResult, RuleMetadata, Severity};
use crate::style::{Painter, TextStyle};
use crate::text::{for_each_wrapped_line, is_report_whitespace, text_width, trim_report_end};

use super::{
    PreparedEntries, PreparedWarning, SeverityCounts, collect_prepared_warnings,
    strip_rule_suffix_end, write_count, write_usize,
};

/// Leading indentation of every report row.
const INDENT: &str = "  ";
/// Gap between the four cells of a report row.
const CELL_GAP: &str = "  ";

/// Renders the human-readable report used by the `string` formatter.
///
/// # Panics
///
/// Panics for [`Severity::Info`], [`Severity::Success`] or
/// [`Severity::Unknown`], as Stylelint throws `Unknown severity` for them.
#[must_use]
pub(crate) fn string_report<'context>(entries: &[LintResult], ctx: &Context<'context>) -> String {
    let prepared_entries = collect_prepared_warnings(entries);
    let painter = ctx.painter();
    string_report_prepared(entries, &prepared_entries, ctx, painter)
}

/// Renders the report used by the `verbose` formatter.
///
/// `stringFormatter` mutates the lint results while it prints them, and
/// `verboseFormatter` then reads `result.warnings` back — so parse errors and
/// defaulted severities appear in the summary. Preparing every warning once
/// gives the same order without the mutation.
///
/// # Panics
///
/// Panics for [`Severity::Info`], [`Severity::Success`] or
/// [`Severity::Unknown`], as Stylelint throws `Unknown severity` for them.
#[must_use]
pub(crate) fn verbose_report<'context>(entries: &[LintResult], ctx: &Context<'context>) -> String {
    let painter = ctx.painter();
    let prepared_entries = collect_prepared_warnings(entries);
    let mut output = string_report_prepared(entries, &prepared_entries, ctx, painter);
    if output.is_empty() {
        output.push('\n');
    }

    let sources = entries.len();
    let ignored = entries.iter().filter(|entry| entry.ignored).count();
    // `pluralize('source', results.length)` uses the total, not the checked
    // count: the original prints "0 of 1 source checked".
    painter.write_styled(&mut output, TextStyle::Underline, |output| {
        if ignored > 0 {
            write!(output, "{} of {sources} ", sources - ignored)
                .expect("writing to a String cannot fail");
        } else {
            write!(output, "{sources} ").expect("writing to a String cannot fail");
        }
        let source_word = if sources == 1 { "source" } else { "sources" };
        writeln!(output, "{source_word} checked").expect("writing to a String cannot fail");
    });

    for (index, entry) in entries.iter().enumerate() {
        let warnings = &prepared_entries.warnings[prepared_entries.warning_ranges[index].clone()];
        let text_style = if entry.errored {
            TextStyle::Red
        } else if warnings.is_empty() {
            if entry.ignored {
                TextStyle::Dim
            } else {
                TextStyle::Green
            }
        } else {
            TextStyle::Yellow
        };
        painter.write_styled(&mut output, text_style, |output| {
            output.push_str("  ");
            write_source_link(output, entry.source.as_deref(), ctx);
            if entry.ignored {
                output.push_str(" (ignored)");
            }
            output.push('\n');
        });
    }

    let has_warnings = !prepared_entries.warnings.is_empty();
    if !has_warnings {
        output.push_str("\n0 problems found\n");
    } else {
        let mut rule_counts: Vec<(Option<&str>, usize)> =
            Vec::with_capacity(prepared_entries.warnings.len().min(16));
        for severity in [Severity::Error, Severity::Warning] {
            rule_counts.clear();
            let mut problem_count = 0usize;
            for warning in &prepared_entries.warnings {
                if warning.severity != &severity {
                    continue;
                }
                problem_count += 1;
                match rule_counts
                    .iter_mut()
                    .find(|(existing, _)| *existing == warning.rule)
                {
                    Some((_, count)) => *count += 1,
                    None => rule_counts.push((warning.rule, 1)),
                }
            }
            if problem_count == 0 {
                continue;
            }
            output.push('\n');
            painter.write_styled(&mut output, TextStyle::Underline, |output| {
                write_count(output, problem_count, severity.as_str());
                output.push_str(" found\n");
            });
            for &(rule, count) in &rule_counts {
                let metadata = rule.and_then(|rule| ctx.rule_metadata.get(rule));
                let fixable = metadata.is_some_and(|metadata| metadata.fixable.is_truthy());
                let deprecated = metadata.is_some_and(|metadata| metadata.deprecated);
                painter.write_styled(&mut output, TextStyle::Dim, |output| {
                    output.push_str("  ");
                    write_rule_link(output, rule, metadata, ctx);
                    write!(output, ": {count}").expect("writing to a String cannot fail");
                    match (fixable, deprecated) {
                        (true, true) => output.push_str(" (maybe fixable, deprecated)"),
                        (true, false) => output.push_str(" (maybe fixable)"),
                        (false, true) => output.push_str(" (deprecated)"),
                        (false, false) => {}
                    }
                    output.push('\n');
                });
            }
        }
    }

    let fixed = collect_fixed_rules(entries);
    if !fixed.is_empty() {
        let total: usize = fixed.iter().map(|(_, count)| *count).sum();
        output.push('\n');
        painter.write_styled(&mut output, TextStyle::Underline, |output| {
            write_count(output, total, "problem");
            output.push_str(" fixed");
        });
        output.push('\n');
        for &(rule, count) in &fixed {
            let metadata = ctx.rule_metadata.get(rule);
            painter.write_styled(&mut output, TextStyle::Dim, |output| {
                output.push_str("  ");
                write_rule_link(output, Some(rule), metadata, ctx);
                writeln!(output, ": {count}").expect("writing to a String cannot fail");
            });
        }
    }
    output.push('\n');
    output
}

fn string_report_prepared<'prepared, 'context>(
    entries: &[LintResult],
    prepared_entries: &'prepared PreparedEntries<'_>,
    ctx: &Context<'context>,
    painter: Painter,
) -> String {
    let mut output = String::new();
    write_invalid_options(entries, painter, &mut output);
    write_deprecations(entries, painter, &mut output);

    let mut rows: Vec<Row<'prepared>> = Vec::with_capacity(
        prepared_entries
            .warning_ranges
            .iter()
            .map(|range| range.len())
            .max()
            .unwrap_or(0),
    );
    let mut wrap_line = if ctx.render.stdout_is_tty {
        String::with_capacity(
            prepared_entries
                .warnings
                .iter()
                .map(|warning| warning.text.len())
                .max()
                .unwrap_or(0),
        )
    } else {
        String::new()
    };
    let mut result_counts = SeverityCounts::default();
    let mut fixable_counts = SeverityCounts::default();
    for (index, entry) in entries.iter().enumerate() {
        let warnings = &prepared_entries.warnings[prepared_entries.warning_ranges[index].clone()];
        write_warning_block(
            entry.source.as_deref(),
            warnings,
            ctx,
            painter,
            &mut output,
            &mut rows,
            &mut wrap_line,
        );
        for warning in warnings {
            let severity = warning.severity;
            result_counts.count(severity);
            let fixable = warning
                .rule
                .and_then(|rule| ctx.rule_metadata.get(rule))
                .map_or(Fixable::No, |metadata| metadata.fixable);
            if fixable.is_strict() {
                fixable_counts.count(severity);
            }
        }
    }

    // Trimming removes the broken spacing the two banner formatters leave
    // behind. The report always begins with the newline emitted by
    // `write_invalid_options`, so keep it in place instead of draining and
    // re-inserting it.
    let leading = output.len() - output.trim_start_matches(is_report_whitespace).len();
    let trailing = output.trim_end_matches(is_report_whitespace).len();
    if leading >= trailing {
        return String::new();
    }
    output.truncate(trailing);
    if leading > 1 {
        output.drain(1..leading);
    }
    output.push('\n');

    let total = result_counts.error + result_counts.warning;
    if total > 0 {
        output.push('\n');
        let severity = if result_counts.error > 0 {
            Severity::Error
        } else {
            Severity::Warning
        };
        write_symbol(&mut output, &severity, ctx.render.unicode, painter);
        output.push(' ');
        write_count(&mut output, total, "problem");
        output.push_str(" (");
        painter.write_styled(&mut output, TextStyle::Red, |output| {
            write_count(output, result_counts.error, "error");
        });
        output.push_str(", ");
        painter.write_styled(&mut output, TextStyle::Yellow, |output| {
            write_count(output, result_counts.warning, "warning");
        });
        output.push(')');
    }

    if fixable_counts.error > 0 || fixable_counts.warning > 0 {
        output.push_str("\n  ");
        if fixable_counts.error > 0 {
            write_count(&mut output, fixable_counts.error, "error");
        }
        if fixable_counts.error > 0 && fixable_counts.warning > 0 {
            output.push_str(" and ");
        }
        if fixable_counts.warning > 0 {
            write_count(&mut output, fixable_counts.warning, "warning");
        }
        output.push_str(" potentially fixable with the \"--fix\" option.");
    }

    output.push_str("\n\n");
    output
}

struct Row<'entry> {
    line: Option<usize>,
    column: Option<usize>,
    symbol: Cow<'entry, str>,
    symbol_width: usize,
    text_style: Option<TextStyle>,
    text: Cow<'entry, str>,
    text_width: usize,
    rule: &'entry str,
}

fn digit_count(value: usize) -> usize {
    let mut count = 1;
    let mut value = value;
    while value >= 10 {
        value /= 10;
        count += 1;
    }
    count
}

const SPACES: &str = "                                ";

fn push_spaces(output: &mut String, mut count: usize) {
    while count > 0 {
        let take = count.min(SPACES.len());
        output.push_str(&SPACES[..take]);
        count -= take;
    }
}

struct Widths {
    line: usize,
    column: usize,
    symbol: usize,
    text: usize,
    rule: usize,
}

impl Widths {
    fn of(rows: &[Row<'_>]) -> Self {
        let mut widths = Self {
            line: 1,
            column: 1,
            symbol: 1,
            text: 1,
            rule: 1,
        };
        for row in rows {
            widths.line = widths.line.max(row.line.map_or(0, digit_count));
            widths.column = widths.column.max(row.column.map_or(0, digit_count));
            widths.symbol = widths.symbol.max(row.symbol_width);
            widths.text = widths.text.max(row.text_width);
            widths.rule = widths.rule.max(text_width(row.rule));
        }
        widths
    }

    fn full(&self) -> usize {
        self.line + self.column + self.symbol + self.text + self.rule
    }
}

fn write_invalid_options(entries: &[LintResult], painter: Painter, output: &mut String) {
    let mut seen: Vec<&str> = Vec::new();
    output.push('\n');
    for entry in entries {
        for warning in &entry.invalid_option_warnings {
            if seen.contains(&warning.text.as_str()) {
                continue;
            }
            seen.push(warning.text.as_str());
            painter.write_styled(output, TextStyle::Red, |output| {
                output.push_str("Invalid Option: ")
            });
            output.push_str(&warning.text);
            output.push('\n');
        }
    }
}

fn write_deprecations(entries: &[LintResult], painter: Painter, output: &mut String) {
    if !entries.iter().any(|entry| !entry.deprecations.is_empty()) {
        return;
    }
    output.push('\n');
    painter.write_styled(output, TextStyle::Yellow, |output| {
        output.push_str("Deprecation warnings:");
    });
    let mut seen: Vec<&str> = Vec::new();
    for deprecation in entries.iter().flat_map(|entry| &entry.deprecations) {
        if seen.contains(&deprecation.text.as_str()) {
            continue;
        }
        seen.push(deprecation.text.as_str());
        output.push('\n');
        output.push(' ');
        painter.write_styled(output, TextStyle::Dim, |output| output.push('-'));
        output.push(' ');
        output.push_str(&deprecation.text);
        // `if (reference)`: an empty string is falsy in JavaScript.
        if let Some(reference) = deprecation
            .reference
            .as_deref()
            .filter(|value| !value.is_empty())
        {
            painter.write_styled(output, TextStyle::Dim, |output| {
                output.push_str(" See: ");
                painter.write_styled(output, TextStyle::Underline, |output| {
                    output.push_str(reference)
                });
            });
        }
    }
    output.push('\n');
}

fn write_warning_block<'prepared, 'context>(
    source: Option<&str>,
    warnings: &'prepared [PreparedWarning<'_>],
    ctx: &Context<'context>,
    painter: Painter,
    output: &mut String,
    rows: &mut Vec<Row<'prepared>>,
    wrap_line: &mut String,
) {
    if warnings.is_empty() {
        return;
    }
    output.push('\n');
    // `result.source || ''` suppresses the header for an empty source.
    if let Some(source) = source.filter(|value| !value.is_empty()) {
        write_source_header(output, source, ctx, painter);
        output.push('\n');
    }
    rows.clear();
    rows.extend(
        warnings
            .iter()
            .map(|warning| create_row(warning, ctx.render.unicode)),
    );
    let widths = Widths::of(rows);
    let wrap_width = message_wrap_width(&widths, ctx);
    let mut has_emitted_line = false;
    for row in rows.iter() {
        format_row(
            row,
            &widths,
            wrap_width,
            painter,
            &mut has_emitted_line,
            output,
            wrap_line,
        );
    }
    output.push('\n');
}

fn create_row<'entry>(warning: &'entry PreparedWarning<'_>, unicode: bool) -> Row<'entry> {
    // `line ? line.toString() : ''`: `0` renders as an empty cell.
    let line = warning.line.filter(|value| *value != 0);
    let column = warning.column.filter(|value| *value != 0);
    let (symbol, text_style) = match (
        severity_symbol(warning.severity, unicode),
        text_style_for(warning.severity),
    ) {
        (Some(symbol), Some(text_style)) => (Cow::Borrowed(symbol), Some(text_style)),
        _ => (Cow::Borrowed(warning.severity.as_str()), None),
    };
    let symbol_width = text_width(&symbol);
    let text = prepare_warning_text(warning.rule, warning.text.as_ref());
    let text_width = text_width(&text);
    Row {
        line,
        column,
        symbol,
        symbol_width,
        text_style,
        text,
        text_width,
        rule: warning.rule.unwrap_or(""),
    }
}

fn message_wrap_width<'context>(widths: &Widths, ctx: &Context<'context>) -> usize {
    if !ctx.render.stdout_is_tty {
        return widths.text;
    }
    let available = ctx.render.columns.max(RenderContext::DEFAULT_COLUMNS);
    // Indent, the colon of `line:column` and the three gaps between four cells.
    let margin_width = INDENT.len() + 1 + 3 * CELL_GAP.len();
    if available > widths.full() + margin_width {
        return widths.text;
    }
    let reserved = widths.full() - widths.text + margin_width;
    available.saturating_sub(reserved).max(1)
}

fn format_row(
    row: &Row<'_>,
    widths: &Widths,
    wrap_width: usize,
    painter: Painter,
    has_emitted_line: &mut bool,
    output: &mut String,
    wrap_line: &mut String,
) {
    let position_width = widths.line + 1 + widths.column;
    let line_digits = row.line.map_or(0, digit_count);
    let column_digits = row.column.map_or(0, digit_count);
    let symbol_padding = widths.symbol.saturating_sub(row.symbol_width);
    let symbol_left = symbol_padding / 2;
    let symbol_right = symbol_padding - symbol_left;
    for_each_wrapped_line(
        &row.text,
        wrap_width,
        row.text_width,
        wrap_line,
        |index, text_line, text_line_width| {
            if *has_emitted_line {
                output.push('\n');
            }
            *has_emitted_line = true;
            let line_start = output.len();
            output.push_str(INDENT);
            let is_first_wrapped_line = index == 0;
            if is_first_wrapped_line {
                painter.write_styled(output, TextStyle::Dim, |output| {
                    push_spaces(output, widths.line.saturating_sub(line_digits));
                    if let Some(line) = row.line {
                        write_usize(output, line);
                    }
                    output.push(if row.line.is_none() && row.column.is_none() {
                        ' '
                    } else {
                        ':'
                    });
                    if let Some(column) = row.column {
                        write_usize(output, column);
                    }
                    push_spaces(output, widths.column.saturating_sub(column_digits));
                });
            } else {
                push_spaces(output, position_width);
            }
            output.push_str(CELL_GAP);
            if is_first_wrapped_line {
                push_spaces(output, symbol_left);
                if let Some(text_style) = row.text_style {
                    painter.paint(output, text_style, &row.symbol);
                } else {
                    output.push_str(&row.symbol);
                }
                push_spaces(output, symbol_right);
            } else {
                push_spaces(output, widths.symbol);
            }
            output.push_str(CELL_GAP);
            output.push_str(text_line);
            push_spaces(output, wrap_width.saturating_sub(text_line_width));
            output.push_str(CELL_GAP);
            if is_first_wrapped_line && !row.rule.is_empty() {
                painter.paint(output, TextStyle::Dim, row.rule);
            }
            let trimmed_len = trim_report_end(&output[line_start..]).len();
            output.truncate(line_start + trimmed_len);
        },
    );
}

#[cfg(test)]
fn formatted_warning_text(warning: &Warning) -> String {
    prepare_warning_text(warning.rule.as_deref(), &warning.text).into_owned()
}

fn prepare_warning_text<'source>(rule: Option<&str>, source: &'source str) -> Cow<'source, str> {
    let rule = rule.unwrap_or("undefined");
    if !source.bytes().any(|byte| (1..=0x1a).contains(&byte)) {
        let mut end = source.len();
        if source.as_bytes().last() == Some(&b'.') {
            end -= 1;
        }
        end = strip_rule_suffix_end(source, end, rule);
        return Cow::Borrowed(&source[..end]);
    }
    let mut text = String::with_capacity(source.len());
    let mut previous_was_control = false;
    // `replace(/[\u0001-\u001A]+/g, ' ')` collapses each run of control
    // characters into one space. Only `\u0001`–`\u001A` are matched: tab-like
    // controls above `\u001A`, `\u0000` and `\u007F` pass through unchanged.
    for character in source.chars() {
        if ('\u{1}'..='\u{1a}').contains(&character) {
            if !previous_was_control {
                text.push(' ');
            }
            previous_was_control = true;
        } else {
            text.push(character);
            previous_was_control = false;
        }
    }
    // `replace(/\.$/, '')` drops one trailing full stop.
    if text.ends_with('.') {
        text.pop();
    }
    let end = strip_rule_suffix_end(&text, text.len(), rule);
    text.truncate(end);
    Cow::Owned(text)
}

fn severity_symbol(severity: &Severity, unicode: bool) -> Option<&'static str> {
    match (severity, unicode) {
        (Severity::Error, true) => Some("✖"),
        (Severity::Error, false) => Some("×"),
        (Severity::Warning, true) => Some("⚠"),
        (Severity::Warning, false) => Some("‼"),
        (Severity::Info, true) => Some("ℹ"),
        (Severity::Info, false) => Some("i"),
        (Severity::Success, true) => Some("✔"),
        (Severity::Success, false) => Some("√"),
        (Severity::Unknown(_), _) => None,
    }
}

fn text_style_for(severity: &Severity) -> Option<TextStyle> {
    match severity {
        Severity::Error => Some(TextStyle::Red),
        Severity::Warning => Some(TextStyle::Yellow),
        Severity::Info => Some(TextStyle::Blue),
        Severity::Success => Some(TextStyle::Green),
        Severity::Unknown(_) => None,
    }
}

fn write_symbol(output: &mut String, severity: &Severity, unicode: bool, painter: Painter) {
    match (severity_symbol(severity, unicode), text_style_for(severity)) {
        (Some(symbol), Some(text_style)) => painter.paint(output, text_style, symbol),
        _ => panic!("Unknown severity: \"{severity}\""),
    }
}

fn write_rule_link<'context>(
    output: &mut String,
    rule: Option<&str>,
    metadata: Option<&RuleMetadata>,
    ctx: &Context<'context>,
) {
    let name = rule.unwrap_or("undefined");
    let Some(url) = metadata
        .and_then(|metadata| metadata.url.as_deref())
        .filter(|url| !url.is_empty())
    else {
        output.push_str(name);
        return;
    };
    ctx.painter().hyperlink(
        output,
        |output| output.push_str(url),
        |output| output.push_str(name),
    );
}

fn write_source_link<'context>(output: &mut String, source: Option<&str>, ctx: &Context<'context>) {
    match source {
        Some(source) if !source.is_empty() && !source.starts_with('<') => {
            ctx.painter().hyperlink(
                output,
                |output| {
                    output.push_str("file://");
                    output.push_str(source);
                },
                |output| output.push_str(source),
            );
        }
        Some(source) => output.push_str(source),
        None => output.push_str("undefined"),
    }
}

fn write_source_header<'context>(
    output: &mut String,
    source: &str,
    ctx: &Context<'context>,
    painter: Painter,
) {
    if source.starts_with('<') {
        painter.write_styled(output, TextStyle::Underline, |output| {
            output.push_str(source)
        });
        return;
    }
    let cwd = ctx.render.report_cwd.unwrap_or(ctx.render.process_cwd);
    painter.hyperlink(
        output,
        |output| {
            output.push_str("file://");
            output.push_str(source);
        },
        |output| write_relative_path(output, cwd, Path::new(source), ctx.render.process_cwd),
    );
}

fn collect_fixed_rules<'entries>(entries: &'entries [LintResult]) -> Vec<(&'entries str, usize)> {
    let capacity = entries
        .iter()
        .map(|entry| entry.fixed_rules.len())
        .sum::<usize>();
    let mut rules: Vec<(&'entries str, usize)> = Vec::with_capacity(capacity);
    for entry in entries {
        for fixed in &entry.fixed_rules {
            // `if (count)`: zero and undefined counts are dropped.
            if fixed.count == 0 {
                continue;
            }
            match rules.iter_mut().find(|rule| rule.0 == fixed.rule.as_str()) {
                // A later entry overwrites the count and keeps the position.
                Some(existing) => existing.1 = fixed.count,
                None => rules.push((fixed.rule.as_str(), fixed.count)),
            }
        }
    }
    rules
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::Path;

    use super::*;
    use crate::formatters::test_support::{context, context_at, entry, warning};
    use crate::result::{FixedRule, RuleMetadata, Severity, Warning};

    #[test]
    fn verbose_report_skips_zero_fixed_counts() {
        let metadata = BTreeMap::default();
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
        let metadata = BTreeMap::default();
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
    fn collect_fixed_rules_keeps_the_first_position_and_the_last_count() {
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
        let rules = collect_fixed_rules(&entries);
        assert_eq!(rules.len(), 2, "rules are deduplicated");
        assert_eq!(rules[0].0, "color-hex-length", "first position wins");
        assert_eq!(rules[0].1, 5, "the last count wins");
        assert_eq!(rules[1].0, "function-name-case");
    }

    #[test]
    fn message_wrap_width_respects_the_terminal_and_is_never_below_one() {
        let widths = Widths {
            line: 1,
            column: 1,
            symbol: 1,
            text: 50,
            rule: 5,
        };
        let metadata = BTreeMap::default();
        let ctx = context(&metadata);
        assert_eq!(
            message_wrap_width(&widths, &ctx),
            50,
            "a non-TTY never wraps"
        );

        let mut tty_ctx = context(&metadata);
        tty_ctx.render.stdout_is_tty = true;
        tty_ctx.render.columns = 200;
        assert_eq!(
            message_wrap_width(&widths, &tty_ctx),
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
            message_wrap_width(&clamped, &tty_ctx),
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
        assert_eq!(message_wrap_width(&long, &tty_ctx), 63);
    }

    #[test]
    fn trim_report_excludes_next_line_and_includes_the_byte_order_mark() {
        let metadata = BTreeMap::default();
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
    fn source_header_falls_back_to_the_process_directory_for_an_empty_cwd() {
        let metadata = BTreeMap::default();
        let mut ctx = context(&metadata);
        ctx.render.report_cwd = None;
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
        let metadata = BTreeMap::default();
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
        let metadata = BTreeMap::default();
        let mut ctx = context(&metadata);
        ctx.render.stdout_is_tty = true;
        ctx.render.columns = 0;
        assert_eq!(message_wrap_width(&widths, &ctx), 63);
        ctx.render.columns = RenderContext::DEFAULT_COLUMNS;
        assert_eq!(message_wrap_width(&widths, &ctx), 63);
    }

    #[test]
    fn formatted_warning_text_handles_control_boundaries_and_literal_suffixes() {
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
                formatted_warning_text(&warning),
                expected,
                "rule={rule:?} text={text:?}"
            );
        }
    }

    #[test]
    fn verbose_report_colours_an_ignored_file_with_warnings_yellow() {
        let metadata = BTreeMap::default();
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

    #[test]
    fn hyperlink_emits_osc8_with_bel() {
        let mut metadata = BTreeMap::default();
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
}
