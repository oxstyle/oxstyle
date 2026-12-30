//! Same-length sanitized rewrites that keep parser AST spans mapped to the original text.

use oxc_css_parser::Syntax;

/// `input` with every non-ASCII whitespace character replaced by ASCII spaces of the same
/// byte length, or `None` if there is none. Spans stay valid for the original text.
pub(super) fn replace_unicode_whitespace(input: &str) -> Option<String> {
    let is_exotic = |c: char| !c.is_ascii() && c.is_whitespace();
    if !input.chars().any(is_exotic) {
        return None;
    }
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        if is_exotic(ch) {
            out.push_str(&"    "[..ch.len_utf8()]);
        } else {
            out.push(ch);
        }
    }
    Some(out)
}

/// `input` with every `@charset` rule replaced by ASCII spaces of the same byte length, or
/// `None` if there is none. Spans stay valid for the original text.
///
/// `oxc_css_parser` is stricter than PostCSS about the prelude of `@charset`
/// (`@charset utf-8;`, `@charset "utf-8" {}`), so such a file is fatal for the parser but fine
/// for Stylelint. This only runs after a fatal error. A rule that inspects `@charset` itself
/// reads the original text, so it still sees the rule.
///
/// A rule ends at the first top-level `;` (included), at the end of its `{ ... }` block
/// (included), at a `}` (excluded), or at the end of the text.
pub(super) fn blank_charset_rules(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut blanked: Option<Vec<u8>> = None;
    let mut i = 0;
    while i < bytes.len() {
        if let Some(next) = skip_string_or_comment(bytes, i) {
            i = next;
        } else if bytes[i] == b'@' && is_charset_at_word(bytes, i) {
            let end = charset_rule_end(bytes, i + 8);
            blanked.get_or_insert_with(|| bytes.to_vec())[i..end].fill(b' ');
            i = end;
        } else {
            i += 1;
        }
    }
    blanked.and_then(|bytes| String::from_utf8(bytes).ok())
}

/// Whether the `(` at `open` is the opening parenthesis of a `url(...)` call,
/// possibly with whitespace before it.
fn is_url_open_paren(bytes: &[u8], open: usize) -> bool {
    if bytes.get(open) != Some(&b'(') {
        return false;
    }
    let mut word_end = open;
    while word_end > 0 && matches!(bytes[word_end - 1], b' ' | b'\t') {
        word_end -= 1;
    }
    let mut word_start = word_end;
    while word_start > 0 && bytes[word_start - 1].is_ascii_alphanumeric() {
        word_start -= 1;
    }
    word_end > word_start
        && bytes[word_start..word_end].eq_ignore_ascii_case(b"url")
        && (word_start == 0
            || !(bytes[word_start - 1].is_ascii_alphanumeric()
                || matches!(bytes[word_start - 1], b'-' | b'_')))
}

/// Whether `pos` lies inside the argument of an unclosed `url(...)` call.
fn is_inside_url_call(bytes: &[u8], pos: usize) -> bool {
    let mut i = pos.min(bytes.len());
    while i > 0 {
        i -= 1;
        match bytes[i] {
            b')' => return false,
            b'(' => return is_url_open_paren(bytes, i),
            _ => {}
        }
    }
    false
}

/// If a string or a `/* */` comment starts at `at`, the offset right after it.
pub(super) fn skip_string_or_comment(bytes: &[u8], at: usize) -> Option<usize> {
    match bytes[at] {
        quote @ (b'"' | b'\'') => {
            let mut i = at + 1;
            while i < bytes.len() {
                match bytes[i] {
                    b'\\' => i += 2,
                    byte if byte == quote => return Some(i + 1),
                    _ => i += 1,
                }
            }
            Some(bytes.len())
        }
        b'/' if bytes.get(at + 1) == Some(&b'*') => {
            let close = bytes[at + 2..].windows(2).position(|pair| pair == b"*/");
            Some(close.map_or(bytes.len(), |offset| at + 2 + offset + 2))
        }
        _ => None,
    }
}

/// Is the `@` at `at` the start of the at-word `@charset` (ASCII case-insensitive)?
fn is_charset_at_word(bytes: &[u8], at: usize) -> bool {
    let name_matches = bytes
        .get(at + 1..at + 8)
        .is_some_and(|name| name.eq_ignore_ascii_case(b"charset"));
    let name_continues = bytes.get(at + 8).is_some_and(|&byte| {
        byte.is_ascii_alphanumeric() || !byte.is_ascii() || matches!(byte, b'-' | b'_' | b'\\')
    });
    name_matches && !name_continues
}

/// End offset of the `@charset` rule whose at-word ends at `from`.
fn charset_rule_end(bytes: &[u8], from: usize) -> usize {
    let mut i = from;
    while i < bytes.len() {
        if let Some(next) = skip_string_or_comment(bytes, i) {
            i = next;
            continue;
        }
        match bytes[i] {
            b';' => return i + 1,
            b'}' => return i,
            b'{' => return block_end(bytes, i + 1),
            _ => i += 1,
        }
    }
    bytes.len()
}

/// End offset of the block whose `{` ends right before `from`.
fn block_end(bytes: &[u8], from: usize) -> usize {
    let mut depth = 1usize;
    let mut i = from;
    while i < bytes.len() {
        if let Some(next) = skip_string_or_comment(bytes, i) {
            i = next;
            continue;
        }
        match bytes[i] {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return i + 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    bytes.len()
}

/// Does PostCSS parse `input` as a declaration whose property name is empty?
///
/// PostCSS treats a top-level `:...` sequence with no block or semicolon as a
/// declaration (`prop = ""`, `value = "...`), while the CSS parser requires a
/// selector block. Rules that inspect raw text still see the original source.
pub(super) fn is_top_level_colon_declaration(input: &str) -> bool {
    if !input.trim_start().starts_with(':') {
        return false;
    }
    let bytes = input.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(next) = skip_string_or_comment(bytes, i) {
            i = next;
            continue;
        }
        if matches!(bytes[i], b'{' | b'}' | b';') {
            return false;
        }
        i += 1;
    }
    true
}

/// Same-length rewrites for constructs PostCSS accepts but `oxc_css_parser` rejects.
/// Spans stay valid for the original text; rules keep reading the original source.
struct SanitizeState<'a> {
    input: &'a str,
    syntax: Syntax,
    bytes: Vec<u8>,
}

type RejectTransform = fn(&mut SanitizeState<'_>) -> bool;

const REJECT_TRANSFORMS: &[(&str, RejectTransform)] = &[
    ("string-newlines", rewrite_string_newlines),
    ("css-interpolation", rewrite_css_interpolation),
    (
        "scss-shorthand-interpolation",
        rewrite_scss_shorthand_interpolation,
    ),
    ("unknown-at-rule-names", rewrite_unknown_at_rule_names),
    ("media-or-query", rewrite_media_or_query),
    ("inline-comments", rewrite_inline_comments),
    ("url-arguments", rewrite_url_arguments),
    ("value-brackets", rewrite_value_brackets),
    ("less-variables", rewrite_less_variables),
    ("less-values", rewrite_less_values),
    ("control-whitespace", rewrite_control_whitespace),
    ("bang-annotations", rewrite_bang_annotations),
];

pub(super) fn sanitize_parser_rejects(input: &str, syntax: Syntax) -> Option<String> {
    let mut state = SanitizeState {
        input,
        syntax,
        bytes: input.as_bytes().to_vec(),
    };
    let mut changed = false;
    for &(_, rewrite) in REJECT_TRANSFORMS {
        changed |= rewrite(&mut state);
    }
    changed
        .then(|| String::from_utf8(state.bytes).ok())
        .flatten()
}

fn rewrite_string_newlines(state: &mut SanitizeState<'_>) -> bool {
    let bytes = state.bytes.as_mut_slice();
    let len = bytes.len();
    let mut changed = false;

    // CSS escapes a newline inside a string with a backslash; the parser keeps
    // reading after CR/LF even when escaped, so replace the escape with spaces.
    let mut i = 0usize;
    while i < len {
        if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i = skip_string_or_comment(bytes, i).unwrap_or(len);
            continue;
        }
        if matches!(bytes[i], b'"' | b'\'') {
            let quote = bytes[i];
            let mut j = i + 1;
            while j < len {
                if matches!(bytes[j], b'\r' | b'\n') {
                    bytes[j] = b' ';
                    changed = true;
                    j += 1;
                    continue;
                }
                if bytes[j] == b'\\' {
                    if j + 1 < len && matches!(bytes[j + 1], b'\r' | b'\n') {
                        bytes[j] = b' ';
                        j += 1;
                        while j < len && matches!(bytes[j], b'\r' | b'\n') {
                            bytes[j] = b' ';
                            j += 1;
                        }
                        changed = true;
                        continue;
                    }
                    j += 2;
                    continue;
                }
                if bytes[j] == quote {
                    j += 1;
                    break;
                }
                j += 1;
            }
            i = j;
            continue;
        }
        i += 1;
    }
    changed
}

fn rewrite_css_interpolation(state: &mut SanitizeState<'_>) -> bool {
    let syntax = state.syntax;
    let bytes = state.bytes.as_mut_slice();
    let len = bytes.len();
    let mut changed = false;

    // CSS/PostCSS accepts Sass-style `#{...}` interpolation in identifiers and
    // values. Replace it with an identifier of the same byte length in the parse
    // copy; rules read the original text through spans.
    if syntax == Syntax::Css {
        let mut i = 0usize;
        while i + 1 < len {
            if let Some(next) = skip_string_or_comment(bytes, i) {
                i = next;
                continue;
            }
            if bytes[i] == b'#' && bytes[i + 1] == b'{' {
                let end = skip_interpolation(bytes, i + 1);
                for byte in &mut bytes[i..end] {
                    *byte = b'x';
                }
                changed = true;
                i = end;
                continue;
            }
            i += 1;
        }
    }
    changed
}

fn rewrite_scss_shorthand_interpolation(state: &mut SanitizeState<'_>) -> bool {
    let bytes = state.bytes.as_mut_slice();
    let len = bytes.len();
    let mut changed = false;

    // SCSS `#$name` interpolation shorthand is rejected by the parser.
    let mut i = 0usize;
    while i + 1 < len {
        if let Some(next) = skip_string_or_comment(bytes, i) {
            i = next;
            continue;
        }
        if bytes[i] == b'#' && bytes[i + 1] == b'$' {
            bytes[i] = b'x';
            bytes[i + 1] = b'x';
            changed = true;
            i += 2;
            continue;
        }
        i += 1;
    }
    changed
}

fn rewrite_unknown_at_rule_names(state: &mut SanitizeState<'_>) -> bool {
    let input = state.input;
    let bytes = state.bytes.as_mut_slice();
    let len = bytes.len();
    let mut changed = false;

    let mut i = 0usize;
    while i < len {
        if let Some(next) = skip_string_or_comment(bytes, i) {
            i = next;
        } else if bytes[i] == b'@' {
            let name_start = i + 1;
            let mut name_end = name_start;
            while name_end < len
                && (bytes[name_end].is_ascii_alphanumeric()
                    || bytes[name_end] == b'-'
                    || bytes[name_end] == b'_'
                    || bytes[name_end] >= 0x80)
            {
                name_end += 1;
            }
            let name = &input[name_start..name_end];
            let after = bytes[name_end..]
                .iter()
                .position(|&b| !b.is_ascii_whitespace())
                .map_or(len, |offset| name_end + offset);
            let needs_unknown_name = [
                "else",
                "elseif",
                "import",
                "use",
                "forward",
                "supports",
                "property",
                "function",
                "mixin",
                "media",
                "container",
                "page",
                "layer",
                "scope",
                "font-feature-values",
                "custom-media",
                "custom-selector",
            ]
            .iter()
            .any(|keyword| name.eq_ignore_ascii_case(keyword));
            let _ = after;
            if needs_unknown_name && name_end > name_start {
                bytes[name_end - 1] = b'x';
                changed = true;
            }
            i = name_end;
        } else {
            i += 1;
        }
    }
    changed
}

fn rewrite_media_or_query(state: &mut SanitizeState<'_>) -> bool {
    let bytes = state.bytes.as_mut_slice();
    let len = bytes.len();
    let mut changed = false;

    // `, or (` inside a media query list: Stylelint's PostCSS parser tolerates
    // the stray `or` keyword, while this parser stops before the next query.
    let mut i = 0usize;
    while i < len {
        if let Some(next) = skip_string_or_comment(bytes, i) {
            i = next;
            continue;
        }
        if bytes[i] == b',' {
            let mut j = i + 1;
            while j < len && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if bytes
                .get(j..j + 2)
                .is_some_and(|word| word.eq_ignore_ascii_case(b"or"))
                && bytes.get(j + 2).is_some_and(|b| b.is_ascii_whitespace())
            {
                bytes[j] = b' ';
                bytes[j + 1] = b' ';
                changed = true;
                i = j + 2;
                continue;
            }
        }
        i += 1;
    }
    changed
}

fn rewrite_inline_comments(state: &mut SanitizeState<'_>) -> bool {
    let syntax = state.syntax;
    let bytes = state.bytes.as_mut_slice();
    let len = bytes.len();
    let mut changed = false;

    // Blank inline `//` comments. The parser natively understands them for
    // preprocessor syntaxes, but a comment in a place it tokenizes unusually
    // (inside a value, after a stray backslash, with a CR/FF terminator) must
    // not leak comment text into the statement around it on a retry.
    let mut i = 0usize;
    while i + 1 < len {
        if let Some(next) = skip_string_or_comment(bytes, i) {
            i = next;
            continue;
        }
        if syntax != Syntax::Css && is_interpolation_start(bytes, i) {
            // `//` inside `#{...}` is expression text, not an inline comment.
            let end = skip_interpolation(bytes, i + 1);
            let mut j = i + 2;
            while j + 1 < end {
                if let Some(next) = skip_string_or_comment(bytes, j) {
                    j = next;
                    continue;
                }
                if bytes[j] == b'/' && bytes[j + 1] == b'/' {
                    bytes[j] = b' ';
                    bytes[j + 1] = b' ';
                    changed = true;
                    j += 2;
                    continue;
                }
                j += 1;
            }
            i = end;
            continue;
        }
        if bytes[i] == b'/' && bytes[i + 1] == b'/' {
            let previous = i.checked_sub(1).and_then(|at| bytes.get(at)).copied();
            let in_url = previous == Some(b':') || is_inside_url_call(bytes, i);
            // Sass reads `$//` as one word, not a comment opener.
            let welded_to_dollar = previous == Some(b'$');
            if syntax == Syntax::Css && !in_url {
                // CSS has no line comments: only blank the slashes so the rest
                // of the line still reaches the parser as ordinary tokens.
                bytes[i] = b' ';
                bytes[i + 1] = b' ';
                changed = true;
                i += 2;
                continue;
            }
            if syntax != Syntax::Css && !in_url && !welded_to_dollar {
                bytes[i] = b' ';
                bytes[i + 1] = b' ';
                i += 2;
                while i < len && !matches!(bytes[i], b'\n' | b'\r' | 0x0c) {
                    bytes[i] = b' ';
                    i += 1;
                }
                changed = true;
                continue;
            }
        }
        i += 1;
    }
    changed
}

fn rewrite_url_arguments(state: &mut SanitizeState<'_>) -> bool {
    let input = state.input;
    let bytes = state.bytes.as_mut_slice();
    let len = bytes.len();
    let mut changed = false;

    // Replace the argument of `url(...)` when it carries characters the URL
    // tokenizer rejects (escapes, quotes, brackets, comments, preprocessor
    // interpolation). The rule reads the original declaration text; the
    // sanitized copy only needs a valid function call of the same byte length.
    let mut i = 0usize;
    while i < len {
        if let Some(next) = skip_string_or_comment(bytes, i) {
            i = next;
            continue;
        }
        let ident_start = i;
        while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-' || bytes[i] == b'_')
        {
            i += 1;
        }
        if i > ident_start && input[ident_start..i].eq_ignore_ascii_case("url") {
            let mut open = i;
            while open < len && matches!(bytes[open], b' ' | b'\t') {
                open += 1;
            }
            if bytes.get(open) == Some(&b'(') {
                // Prefer a balanced close, skipping comments/strings. If the
                // argument itself is malformed, fall back to the last `)` in
                // front of the statement terminator.
                let mut balanced = None;
                let mut depth = 0usize;
                let mut cursor = open;
                while cursor < len {
                    if let Some(next) = skip_string_or_comment(bytes, cursor) {
                        cursor = next;
                        continue;
                    }
                    match bytes[cursor] {
                        b'(' => depth += 1,
                        b')' => {
                            depth = depth.saturating_sub(1);
                            if depth == 0 {
                                balanced = Some(cursor);
                                break;
                            }
                        }
                        _ => {}
                    }
                    cursor += 1;
                }
                let close = balanced.or_else(|| {
                    let limit = bytes[open + 1..]
                        .iter()
                        .position(|&b| matches!(b, b';' | b'}'))
                        .map_or(len, |offset| open + 1 + offset);
                    bytes[open + 1..limit]
                        .iter()
                        .rposition(|&b| b == b')')
                        .map(|offset| open + 1 + offset)
                });
                if let Some(close) = close {
                    let content = &input[open + 1..close];
                    let suspicious = content.bytes().any(|b| {
                        matches!(
                            b,
                            b'\\'
                                | b'"'
                                | b'\''
                                | b'['
                                | b']'
                                | b'{'
                                | b'}'
                                | b','
                                | b'('
                                | b')'
                                | b';'
                                | b'/'
                                | b'\n'
                                | b'\r'
                                | b'\t'
                        )
                    }) || content.contains(['$', '+']);
                    if suspicious && !content.is_empty() {
                        for byte in &mut bytes[open + 1..close] {
                            if !matches!(*byte, b'\n' | b'\r') {
                                *byte = b'x';
                            }
                        }
                        changed = true;
                    }
                    i = close + 1;
                    continue;
                }
            }
        }
        if i == ident_start {
            i += 1;
        }
    }
    changed
}

fn rewrite_value_brackets(state: &mut SanitizeState<'_>) -> bool {
    let bytes = state.bytes.as_mut_slice();
    let len = bytes.len();
    let mut changed = false;

    // Balance brackets in declaration values enough for the parser to reach the
    // declaration terminator. Mismatched closers and unmatched openers are
    // blanked; rules read the original value through the declaration span.
    let mut seen_colon = false;
    let mut stack: Vec<(u8, usize)> = Vec::new();
    let mut i = 0usize;
    while i < len {
        if let Some(next) = skip_string_or_comment(bytes, i) {
            i = next;
            continue;
        }
        if seen_colon && is_interpolation_start(bytes, i) {
            i = skip_interpolation(bytes, i + 1);
            continue;
        }
        match bytes[i] {
            b'\\' if seen_colon => {
                // Malformed escapes inside a value (`10PX\*ns.$V`) make the
                // preprocessor parser treat the rest as a namespace/mixin
                // expression. Make the tail an identifier of the same length.
                let mut j = i;
                while j < len
                    && !bytes[j].is_ascii_whitespace()
                    && !matches!(bytes[j], b';' | b'}' | b'{' | b')' | b']')
                {
                    bytes[j] = b'x';
                    j += 1;
                }
                changed = true;
                i = j;
                continue;
            }
            b'(' if seen_colon => stack.push((b')', i)),
            b'[' if seen_colon => stack.push((b']', i)),
            b'{' if seen_colon && !stack.is_empty() => stack.push((b'}', i)),
            b')' | b']' | b'}' if seen_colon && !stack.is_empty() => {
                if stack
                    .last()
                    .is_some_and(|&(expected, _)| expected == bytes[i])
                {
                    stack.pop();
                } else if bytes[i] != b'}' {
                    bytes[i] = b'x';
                    changed = true;
                } else {
                    while let Some((_, open)) = stack.pop() {
                        bytes[open] = b'x';
                        changed = true;
                    }
                    seen_colon = false;
                }
            }
            b')' | b']' if seen_colon => {
                bytes[i] = b'x';
                changed = true;
            }
            b':' => seen_colon = true,
            b';' => {
                if !stack.is_empty() {
                    while let Some((_, open)) = stack.pop() {
                        bytes[open] = b'x';
                        changed = true;
                    }
                }
                seen_colon = false;
            }
            b'{' | b'}' => {
                if !stack.is_empty() {
                    while let Some((_, open)) = stack.pop() {
                        bytes[open] = b'x';
                        changed = true;
                    }
                }
                seen_colon = false;
            }
            _ => {}
        }
        i += 1;
    }
    changed
}

fn rewrite_less_variables(state: &mut SanitizeState<'_>) -> bool {
    let syntax = state.syntax;
    let bytes = state.bytes.as_mut_slice();
    let len = bytes.len();
    let mut changed = false;

    // Less interpolation in a value position (`@{name}`) is rejected by the
    // parser outside a few contexts. Replace it with an identifier of the same
    // length in the parse copy; the rules read the original text through spans.
    if syntax == Syntax::Less {
        let mut i = 0usize;
        while i + 1 < len {
            if let Some(next) = skip_string_or_comment(bytes, i) {
                i = next;
                continue;
            }
            if bytes[i] == b'@' && bytes[i + 1] == b'{' {
                let end = skip_interpolation(bytes, i + 1);
                for byte in &mut bytes[i..end] {
                    if !matches!(*byte, b'\n' | b'\r') {
                        *byte = b'x';
                    }
                }
                changed = true;
                i = end;
                continue;
            }
            i += 1;
        }

        // `@name: { ... }` is a detached ruleset variable. Replace its block
        // with an identifier token of the same length so the parser accepts the
        // declaration and keeps parsing the following rules.
        let mut i = 0usize;
        while i < len {
            if let Some(next) = skip_string_or_comment(bytes, i) {
                i = next;
                continue;
            }
            if bytes[i] == b'@' {
                let mut j = i + 1;
                while j < len
                    && (bytes[j].is_ascii_alphanumeric() || matches!(bytes[j], b'-' | b'_'))
                {
                    j += 1;
                }
                let name_end = j;
                while j < len && matches!(bytes[j], b' ' | b'\t') {
                    j += 1;
                }
                if name_end > i + 1 && bytes.get(j) == Some(&b':') {
                    j += 1;
                    while j < len && matches!(bytes[j], b' ' | b'\t') {
                        j += 1;
                    }
                    if bytes.get(j) == Some(&b'{') {
                        let close = block_end(bytes, j + 1).saturating_sub(1);
                        if close > j && close < len && bytes[close] == b'}' {
                            for byte in &mut bytes[j..=close] {
                                if !matches!(*byte, b'\n' | b'\r') {
                                    *byte = b'x';
                                }
                            }
                            // Without a trailing semicolon, the parser still expects the
                            // variable declaration to end; turn the next whitespace byte
                            // into one in place so spans keep their offsets.
                            let mut next = close + 1;
                            while next < len && bytes[next].is_ascii_whitespace() {
                                next += 1;
                            }
                            if bytes.get(next).is_some_and(|&byte| byte != b';')
                                && let Some(semi) = (close + 1..next)
                                    .find(|&at| bytes[at].is_ascii_whitespace() && at > close)
                            {
                                bytes[semi] = b';';
                            }
                            changed = true;
                            i = close + 1;
                            continue;
                        }
                    }
                }
            }
            i += 1;
        }

        // A detached ruleset call may carry a lookup (`@dr()[color]`). The parser
        // accepts the call itself but not the bracketed lookup, so blank the lookup
        // in the parse copy while the rules still read the original text.
        let mut i = 0usize;
        while i < len {
            if let Some(next) = skip_string_or_comment(bytes, i) {
                i = next;
                continue;
            }
            if bytes[i] == b'@' {
                let name_start = i + 1;
                let mut j = name_start;
                while j < len
                    && (bytes[j].is_ascii_alphanumeric() || matches!(bytes[j], b'-' | b'_'))
                {
                    j += 1;
                }
                if j > name_start && bytes.get(j) == Some(&b'(') {
                    let mut k = j + 1;
                    let mut depth = 1usize;
                    while k < len && depth > 0 {
                        if let Some(next) = skip_string_or_comment(bytes, k) {
                            k = next;
                            continue;
                        }
                        match bytes[k] {
                            b'\\' => k = (k + 2).min(len),
                            b'(' => depth += 1,
                            b')' => depth -= 1,
                            _ => {}
                        }
                        k += 1;
                    }
                    if depth == 0 {
                        while bytes.get(k) == Some(&b'[') {
                            let mut end = k + 1;
                            let mut brackets = 1usize;
                            while end < len && brackets > 0 {
                                if let Some(next) = skip_string_or_comment(bytes, end) {
                                    end = next;
                                    continue;
                                }
                                match bytes[end] {
                                    b'[' => brackets += 1,
                                    b']' => brackets -= 1,
                                    _ => {}
                                }
                                end += 1;
                            }
                            if brackets != 0 {
                                break;
                            }
                            for byte in &mut bytes[k..end] {
                                if !matches!(*byte, b'\n' | b'\r') {
                                    *byte = b' ';
                                }
                            }
                            changed = true;
                            k = end;
                        }
                        if k > j + 1 {
                            i = k;
                            continue;
                        }
                    }
                }
            }
            i += 1;
        }
    }
    changed
}

fn rewrite_less_values(state: &mut SanitizeState<'_>) -> bool {
    let syntax = state.syntax;
    let bytes = state.bytes.as_mut_slice();
    let len = bytes.len();
    let mut changed = false;

    if syntax == Syntax::Less {
        // `10PX!important` without a space trips a debug assertion in the Less
        // list parser (`separator == Unknown` with an important element).
        let word = b"important";
        let mut i = 0usize;
        while i + 1 + word.len() <= len {
            if let Some(next) = skip_string_or_comment(bytes, i) {
                i = next;
                continue;
            }
            if bytes[i] == b'!'
                && i > 0
                && !bytes[i - 1].is_ascii_whitespace()
                && bytes[i + 1..i + 1 + word.len()].eq_ignore_ascii_case(word)
            {
                let after = i + 1 + word.len();
                if after == len
                    || !(bytes[after].is_ascii_alphanumeric()
                        || matches!(bytes[after], b'-' | b'_'))
                {
                    bytes[i..after].fill(b' ');
                    changed = true;
                    i = after;
                    continue;
                }
            }
            i += 1;
        }

        // Less rejects custom flags (`!default`, `!global`, ...) while PostCSS
        // treats them as declaration value text. Rewrite a short flag as
        // `!important`, borrowing bytes from the same line in front of it so the
        // declaration keeps its original end offset and the rules still see the
        // original flag in the source span.
        let important = b"!important";
        let mut i = 0usize;
        while i < len {
            if let Some(next) = skip_string_or_comment(bytes, i) {
                i = next;
                continue;
            }
            if bytes[i] == b'!' {
                let word_end = i + 1;
                let mut j = word_end;
                while j < len && bytes[j].is_ascii_alphabetic() {
                    j += 1;
                }
                if j > word_end
                    && !bytes[word_end..j].eq_ignore_ascii_case(word)
                    && j - i <= important.len()
                {
                    let need = important.len() - (j - i);
                    if i >= need
                        && !bytes[i - need..i].contains(&b'\n')
                        && !bytes[i - need..i].contains(&b'\r')
                    {
                        let start = i - need;
                        bytes[start..j].copy_from_slice(important);
                        changed = true;
                        i = j;
                        continue;
                    }
                }
            }
            i += 1;
        }

        // A lone solidus in a Less value (division before a comment or the
        // closing parenthesis) makes the parser ask for a missing operand.
        // Blank the operator in the parse copy; the value span stays original.
        let mut i = 0usize;
        while i < len {
            if let Some(next) = skip_string_or_comment(bytes, i) {
                i = next;
                continue;
            }
            if bytes[i] == b'/' && !is_inside_url_call(bytes, i) {
                bytes[i] = b' ';
                changed = true;
            }
            i += 1;
        }

        // Less allows `$name` in a declaration where the parser expects a
        // standard property token.
        let mut i = 0usize;
        while i < len {
            if let Some(next) = skip_string_or_comment(bytes, i) {
                i = next;
                continue;
            }
            if bytes[i] == b'$' {
                bytes[i] = b'x';
                changed = true;
            }
            i += 1;
        }
        // `&:extend(%placeholder);` has no CSS equivalent; blank the statement.
        let mut i = 0usize;
        while i + 8 <= len {
            if let Some(next) = skip_string_or_comment(bytes, i) {
                i = next;
                continue;
            }
            if bytes[i] == b':' && bytes[i..i + 8].eq_ignore_ascii_case(b":extend(") {
                let mut depth = 1usize;
                let mut j = i + 8;
                while j < len && depth > 0 {
                    if let Some(next) = skip_string_or_comment(bytes, j) {
                        j = next;
                        continue;
                    }
                    match bytes[j] {
                        b'(' => depth += 1,
                        b')' => depth -= 1,
                        _ => {}
                    }
                    j += 1;
                }
                if depth == 0 {
                    let mut k = j;
                    while k < len && bytes[k].is_ascii_whitespace() {
                        k += 1;
                    }
                    if k < len && bytes[k] == b';' {
                        let mut start = i;
                        while start > 0 && !matches!(bytes[start - 1], b'{' | b'}' | b';') {
                            start -= 1;
                        }
                        for byte in &mut bytes[start..=k] {
                            if !matches!(*byte, b'\n' | b'\r') {
                                *byte = b' ';
                            }
                        }
                        changed = true;
                        i = k + 1;
                        continue;
                    }
                }
            }
            i += 1;
        }
    }
    changed
}

fn rewrite_control_whitespace(state: &mut SanitizeState<'_>) -> bool {
    let bytes = state.bytes.as_mut_slice();
    let mut changed = false;

    // Vertical tab and form feed are whitespace to PostCSS but not to every
    // tokenizer path here; replace them in the parse-only copy.
    for byte in bytes {
        if matches!(*byte, 0x0b | 0x0c) {
            *byte = b' ';
            changed = true;
        }
    }
    changed
}

fn rewrite_bang_annotations(state: &mut SanitizeState<'_>) -> bool {
    let input = state.input;
    let bytes = state.bytes.as_mut_slice();
    let len = bytes.len();
    let mut changed = false;

    // `!` followed by something other than a known annotation (SCSS tests use
    // `1!url(...)` and `1! url(...)`) makes the parser demand `!important`.
    // Blank the bang in the parse copy; the bang-spacing rules still scan it in
    // the original source.
    let mut i = 0usize;
    while i < len {
        if let Some(next) = skip_string_or_comment(bytes, i) {
            i = next;
            continue;
        }
        if bytes[i] == b'!' {
            let mut j = i + 1;
            while j < len && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            // `!=` is a comparison operator, not a bang annotation.
            if bytes.get(j) == Some(&b'=') {
                i += 1;
                continue;
            }
            let word_start = j;
            while j < len && bytes[j].is_ascii_alphabetic() {
                j += 1;
            }
            let word = &input[word_start..j];
            let annotation = ["important", "default", "global"]
                .iter()
                .any(|keyword| word.eq_ignore_ascii_case(keyword));
            if !annotation {
                bytes[i] = b' ';
                changed = true;
            }
        }
        i += 1;
    }
    changed
}

/// Writes a valid CSS identifier of exactly `slice.len()` bytes into `slice`.
/// Returns `false` when no replacement was written.
pub(super) fn fill_placeholder_ident(slice: &mut [u8]) -> bool {
    let len = slice.len();
    if len == 0 {
        return false;
    }
    let original = slice.to_vec();
    if len == 1 {
        slice[0] = if original[0] == b'a' { b'b' } else { b'a' };
    } else if len.is_multiple_of(2) {
        for pair in slice.as_chunks_mut::<2>().0 {
            pair[0] = b'\\';
            pair[1] = b'x';
        }
        if slice == original.as_slice() {
            for pair in slice.as_chunks_mut::<2>().0 {
                pair[1] = b'y';
            }
        }
    } else {
        slice[0] = b'a';
        for pair in slice[1..].as_chunks_mut::<2>().0 {
            pair[0] = b'\\';
            pair[1] = b'x';
        }
        if slice == original.as_slice() {
            for pair in slice[1..].as_chunks_mut::<2>().0 {
                pair[1] = b'y';
            }
        }
    }
    slice != original.as_slice()
}

pub(super) fn is_simple_ident(bytes: &[u8]) -> bool {
    !bytes.is_empty()
        && (bytes[0].is_ascii_alphabetic() || bytes[0] == b'_' || bytes[0] == b'-')
        && bytes[1..]
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(*byte, b'_' | b'-'))
}

pub(super) fn first_significant_byte(bytes: &[u8], start: usize, end: usize) -> Option<usize> {
    let mut i = start;
    loop {
        while i < end && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= end {
            return None;
        }
        if bytes[i] == b'/' && i + 1 < end && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < end && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(end);
            continue;
        }
        if bytes[i] == b'/' && i + 1 < end && bytes[i + 1] == b'/' {
            i += 2;
            while i < end && !matches!(bytes[i], b'\n' | b'\r') {
                i += 1;
            }
            continue;
        }
        return Some(i);
    }
}

/// Skips a `#{...}`, `@{...}` or `${...}` interpolation starting at `open`.
pub(super) fn skip_interpolation(bytes: &[u8], open: usize) -> usize {
    let len = bytes.len();
    let mut depth = 1usize;
    let mut i = open.saturating_add(1);
    while i < len && depth > 0 {
        if let Some(next) = skip_string_or_comment(bytes, i) {
            i = next;
            continue;
        }
        match bytes[i] {
            b'{' => depth += 1,
            b'}' => depth -= 1,
            _ => {}
        }
        i += 1;
    }
    i
}

pub(super) fn is_interpolation_start(bytes: &[u8], at: usize) -> bool {
    bytes
        .get(at)
        .is_some_and(|byte| matches!(*byte, b'#' | b'@' | b'$'))
        && bytes.get(at + 1) == Some(&b'{')
}

/// Replaces template interpolation or `{{...}}` expressions in an inline
/// style attribute with a same-length word token, like postcss-html's template
/// tokenizer. CSS blocks (`a {}`) are left for the parser.
pub(super) fn sanitize_inline_template(input: &str) -> Option<String> {
    if !input.contains('{') || !input.contains('}') {
        return None;
    }
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut out: Option<Vec<u8>> = None;
    let mut i = 0usize;
    while i < len {
        if let Some(next) = skip_string_or_comment(bytes, i) {
            i = next;
            continue;
        }
        if bytes[i] != b'{' {
            i += 1;
            continue;
        }
        let starts_template = bytes.get(i + 1) == Some(&b'{')
            || (i > 0 && matches!(bytes[i - 1], b'#' | b'@' | b'$'));
        if !starts_template {
            i += 1;
            continue;
        }
        let open = i;
        let mut depth = 1usize;
        let mut j = i + 1;
        while j < len && depth > 0 {
            if let Some(next) = skip_string_or_comment(bytes, j) {
                j = next;
                continue;
            }
            match bytes[j] {
                b'{' => depth += 1,
                b'}' => depth -= 1,
                _ => {}
            }
            j += 1;
        }
        if depth == 0 {
            let out_bytes = out.get_or_insert_with(|| bytes.to_vec());
            for byte in &mut out_bytes[open..j] {
                *byte = b'x';
            }
            i = j;
        } else {
            i = open + 1;
        }
    }
    out.and_then(|bytes| String::from_utf8(bytes).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blanking_keeps_the_byte_length_and_hides_only_charset_rules() {
        let input = "@charset utf-8;\na { content: \"@charset x;\"; } /* @charset y; */\n@CHARSET \"é\" {}\nb {}";
        let blanked = blank_charset_rules(input).unwrap();
        assert_eq!(blanked.len(), input.len());
        assert!(blanked.starts_with(&format!("{}\n", " ".repeat(15))));
        assert!(blanked.contains("content: \"@charset x;\""));
        assert!(blanked.contains("/* @charset y; */"));
        assert!(!blanked.contains("CHARSET"));
        assert!(blanked.ends_with("\nb {}"));
    }

    #[test]
    fn blanking_stops_at_the_semicolon_the_block_a_brace_or_the_end() {
        let spaces = |count| " ".repeat(count);
        assert_eq!(
            blank_charset_rules("@charset \"a\";b{}").unwrap(),
            format!("{}b{{}}", spaces(13))
        );
        assert_eq!(
            blank_charset_rules("@charset \"a\" {x{}}b{}").unwrap(),
            format!("{}b{{}}", spaces(18))
        );
        assert_eq!(
            blank_charset_rules("a{@charset \"a\"}").unwrap(),
            format!("a{{{}}}", spaces(12))
        );
        assert_eq!(blank_charset_rules("@charset \"a\"").unwrap(), spaces(12));
    }

    #[test]
    fn blanking_ignores_text_that_is_not_a_charset_rule() {
        for input in [
            "a{}",
            "@charsets x;",
            "@charse",
            "a { content: \"@charset x\" }",
        ] {
            assert_eq!(blank_charset_rules(input), None, "{input:?}");
        }
    }

    #[test]
    fn exotic_whitespace_is_replaced_by_spaces_of_the_same_byte_length() {
        for ch in ['\u{a0}', '\u{2003}', '\u{3000}'] {
            let input = format!("a{ch}{{}}");
            let sanitized = replace_unicode_whitespace(&input).unwrap();
            assert_eq!(sanitized.len(), input.len(), "{ch:?}");
            assert_eq!(
                sanitized,
                format!("a{}{{}}", " ".repeat(ch.len_utf8())),
                "{ch:?}"
            );
        }
    }

    #[test]
    fn text_without_exotic_whitespace_is_left_alone() {
        for input in ["a { color: red; }", "é { content: \"日本\"; }", "a\tb\r\n"] {
            assert_eq!(replace_unicode_whitespace(input), None, "{input:?}");
        }
    }

    #[test]
    fn inline_template_expressions_are_masked_without_changing_length() {
        let source = "color: {{ color }}; background: url({{ image }})";
        let masked = sanitize_inline_template(source).expect("template detected");
        assert_eq!(masked.len(), source.len());
        assert!(!masked.contains('{'));
        assert!(!masked.contains('}'));
        assert_eq!(sanitize_inline_template("color: red;"), None);
        assert_eq!(sanitize_inline_template("content: '{' \"}\""), None);
        assert_eq!(sanitize_inline_template("a { color: red; }"), None);
        let interpolated =
            sanitize_inline_template("color: #{ $side }; top: 0").expect("interpolation masked");
        assert!(!interpolated.contains('{'));
        assert!(!interpolated.contains('}'));
    }

    fn rewrite_once(rewrite: RejectTransform, source: &str, syntax: Syntax) -> (bool, String) {
        let mut state = SanitizeState {
            input: source,
            syntax,
            bytes: source.as_bytes().to_vec(),
        };
        let changed = rewrite(&mut state);
        let out = String::from_utf8(state.bytes).expect("rewrites preserve UTF-8");
        assert_eq!(out.len(), source.len());
        (changed, out)
    }

    #[test]
    fn each_named_parser_reject_rewrite_changes_only_its_construct() {
        let (changed, out) = rewrite_once(
            rewrite_string_newlines,
            "a { content: \"one\\\ntwo\"; }",
            Syntax::Css,
        );
        assert!(changed);
        assert_eq!(out, "a { content: \"one  two\"; }");

        let (changed, out) =
            rewrite_once(rewrite_css_interpolation, "a { #{sel}: red; }", Syntax::Css);
        assert!(changed);
        assert_eq!(out, "a { xxxxxx: red; }");

        let (changed, out) = rewrite_once(
            rewrite_scss_shorthand_interpolation,
            "a { color: #$var; }",
            Syntax::Scss,
        );
        assert!(changed);
        assert_eq!(out, "a { color: xxvar; }");

        let (changed, out) = rewrite_once(
            rewrite_unknown_at_rule_names,
            "@media screen { a {} }\n@layer x { a {} }",
            Syntax::Css,
        );
        assert!(changed);
        assert!(out.contains("@medix"));
        assert!(out.contains("@layex"));

        let (changed, out) =
            rewrite_once(rewrite_media_or_query, "@media (a), or (b) {}", Syntax::Css);
        assert!(changed);
        assert!(!out.contains("or"));
        assert_eq!(out, "@media (a),    (b) {}");

        let (changed, out) = rewrite_once(
            rewrite_inline_comments,
            "a { color: red; // bad\n}",
            Syntax::Css,
        );
        assert!(changed);
        assert_eq!(out, "a { color: red;    bad\n}");

        let (changed, out) = rewrite_once(
            rewrite_inline_comments,
            "a { color: red; // bad\n}",
            Syntax::Scss,
        );
        assert!(changed);
        assert!(!out.contains("bad"));

        let (changed, out) = rewrite_once(
            rewrite_url_arguments,
            "a { background: url(\"x y\"); }",
            Syntax::Css,
        );
        assert!(changed);
        assert_eq!(out, "a { background: url(xxxxx); }");

        let (changed, out) = rewrite_once(
            rewrite_value_brackets,
            "a { width: calc(1px; }",
            Syntax::Css,
        );
        assert!(changed);
        assert_eq!(out, "a { width: calcx1px; }");

        let (changed, out) = rewrite_once(
            rewrite_less_variables,
            "a { width: @{size}; }",
            Syntax::Less,
        );
        assert!(changed);
        assert_eq!(out, "a { width: xxxxxxx; }");

        let (changed, out) = rewrite_once(
            rewrite_less_values,
            "a { color: red !default; }",
            Syntax::Less,
        );
        assert!(changed);
        assert_eq!(out, "a { color: re!important; }");

        let (changed, out) = rewrite_once(
            rewrite_control_whitespace,
            "a {\u{0b}color: red;\u{0c}}",
            Syntax::Css,
        );
        assert!(changed);
        assert_eq!(out, "a { color: red; }");

        let (changed, out) = rewrite_once(
            rewrite_bang_annotations,
            "a { width: 1!url(x); }",
            Syntax::Css,
        );
        assert!(changed);
        assert_eq!(out, "a { width: 1 url(x); }");
    }

    #[test]
    fn parser_reject_transforms_are_named_and_ordered() {
        let names: Vec<_> = REJECT_TRANSFORMS.iter().map(|&(name, _)| name).collect();
        assert_eq!(
            names,
            [
                "string-newlines",
                "css-interpolation",
                "scss-shorthand-interpolation",
                "unknown-at-rule-names",
                "media-or-query",
                "inline-comments",
                "url-arguments",
                "value-brackets",
                "less-variables",
                "less-values",
                "control-whitespace",
                "bang-annotations",
            ]
        );
    }
}
