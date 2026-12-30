//! Import-like at-rule specifier scanning (`@import`, `@use`, `@forward`).
//!
//! The scan is lexical: it works on source text without a valid AST and reports
//! specifier slices in source order. Comments, strings, escapes and interpolation
//! are skipped as units. Preprocessor syntax only affects which at-rule names are
//! recognized and whether a newline ends an indented Sass statement.

use super::skip::{
    is_ascii_ident_char, skip_comment_or_string_bounded, skip_escape, skip_interpolation_brace,
    skip_parens, skip_ws_and_comments_bounded,
};

/// The kind of at-rule an import specifier came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportKind {
    Import,
    Use,
    Forward,
}

/// Calls `f(kind, specifier)` for each import-like at-rule specifier in `source`.
///
/// Specifiers are returned without quotes or `url(...)` wrappers. CSS and Less
/// import rules contribute their first specifier; SCSS and Sass `@import` rules
/// contribute every top-level comma-separated specifier. `@use` and `@forward`
/// are recognized for SCSS and Sass only.
pub fn for_each_import_specifier<'a>(
    source: &'a str,
    syntax: crate::Syntax,
    mut f: impl FnMut(ImportKind, &'a str),
) {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let indented = matches!(syntax, crate::Syntax::Sass);
    let allow_load_rules = matches!(syntax, crate::Syntax::Scss | crate::Syntax::Sass);
    let mut i = 0usize;
    while i < len {
        if let Some(next) = skip_comment_or_string_bounded(bytes, i, 0, len) {
            i = next;
            continue;
        }
        if bytes[i] == b'\\' {
            i = skip_escape(source, i);
            continue;
        }
        if matches!(bytes[i], b'#' | b'@' | b'$')
            && bytes.get(i + 1) == Some(&b'{')
            && let Some(end) = skip_interpolation_brace(bytes, i + 1, len)
        {
            i = end;
            continue;
        }
        if bytes[i] != b'@' {
            i += 1;
            continue;
        }
        let name_start = i + 1;
        let mut name_end = name_start;
        while name_end < len && is_at_name_byte(bytes[name_end]) {
            name_end += 1;
        }
        if name_end == name_start {
            i += 1;
            continue;
        }
        let name = &source[name_start..name_end];
        let kind = if name.eq_ignore_ascii_case("import") {
            Some(ImportKind::Import)
        } else if allow_load_rules && name.eq_ignore_ascii_case("use") {
            Some(ImportKind::Use)
        } else if allow_load_rules && name.eq_ignore_ascii_case("forward") {
            Some(ImportKind::Forward)
        } else {
            None
        };
        let Some(kind) = kind else {
            i = name_end;
            continue;
        };
        let prelude_start = skip_ws_and_comments_bounded(bytes, name_end, len);
        let prelude_end = import_prelude_end(bytes, prelude_start, indented);
        let prelude = &source[prelude_start..prelude_end];
        scan_import_prelude(prelude, kind, syntax, &mut f);
        i = if prelude_end < len && bytes[prelude_end] == b';' {
            prelude_end + 1
        } else {
            prelude_end.max(name_end)
        };
    }
}

fn is_at_name_byte(byte: u8) -> bool {
    is_ascii_ident_char(byte) || byte >= 0x80 || byte == b'\\'
}

fn import_prelude_end(bytes: &[u8], from: usize, indented: bool) -> usize {
    let len = bytes.len();
    let mut i = from;
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    while i < len {
        if let Some(next) = skip_comment_or_string_bounded(bytes, i, from, len) {
            i = next;
            continue;
        }
        let byte = bytes[i];
        if byte == b'\\' {
            i = (i + 2).min(len);
            continue;
        }
        if byte == b'{'
            && i > from
            && matches!(bytes[i - 1], b'#' | b'@' | b'$')
            && let Some(end) = skip_interpolation_brace(bytes, i, len)
        {
            i = end;
            continue;
        }
        if indented && paren_depth == 0 && bracket_depth == 0 && matches!(byte, b'\n' | b'\r') {
            break;
        }
        match byte {
            b'(' => paren_depth += 1,
            b')' => paren_depth = paren_depth.saturating_sub(1),
            b'[' => bracket_depth += 1,
            b']' => bracket_depth = bracket_depth.saturating_sub(1),
            b'{' | b';' | b'}' if paren_depth == 0 && bracket_depth == 0 => break,
            _ => {}
        }
        i += 1;
    }
    i
}

fn scan_import_prelude<'a>(
    prelude: &'a str,
    kind: ImportKind,
    syntax: crate::Syntax,
    f: &mut impl FnMut(ImportKind, &'a str),
) {
    match kind {
        ImportKind::Use | ImportKind::Forward => {
            if let Some(spec) = extract_specifier(prelude, false) {
                f(kind, spec);
            }
        }
        ImportKind::Import => {
            if matches!(syntax, crate::Syntax::Scss | crate::Syntax::Sass) {
                for segment in split_top_level_commas(prelude) {
                    if let Some(spec) = extract_specifier(segment, false) {
                        f(kind, spec);
                    }
                }
            } else if let Some(spec) =
                extract_specifier(prelude, matches!(syntax, crate::Syntax::Less))
            {
                f(kind, spec);
            }
        }
    }
}

/// Splits a prelude on top-level commas, returning untrimmed segments.
fn split_top_level_commas(raw: &str) -> Vec<&str> {
    let bytes = raw.as_bytes();
    let len = bytes.len();
    let mut segments = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    while i < len {
        if let Some(next) = skip_comment_or_string_bounded(bytes, i, 0, len) {
            i = next;
            continue;
        }
        if bytes[i] == b'\\' {
            i = (i + 2).min(len);
            continue;
        }
        match bytes[i] {
            b'(' => paren_depth += 1,
            b')' => paren_depth = paren_depth.saturating_sub(1),
            b'[' => bracket_depth += 1,
            b']' => bracket_depth = bracket_depth.saturating_sub(1),
            b',' if paren_depth == 0 && bracket_depth == 0 => {
                segments.push(&raw[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    segments.push(&raw[start..]);
    segments
}

/// Extracts the leading string or `url(...)` specifier from `prelude` or `segment`.
fn extract_specifier(raw: &str, less_options: bool) -> Option<&str> {
    let bytes = raw.as_bytes();
    let len = bytes.len();
    let mut i = skip_ws_and_comments_bounded(bytes, 0, len);
    if less_options {
        while i < len && bytes[i] == b'(' {
            i = skip_parens(raw, i);
            i = skip_ws_and_comments_bounded(bytes, i, len);
        }
    }
    if i >= len {
        return None;
    }
    match bytes[i] {
        b'"' | b'\'' => quoted_content(raw, i),
        _ => {
            if starts_with_url_function(&raw[i..]) {
                let open = bytes[i..].iter().position(|&byte| byte == b'(')? + i;
                let close = skip_parens(raw, open);
                if close <= open + 1 || bytes.get(close - 1) != Some(&b')') {
                    return None;
                }
                let argument = &raw[open + 1..close - 1];
                extract_url_argument(argument)
            } else {
                None
            }
        }
    }
}

fn starts_with_url_function(input: &str) -> bool {
    let bytes = input.as_bytes();
    bytes.len() >= 4 && bytes[..3].eq_ignore_ascii_case(b"url") && bytes[3] == b'('
}

fn extract_url_argument(argument: &str) -> Option<&str> {
    let trimmed_start = argument.len() - argument.trim_start().len();
    let trimmed = &argument[trimmed_start..];
    if matches!(trimmed.as_bytes().first(), Some(b'"' | b'\'')) {
        return quoted_content(trimmed, 0);
    }
    let trimmed = trimmed.trim_end();
    (!trimmed.is_empty()).then_some(trimmed)
}

fn quoted_content(raw: &str, open: usize) -> Option<&str> {
    let bytes = raw.as_bytes();
    let quote = *bytes.get(open)?;
    if !matches!(quote, b'"' | b'\'') {
        return None;
    }
    let mut i = open + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i = (i + 2).min(bytes.len()),
            byte if byte == quote => return Some(&raw[open + 1..i]),
            _ => i += 1,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{ImportKind, for_each_import_specifier};
    use crate::Syntax;

    fn specs(source: &str, syntax: Syntax) -> Vec<(ImportKind, String)> {
        let mut out = Vec::new();
        for_each_import_specifier(source, syntax, |kind, spec| {
            out.push((kind, spec.to_owned()));
        });
        out
    }

    #[test]
    fn scans_css_imports_in_string_and_url_forms() {
        let source = r#"
            @import "./a.css";
            @IMPORT url(./b.css) screen;
            @import url("./c.css") layer(base);
            @import url('./d.css');
            @import "print.css" print, screen;
        "#;
        assert_eq!(
            specs(source, Syntax::Css),
            [
                (ImportKind::Import, "./a.css".to_owned()),
                (ImportKind::Import, "./b.css".to_owned()),
                (ImportKind::Import, "./c.css".to_owned()),
                (ImportKind::Import, "./d.css".to_owned()),
                (ImportKind::Import, "print.css".to_owned()),
            ]
        );
    }

    #[test]
    fn ignores_comments_strings_and_other_at_rules() {
        let source = r#"
            /* @import "commented.css"; */
            // @import "line-comment.css";
            .a { content: "@import 'inside-string.css'"; }
            @media screen { @import "./real.css"; }
            @use "not-css.scss";
        "#;
        assert_eq!(
            specs(source, Syntax::Css),
            [(ImportKind::Import, "./real.css".to_owned())]
        );
    }

    #[test]
    fn scans_scss_load_rules_and_comma_imports() {
        let source = r#"
            @use "sass:math";
            @use "./colors" as c with ($x: 1);
            @forward "mixins" hide a;
            @import "base", "./theme", 'legacy';
        "#;
        assert_eq!(
            specs(source, Syntax::Scss),
            [
                (ImportKind::Use, "sass:math".to_owned()),
                (ImportKind::Use, "./colors".to_owned()),
                (ImportKind::Forward, "mixins".to_owned()),
                (ImportKind::Import, "base".to_owned()),
                (ImportKind::Import, "./theme".to_owned()),
                (ImportKind::Import, "legacy".to_owned()),
            ]
        );
    }

    #[test]
    fn indented_sass_statements_end_at_newlines() {
        let source =
            "@use \"tokens\"\n.card\n  color: red\n@import \"mixins\"\n  @import \"nested\"\n";
        assert_eq!(
            specs(source, Syntax::Sass),
            [
                (ImportKind::Use, "tokens".to_owned()),
                (ImportKind::Import, "mixins".to_owned()),
                (ImportKind::Import, "nested".to_owned()),
            ]
        );
    }

    #[test]
    fn less_import_options_are_skipped() {
        let source = r#"
            @import (reference) "./mixins.less";
            @import (optional, once) url("./theme.less") screen;
            @import "plain.less";
        "#;
        assert_eq!(
            specs(source, Syntax::Less),
            [
                (ImportKind::Import, "./mixins.less".to_owned()),
                (ImportKind::Import, "./theme.less".to_owned()),
                (ImportKind::Import, "plain.less".to_owned()),
            ]
        );
    }

    #[test]
    fn interpolation_and_escapes_do_not_confuse_the_scan() {
        let source = r#"
            .x { #{"@import \"no.css\";"} }
            .y { @{import "also-no.less";} }
            \@import "escaped.css";
            @import "./yes.css";
        "#;
        assert_eq!(
            specs(source, Syntax::Less),
            [(ImportKind::Import, "./yes.css".to_owned())]
        );
    }
}
