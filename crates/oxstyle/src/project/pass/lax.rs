//! Same-length masking for constructs the parser still rejects in lax fix mode.

use oxc_css_parser::error::Error as ParseError;

type LaxMaskTarget = fn(&str, &[u8], usize) -> Option<(usize, usize)>;

pub(super) struct NamedLaxMask {
    pub(super) name: &'static str,
    target: LaxMaskTarget,
}

fn lax_mask_trailing_char(source: &str, _bytes: &[u8], start: usize) -> Option<(usize, usize)> {
    if start != source.len() {
        return None;
    }
    let (at, _) = source
        .char_indices()
        .rev()
        .find(|(_, character)| !character.is_whitespace())?;
    let end = at + source[at..].chars().next()?.len_utf8();
    Some((at, end))
}

fn lax_mask_slash_comment(_source: &str, bytes: &[u8], start: usize) -> Option<(usize, usize)> {
    if bytes.get(start) != Some(&b'/')
        || (bytes.get(start + 1) != Some(&b'/')
            && !(start > 0 && bytes.get(start - 1) == Some(&b'/')))
    {
        return None;
    }
    let from = if start > 0 && bytes[start - 1] == b'/' {
        start - 1
    } else {
        start
    };
    let mut to = start;
    while to < bytes.len() && !matches!(bytes[to], b'\n' | b'\r') {
        to += 1;
    }
    Some((from, to))
}

fn lax_mask_at_rule(source: &str, bytes: &[u8], start: usize) -> Option<(usize, usize)> {
    if bytes.get(start) != Some(&b'@') {
        return None;
    }
    let mut to = start + 1;
    while let Some(character) = source[to..].chars().next() {
        if character.is_alphanumeric() || matches!(character, '-' | '_' | '\\' | '$' | '#') {
            to += character.len_utf8();
        } else {
            break;
        }
    }
    if to == start + 1 {
        to = start + source[start..].chars().next()?.len_utf8();
    }
    Some((start, to))
}

fn lax_mask_word_or_char(source: &str, bytes: &[u8], start: usize) -> Option<(usize, usize)> {
    if start >= bytes.len() {
        return None;
    }
    let character = source[start..].chars().next()?;
    if character.is_alphanumeric() || matches!(character, '-' | '_' | '\\' | '$' | '#') {
        let mut to = start;
        while let Some(next) = source[to..].chars().next() {
            if next.is_alphanumeric() || matches!(next, '-' | '_' | '\\' | '$' | '#') {
                to += next.len_utf8();
            } else {
                break;
            }
        }
        Some((start, to))
    } else {
        Some((start, start + character.len_utf8()))
    }
}

pub(super) const LAX_MASK_CASES: &[NamedLaxMask] = &[
    NamedLaxMask {
        name: "trailing-char",
        target: lax_mask_trailing_char,
    },
    NamedLaxMask {
        name: "slash-comment",
        target: lax_mask_slash_comment,
    },
    NamedLaxMask {
        name: "at-rule",
        target: lax_mask_at_rule,
    },
    NamedLaxMask {
        name: "word-or-char",
        target: lax_mask_word_or_char,
    },
];

/// Same-length masking for constructs the parser still rejects in lax fix mode.
/// The output text stays unchanged; only the parse copy loses the offending token.
pub(super) fn lax_mask_parse_error(source: &str, error: &ParseError) -> Option<String> {
    let bytes = source.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let mut start = (error.span.start as usize).min(bytes.len());
    while start > 0 && !source.is_char_boundary(start) {
        start -= 1;
    }
    let (from, to) = LAX_MASK_CASES.iter().find_map(|case| {
        debug_assert!(!case.name.is_empty());
        (case.target)(source, bytes, start)
    })?;
    let mut out = bytes.to_vec();
    for byte in &mut out[from..to] {
        if !matches!(*byte, b'\n' | b'\r') {
            *byte = b' ';
        }
    }
    let masked = String::from_utf8(out).ok()?;
    (masked != source).then_some(masked)
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxc_css_parser::error::ErrorKind;

    fn parse_error(kind: ErrorKind, start: u32, end: u32) -> ParseError {
        ParseError {
            kind,
            span: oxc_css_parser::Span { start, end },
        }
    }

    #[test]
    fn each_lax_mask_case_blanks_only_its_token() {
        let masked = |source: &str, start: usize| {
            let error = parse_error(ErrorKind::TryParseError, start as u32, start as u32);
            let out = lax_mask_parse_error(source, &error).unwrap();
            assert_eq!(out.len(), source.len());
            out
        };

        let source = "a {}   ";
        let out = masked(source, source.len());
        assert_eq!(out, "a {    ");

        let source = "a { //x\n}";
        let start = source.find("//").unwrap();
        let out = masked(source, start);
        assert_eq!(out, "a {    \n}");

        let source = "@media x {}";
        let out = masked(source, 0);
        assert_eq!(out, "       x {}");

        let source = "a { width: foo; }";
        let start = source.find("foo").unwrap();
        let out = masked(source, start);
        assert_eq!(out, "a { width:    ; }");

        let source = "a;";
        let out = masked(source, 1);
        assert_eq!(out, "a ");
    }
}
