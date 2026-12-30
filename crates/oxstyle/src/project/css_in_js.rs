//! Opt-in CSS-in-JS extraction from JS/JSX/TS/TSX tagged templates.
//!
//! Each matching tagged template is parsed once by `oxc_parser`. Its quasi
//! contents become one virtual CSS fragment, with every `${...}` expression
//! replaced by an opaque backtick placeholder. The fragment is linted by the
//! usual CSS pipeline and diagnostics/fixes are mapped back to the original
//! script through exact byte ranges.

use std::path::Path;

use oxc_ast::ast::{Expression, TaggedTemplateExpression};
use oxc_ast_visit::{Visit, walk};
use oxc_css_parser::{Allocator, Span};
use oxc_parser::{ParseOptions, Parser};
use oxc_span::SourceType;

use super::{
    file_kind::FileKind,
    fix::{FixPolicy, apply_fixes},
    pass::{LintPass, lint_css_in_js_fragment},
    runner::{FixMode, Outcome, RunOptions},
};
use crate::{
    config::{CssInJsConfig, ResolvedConfig},
    diagnostic::{Edit, Fix, LineIndex, RuleTiming, StylelintWarning},
    lint::{DisableScope, LintOptions},
    rules::RuleSet,
};

const PLACEHOLDER_PREFIX: &str = "oxstyle_";
const MAX_FIX_PASSES: usize = 10;

/// One piece of a virtual CSS fragment mapped to the original script.
#[derive(Debug, Clone, Copy)]
struct Segment {
    css_start: u32,
    css_end: u32,
    orig_start: u32,
    orig_end: u32,
    placeholder: bool,
}

/// One extracted template literal: virtual CSS plus its original-source map.
#[derive(Debug, Clone)]
pub(crate) struct TemplateFragment {
    pub(crate) css: String,
    segments: Vec<Segment>,
    /// Original byte offset used when a zero-length fragment reports at offset 0.
    fallback_orig: u32,
}

impl TemplateFragment {
    fn placeholder_segments(&self) -> impl Iterator<Item = &Segment> {
        self.segments.iter().filter(|segment| segment.placeholder)
    }

    fn map_boundary(&self, offset: u32, is_end: bool) -> u32 {
        if self.segments.is_empty() {
            return self.fallback_orig;
        }
        let offset = offset.min(self.css_len());
        let index = self
            .segments
            .partition_point(|segment| segment.css_end < offset);
        let Some(segment) = self.segments.get(index) else {
            return self
                .segments
                .last()
                .map_or(self.fallback_orig, |segment| segment.orig_end);
        };
        if offset <= segment.css_start {
            return segment.orig_start;
        }
        if offset >= segment.css_end {
            return if segment.placeholder {
                segment.orig_end
            } else {
                segment.orig_start + (offset - segment.css_start)
            };
        }
        if !segment.placeholder {
            return segment.orig_start + (offset - segment.css_start);
        }
        if is_end {
            segment.orig_end
        } else {
            segment.orig_start
        }
    }

    fn css_len(&self) -> u32 {
        self.segments.last().map_or(0, |segment| segment.css_end)
    }

    /// Maps a virtual CSS span to an original script span.
    pub(crate) fn map_span(&self, start: u32, end: u32) -> Span {
        let start = start.min(end);
        let mapped_start = self.map_boundary(start, false);
        let mapped_end = if end <= start {
            self.map_boundary(start, true)
        } else {
            self.map_boundary(end, true)
        };
        Span {
            start: mapped_start.min(mapped_end),
            end: mapped_start.max(mapped_end),
        }
    }

    /// Maps a fix edit's span, returning `None` when the edit would touch a
    /// placeholder/expression span.
    fn map_edit_span(&self, span: Span) -> Option<Span> {
        if span.start > span.end {
            return None;
        }
        for placeholder in self.placeholder_segments() {
            let overlaps = if span.start == span.end {
                span.start > placeholder.css_start && span.start < placeholder.css_end
            } else {
                span.start < placeholder.css_end && span.end > placeholder.css_start
            };
            if overlaps {
                return None;
            }
        }
        let mapped = self.map_span(span.start, span.end);
        Some(mapped)
    }
}

/// Parses one script file and extracts matching tagged-template CSS fragments.
fn extract_fragments(
    source: &str,
    source_type: SourceType,
    config: &CssInJsConfig,
) -> (Vec<TemplateFragment>, usize) {
    if config.is_empty() {
        return (Vec::new(), 0);
    }
    let allocator = Allocator::default();
    let ret = Parser::new(&allocator, source, source_type)
        .with_options(ParseOptions {
            parse_regular_expression: true,
            ..ParseOptions::default()
        })
        .parse();
    let mut collector = Collector {
        source,
        config,
        fragments: Vec::new(),
    };
    collector.visit_program(&ret.program);
    (
        collector.fragments,
        ret.diagnostics.len() + usize::from(ret.fatal_error),
    )
}

fn callee_segments<'a>(expr: &'a Expression<'a>, out: &mut Vec<&'a str>) -> bool {
    match expr {
        Expression::Identifier(identifier) => {
            out.push(identifier.name.as_str());
            true
        }
        Expression::StaticMemberExpression(member) => {
            if !callee_segments(&member.object, out) {
                return false;
            }
            out.push(member.property.name.as_str());
            true
        }
        Expression::ParenthesizedExpression(parenthesized) => {
            callee_segments(&parenthesized.expression, out)
        }
        Expression::TSNonNullExpression(non_null) => callee_segments(&non_null.expression, out),
        // `styled(Button)` tags match the configured callee chain of the call.
        Expression::CallExpression(call) => callee_segments(&call.callee, out),
        _ => false,
    }
}

struct Collector<'a> {
    source: &'a str,
    config: &'a CssInJsConfig,
    fragments: Vec<TemplateFragment>,
}

impl<'a> Visit<'a> for Collector<'a> {
    fn visit_tagged_template_expression(&mut self, tagged: &TaggedTemplateExpression<'a>) {
        let mut segments = Vec::new();
        if callee_segments(&tagged.tag, &mut segments)
            && self.config.matches(&segments)
            && let Some(fragment) = extract_template(self.source, &tagged.quasi)
        {
            self.fragments.push(fragment);
        }
        walk::walk_tagged_template_expression(self, tagged);
    }
}

fn extract_template(
    source: &str,
    literal: &oxc_ast::ast::TemplateLiteral<'_>,
) -> Option<TemplateFragment> {
    if literal.quasis.is_empty() {
        return None;
    }
    let mut css = String::new();
    let mut segments = Vec::with_capacity(literal.quasis.len() * 2);
    let mut fallback_orig = literal.quasis[0].span.start;
    for (index, quasi) in literal.quasis.iter().enumerate() {
        let raw = source.get(quasi.span.start as usize..quasi.span.end as usize)?;
        if index == 0 {
            fallback_orig = quasi.span.start;
        }
        let css_start = u32::try_from(css.len()).ok()?;
        css.push_str(raw);
        let css_end = u32::try_from(css.len()).ok()?;
        if css_end > css_start {
            segments.push(Segment {
                css_start,
                css_end,
                orig_start: quasi.span.start,
                orig_end: quasi.span.end,
                placeholder: false,
            });
        }
        if let Some(next) = literal.quasis.get(index + 1) {
            let placeholder_index = index;
            let placeholder = format!("`{PLACEHOLDER_PREFIX}{placeholder_index}`");
            let css_start = u32::try_from(css.len()).ok()?;
            css.push_str(&placeholder);
            let css_end = u32::try_from(css.len()).ok()?;
            let orig_start = quasi.span.end;
            let orig_end = next.span.start.min(u32::try_from(source.len()).ok()?);
            if orig_end < orig_start {
                return None;
            }
            segments.push(Segment {
                css_start,
                css_end,
                orig_start,
                orig_end,
                placeholder: true,
            });
        }
    }
    Some(TemplateFragment {
        css,
        segments,
        fallback_orig,
    })
}

fn source_type_for_kind(kind: FileKind) -> Option<SourceType> {
    let extension = match kind {
        FileKind::Js => "js",
        FileKind::Jsx => "jsx",
        FileKind::Ts => "ts",
        FileKind::Tsx => "tsx",
        _ => return None,
    };
    SourceType::from_extension(extension).ok()
}

fn clean_outcome(source: &str, run: RunOptions) -> Outcome {
    Outcome {
        warnings: Vec::new(),
        fixed: run.fix.map(|_| source.to_owned()),
        fixed_rules: Vec::new(),
        rule_timings: Vec::new(),
    }
}

struct ScriptPass {
    warnings: Vec<StylelintWarning>,
    fixes: Vec<Fix>,
    fixers: Vec<(&'static str, usize)>,
    parse_error: bool,
    syntax_errors: usize,
    masked_parse_errors: usize,
    strict_syntax_error: Option<StylelintWarning>,
    rule_timings: Vec<RuleTiming>,
    js_errors: usize,
    template_count: usize,
}

fn merge_timings(target: &mut Vec<RuleTiming>, extra: &[RuleTiming]) {
    for timing in extra {
        match target.iter_mut().find(|entry| entry.rule == timing.rule) {
            Some(entry) => {
                entry.duration += timing.duration;
                entry.calls += timing.calls;
            }
            None => target.push(timing.clone()),
        }
    }
}

fn map_warning(
    warning: &mut StylelintWarning,
    fragment: &TemplateFragment,
    virtual_index: &LineIndex,
    original_index: &LineIndex,
    original_source: &str,
) {
    let start = virtual_index
        .byte_offset(&fragment.css, warning.line, warning.column)
        .unwrap_or(0);
    let end = virtual_index
        .byte_offset(&fragment.css, warning.end_line, warning.end_column)
        .unwrap_or(start);
    let span = fragment.map_span(start, end.max(start));
    let (line, column) = original_index.line_col(original_source, span.start);
    let (end_line, end_column) = original_index.line_col(original_source, span.end);
    warning.line = line;
    warning.column = column;
    warning.end_line = end_line.max(line);
    warning.end_column = if end_line.max(line) == line {
        end_column.max(column)
    } else {
        end_column
    };
}

fn map_fix(fix: &Fix, fragment: &TemplateFragment, original_source: &str) -> Option<Fix> {
    let mut edits = Vec::with_capacity(fix.edits.len());
    for edit in &fix.edits {
        let span = fragment.map_edit_span(edit.span)?;
        if span.start > span.end
            || span.end as usize > original_source.len()
            || !original_source.is_char_boundary(span.start as usize)
            || !original_source.is_char_boundary(span.end as usize)
        {
            return None;
        }
        edits.push(Edit {
            span,
            replacement: edit.replacement.clone(),
        });
    }
    let node = fix.node.map(|node| fragment.map_span(node.start, node.end));
    Some(Fix {
        edits,
        kind: fix.kind,
        node,
        html_section: None,
    })
}

#[allow(clippy::too_many_arguments)]
fn lint_script_pass(
    source: &str,
    kind: FileKind,
    config: &CssInJsConfig,
    rules: &RuleSet,
    quiet: bool,
    options: &LintOptions,
    scope: &DisableScope,
    path: Option<&Path>,
    allow_lax_fallback: bool,
) -> Option<ScriptPass> {
    let source_type = source_type_for_kind(kind)?;
    let (fragments, js_errors) = extract_fragments(source, source_type, config);
    let original_index = LineIndex::new(source);
    let mut pass = ScriptPass {
        warnings: Vec::new(),
        fixes: Vec::new(),
        fixers: Vec::new(),
        parse_error: false,
        syntax_errors: 0,
        masked_parse_errors: 0,
        strict_syntax_error: None,
        rule_timings: Vec::new(),
        js_errors,
        template_count: fragments.len(),
    };
    for fragment in &fragments {
        let mut fragment_pass: LintPass = lint_css_in_js_fragment(
            &fragment.css,
            rules,
            quiet,
            options,
            scope,
            path,
            true,
            allow_lax_fallback,
        );
        pass.parse_error |= fragment_pass.parse_error.is_some();
        pass.syntax_errors += fragment_pass.syntax_errors;
        pass.masked_parse_errors += fragment_pass.masked_parse_errors;
        merge_timings(&mut pass.rule_timings, &fragment_pass.rule_timings);
        let virtual_index = LineIndex::new(&fragment.css);
        if let Some(mut error) = fragment_pass.strict_syntax_error.take() {
            map_warning(
                &mut error,
                fragment,
                &virtual_index,
                &original_index,
                source,
            );
            if pass.strict_syntax_error.is_none() {
                pass.strict_syntax_error = Some(error);
            }
        }
        for mut warning in fragment_pass.into_warnings() {
            map_warning(
                &mut warning,
                fragment,
                &virtual_index,
                &original_index,
                source,
            );
            if let Some(fix) = warning.fix.as_ref() {
                let mapped = map_fix(fix, fragment, source);
                warning.fix = mapped.clone();
                if let Some(mapped) = mapped {
                    pass.fixes.push(mapped);
                    match pass
                        .fixers
                        .iter_mut()
                        .find(|(rule, _)| *rule == warning.rule)
                    {
                        Some((_, count)) => *count += 1,
                        None => pass.fixers.push((warning.rule, 1)),
                    }
                }
            }
            pass.warnings.push(warning);
        }
    }
    Some(pass)
}

/// Lints one JS/JSX/TS/TSX file through CSS-in-JS extraction.
pub(crate) fn lint_script(
    source: &str,
    kind: FileKind,
    resolved: &ResolvedConfig,
    run: RunOptions,
    path: Option<&Path>,
) -> Outcome {
    let Some(config) = resolved.css_in_js.as_ref() else {
        return clean_outcome(source, run);
    };
    if config.is_empty() {
        return clean_outcome(source, run);
    }
    let rules = resolved.rule_set();
    let mut options_owned;
    let rule_compute_edit_info = run.compute_edit_info && run.fix.is_none();
    let roots = resolved.reference_roots();
    let options = if resolved.options.compute_edit_info != rule_compute_edit_info
        || resolved.options.collect_timings != run.collect_timings
        || resolved
            .options
            .reference_roots
            .as_ref()
            .map(std::sync::Arc::as_ptr)
            != roots.as_ref().map(std::sync::Arc::as_ptr)
    {
        options_owned = resolved.options.clone();
        options_owned.compute_edit_info = rule_compute_edit_info;
        options_owned.collect_timings = run.collect_timings;
        options_owned.reference_roots = roots;
        &options_owned
    } else {
        &resolved.options
    };
    let scope = &resolved.disable_scope;
    let allow_lax_fallback = run.fix == Some(FixMode::Lax);
    let Some(initial) = lint_script_pass(
        source,
        kind,
        config,
        rules,
        run.quiet,
        options,
        scope,
        path,
        allow_lax_fallback,
    ) else {
        return clean_outcome(source, run);
    };

    if run.fix.is_none() {
        return Outcome {
            warnings: initial.warnings,
            fixed: None,
            fixed_rules: Vec::new(),
            rule_timings: initial.rule_timings,
        };
    }
    if run.fix == Some(FixMode::Strict)
        && let Some(error) = initial.strict_syntax_error.clone()
    {
        return Outcome {
            warnings: vec![error],
            fixed: Some(source.to_owned()),
            fixed_rules: Vec::new(),
            rule_timings: initial.rule_timings,
        };
    }
    if initial.parse_error || (run.fix == Some(FixMode::Strict) && initial.syntax_errors > 0) {
        return Outcome {
            warnings: initial.warnings,
            fixed: Some(source.to_owned()),
            fixed_rules: Vec::new(),
            rule_timings: initial.rule_timings,
        };
    }

    let mut current = source.to_owned();
    let mut pass = initial;
    let mut applied_fixers: Vec<(String, usize)> = Vec::new();
    for _ in 0..MAX_FIX_PASSES {
        let Some(next) = apply_fixes(&current, &pass.fixes, FixPolicy::SafeOnly) else {
            break;
        };
        let Some(candidate) = lint_script_pass(
            &next,
            kind,
            config,
            rules,
            run.quiet,
            options,
            scope,
            path,
            allow_lax_fallback,
        ) else {
            break;
        };
        if candidate.js_errors > pass.js_errors
            || candidate.template_count != pass.template_count
            || candidate.parse_error
            || candidate.syntax_errors > pass.syntax_errors
            || (run.fix == Some(FixMode::Lax)
                && candidate.masked_parse_errors > pass.masked_parse_errors)
        {
            break;
        }
        for &(rule, count) in &pass.fixers {
            match applied_fixers.iter_mut().find(|(name, _)| name == rule) {
                Some((_, total)) => *total += count,
                None => applied_fixers.push((rule.to_owned(), count)),
            }
        }
        current = next;
        pass = candidate;
    }
    Outcome {
        warnings: pass.warnings,
        fixed: Some(current),
        fixed_rules: applied_fixers,
        rule_timings: pass.rule_timings,
    }
}

#[cfg(test)]
mod tests {
    use std::{path::Path, sync::Arc};

    use serde_json::{Value, json};

    use super::*;
    use crate::{
        config::{Config, ConfigStore, CssInJsConfig},
        lint::LintPatch,
        lint_source,
    };

    fn config(patterns: &[&str]) -> CssInJsConfig {
        CssInJsConfig::from_patterns(patterns.iter().map(|pattern| (*pattern).to_owned()))
    }

    fn loaded(value: Value) -> crate::config::LoadedConfig {
        crate::config::LoadedConfig::from_json(value, &std::env::temp_dir(), LintPatch::default())
            .expect("valid inline config")
    }

    fn lint(source: &str, filename: &str, config: Value, fix: bool) -> crate::Linted {
        let loaded = loaded(config);
        let settings = crate::LintSettings {
            fix: fix.then_some(FixMode::Strict),
            ..crate::LintSettings::default()
        };
        lint_source(source, Some(Path::new(filename)), &loaded, settings)
    }

    fn resolved(config: &str) -> Arc<crate::config::ResolvedConfig> {
        ConfigStore::new(Config::from_json_str(config).unwrap(), LintPatch::default()).resolve(None)
    }

    const HEX_RULES: &str = r#"{
        "cssInJs": { "callees": ["css", "styled", "styled.*"] },
        "rules": { "color-no-hex": true }
    }"#;

    #[test]
    fn extracts_tagged_templates_from_js_jsx_ts_and_tsx() {
        let cases = [
            ("Button.js", "const Button = styled.button`color: #fff;`;"),
            (
                "Button.jsx",
                "const Button = () => <div>{css`color: #fff;`}</div>;",
            ),
            ("Button.ts", "const color: string = css`color: #fff;`;"),
            (
                "Button.tsx",
                "const Button = styled.button`\n  color: #fff;\n`;",
            ),
        ];
        for (filename, source) in cases {
            let config: Value = serde_json::from_str(HEX_RULES).unwrap();
            let linted = lint(source, filename, config, false);
            assert_eq!(
                linted.warnings.len(),
                1,
                "{filename}: {:?}",
                linted.warnings
            );
            assert_eq!(linted.warnings[0].rule, "color-no-hex");
            assert_eq!(
                linted.warnings[0].text,
                "Disallowed hex color \"#fff\" (color-no-hex)"
            );
        }
    }

    #[test]
    fn issue_example_reports_javascript_positions() {
        let source = "import styled from \"styled-components\"\n\nconst Button = styled.button`\n  color: #fff;\n  padding: ${({ size }) => size ?? 8}px;\n`;\n";
        let config: Value = serde_json::from_str(
            r#"{
                "cssInJs": { "callees": ["styled", "styled.*"] },
                "rules": { "color-no-hex": true }
            }"#,
        )
        .unwrap();
        let linted = lint(source, "Button.tsx", config, false);
        assert_eq!(linted.warnings.len(), 1, "{:?}", linted.warnings);
        let warning = &linted.warnings[0];
        assert_eq!(
            (
                warning.line,
                warning.column,
                warning.end_line,
                warning.end_column
            ),
            (4, 10, 4, 14),
            "{warning:?}"
        );
    }

    #[test]
    fn maps_crlf_escaped_backticks_and_non_ascii_text() {
        let source = "const Button = styled.button`\r\n  content: \"\\`\";\r\n  /* é😀 */ color: #fff;\r\n`;\r\n";
        let config: Value = serde_json::from_str(
            r#"{
                "cssInJs": { "callees": ["styled.*"] },
                "rules": { "color-no-hex": true }
            }"#,
        )
        .unwrap();
        let linted = lint(source, "Button.tsx", config, false);
        assert_eq!(linted.warnings.len(), 1, "{:?}", linted.warnings);
        let warning = &linted.warnings[0];
        let index = LineIndex::new(source);
        let start = source.find("#fff").unwrap() as u32;
        let (line, column) = index.line_col(source, start);
        let (end_line, end_column) = index.line_col(source, start + 4);
        assert_eq!(
            (
                warning.line,
                warning.column,
                warning.end_line,
                warning.end_column
            ),
            (line, column, end_line, end_column)
        );
        assert_eq!(line, 3);
    }

    #[test]
    fn fixes_leave_expressions_byte_for_byte_intact() {
        let source = "const Button = styled.button`\n  color: #ffffff;\n  padding: ${({ size }) => size ?? 8}px;\n`;\n";
        let config: Value = serde_json::from_str(
            r#"{
                "cssInJs": { "callees": ["styled.*"] },
                "rules": { "color-hex-length": "short" }
            }"#,
        )
        .unwrap();
        let linted = lint(source, "Button.tsx", config, true);
        assert!(linted.warnings.is_empty(), "{:?}", linted.warnings);
        let fixed = linted.fixed.expect("fixed output");
        assert_eq!(
            fixed,
            "const Button = styled.button`\n  color: #fff;\n  padding: ${({ size }) => size ?? 8}px;\n`;\n"
        );
        assert!(fixed.contains("${({ size }) => size ?? 8}"));
    }

    #[test]
    fn a_fix_that_would_cross_a_placeholder_is_not_applied() {
        let source = "const Button = styled.button`margin-top: ${x}; margin-right: 1px; margin-bottom: 1px; margin-left: 1px;`;";
        let config: Value = serde_json::from_str(
            r#"{
                "cssInJs": { "callees": ["styled.*"] },
                "rules": { "declaration-block-no-redundant-longhand-properties": true }
            }"#,
        )
        .unwrap();
        let linted = lint(source, "Button.tsx", config, true);
        assert_eq!(linted.warnings.len(), 1, "{:?}", linted.warnings);
        assert_eq!(
            linted.warnings[0].rule,
            "declaration-block-no-redundant-longhand-properties"
        );
        assert_eq!(linted.fixed.as_deref(), Some(source));
        assert!(!linted.autofixed);
        assert!(linted.warnings.iter().all(|warning| warning.fix.is_none()));
        assert!(source.contains("margin-top: ${x};"));
    }

    #[test]
    fn files_without_matching_templates_are_clean() {
        let source = "const Button = styled.button`color: #fff;`;";
        let config: Value = serde_json::from_str(
            r#"{
                "cssInJs": { "callees": ["css"] },
                "rules": { "color-no-hex": true }
            }"#,
        )
        .unwrap();
        let linted = lint(source, "Button.tsx", config, false);
        assert!(linted.warnings.is_empty(), "{:?}", linted.warnings);
        assert!(linted.rules.iter().any(|rule| rule.name == "color-no-hex"));
    }

    #[test]
    fn placeholders_are_not_reported_as_ordinary_css_in_property_value_or_selector_positions() {
        let cases = [
            (
                "const a = css`${prop}: 1px;`;",
                json!({ "property-no-unknown": true }),
            ),
            (
                "const a = css`color: ${color};`;",
                json!({ "declaration-property-value-no-unknown": true }),
            ),
            (
                "const a = css`${selector} { color: red; }`;",
                json!({ "selector-type-no-unknown": true }),
            ),
        ];
        for (source, rules) in cases {
            let config: Value = serde_json::from_value(json!({
                "cssInJs": { "callees": ["css"] },
                "rules": rules
            }))
            .unwrap();
            let linted = lint(source, "Button.tsx", config, false);
            assert!(
                linted.warnings.is_empty(),
                "{source}: {:?}",
                linted.warnings
            );
        }
    }

    #[test]
    fn css_in_js_is_opt_in() {
        let source = "const Button = styled.button`color: #fff;`;";
        let linted = lint(
            source,
            "Button.tsx",
            json!({ "rules": { "color-no-hex": true } }),
            false,
        );
        assert!(linted.warnings.is_empty(), "{:?}", linted.warnings);
    }

    #[test]
    fn css_in_js_config_accepts_patterns_and_validates_shape() {
        let loaded = crate::config::LoadedConfig::from_json(
            json!({ "cssInJs": { "callees": ["css", "styled.*"] } }),
            &std::env::temp_dir(),
            LintPatch::default(),
        )
        .unwrap();
        assert!(loaded.uses_css_in_js(Path::new("a.tsx")));

        for (value, needle) in [
            (json!({ "cssInJs": 1 }), "cssInJs: must be an object"),
            (json!({ "cssInJs": {} }), "cssInJs.callees: is required"),
            (
                json!({ "cssInJs": { "callees": ["css", 1] } }),
                "cssInJs.callees[1]: must be a string",
            ),
            (
                json!({ "cssInJs": { "callees": [""] } }),
                "cssInJs.callees[0]: must not be empty",
            ),
            (
                json!({ "cssInJs": { "callees": ["a..b"] } }),
                "cssInJs.callees[0]: must not contain empty segments",
            ),
            (
                json!({ "cssInJs": { "callees": ["css"], "other": true } }),
                "cssInJs.other: Unknown option",
            ),
        ] {
            let (_, issues) = Config::from_json_for_tests(value);
            let errors: Vec<String> = issues
                .iter()
                .filter(|issue| issue.is_error())
                .map(ToString::to_string)
                .collect();
            assert!(
                errors.iter().any(|error| error.contains(needle)),
                "{needle}: {errors:?}"
            );
        }
    }

    #[test]
    fn css_in_js_overrides_enable_extraction_per_file() {
        let config = json!({
            "rules": { "color-no-hex": true },
            "overrides": [{
                "files": ["*.tsx"],
                "cssInJs": { "callees": ["styled.*"] }
            }]
        });
        let linted = lint(
            "const Button = styled.button`color: #fff;`;",
            "Button.tsx",
            config,
            false,
        );
        assert_eq!(linted.warnings.len(), 1);
        assert_eq!(linted.warnings[0].rule, "color-no-hex");
    }

    #[test]
    fn resolved_css_in_js_is_exposed_for_runner() {
        let resolved = resolved(r#"{"cssInJs":{"callees":["css"]}}"#);
        assert!(resolved.css_in_js.is_some());
    }

    #[test]
    fn callee_patterns_match_static_chains() {
        let patterns = config(&["css", "styled.*"]);
        assert!(patterns.matches(&["css"]));
        assert!(patterns.matches(&["styled", "button"]));
        assert!(!patterns.matches(&["styled"]));
        assert!(!patterns.matches(&["styled", "div", "attrs"]));
        assert!(!patterns.matches(&["notStyled", "button"]));
        let source = "const Button = styled(Button)`color: #fff;`;";
        let (fragments, _) = extract_fragments(source, SourceType::default(), &config(&["styled"]));
        assert_eq!(fragments.len(), 1);
    }

    #[test]
    fn extracts_raw_quasi_bytes_and_expression_spans() {
        let source = "const a = css`color: #fff; padding: ${x + 1}px;`;";
        let (fragments, errors) =
            extract_fragments(source, SourceType::default(), &config(&["css"]));
        assert_eq!(errors, 0);
        assert_eq!(fragments.len(), 1);
        let fragment = &fragments[0];
        assert_eq!(fragment.css, "color: #fff; padding: `oxstyle_0`px;");
        let css_start = fragment.css.find("`oxstyle_0`").unwrap() as u32;
        let css_end = css_start + "`oxstyle_0`".len() as u32;
        let mapped = fragment.map_span(css_start, css_end);
        let expr_start = source.find("${x + 1}").unwrap() as u32;
        let expr_end = expr_start + "${x + 1}".len() as u32;
        assert_eq!((mapped.start, mapped.end), (expr_start, expr_end));
    }

    #[test]
    fn escaped_backticks_keep_exact_offsets() {
        let source = "const a = css`content: \"\\`\"; color: #fff;`;";
        // The raw quasi keeps the escaped backtick bytes and the later CSS
        // positions map linearly.
        let (fragments, _) = extract_fragments(source, SourceType::default(), &config(&["css"]));
        let fragment = &fragments[0];
        assert!(fragment.css.contains("\\`"));
        let hash = fragment.css.find("#fff").unwrap() as u32;
        assert_eq!(
            fragment.map_span(hash, hash + 4),
            Span {
                start: source.find("#fff").unwrap() as u32,
                end: source.find("#fff").unwrap() as u32 + 4,
            }
        );
    }

    #[test]
    fn non_ascii_text_maps_to_utf16_positions_through_original_source() {
        let source = "const a = css`color: #fff; content: \"é😀\";`;";
        let (fragments, _) = extract_fragments(source, SourceType::default(), &config(&["css"]));
        let fragment = &fragments[0];
        let hash = fragment.css.find("#fff").unwrap() as u32;
        let mapped = fragment.map_span(hash, hash + 4);
        let original_start = source.find("#fff").unwrap() as u32;
        assert_eq!(
            mapped,
            Span {
                start: original_start,
                end: original_start + 4,
            }
        );
        let index = LineIndex::new(source);
        let (line, column) = index.line_col(source, mapped.start);
        let (end_line, end_column) = index.line_col(source, mapped.end);
        assert_eq!((line, column, end_line, end_column), (1, 22, 1, 26));
    }

    #[test]
    fn edits_touching_placeholders_are_rejected() {
        let source = "const a = css`margin: ${x}px ${x}px;`;";
        let (fragments, _) = extract_fragments(source, SourceType::default(), &config(&["css"]));
        let fragment = &fragments[0];
        let placeholder = fragment.css.find("`oxstyle_0`").unwrap() as u32;
        let len = "`oxstyle_0`".len() as u32;
        assert!(
            fragment
                .map_edit_span(Span {
                    start: placeholder,
                    end: placeholder + len,
                })
                .is_none()
        );
        assert!(
            fragment
                .map_edit_span(Span {
                    start: placeholder + 1,
                    end: placeholder + 1,
                })
                .is_none()
        );
        assert!(
            fragment
                .map_edit_span(Span {
                    start: placeholder,
                    end: placeholder + 1,
                })
                .is_none()
        );
        // Adjacent edits do not overlap the expression.
        assert!(
            fragment
                .map_edit_span(Span {
                    start: placeholder - 1,
                    end: placeholder,
                })
                .is_some()
        );
        assert!(
            fragment
                .map_edit_span(Span {
                    start: placeholder + len,
                    end: placeholder + len + 1,
                })
                .is_some()
        );
    }
}
