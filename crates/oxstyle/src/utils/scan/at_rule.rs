//! At-rule scanners: preludes, standard at-rule detection, and descriptor blocks.

use super::skip::{
    MAX_NESTING, byte_span, find_matching_brace_bounded, is_ascii_ident_char, is_css_ident_char,
    skip_any_comment, skip_comment_or_string_bounded, skip_interpolation_brace,
    skip_ws_and_comments_bounded, trim_trailing_ws_and_comments,
};
#[cfg(test)]
use crate::utils::text::trim_subslice;
use crate::utils::{
    NESTING_SUPPORTED_AT_KEYWORDS, at_rule_descriptors, has_interpolation, ident_span,
    in_set_ignore_case, text::skip_quoted,
};
use oxc_css_parser::{
    Span, Syntax,
    ast::{AtRule, Declaration, InterpolableIdent, SassIfAtRule, Statement, Stylesheet},
};

/// Finds nonempty preludes for `target_name` (without `@`), ignoring ASCII case.
///
/// Returns `(span, raw_text)` pairs in source order, with surrounding ASCII
/// whitespace removed and internal comments retained. The scan stops a prelude
/// at a top-level `{`, `;`, `}`, or end of input, so even `@import url(foo.css`
/// yields `url(foo.css` when the target is `import`.
#[cfg(test)]
pub fn scan_at_rule_preludes<'a>(source: &'a str, target_name: &str) -> Vec<(Span, &'a str)> {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut results = Vec::new();
    let mut i = 0usize;
    while i < len {
        if let Some(next) = skip_comment_or_string_bounded(bytes, i, 0, len) {
            i = next;
            continue;
        }
        if bytes[i] != b'@' {
            i += 1;
            continue;
        }
        let name_start = i + 1;
        let mut name_end = name_start;
        while name_end < len && is_ascii_ident_char(bytes[name_end]) {
            name_end += 1;
        }
        if !source[name_start..name_end].eq_ignore_ascii_case(target_name) {
            i = name_end.max(i + 1);
            continue;
        }
        let j = prelude_end(bytes, name_end);
        let (start, end, trimmed) = trim_subslice(source, name_end, j);
        if start < end {
            results.push((byte_span(start, end), trimmed));
        }
        i = j;
    }
    results
}

/// Finds the end of the prelude that starts at `from`: the first top-level
/// `{`, `;`, `}` (outside parentheses, brackets, strings, comments, and
/// interpolation), or the end of input.
#[cfg(test)]
fn prelude_end(bytes: &[u8], from: usize) -> usize {
    let len = bytes.len();
    let mut j = from;
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    while j < len {
        if let Some(next) = skip_comment_or_string_bounded(bytes, j, from, len) {
            j = next;
            continue;
        }
        let b = bytes[j];
        if b == b'{'
            && j > from
            && matches!(bytes[j - 1], b'#' | b'@')
            && let Some(end) = skip_interpolation_brace(bytes, j, len)
        {
            j = end;
            continue;
        }
        match b {
            b'(' => paren_depth += 1,
            b')' => paren_depth = paren_depth.saturating_sub(1),
            b'[' => bracket_depth += 1,
            b']' => bracket_depth = bracket_depth.saturating_sub(1),
            b'{' | b';' | b'}' if paren_depth == 0 && bracket_depth == 0 => break,
            _ => {}
        }
        j += 1;
    }
    j
}

/// A standard CSS at-rule found by [`for_each_standard_at_rule`].
#[derive(Debug, Clone, Copy)]
pub struct ScannedStandardAtRule<'a> {
    /// At-rule name without the leading `@` (e.g. `"media"`).
    pub name: &'a str,
    /// Full at-rule token including the leading `@` (e.g. `"@media"`).
    pub at_name: &'a str,
    /// Byte span of `at_name` (`@name`).
    pub span: Span,
    /// Prelude slice trimmed of leading and trailing whitespace and comments.
    pub prelude: &'a str,
    /// Byte span of the trimmed `prelude`.
    pub prelude_span: Span,
    /// Whether the at-rule is terminated by `{` (a block) rather than `;` or EOF.
    pub has_block: bool,
}

/// Scans `source` for standard CSS at-rules (matching Stylelint's
/// `isStandardSyntaxAtRule` filtering) and invokes `f` for each matched at-rule.
pub fn for_each_standard_at_rule<'a>(
    source: &'a str,
    mut f: impl FnMut(ScannedStandardAtRule<'a>),
) {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut pos = 0;
    let mut at_statement_start = true;
    while pos < len {
        let b = bytes[pos];
        // Whitespace and comments preserve `at_statement_start`.
        if b.is_ascii_whitespace() {
            pos += 1;
            continue;
        }
        if let Some(next) = skip_any_comment(bytes, pos, 0, len) {
            pos = next;
            continue;
        }
        // Strings are not statement starts.
        if matches!(b, b'"' | b'\'') {
            at_statement_start = false;
            pos = skip_quoted(bytes, pos);
            continue;
        }
        // Block braces and semicolons start a new statement context.
        if matches!(b, b'{' | b'}' | b';') {
            at_statement_start = true;
            pos += 1;
            continue;
        }
        // Skip top-level `#{...}` interpolation.
        if b == b'#'
            && let Some(next) = skip_interpolation_brace(bytes, pos + 1, len)
        {
            at_statement_start = false;
            pos = next;
            continue;
        }
        if b != b'@' {
            at_statement_start = false;
            pos += 1;
            continue;
        }
        if !at_statement_start {
            pos += 1;
            continue;
        }

        let at_start = pos;
        pos += 1;
        let name_start = pos;
        while pos < len && is_css_ident_char(bytes[pos]) {
            pos += 1;
        }
        let name_end = pos;
        // Empty or interpolated at-rule name like `@#{var}`, `@{var}`, `@-webkit-#{$var}`.
        if name_end == name_start
            || (pos + 1 < len && matches!(bytes[pos], b'#' | b'@' | b'$') && bytes[pos + 1] == b'{')
        {
            at_statement_start = false;
            continue;
        }
        // Less parses `@var: ...` as a variable only when the colon directly follows
        // the name; whitespace before the colon makes it an at-rule.
        if pos < len && bytes[pos] == b':' {
            at_statement_start = false;
            continue;
        }

        // Scan the prelude until `;`, `{`, `}`, or EOF at paren depth 0, tracking
        // the bounds of the non-comment, non-whitespace content.
        let mut paren_depth = 0usize;
        let mut trimmed_start: Option<usize> = None;
        let mut trimmed_end = name_end;
        while pos < len {
            let c = bytes[pos];
            if c.is_ascii_whitespace() {
                pos += 1;
                continue;
            }
            if let Some(next) = skip_any_comment(bytes, pos, name_end, len) {
                pos = next;
                continue;
            }
            if matches!(c, b'"' | b'\'') {
                let token_start = pos;
                pos = skip_quoted(bytes, pos);
                trimmed_start.get_or_insert(token_start);
                trimmed_end = pos;
                continue;
            }
            if matches!(c, b'#' | b'@' | b'$')
                && let Some(next) = skip_interpolation_brace(bytes, pos + 1, len)
            {
                trimmed_start.get_or_insert(pos);
                pos = next;
                trimmed_end = pos;
                continue;
            }
            if paren_depth == 0 && matches!(c, b';' | b'{' | b'}') {
                break;
            }
            if c == b'(' {
                paren_depth += 1;
            } else if c == b')' {
                paren_depth = paren_depth.saturating_sub(1);
            }
            trimmed_start.get_or_insert(pos);
            pos += 1;
            trimmed_end = pos;
        }

        let has_block = pos < len && bytes[pos] == b'{';
        let (prelude_start, prelude_end) = match trimmed_start {
            Some(start) => (start, trimmed_end),
            None => (name_end, name_end),
        };
        let prelude = &source[prelude_start..prelude_end];

        // Match Stylelint's `isStandardSyntaxAtRule`:
        // 1. Ignore blockless at-rules with empty params (SCSS `@content;`).
        // 2. Ignore blockless Less mixin / detached ruleset calls, whose params
        //    start with `(` right after the name.
        if !has_block
            && (prelude.is_empty() || (prelude_start == name_end && prelude.starts_with('(')))
        {
            continue;
        }

        f(ScannedStandardAtRule {
            name: &source[name_start..name_end],
            at_name: &source[at_start..name_end],
            span: byte_span(at_start, name_end),
            prelude,
            prelude_span: byte_span(prelude_start, prelude_end),
            has_block,
        });
    }
}

/// Iterates standard-syntax at-rules, reading names, preludes, and spans from
/// the parsed model for indented Sass ([`Syntax::Sass`]) and from the raw
/// source scanner for brace-based syntaxes.
pub fn for_each_standard_at_rule_in<'s, 'ast>(
    source: &'s str,
    syntax: Syntax,
    stylesheet: &'ast Stylesheet<'ast>,
    mut f: impl FnMut(ScannedStandardAtRule<'s>),
) {
    if syntax == Syntax::Sass {
        for_each_sass_standard_at_rule(source, stylesheet, |at_rule, _| f(at_rule));
    } else {
        for_each_standard_at_rule(source, f);
    }
}

/// Iterates standard-syntax at-rules from a parsed indented Sass stylesheet,
/// passing each at-rule's block statements when it has an indented block.
pub fn for_each_sass_standard_at_rule<'s, 'ast>(
    source: &'s str,
    stylesheet: &'ast Stylesheet<'ast>,
    mut f: impl FnMut(ScannedStandardAtRule<'s>, Option<&'ast [Statement<'ast>]>),
) {
    walk_sass_at_rules(source, stylesheet.statements, 0, &mut f);
}

fn walk_sass_at_rules<'s, 'ast>(
    source: &'s str,
    statements: &'ast [Statement<'ast>],
    depth: usize,
    f: &mut impl FnMut(ScannedStandardAtRule<'s>, Option<&'ast [Statement<'ast>]>),
) {
    for statement in statements {
        match statement {
            Statement::AtRule(at_rule) => {
                if let Some(scanned) = scanned_from_at_rule(source, at_rule) {
                    f(
                        scanned,
                        at_rule.block.as_ref().map(|block| block.statements),
                    );
                }
                if depth < MAX_NESTING
                    && let Some(block) = &at_rule.block
                {
                    walk_sass_at_rules(source, block.statements, depth + 1, f);
                }
            }
            Statement::UnknownSassAtRule(rule) => {
                if let Some(scanned) = scanned_from_unknown_sass_at_rule(source, rule) {
                    f(scanned, rule.block.as_ref().map(|block| block.statements));
                }
                if depth < MAX_NESTING
                    && let Some(block) = &rule.block
                {
                    walk_sass_at_rules(source, block.statements, depth + 1, f);
                }
            }
            Statement::SassIfAtRule(sass_if) => {
                walk_sass_if_at_rules(source, sass_if, depth, f);
            }
            Statement::QualifiedRule(rule) => {
                if depth < MAX_NESTING {
                    walk_sass_at_rules(source, rule.block.statements, depth + 1, f);
                }
            }
            Statement::UnknownQualifiedRule(rule) => {
                if depth < MAX_NESTING {
                    walk_sass_at_rules(source, rule.block.statements, depth + 1, f);
                }
            }
            Statement::KeyframeBlock(block) => {
                if depth < MAX_NESTING {
                    walk_sass_at_rules(source, block.block.statements, depth + 1, f);
                }
            }
            Statement::LessConditionalQualifiedRule(rule) => {
                if depth < MAX_NESTING {
                    walk_sass_at_rules(source, rule.block.statements, depth + 1, f);
                }
            }
            Statement::LessMixinDefinition(mixin) if depth < MAX_NESTING => {
                walk_sass_at_rules(source, mixin.block.statements, depth + 1, f);
            }
            _ => {}
        }
    }
}

fn walk_sass_if_at_rules<'s, 'ast>(
    source: &'s str,
    sass_if: &'ast SassIfAtRule<'ast>,
    depth: usize,
    f: &mut impl FnMut(ScannedStandardAtRule<'s>, Option<&'ast [Statement<'ast>]>),
) {
    if let Some(name_span) = sass_at_keyword_name_span(source, sass_if.span.start) {
        let block = &sass_if.if_clause.block;
        if let Some(scanned) =
            scanned_sass_at_rule(source, sass_if.span.start, name_span, block.span.start)
        {
            f(scanned, Some(block.statements));
        }
        if depth < MAX_NESTING {
            walk_sass_at_rules(source, block.statements, depth + 1, f);
        }
    }
    for (index, else_span) in sass_if.else_spans.iter().enumerate() {
        let block = if let Some(clause) = sass_if.else_if_clauses.get(index) {
            &clause.block
        } else if let Some(block) = &sass_if.else_clause {
            block
        } else {
            break;
        };
        let name_span = Span {
            start: else_span.start + 1,
            end: else_span.end,
        };
        if let Some(scanned) =
            scanned_sass_at_rule(source, else_span.start, name_span, block.span.start)
        {
            f(scanned, Some(block.statements));
        }
        if depth < MAX_NESTING {
            walk_sass_at_rules(source, block.statements, depth + 1, f);
        }
    }
}

fn scanned_from_at_rule<'s>(
    source: &'s str,
    at_rule: &AtRule<'_>,
) -> Option<ScannedStandardAtRule<'s>> {
    let name_span = at_rule.name.span;
    let block_start = at_rule.block.as_ref().map(|block| block.span.start);
    scanned_standard_at_rule(
        source,
        at_rule.span.start,
        name_span,
        at_rule.span.end,
        block_start,
    )
}

fn scanned_from_unknown_sass_at_rule<'s>(
    source: &'s str,
    rule: &oxc_css_parser::ast::UnknownSassAtRule<'_>,
) -> Option<ScannedStandardAtRule<'s>> {
    if !matches!(&rule.name, InterpolableIdent::Literal(_)) {
        return None;
    }
    let name_span = ident_span(&rule.name);
    let block_start = rule.block.as_ref().map(|block| block.span.start);
    scanned_standard_at_rule(
        source,
        rule.span.start,
        name_span,
        rule.span.end,
        block_start,
    )
}

fn scanned_sass_at_rule<'s>(
    source: &'s str,
    at_start: u32,
    name_span: Span,
    block_start: u32,
) -> Option<ScannedStandardAtRule<'s>> {
    scanned_standard_at_rule(source, at_start, name_span, block_start, Some(block_start))
}

/// Reads one at-rule from the parsed model with the same filtering and spans as
/// [`for_each_standard_at_rule`].
fn scanned_standard_at_rule<'s>(
    source: &'s str,
    at_start: u32,
    name_span: Span,
    span_end: u32,
    block_start: Option<u32>,
) -> Option<ScannedStandardAtRule<'s>> {
    let bytes = source.as_bytes();
    let at = at_start as usize;
    let name_start = name_span.start as usize;
    let name_end = name_span.end as usize;
    if bytes.get(at) != Some(&b'@') || name_start != at + 1 || name_end > bytes.len() {
        return None;
    }
    let name = source.get(name_start..name_end)?;
    if name.is_empty() || has_interpolation(name) {
        return None;
    }
    // Interpolated at-rule name continued right after the static prefix.
    if matches!(bytes.get(name_end), Some(b'#' | b'@' | b'$'))
        && bytes.get(name_end + 1) == Some(&b'{')
    {
        return None;
    }
    // Less variable declaration; Sass does not normally form this, but keep the
    // scanner predicate identical to the raw one.
    if bytes.get(name_end) == Some(&b':') {
        return None;
    }
    let has_block = block_start.is_some();
    let limit = if let Some(block_start) = block_start {
        (block_start as usize).min(bytes.len())
    } else {
        let end = (span_end as usize).min(bytes.len());
        let end = if end > name_end && bytes.get(end - 1) == Some(&b';') {
            end - 1
        } else {
            end
        };
        end.max(name_end)
    };
    let (prelude_start, prelude_end) =
        trimmed_range(source, name_end, limit).unwrap_or((name_end, name_end));
    let prelude = source.get(prelude_start..prelude_end)?;
    if !has_block && (prelude.is_empty() || (prelude_start == name_end && prelude.starts_with('(')))
    {
        return None;
    }
    Some(ScannedStandardAtRule {
        name,
        at_name: source.get(at..name_end)?,
        span: byte_span(at, name_end),
        prelude,
        prelude_span: byte_span(prelude_start, prelude_end),
        has_block,
    })
}

/// Returns the trimmed byte range in `start..end`, treating comments and strings
/// as token units so leading and trailing comments are not part of a prelude.
fn trimmed_range(source: &str, start: usize, end: usize) -> Option<(usize, usize)> {
    let bytes = source.as_bytes();
    let limit = end.min(bytes.len());
    let from = start.min(limit);
    let mut pos = from;
    let mut content_start = None;
    let mut content_end = from;
    while pos < limit {
        let byte = bytes[pos];
        if byte.is_ascii_whitespace() {
            pos += 1;
            continue;
        }
        if let Some(next) = skip_any_comment(bytes, pos, from, limit) {
            pos = next.min(limit);
            continue;
        }
        if matches!(byte, b'"' | b'\'') {
            content_start.get_or_insert(pos);
            pos = skip_quoted(bytes, pos).min(limit);
            content_end = pos;
            continue;
        }
        content_start.get_or_insert(pos);
        pos += 1;
        content_end = pos;
    }
    let start = content_start?;
    let end = content_end.max(start);
    (start < end && source.get(start..end).is_some()).then_some((start, end))
}

fn sass_at_keyword_name_span(source: &str, at_start: u32) -> Option<Span> {
    let bytes = source.as_bytes();
    let at = at_start as usize;
    if bytes.get(at) != Some(&b'@') {
        return None;
    }
    let mut end = at + 1;
    while end < bytes.len() && is_css_ident_char(bytes[end]) {
        end += 1;
    }
    (end > at + 1).then(|| Span {
        start: at_start + 1,
        end: end as u32,
    })
}

/// A standard-syntax declaration matched against an enclosing descriptor-bearing
/// at-rule by [`for_each_at_rule_descriptor_declaration`].
#[derive(Debug, Clone, Copy)]
pub struct ScannedAtRuleDescriptor<'a> {
    /// Name of the enclosing descriptor-bearing at-rule (without `@`).
    pub at_rule_name: &'a str,
    /// Built-in descriptors for `at_rule_name`, when the at-rule has a known table.
    pub descriptors: Option<&'static [&'static str]>,
    /// Name of the immediately enclosing block if it is an at-rule (without `@`).
    pub parent_at_rule: Option<&'a str>,
    /// Declaration property/descriptor name.
    pub prop: &'a str,
    /// Byte span of `prop`.
    pub prop_span: Span,
    /// Trimmed declaration value slice.
    pub value: &'a str,
    /// Byte span of `value`.
    pub val_span: Span,
}

/// An enclosing CSS block in the ancestry stack while scanning for descriptors.
#[derive(Debug, Clone, Copy)]
enum DescriptorBlockKind<'a> {
    /// An at-rule block (e.g. `@page { ... }`) with its raw name without `@`.
    AtRule { name: &'a str },
    /// A qualified rule or non-at-rule block (e.g. `a { ... }`).
    QualifiedRule,
}

/// How a statement inside a block was terminated.
enum StmtTerminator {
    OpenBrace(usize),
    Semicolon(usize),
    End,
}

/// Scans `source` for standard-syntax declarations nested inside descriptor-bearing
/// at-rules (excluding at-rules in `NESTING_SUPPORTED_AT_KEYWORDS`) and invokes `f`
/// for each `(declaration, enclosing_at_rule)` pair.
///
/// Blocks nested deeper than `MAX_NESTING` levels are skipped.
pub fn for_each_at_rule_descriptor_declaration<'a>(
    source: &'a str,
    mut f: impl FnMut(ScannedAtRuleDescriptor<'a>),
) {
    if !source.contains('@') {
        return;
    }
    let mut ancestors = Vec::new();
    scan_descriptor_block(source, 0, source.len(), &mut ancestors, &mut f);
}

/// Iterates declarations nested inside descriptor-bearing at-rules, using the
/// parsed model for indented Sass ([`Syntax::Sass`]) and the raw scanner for
/// brace-based syntaxes.
pub fn for_each_at_rule_descriptor_declaration_in<'s, 'ast>(
    source: &'s str,
    syntax: Syntax,
    stylesheet: &'ast Stylesheet<'ast>,
    mut f: impl FnMut(ScannedAtRuleDescriptor<'s>),
) {
    if syntax == Syntax::Sass {
        let mut ancestors = Vec::new();
        scan_sass_descriptor_statements(source, stylesheet.statements, &mut ancestors, &mut f);
    } else {
        for_each_at_rule_descriptor_declaration(source, f);
    }
}

fn scan_sass_descriptor_statements<'s, 'ast>(
    source: &'s str,
    statements: &'ast [Statement<'ast>],
    ancestors: &mut Vec<DescriptorBlockKind<'s>>,
    f: &mut impl FnMut(ScannedAtRuleDescriptor<'s>),
) {
    for statement in statements {
        match statement {
            Statement::AtRule(at_rule) => {
                if let Some(block) = &at_rule.block {
                    let name = ast_at_rule_name(source, at_rule.span.start, at_rule.name.span);
                    scan_sass_descriptor_block(source, block.statements, name, ancestors, f);
                }
            }
            Statement::UnknownSassAtRule(rule) => {
                if let Some(block) = &rule.block {
                    let name = if matches!(&rule.name, InterpolableIdent::Literal(_)) {
                        ast_at_rule_name(source, rule.span.start, ident_span(&rule.name))
                    } else {
                        None
                    };
                    scan_sass_descriptor_block(source, block.statements, name, ancestors, f);
                }
            }
            Statement::SassIfAtRule(sass_if) => {
                scan_sass_if_descriptor_statements(source, sass_if, ancestors, f);
            }
            Statement::Declaration(decl) => {
                emit_sass_descriptor_decl(source, decl, ancestors, f);
            }
            Statement::QualifiedRule(rule) => {
                scan_sass_descriptor_block(source, rule.block.statements, None, ancestors, f);
            }
            Statement::UnknownQualifiedRule(rule) => {
                scan_sass_descriptor_block(source, rule.block.statements, None, ancestors, f);
            }
            Statement::KeyframeBlock(block) => {
                scan_sass_descriptor_block(source, block.block.statements, None, ancestors, f);
            }
            Statement::LessConditionalQualifiedRule(rule) => {
                scan_sass_descriptor_block(source, rule.block.statements, None, ancestors, f);
            }
            Statement::LessMixinDefinition(mixin) => {
                scan_sass_descriptor_block(source, mixin.block.statements, None, ancestors, f);
            }
            _ => {}
        }
    }
}

fn scan_sass_if_descriptor_statements<'s, 'ast>(
    source: &'s str,
    sass_if: &'ast SassIfAtRule<'ast>,
    ancestors: &mut Vec<DescriptorBlockKind<'s>>,
    f: &mut impl FnMut(ScannedAtRuleDescriptor<'s>),
) {
    if let Some(name_span) = sass_at_keyword_name_span(source, sass_if.span.start) {
        let name = ast_at_rule_name(source, sass_if.span.start, name_span);
        scan_sass_descriptor_block(
            source,
            sass_if.if_clause.block.statements,
            name,
            ancestors,
            f,
        );
    }
    for (index, else_span) in sass_if.else_spans.iter().enumerate() {
        let block = if let Some(clause) = sass_if.else_if_clauses.get(index) {
            &clause.block
        } else if let Some(block) = &sass_if.else_clause {
            block
        } else {
            break;
        };
        let name = ast_at_rule_name(
            source,
            else_span.start,
            Span {
                start: else_span.start + 1,
                end: else_span.end,
            },
        );
        scan_sass_descriptor_block(source, block.statements, name, ancestors, f);
    }
}

fn scan_sass_descriptor_block<'s, 'ast>(
    source: &'s str,
    statements: &'ast [Statement<'ast>],
    name: Option<&'s str>,
    ancestors: &mut Vec<DescriptorBlockKind<'s>>,
    f: &mut impl FnMut(ScannedAtRuleDescriptor<'s>),
) {
    if ancestors.len() >= MAX_NESTING {
        return;
    }
    ancestors.push(match name {
        Some(name) => DescriptorBlockKind::AtRule { name },
        None => DescriptorBlockKind::QualifiedRule,
    });
    scan_sass_descriptor_statements(source, statements, ancestors, f);
    ancestors.pop();
}

fn ast_at_rule_name(source: &str, at_start: u32, name_span: Span) -> Option<&str> {
    let bytes = source.as_bytes();
    let at = at_start as usize;
    let start = name_span.start as usize;
    let end = name_span.end as usize;
    if bytes.get(at) != Some(&b'@') || start != at + 1 {
        return None;
    }
    let name = source.get(start..end)?;
    if name.is_empty() || has_interpolation(name) {
        return None;
    }
    let mut after = end;
    while matches!(bytes.get(after), Some(b' ' | b'\t' | 0x0c)) {
        after += 1;
    }
    if bytes.get(after) == Some(&b':') {
        return None;
    }
    Some(name)
}

fn emit_sass_descriptor_decl<'s>(
    source: &'s str,
    decl: &Declaration<'_>,
    ancestors: &[DescriptorBlockKind<'s>],
    f: &mut impl FnMut(ScannedAtRuleDescriptor<'s>),
) {
    if ancestors.is_empty() || decl.name_prefix || decl.name_suffix {
        return;
    }
    let bytes = source.as_bytes();
    let prop_span = ident_span(&decl.name);
    let prop_start = prop_span.start as usize;
    let prop_end = prop_span.end as usize;
    let Some(prop) = source.get(prop_start..prop_end) else {
        return;
    };
    if !is_standard_decl_prop(prop) {
        return;
    }
    let stmt_end = (decl.span.end as usize).min(bytes.len());
    let colon_end = (decl.colon_span.end as usize).min(stmt_end);
    let val_start = skip_ws_and_comments_bounded(bytes, colon_end, stmt_end);
    let Some(raw_value) = source.get(val_start..stmt_end) else {
        return;
    };
    let value = raw_value.trim_end();
    if value.is_empty() {
        return;
    }
    let val_span = byte_span(val_start, val_start + value.len());
    let parent_at_rule = match ancestors.last().copied() {
        Some(DescriptorBlockKind::AtRule { name }) => Some(name),
        _ => None,
    };
    for ancestor in ancestors {
        let DescriptorBlockKind::AtRule { name: at_rule_name } = *ancestor else {
            continue;
        };
        if in_set_ignore_case(NESTING_SUPPORTED_AT_KEYWORDS, at_rule_name) {
            continue;
        }
        f(ScannedAtRuleDescriptor {
            at_rule_name,
            descriptors: at_rule_descriptors(at_rule_name),
            parent_at_rule,
            prop,
            prop_span: byte_span(prop_start, prop_end),
            value,
            val_span,
        });
    }
}

fn scan_descriptor_block<'a>(
    source: &'a str,
    start: usize,
    end: usize,
    ancestors: &mut Vec<DescriptorBlockKind<'a>>,
    f: &mut impl FnMut(ScannedAtRuleDescriptor<'a>),
) {
    let bytes = source.as_bytes();
    let mut pos = start;
    while pos < end {
        pos = skip_ws_and_comments_bounded(bytes, pos, end);
        if pos >= end {
            break;
        }
        let stmt_start = pos;
        let (stmt_end, terminator, first_colon) = scan_statement(bytes, stmt_start, end);
        match terminator {
            StmtTerminator::OpenBrace(open_brace) => {
                let close_brace =
                    find_matching_brace_bounded(bytes, open_brace, end).unwrap_or(end);
                if ancestors.len() < MAX_NESTING {
                    let header = source[stmt_start..open_brace].trim();
                    ancestors.push(match parse_standard_at_rule_name(header) {
                        Some(name) => DescriptorBlockKind::AtRule { name },
                        None => DescriptorBlockKind::QualifiedRule,
                    });
                    scan_descriptor_block(source, open_brace + 1, close_brace, ancestors, f);
                    ancestors.pop();
                }
                pos = (close_brace + 1).min(end);
            }
            StmtTerminator::Semicolon(semi_pos) => {
                emit_descriptor_decl(source, stmt_start, semi_pos, first_colon, ancestors, f);
                pos = semi_pos + 1;
            }
            StmtTerminator::End => {
                emit_descriptor_decl(source, stmt_start, stmt_end, first_colon, ancestors, f);
                pos = stmt_end;
            }
        }
    }
}

fn emit_descriptor_decl<'a>(
    source: &'a str,
    stmt_start: usize,
    stmt_end: usize,
    first_colon: Option<usize>,
    ancestors: &[DescriptorBlockKind<'a>],
    f: &mut impl FnMut(ScannedAtRuleDescriptor<'a>),
) {
    if ancestors.is_empty() {
        return;
    }
    let Some(colon_pos) = first_colon else {
        return;
    };
    let bytes = source.as_bytes();
    // Ignore statement-level at-rules (e.g. `@import url("foo:bar");`).
    if bytes.get(stmt_start) == Some(&b'@') {
        return;
    }
    let prop = trim_trailing_ws_and_comments(&source[stmt_start..colon_pos]);
    if !is_standard_decl_prop(prop) {
        return;
    }
    let val_start = skip_ws_and_comments_bounded(bytes, colon_pos + 1, stmt_end);
    let value = source[val_start..stmt_end].trim_end();
    if value.is_empty() {
        return;
    }
    let prop_span = byte_span(stmt_start, stmt_start + prop.len());
    let val_span = byte_span(val_start, val_start + value.len());
    let parent_at_rule = match ancestors.last().copied() {
        Some(DescriptorBlockKind::AtRule { name }) => Some(name),
        _ => None,
    };
    for ancestor in ancestors {
        let DescriptorBlockKind::AtRule { name: at_rule_name } = *ancestor else {
            continue;
        };
        if in_set_ignore_case(NESTING_SUPPORTED_AT_KEYWORDS, at_rule_name) {
            continue;
        }
        f(ScannedAtRuleDescriptor {
            at_rule_name,
            descriptors: at_rule_descriptors(at_rule_name),
            parent_at_rule,
            prop,
            prop_span,
            value,
            val_span,
        });
    }
}

/// Extracts a standard-syntax at-rule name from a block header starting with `@`.
#[must_use]
fn parse_standard_at_rule_name(header: &str) -> Option<&str> {
    let rest = header.strip_prefix('@')?;
    if has_interpolation(header) {
        return None;
    }
    let name_len = rest.bytes().take_while(|&b| is_ascii_ident_char(b)).count();
    if name_len == 0 {
        return None;
    }
    // Ignore Less detached ruleset definitions such as `@foo: { ... };`.
    if rest[name_len..].trim_start().starts_with(':') {
        return None;
    }
    Some(&rest[..name_len])
}

/// Checks whether `prop` is a standard-syntax CSS property/descriptor identifier.
#[inline]
#[must_use]
fn is_standard_decl_prop(prop: &str) -> bool {
    !prop.is_empty()
        && !prop.starts_with('$')
        && !prop.starts_with('@')
        && !has_interpolation(prop)
        && prop.bytes().all(is_ascii_ident_char)
}

/// Scans from `start` up to `end` to find the end of the current statement (`{`,
/// `;`, or `end`) and records the position of the first top-level `:`.
#[must_use]
fn scan_statement(
    bytes: &[u8],
    start: usize,
    end: usize,
) -> (usize, StmtTerminator, Option<usize>) {
    let mut pos = start;
    let mut paren_depth = 0usize;
    let mut first_colon: Option<usize> = None;
    while pos < end {
        if let Some(next) = skip_comment_or_string_bounded(bytes, pos, start, end) {
            pos = next;
            continue;
        }
        let b = bytes[pos];
        if matches!(b, b'#' | b'@' | b'$')
            && let Some(next) = skip_interpolation_brace(bytes, pos + 1, end)
        {
            pos = next;
            continue;
        }
        match b {
            b'(' => paren_depth += 1,
            b')' => paren_depth = paren_depth.saturating_sub(1),
            b':' if paren_depth == 0 && first_colon.is_none() => first_colon = Some(pos),
            b'{' if paren_depth == 0 => return (pos, StmtTerminator::OpenBrace(pos), first_colon),
            b';' if paren_depth == 0 => return (pos, StmtTerminator::Semicolon(pos), first_colon),
            _ => {}
        }
        pos += 1;
    }
    (end, StmtTerminator::End, first_colon)
}

/// Recursively collects all [`AtRule`] nodes in pre-order across `statements`.
#[must_use]
pub fn collect_stylesheet_at_rules<'a>(statements: &'a [Statement<'a>]) -> Vec<&'a AtRule<'a>> {
    fn walk<'a>(out: &mut Vec<&'a AtRule<'a>>, statements: &'a [Statement<'a>]) {
        for st in statements {
            match st {
                Statement::AtRule(at_rule) => {
                    out.push(at_rule);
                    if let Some(block) = &at_rule.block {
                        walk(out, block.statements);
                    }
                }
                Statement::QualifiedRule(rule) => walk(out, rule.block.statements),
                Statement::KeyframeBlock(kf) => walk(out, kf.block.statements),
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    walk(&mut out, statements);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxc_css_parser::{Allocator, ParserBuilder};

    type PreludeCase<'a> = (&'a str, &'a str, &'a [(u32, u32, &'a str)]);

    fn with_sass<R>(source: &str, f: impl FnOnce(&Stylesheet<'_>) -> R) -> R {
        let allocator = Allocator::default();
        let mut parser = ParserBuilder::new(&allocator, source)
            .syntax(Syntax::Sass)
            .build();
        let sheet = parser
            .parse::<Stylesheet>()
            .unwrap_or_else(|error| panic!("Sass fixture must parse: {source:?}: {error:?}"));
        f(&sheet)
    }

    fn standard_sass(src: &str) -> Vec<(&str, &str, bool)> {
        with_sass(src, |sheet| {
            let mut out = Vec::new();
            for_each_standard_at_rule_in(src, Syntax::Sass, sheet, |rule| {
                out.push((rule.name, rule.prelude, rule.has_block));
            });
            out
        })
    }

    fn descriptors_sass(src: &str) -> Vec<(&str, &str, &str)> {
        with_sass(src, |sheet| {
            let mut out = Vec::new();
            for_each_at_rule_descriptor_declaration_in(src, Syntax::Sass, sheet, |decl| {
                out.push((decl.at_rule_name, decl.prop, decl.value));
            });
            out
        })
    }

    fn preludes<'a>(src: &'a str, name: &str) -> Vec<&'a str> {
        scan_at_rule_preludes(src, name)
            .into_iter()
            .map(|(span, raw)| {
                assert_eq!(span.slice(src), raw);
                raw
            })
            .collect()
    }

    /// `(name, prelude, has_block)` for every standard at-rule.
    fn standard(src: &str) -> Vec<(&str, &str, bool)> {
        let mut out = Vec::new();
        for_each_standard_at_rule(src, |r| out.push((r.name, r.prelude, r.has_block)));
        out
    }

    /// `(at_rule, prop, value)` for every descriptor declaration.
    fn descriptors(src: &str) -> Vec<(&str, &str, &str)> {
        let mut out = Vec::new();
        for_each_at_rule_descriptor_declaration(src, |d| {
            out.push((d.at_rule_name, d.prop, d.value));
        });
        out
    }

    #[test]
    fn scan_at_rule_preludes_offsets() {
        let cases: &[PreludeCase] = &[
            ("@media screen { a {} }", "media", &[(7, 13, "screen")]),
            ("@MEDIA print;", "media", &[(7, 12, "print")]),
            ("@media print", "media", &[(7, 12, "print")]),
            (
                "@import 'a.css';\n@import url(b.css) screen;",
                "import",
                &[(8, 15, "'a.css'"), (25, 42, "url(b.css) screen")],
            ),
            ("@media\r\n  print\r\n{}", "media", &[(10, 15, "print")]),
            ("@media-foo x; @media y;", "media", &[(21, 22, "y")]),
            (
                "@font-feature-values Fönt {}",
                "font-feature-values",
                &[(21, 26, "Fönt")],
            ),
            (
                "@media(min-width:1px){}",
                "media",
                &[(6, 21, "(min-width:1px)")],
            ),
        ];
        for (src, name, expected) in cases {
            let got: Vec<_> = scan_at_rule_preludes(src, name)
                .into_iter()
                .map(|(s, raw)| (s.start, s.end, raw))
                .collect();
            assert_eq!(&got, expected, "{src:?}");
        }
    }

    #[test]
    fn scan_at_rule_preludes_skips_and_nesting() {
        let cases: &[(&str, &str, &[&str])] = &[
            ("", "media", &[]),
            ("@media {}", "media", &[]),
            ("@media;", "media", &[]),
            ("@media   ;", "media", &[]),
            ("a {}", "media", &[]),
            ("a { content: '@media x'; } @media y {}", "media", &["y"]),
            (
                "a { content: \"\\\"@media x\"; } @media y {}",
                "media",
                &["y"],
            ),
            ("/* @media x; */ @media y {}", "media", &["y"]),
            ("// @media x\n@media y {}", "media", &["y"]),
            ("@media (a;b) {}", "media", &["(a;b)"]),
            ("@container [x;y] {}", "container", &["[x;y]"]),
            (
                "@supports (content: '{;}') and (a: b) {}",
                "supports",
                &["(content: '{;}') and (a: b)"],
            ),
            ("@media a /* { ; } */ b {}", "media", &["a /* { ; } */ b"]),
            ("@import url(foo.css", "import", &["url(foo.css"]),
            (
                "@media a {} @media b {} @supports c {}",
                "media",
                &["a", "b"],
            ),
            ("a { @media x { b {} } }", "media", &["x"]),
            ("@charset \"UTF-8\";", "charset", &["\"UTF-8\""]),
        ];
        for (src, name, expected) in cases {
            assert_eq!(&preludes(src, name), expected, "{src:?}");
        }
    }

    #[test]
    fn scan_at_rule_preludes_get_at_rule_params() {
        assert_eq!(preludes("@media all {}", "media"), ["all"]);
        assert_eq!(
            preludes("@media all /* foo */ and print {}", "media"),
            ["all /* foo */ and print"]
        );
    }

    #[test]
    fn scan_at_rule_preludes_interpolation() {
        assert_eq!(preludes("@media #{$q} {}", "media"), ["#{$q}"]);
        assert_eq!(preludes("@media @{q} {}", "media"), ["@{q}"]);
        assert_eq!(
            preludes("@media #{map-get($q, x)} {}", "media"),
            ["#{map-get($q, x)}"]
        );
    }

    #[test]
    fn a_protocol_relative_url_does_not_hide_the_rest_of_the_line() {
        // `//` right after `(` belongs to the URL, not to a comment.
        assert_eq!(
            preludes("a{background:url(//x/y.png)}@import 'b.css';", "import"),
            ["'b.css'"]
        );
    }

    #[test]
    fn a_line_comment_inside_a_prelude_hides_its_terminators() {
        assert_eq!(preludes("@media a // x; y\n{}", "media"), ["a // x; y"]);
    }

    #[test]
    fn standard_at_rules_report_name_prelude_and_block() {
        assert_eq!(standard("@media screen {}"), [("media", "screen", true)]);
        assert_eq!(standard("@import 'a.css';"), [("import", "'a.css'", false)]);
        assert_eq!(standard("@content {}"), [("content", "", true)]);
        assert_eq!(standard("@include foo;"), [("include", "foo", false)]);
        assert_eq!(
            standard("@mixin foo($a) { b: c }"),
            [("mixin", "foo($a)", true)]
        );
    }

    #[test]
    fn less_variable_colon_must_directly_follow_the_name() {
        assert!(standard("@x: red;").is_empty());
        assert_eq!(standard("@x : red;"), [("x", ": red", false)]);
    }

    #[test]
    fn standard_at_rule_spans_cover_the_name_and_the_prelude() {
        let mut found = Vec::new();
        for_each_standard_at_rule("@media screen {}", |r| found.push(r));
        let rule = found[0];
        assert_eq!(rule.at_name, "@media");
        assert_eq!((rule.span.start, rule.span.end), (0, 6));
        assert_eq!((rule.prelude_span.start, rule.prelude_span.end), (7, 13));
    }

    #[test]
    fn non_standard_at_rules_are_ignored() {
        let cases: &[&str] = &[
            "@content;",
            "@x: red;",
            "@{var} {}",
            "@#{$a} x {}",
            "@detached();",
            "a { b: @c; }",
            "a { content: '@media x'; }",
        ];
        for src in cases {
            assert!(standard(src).is_empty(), "{src:?}");
        }
    }

    #[test]
    fn at_rules_inside_blocks_are_found() {
        assert_eq!(
            standard("a { color: red; @media x {} }"),
            [("media", "x", true)]
        );
    }

    #[test]
    fn comments_do_not_hide_the_following_at_rule() {
        let cases: &[&str] = &[
            "// c\n@media screen {}",
            "/* c */ @media screen {}",
            "a {} // c\n@media screen {}",
        ];
        for src in cases {
            assert_eq!(standard(src), [("media", "screen", true)], "{src:?}");
        }
    }

    #[test]
    fn a_protocol_relative_url_does_not_hide_a_later_at_rule() {
        assert_eq!(
            standard("a{b:url(//x/y)}@media x{}"),
            [("media", "x", true)]
        );
    }

    #[test]
    fn a_line_comment_inside_a_standard_prelude_is_skipped() {
        assert_eq!(standard("@media a // x; y\n{}"), [("media", "a", true)]);
    }

    #[test]
    fn descriptors_are_reported_for_descriptor_bearing_at_rules() {
        assert_eq!(
            descriptors("@font-face { font-family: x; src: url(a;b) }"),
            [
                ("font-face", "font-family", "x"),
                ("font-face", "src", "url(a;b)"),
            ]
        );
    }

    #[test]
    fn descriptors_ignore_nesting_at_rules_and_non_standard_names() {
        let cases: &[&str] = &[
            "@media screen { a { color: red } }",
            "@font-face { @import x; }",
            "@font-face { $v: 1; }",
            "@font-face { #{$p}: 1; }",
            "@font-face { @{p}: 1; }",
            "a { color: red }",
            "@font-face { src: }",
        ];
        for src in cases {
            assert!(descriptors(src).is_empty(), "{src:?}");
        }
    }

    #[test]
    fn descriptor_spans_slice_back_to_the_text() {
        let src = "@font-face { /* c */ font-family : x }";
        let mut found = Vec::new();
        for_each_at_rule_descriptor_declaration(src, |d| found.push(d));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].prop_span.slice(src), "font-family");
        assert_eq!(found[0].val_span.slice(src), "x");
        assert_eq!(found[0].parent_at_rule, Some("font-face"));
    }

    #[test]
    fn descriptor_scanning_stops_recursing_at_the_nesting_limit() {
        // Far deeper than `MAX_NESTING`; must neither overflow the stack nor hang.
        let src = "@font-face{".repeat(5_000);
        for_each_at_rule_descriptor_declaration(&src, |_| {});
    }

    #[test]
    fn indented_sass_standard_at_rules_use_the_parsed_model() {
        assert_eq!(
            standard_sass("@theme\n  --color-brand: red\n\n@utility tab\n  tab-size: 4"),
            [("theme", "", true), ("utility", "tab", true)]
        );
        assert_eq!(
            standard_sass("@media screen\n  a\n    color: red\n@font-face\n  font-family: Foo"),
            [("media", "screen", true), ("font-face", "", true)]
        );
        assert_eq!(
            standard_sass("@content\n@theme foo\n  color: red"),
            [("theme", "foo", true)]
        );
    }

    #[test]
    fn indented_sass_standard_at_rule_spans_slice_back_to_the_source() {
        let source = "@theme\n  --color-brand: red\n\n@utility tab\n  tab-size: 4\n";
        with_sass(source, |sheet| {
            let mut seen = Vec::new();
            for_each_standard_at_rule_in(source, Syntax::Sass, sheet, |rule| {
                assert_eq!(rule.span.slice(source), rule.at_name);
                assert_eq!(rule.prelude_span.slice(source), rule.prelude);
                seen.push((rule.at_name, rule.prelude, rule.span.start, rule.span.end));
            });
            assert_eq!(seen, [("@theme", "", 0, 6), ("@utility", "tab", 29, 37),]);
        });
    }

    #[test]
    fn indented_sass_standard_at_rules_recover_after_nested_blocks() {
        assert_eq!(
            standard_sass(
                "@media screen\n  @supports (display: grid)\n    a\n      color: red\n\n@utility tab\n  tab-size: 4"
            ),
            [
                ("media", "screen", true),
                ("supports", "(display: grid)", true),
                ("utility", "tab", true),
            ]
        );
    }

    #[test]
    fn indented_sass_descriptor_declarations_use_the_parsed_model() {
        assert_eq!(
            descriptors_sass("@font-face\n  font-family: Foo\n  src: url(a.woff)"),
            [
                ("font-face", "font-family", "Foo"),
                ("font-face", "src", "url(a.woff)"),
            ]
        );
        assert_eq!(
            descriptors_sass("@page\n  margin: 1cm\n  @top-center\n    content: \"x\""),
            [
                ("page", "margin", "1cm"),
                ("page", "content", "\"x\""),
                ("top-center", "content", "\"x\""),
            ]
        );
    }

    #[test]
    fn indented_sass_descriptor_spans_slice_back_to_the_source() {
        let source = "@font-face\n  font-family: Foo\n  src: url(a.woff)";
        with_sass(source, |sheet| {
            let mut found = Vec::new();
            for_each_at_rule_descriptor_declaration_in(source, Syntax::Sass, sheet, |decl| {
                found.push(decl);
            });
            assert_eq!(found.len(), 2);
            assert_eq!(found[0].prop_span.slice(source), "font-family");
            assert_eq!(found[0].val_span.slice(source), "Foo");
            assert_eq!(found[0].parent_at_rule, Some("font-face"));
            assert_eq!(found[1].prop_span.slice(source), "src");
            assert_eq!(found[1].val_span.slice(source), "url(a.woff)");
        });
    }

    #[test]
    fn trimmed_prelude_range_handles_comments_strings_and_bad_offsets() {
        let source = " /* a */ \"x;\" /* b */ ";
        let (start, end) = trimmed_range(source, 0, source.len()).expect("content");
        assert_eq!(&source[start..end], "\"x;\"");
        assert_eq!(trimmed_range("   ", 0, 3), None);
        assert_eq!(trimmed_range("abc", 10, 2), None);
        assert_eq!(trimmed_range("a // c", 0, 6), Some((0, 1)));
        assert_eq!(trimmed_range("url(//x)", 3, 8), Some((3, 8)));
    }

    #[test]
    fn brace_syntax_scanners_are_unchanged_by_the_sass_model_path() {
        assert_eq!(standard("@theme foo;"), [("theme", "foo", false)]);
        assert_eq!(
            standard("@media screen {} @utility tab;"),
            [("media", "screen", true), ("utility", "tab", false)]
        );
        assert_eq!(
            descriptors("@font-face { font-family: Foo; src: url(a.woff) }"),
            [
                ("font-face", "font-family", "Foo"),
                ("font-face", "src", "url(a.woff)"),
            ]
        );
    }
}
