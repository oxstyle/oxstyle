//! Same-length rewrites for fatal parse errors the parser rejects but PostCSS accepts.

use oxc_css_parser::error::{Error as ParseError, ErrorKind};

use super::sanitize::{
    fill_placeholder_ident, first_significant_byte, is_interpolation_start, is_simple_ident,
    skip_interpolation, skip_string_or_comment,
};

#[derive(Clone, Copy)]
pub(super) struct RewriteContext<'a> {
    source: &'a str,
    error: Option<&'a ParseError>,
    start: usize,
    end: usize,
}

impl<'a> RewriteContext<'a> {
    #[cfg(test)]
    fn at(source: &'a str, start: usize) -> Self {
        let start = start.min(source.len());
        Self {
            source,
            error: None,
            start,
            end: start,
        }
    }

    pub(super) fn from_error(source: &'a str, error: &'a ParseError) -> Self {
        let len = source.len();
        Self {
            source,
            error: Some(error),
            start: (error.span.start as usize).min(len),
            end: (error.span.end as usize).min(len),
        }
    }

    fn kind(&self) -> Option<&ErrorKind> {
        self.error.map(|error| &error.kind)
    }
}

type FatalRewrite = fn(&RewriteContext<'_>) -> Option<String>;

pub(super) struct NamedFatalRewrite {
    pub(super) name: &'static str,
    apply: FatalRewrite,
}

/// Neutralizes a SCSS at-rule prelude where an interpolation is directly
/// followed by a parenthesized expression (`@at-root #{$sel}(...)`), which
/// PostCSS-SCSS accepts but the parser rejects as a missing block opener.
pub(super) fn patch_interpolated_at_rule_call(context: &RewriteContext<'_>) -> Option<String> {
    let source = context.source;
    let error_start = context.start;
    let bytes = source.as_bytes();
    let len = bytes.len();
    if bytes.get(error_start) != Some(&b'(') {
        return None;
    }
    let Some(at_pos) = source[..error_start].rfind('@') else {
        return None;
    };
    let mut j = error_start;
    while j > 0 && bytes[j - 1].is_ascii_whitespace() {
        j -= 1;
    }
    if j == 0 || bytes[j - 1] != b'}' {
        return None;
    }
    let mut depth = 0usize;
    let mut open_brace = j;
    while open_brace > at_pos {
        open_brace -= 1;
        match bytes[open_brace] {
            b'}' => depth += 1,
            b'{' => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            _ => {}
        }
    }
    if depth != 0 || open_brace < at_pos + 2 || !matches!(bytes[open_brace - 1], b'#' | b'@' | b'$')
    {
        return None;
    }
    let interp_start = open_brace - 1;
    let mut paren_depth = 1usize;
    let mut end = error_start + 1;
    while end < len && paren_depth > 0 {
        match bytes[end] {
            b'(' => paren_depth += 1,
            b')' => paren_depth -= 1,
            _ => {}
        }
        end += 1;
    }
    if paren_depth != 0 {
        return None;
    }
    let mut out = bytes.to_vec();
    for byte in &mut out[interp_start..end] {
        *byte = b' ';
    }
    out[interp_start] = b'x';
    String::from_utf8(out).ok()
}

/// Replaces the selector around a parser error with a same-length placeholder
/// identifier. The AST spans still match the original selector text, which rules
/// read with `ctx.slice`; the original text stays untouched for diagnostics.
fn patch_selector_placeholder(context: &RewriteContext<'_>) -> Option<String> {
    let source = context.source;
    let error_start = context.start;
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut i = error_start.min(len);
    let mut brace = None;
    while i < len {
        if let Some(next) = skip_string_or_comment(bytes, i) {
            i = next;
            continue;
        }
        if is_interpolation_start(bytes, i) {
            i = skip_interpolation(bytes, i + 1);
            continue;
        }
        match bytes[i] {
            b'{' => {
                brace = Some(i);
                break;
            }
            b'}' | b';' => return None,
            _ => i += 1,
        }
    }
    let brace = brace?;
    let mut end = brace;
    while end > 0 && bytes[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    // Find the start of the statement holding `brace`.
    let mut statement_start = 0usize;
    let mut i = 0usize;
    while i < brace {
        if let Some(next) = skip_string_or_comment(bytes, i) {
            i = next;
            continue;
        }
        if is_interpolation_start(bytes, i) {
            i = skip_interpolation(bytes, i + 1);
            continue;
        }
        match bytes[i] {
            b'{' | b'}' | b';' => statement_start = i + 1,
            _ => {}
        }
        i += 1;
    }
    let start = first_significant_byte(bytes, statement_start, end)?;
    if start >= end || is_simple_ident(&bytes[start..end]) {
        return None;
    }
    if bytes[start] == b'@' {
        return None;
    }
    let mut out = bytes.to_vec();
    if !fill_placeholder_ident(&mut out[start..end]) {
        return None;
    }
    String::from_utf8(out).ok()
}

/// Blanks the balanced `{ ... }` block whose opening brace is at `start`.
fn blank_braced_block(bytes: &mut [u8], start: usize) -> bool {
    let len = bytes.len();
    if start >= len || bytes[start] != b'{' {
        return false;
    }
    let mut depth = 0usize;
    let mut i = start;
    while i < len {
        if let Some(next) = skip_string_or_comment(bytes, i) {
            i = next;
            continue;
        }
        match bytes[i] {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    for byte in &mut bytes[start..=i] {
                        if !matches!(*byte, b'\n' | b'\r') {
                            *byte = b' ';
                        }
                    }
                    return true;
                }
            }
            _ => {}
        }
        i += 1;
    }
    false
}

/// Blanks unexpected tokens between a declaration's leading property ident and
/// the colon that really ends it (`b "x:":pink`, `b (x:y):pink`, `b $//: red`).
/// The parser sees `b` then spaces before the colon; the original bytes stay
/// readable through the AST span between `decl.span.start` and `colon_span.start`.
pub(super) fn patch_bad_property(context: &RewriteContext<'_>) -> Option<String> {
    let source = context.source;
    let error_start = context.start;
    let bytes = source.as_bytes();
    let len = bytes.len();
    let start = error_start.min(len);
    let stmt_start = bytes[..start]
        .iter()
        .rposition(|&b| matches!(b, b'{' | b'}' | b';'))
        .map_or(0, |pos| pos + 1);
    let mut prop_start = stmt_start;
    while prop_start < len && matches!(bytes[prop_start], b' ' | b'\t' | b'\n' | b'\r') {
        prop_start += 1;
    }
    if prop_start >= len || matches!(bytes[prop_start], b'@' | b'/' | b'$' | b'%' | b'.' | b'#') {
        return None;
    }
    let mut prop_end = prop_start;
    while prop_end < len
        && (bytes[prop_end].is_ascii_alphanumeric()
            || matches!(bytes[prop_end], b'-' | b'_')
            || bytes[prop_end] >= 0x80)
    {
        prop_end += 1;
    }
    if prop_end == prop_start {
        return None;
    }

    // Find the colon outside strings, comments, and parenthesized groups.
    let mut j = start.max(prop_end);
    let mut depth = 0usize;
    let mut colon = None;
    while j < len {
        match bytes[j] {
            b'"' | b'\'' => {
                let quote = bytes[j];
                j += 1;
                while j < len {
                    if bytes[j] == b'\\' {
                        j += 2;
                        continue;
                    }
                    if bytes[j] == quote {
                        j += 1;
                        break;
                    }
                    if matches!(bytes[j], b'\n' | b'\r') {
                        break;
                    }
                    j += 1;
                }
                continue;
            }
            b'/' if j + 1 < len && bytes[j + 1] == b'*' => {
                j = skip_string_or_comment(bytes, j).unwrap_or(len);
                continue;
            }
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth = depth.saturating_sub(1),
            b':' if depth == 0 => {
                colon = Some(j);
                break;
            }
            b';' | b'{' | b'}' if depth == 0 => break,
            _ => {}
        }
        j += 1;
    }
    let colon = colon?;
    if bytes[prop_end..colon]
        .iter()
        .all(|b| b.is_ascii_whitespace())
    {
        return None;
    }
    let mut out = bytes.to_vec();
    for byte in &mut out[prop_end..colon] {
        if !matches!(*byte, b'\n' | b'\r') {
            *byte = b' ';
        }
    }
    String::from_utf8(out).ok()
}

/// Replaces an unbalanced `@media` prelude with `all`, keeping the at-rule's
/// name, block span, and byte length. `PostCSS` keeps the raw unbalanced query;
/// the stylistic rules read the original prelude through the at-rule span.
pub(super) fn patch_media_prelude(context: &RewriteContext<'_>) -> Option<String> {
    let source = context.source;
    let error_start = context.start;
    let bytes = source.as_bytes();
    let start = error_start.min(bytes.len());
    let at = bytes[..start]
        .iter()
        .rposition(|&b| b == b'@')
        .filter(|&pos| pos + 6 <= bytes.len())?;
    if !bytes[at + 1..at + 6].eq_ignore_ascii_case(b"media") {
        return None;
    }
    let name_end = at + 6;
    if bytes
        .get(name_end)
        .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_')
    {
        return None;
    }
    let brace = bytes[name_end..]
        .iter()
        .position(|&b| b == b'{')
        .map(|offset| name_end + offset)?;
    if start >= brace || brace < name_end + 5 {
        return None;
    }
    let mut out = bytes.to_vec();
    for byte in &mut out[name_end..brace] {
        *byte = b' ';
    }
    out[name_end..name_end + 4].copy_from_slice(b" all");
    String::from_utf8(out).ok()
}

fn patch_bad_property_error(context: &RewriteContext<'_>) -> Option<String> {
    if !matches!(context.kind(), Some(ErrorKind::Unexpected(":", _))) {
        return None;
    }
    patch_bad_property(context)
}

fn patch_missing_semicolon(context: &RewriteContext<'_>) -> Option<String> {
    let kind = context.kind()?;
    if !matches!(
        kind,
        ErrorKind::Unexpected(";", _) | ErrorKind::ExpectComponentValue
    ) {
        return None;
    }
    let bytes = context.source.as_bytes();
    let start = context.start;
    if start == 0
        || (!matches!(kind, ErrorKind::Unexpected(";", _)) && bytes.get(start) != Some(&b'@'))
    {
        return None;
    }
    let mut position = start;
    while position > 0 && bytes[position - 1].is_ascii_whitespace() {
        position -= 1;
    }
    if position >= start {
        return None;
    }
    let mut out = bytes.to_vec();
    out[position] = b';';
    String::from_utf8(out).ok()
}

fn patch_trailing_comma_selector(context: &RewriteContext<'_>) -> Option<String> {
    if !matches!(context.kind(), Some(ErrorKind::ExpectSimpleSelector)) {
        return None;
    }
    let bytes = context.source.as_bytes();
    let start = context.start;
    if start >= bytes.len() || bytes[start] != b'{' {
        return None;
    }
    let mut comma = start;
    while comma > 0 && bytes[comma - 1].is_ascii_whitespace() {
        comma -= 1;
    }
    if comma == 0 || bytes[comma - 1] != b',' {
        return None;
    }
    let mut out = bytes.to_vec();
    out[comma - 1] = b' ';
    String::from_utf8(out).ok()
}

fn patch_important_annotation(context: &RewriteContext<'_>) -> Option<String> {
    let bytes = context.source.as_bytes();
    if !matches!(context.kind(), Some(ErrorKind::ExpectImportantAnnotation))
        || context.start >= bytes.len()
        || bytes[context.start] != b'!'
    {
        return None;
    }
    let mut out = bytes.to_vec();
    out[context.start] = b' ';
    String::from_utf8(out).ok()
}

fn patch_keyframe_block(context: &RewriteContext<'_>) -> Option<String> {
    let bytes = context.source.as_bytes();
    if !matches!(context.kind(), Some(ErrorKind::ExpectKeyframeBlock))
        || context.start >= bytes.len()
        || bytes[context.start] != b'.'
    {
        return None;
    }
    let mut out = bytes.to_vec();
    out[context.start] = b' ';
    String::from_utf8(out).ok()
}

fn patch_braced_rule_block(context: &RewriteContext<'_>) -> Option<String> {
    let bytes = context.source.as_bytes();
    if !matches!(context.kind(), Some(ErrorKind::ExpectRule))
        || context.start >= bytes.len()
        || bytes[context.start] != b'{'
    {
        return None;
    }
    let mut out = bytes.to_vec();
    blank_braced_block(&mut out, context.start)
        .then(|| String::from_utf8(out).ok())
        .flatten()
}

fn patch_one_of_variable(context: &RewriteContext<'_>) -> Option<String> {
    let Some(ErrorKind::ExpectOneOf(_, actual)) = context.kind() else {
        return None;
    };
    if !matches!(*actual, "$var" | "%") || context.start >= context.end {
        return None;
    }
    let bytes = context.source.as_bytes();
    if !matches!(bytes.get(context.start), Some(b'$' | b'%')) {
        return None;
    }
    let mut out = bytes.to_vec();
    out[context.start] = b'x';
    String::from_utf8(out).ok()
}

fn patch_whitespace_before_property(context: &RewriteContext<'_>) -> Option<String> {
    if !matches!(context.kind(), Some(ErrorKind::UnexpectedWhitespace)) || context.start == 0 {
        return None;
    }
    let bytes = context.source.as_bytes();
    let start = context.start;
    let mut colon = start;
    while colon > 0 && bytes[colon - 1].is_ascii_whitespace() {
        colon -= 1;
    }
    if colon == 0 || bytes[colon - 1] != b':' {
        return None;
    }
    let mut name_start = colon - 1;
    while name_start > 0
        && (bytes[name_start - 1].is_ascii_alphanumeric()
            || matches!(bytes[name_start - 1], b'-' | b'_'))
    {
        name_start -= 1;
    }
    if name_start == 0 || bytes[name_start - 1] != b'.' {
        return None;
    }
    let mut out = bytes.to_vec();
    out[name_start - 1] = b'x';
    String::from_utf8(out).ok()
}

pub(super) const FATAL_PARSE_REWRITES: &[NamedFatalRewrite] = &[
    NamedFatalRewrite {
        name: "media-prelude",
        apply: patch_media_prelude,
    },
    NamedFatalRewrite {
        name: "bad-property",
        apply: patch_bad_property_error,
    },
    NamedFatalRewrite {
        name: "missing-semicolon",
        apply: patch_missing_semicolon,
    },
    NamedFatalRewrite {
        name: "trailing-comma-selector",
        apply: patch_trailing_comma_selector,
    },
    NamedFatalRewrite {
        name: "important-annotation",
        apply: patch_important_annotation,
    },
    NamedFatalRewrite {
        name: "keyframe-block",
        apply: patch_keyframe_block,
    },
    NamedFatalRewrite {
        name: "braced-rule-block",
        apply: patch_braced_rule_block,
    },
    NamedFatalRewrite {
        name: "one-of-variable",
        apply: patch_one_of_variable,
    },
    NamedFatalRewrite {
        name: "whitespace-before-property",
        apply: patch_whitespace_before_property,
    },
    NamedFatalRewrite {
        name: "interpolated-at-rule-call",
        apply: patch_interpolated_at_rule_call,
    },
    NamedFatalRewrite {
        name: "selector-placeholder",
        apply: patch_selector_placeholder,
    },
];

/// Patch a single fatal parse error in `source` without changing its byte length.
pub(super) fn patch_parse_error(source: &str, error: &ParseError) -> Option<String> {
    let context = RewriteContext::from_error(source, error);
    FATAL_PARSE_REWRITES.iter().find_map(|rewrite| {
        debug_assert!(!rewrite.name.is_empty());
        (rewrite.apply)(&context)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interpolated_at_rule_calls_are_neutralized_in_place() {
        let source = "@at-root #{$sel}(foo) { a { color: red; } }";
        let error_start = source.find('(').unwrap();
        let context = RewriteContext::at(source, error_start);
        let patched =
            patch_interpolated_at_rule_call(&context).expect("interpolated call detected");
        assert_eq!(patched.len(), source.len());
        assert!(!patched.contains("$sel"));
    }

    fn parse_error(kind: ErrorKind, start: u32, end: u32) -> ParseError {
        ParseError {
            kind,
            span: oxc_css_parser::Span { start, end },
        }
    }

    fn apply_fatal(rewrite: FatalRewrite, source: &str, error: &ParseError) -> Option<String> {
        let context = RewriteContext::from_error(source, error);
        let patched = rewrite(&context)?;
        assert_eq!(patched.len(), source.len());
        Some(patched)
    }

    #[test]
    fn each_named_fatal_rewrite_handles_its_error_kind() {
        let source = "@media (x: 1px { a {} }";
        let start = source.find('(').unwrap() as u32;
        let error = parse_error(ErrorKind::Unexpected("<ident>", "("), start, start);
        let patched = apply_fatal(patch_media_prelude, source, &error).unwrap();
        assert!(patched.starts_with("@media all"));

        let source = "a{b x: 1;}";
        let start = source.find(':').unwrap() as u32;
        let error = parse_error(ErrorKind::Unexpected(":", "x"), start, start);
        let patched = apply_fatal(patch_bad_property_error, source, &error).unwrap();
        assert_eq!(patched, "a{b  : 1;}");

        let source = "a { color: red }";
        let start = source.rfind('}').unwrap() as u32;
        let error = parse_error(ErrorKind::Unexpected(";", "x"), start, start);
        let patched = apply_fatal(patch_missing_semicolon, source, &error).unwrap();
        assert_eq!(patched, "a { color: red;}");

        let source = "a, { color: red; }";
        let start = source.find('{').unwrap() as u32;
        let error = parse_error(ErrorKind::ExpectSimpleSelector, start, start);
        let patched = apply_fatal(patch_trailing_comma_selector, source, &error).unwrap();
        assert_eq!(patched, "a  { color: red; }");

        let source = "a { width: 1!x; }";
        let start = source.find('!').unwrap() as u32;
        let error = parse_error(ErrorKind::ExpectImportantAnnotation, start, start);
        let patched = apply_fatal(patch_important_annotation, source, &error).unwrap();
        assert_eq!(&patched[start as usize..=start as usize], " ");

        let source = "@keyframes x { .5% {} }";
        let start = source.find(".5%").unwrap() as u32;
        let error = parse_error(ErrorKind::ExpectKeyframeBlock, start, start);
        let patched = apply_fatal(patch_keyframe_block, source, &error).unwrap();
        assert_eq!(&patched[start as usize..=start as usize], " ");

        let source = "a { { } }";
        let start = source[3..].find('{').unwrap() as u32 + 3;
        let error = parse_error(ErrorKind::ExpectRule, start, start);
        let patched = apply_fatal(patch_braced_rule_block, source, &error).unwrap();
        assert_eq!(patched.trim_end(), "a {     }");

        let source = "a { color: $x; }";
        let start = source.find('$').unwrap() as u32;
        let error = parse_error(
            ErrorKind::ExpectOneOf(vec!["$var"], "$var"),
            start,
            start + 2,
        );
        let patched = apply_fatal(patch_one_of_variable, source, &error).unwrap();
        assert_eq!(&patched[start as usize..=start as usize], "x");

        let source = "a { .x: 1; }";
        let start = source.find('1').unwrap() as u32;
        let error = parse_error(ErrorKind::UnexpectedWhitespace, start, start);
        let patched = apply_fatal(patch_whitespace_before_property, source, &error).unwrap();
        assert_eq!(patched, "a { xx: 1; }");

        let source = "@at-root #{$sel}(foo) { a { color: red; } }";
        let start = source.find('(').unwrap() as u32;
        let error = parse_error(ErrorKind::Unexpected("<ident>", "("), start, start);
        let patched = apply_fatal(patch_interpolated_at_rule_call, source, &error).unwrap();
        assert!(!patched.contains("$sel"));

        let source = "a, b { color: red; }";
        let error = parse_error(ErrorKind::ExpectSimpleSelector, 0, 5);
        let patched = apply_fatal(patch_selector_placeholder, source, &error).unwrap();
        assert_ne!(patched, source);
        assert!(!patched.starts_with("a, b"));
    }
}
