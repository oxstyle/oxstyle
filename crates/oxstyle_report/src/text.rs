//! Terminal-width text measurement, wrapping, report trimming and terminal-control stripping.

use std::borrow::Cow;

use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// Terminal columns of `text`.
///
/// Printable ASCII is counted by byte length. VT control sequences are stripped
/// and the fast path is retried; the remaining text is measured with
/// `unicode-width` using its non-CJK string width rules.
#[must_use]
pub(super) fn text_width(text: &str) -> usize {
    if is_printable_ascii(text) {
        return text.len();
    }
    let visible = strip_terminal_sequences(text);
    if is_printable_ascii(&visible) {
        return visible.len();
    }
    visible.width()
}

/// Whether every code point of `text` is printable ASCII: no control
/// character (including tab and DEL) and no non-ASCII byte.
fn is_printable_ascii(text: &str) -> bool {
    text.bytes()
        .all(|byte| byte.is_ascii_graphic() || byte == b' ')
}

/// Characters after which a word wider than the available width may break.
///
/// There is no space: `wrap_text` splits on spaces first, and a space can
/// never appear inside the word `break_word` is given.
const BREAK_CHARACTERS: [char; 7] = ['\\', '/', '_', '.', ',', ';', '-'];

/// Whether a grapheme cluster is exactly one break character rather than
/// merely starting with one.
fn is_break_character(grapheme: &str) -> bool {
    let mut chars = grapheme.chars();
    match (chars.next(), chars.next()) {
        (Some(character), None) => BREAK_CHARACTERS.contains(&character),
        _ => false,
    }
}

/// Splits `word` into a head that fits `width` and the rest.
///
/// The head is cut at the last break character seen so far when there is
/// one, otherwise at the last cluster that still fit. At least one cluster
/// is always taken, so a cluster wider than `width` returns a head wider
/// than `width` rather than looping forever.
fn break_word(word: &str, width: usize) -> (&str, &str) {
    let mut head_end = 0;
    let mut head_width = 0;
    let mut break_end = 0;
    for (offset, grapheme) in word.grapheme_indices(true) {
        let cluster_width = text_width(grapheme);
        if head_end > 0 && head_width + cluster_width > width {
            break;
        }
        head_end = offset + grapheme.len();
        head_width += cluster_width;
        // Avoid a line of only the break character.
        if is_break_character(grapheme) && head_end > grapheme.len() {
            break_end = head_end;
        }
    }
    let cut = if break_end > 0 { break_end } else { head_end };
    (&word[..cut], &word[cut..])
}

/// Greedy word wrap to `width` terminal columns, streaming each line and its
/// display width to `emit` without building an intermediate `Vec`.
///
/// Consumed spaces are dropped; inner runs of spaces survive because
/// splitting on `' '` yields empty words that rejoin as `"  "`. A word
/// wider than `width` is hard-broken by [`break_word`]. `full_width` must be
/// `text_width(text)`; it lets the common unwrapped case skip splitting.
pub(super) fn for_each_wrapped_line(
    text: &str,
    width: usize,
    full_width: usize,
    line: &mut String,
    mut emit: impl FnMut(usize, &str, usize),
) {
    if full_width <= width {
        emit(0, text, full_width);
        return;
    }
    let mut index = 0usize;
    line.clear();
    line.reserve(text.len());
    for word in text.split(' ') {
        let start_len = line.len();
        let had_line = start_len > 0;
        if had_line {
            line.push(' ');
        }
        line.push_str(word);
        if text_width(line) <= width {
            continue;
        }
        if had_line {
            line.truncate(start_len);
            let trimmed = trim_report_end(line);
            emit(index, trimmed, text_width(trimmed));
            index += 1;
            line.clear();
            line.push_str(word);
        }
        while text_width(line) > width {
            let (head, _) = break_word(line, width);
            let head_len = head.len();
            emit(index, head, text_width(head));
            index += 1;
            line.drain(..head_len);
        }
    }
    if !line.is_empty() {
        let trimmed = trim_report_end(line);
        emit(index, trimmed, text_width(trimmed));
    }
}

/// Greedy word wrap to `width` terminal columns, collecting each line.
#[cfg(test)]
#[must_use]
pub(super) fn wrap_text(text: &str, width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    let full_width = text_width(text);
    for_each_wrapped_line(text, width, full_width, &mut line, |_, text_line, _| {
        lines.push(text_line.to_owned());
    });
    lines
}

/// Whitespace trimmed from report fragments: Unicode whitespace plus the byte
/// order mark, excluding next-line.
pub(super) fn is_report_whitespace(character: char) -> bool {
    character == '\u{feff}' || (character.is_whitespace() && character != '\u{85}')
}

/// Trims [`is_report_whitespace`] from the end of `text`.
pub(super) fn trim_report_end(text: &str) -> &str {
    text.trim_end_matches(is_report_whitespace)
}

/// Removes ANSI/VT control sequences: OSC sequences (terminated by BEL, ST or
/// the C1 string terminator) and CSI-style sequences. Every other byte is kept
/// as is.
///
/// Sequences without a terminator or final byte are left untouched, as are
/// lone escape bytes that do not form a recognized sequence.
#[must_use]
pub fn strip_terminal_sequences(text: &str) -> Cow<'_, str> {
    let bytes = text.as_bytes();
    let mut output: Option<String> = None;
    let mut copied = 0;
    let mut index = 0;
    while index < bytes.len() {
        if starts_sequence(bytes, index)
            && let Some(end) = sequence_end(text, index)
        {
            output
                .get_or_insert_with(|| String::with_capacity(text.len()))
                .push_str(&text[copied..index]);
            copied = end;
            index = end;
        } else {
            index += 1;
        }
    }
    match output {
        Some(mut output) => {
            output.push_str(&text[copied..]);
            Cow::Owned(output)
        }
        None => Cow::Borrowed(text),
    }
}

const ESC: u8 = 0x1B;
const C1_CSI: u8 = 0x9B;
const C1_ST: u8 = 0x9C;

/// Whether `index` starts an escape sequence: ESC, or the C1 CSI control
/// character encoded as UTF-8.
fn starts_sequence(bytes: &[u8], index: usize) -> bool {
    bytes[index] == ESC || (bytes[index] == 0xC2 && bytes.get(index + 1) == Some(&C1_CSI))
}

/// End offset of the sequence starting at `start`, or `None` if it is not a
/// complete sequence.
fn sequence_end(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    // OSC: ESC `]`, then any bytes up to the first BEL, ST or C1 ST.
    if bytes[start] == ESC && bytes.get(start + 1) == Some(&b']') {
        let mut index = start + 2;
        while index < bytes.len() {
            match bytes[index] {
                0x07 => return Some(index + 1),
                ESC if bytes.get(index + 1) == Some(&b'\\') => return Some(index + 2),
                0xC2 if bytes.get(index + 1) == Some(&C1_ST) => return Some(index + 2),
                _ => index += 1,
            }
        }
    }

    let intro_len = if bytes[start] == ESC { 1 } else { 2 };
    let mut params = start + intro_len;
    while params < bytes.len()
        && matches!(
            bytes[params],
            b'[' | b']' | b'(' | b')' | b'#' | b';' | b'?'
        )
    {
        params += 1;
    }
    csi_end(bytes, params)
}

/// Matches an optional parameter list (1 to 4 digits, then any number of
/// `;`/`:` groups of 0 to 4 digits) followed by a final byte.
fn csi_end(bytes: &[u8], params: usize) -> Option<usize> {
    let mut best_end = None;
    let mut pending_positions = Vec::new();
    let mut consider = |position: usize| {
        if position < bytes.len() && is_final_byte(bytes[position]) {
            let end = position + 1;
            best_end = Some(best_end.map_or(end, |current: usize| current.max(end)));
        }
    };

    if params < bytes.len() && bytes[params].is_ascii_digit() {
        let mut index = params;
        let mut digits = 0;
        while index < bytes.len() && bytes[index].is_ascii_digit() && digits < 4 {
            index += 1;
            digits += 1;
            pending_positions.push(index);
            consider(index);
        }
    }

    let mut next = 0;
    while next < pending_positions.len() {
        let position = pending_positions[next];
        next += 1;
        if position < bytes.len() && matches!(bytes[position], b';' | b':') {
            let separator_end = position + 1;
            pending_positions.push(separator_end);
            consider(separator_end);
            let mut index = separator_end;
            let mut digits = 0;
            while index < bytes.len() && bytes[index].is_ascii_digit() && digits < 4 {
                index += 1;
                digits += 1;
                pending_positions.push(index);
                consider(index);
            }
        }
    }

    if best_end.is_some() {
        return best_end;
    }
    if params < bytes.len() && is_final_byte(bytes[params]) {
        return Some(params + 1);
    }
    None
}

fn is_final_byte(byte: u8) -> bool {
    matches!(
        byte,
        b'0'..=b'9'
            | b'A'..=b'P'
            | b'R'..=b'T'
            | b'Z'
            | b'c'
            | b'f'..=b'n'
            | b'q'..=b'u'
            | b'y'
            | b'='
            | b'>'
            | b'<'
            | b'~'
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_whitespace_trims_bom_but_keeps_next_line() {
        assert!(is_report_whitespace('\u{feff}'));
        assert!(is_report_whitespace(' '));
        assert!(is_report_whitespace('\n'));
        assert!(!is_report_whitespace('\u{85}'));
        assert_eq!(trim_report_end("x\u{feff}\n "), "x");
        assert_eq!(trim_report_end("x\u{85}"), "x\u{85}");
    }

    #[test]
    fn text_width_strips_vt_control_sequences() {
        assert_eq!(text_width("\u{1B}[31mfoo\u{1B}[0m"), 3, "SGR is invisible");
        assert_eq!(
            text_width("\u{1B}]8;;https://example.com\u{0007}link"),
            4,
            "an OSC hyperlink contributes only its text"
        );
    }

    #[test]
    fn wrap_text_breaks_by_terminal_columns() {
        assert_eq!(wrap_text("foo bar", 7), ["foo bar"]);
        assert_eq!(wrap_text("", 1), [""]);
        assert_eq!(wrap_text("foo bar baz", 7), ["foo bar", "baz"]);
        assert_eq!(wrap_text("foo bar baz", 6), ["foo", "bar", "baz"]);
        assert_eq!(wrap_text("foo  bar", 5), ["foo", "bar"]);
        assert_eq!(wrap_text("aaaaaaaaaa", 4), ["aaaa", "aaaa", "aa"]);
        assert_eq!(
            wrap_text("foo aaaaaaaaaa", 4),
            ["foo", "aaaa", "aaaa", "aa"]
        );
        assert_eq!(
            wrap_text("a/very/long/path", 7),
            ["a/very/", "long/", "path"]
        );
        assert_eq!(wrap_text("/long/path", 4), ["/lon", "g/", "path"]);
        assert_eq!(
            wrap_text("selector-max-specificity", 10),
            ["selector-", "max-", "specificit", "y"]
        );
        assert_eq!(wrap_text("简体中文简体中文", 8), ["简体中文", "简体中文"]);
        assert_eq!(
            wrap_text("简体中文简体中文", 7),
            ["简体中", "文简体", "中文"]
        );
        assert_eq!(wrap_text("简体中文 简体中文", 8), ["简体中文", "简体中文"]);
        assert_eq!(wrap_text("简体", 1), ["简", "体"]);
        // `breakWord` always takes at least one cluster, so a cluster wider
        // than the column still ends up on a line of its own rather than
        // looping forever.
        assert_eq!(wrap_text("简", 1), ["简"]);
        assert_eq!(wrap_text("", 0), [""]);
        assert_eq!(wrap_text("a", 0), ["a"]);
        assert_eq!(wrap_text("ab", 0), ["a", "b"]);
        assert_eq!(wrap_text("a b", 0), ["a", "b"]);
        for character in ['\\', '/', '_', '.', ',', ';', '-'] {
            let text = format!("aa{character}aa");
            assert_eq!(
                wrap_text(&text, 3),
                [format!("aa{character}"), "aa".to_owned()],
                "break character {character:?}"
            );
        }
        assert_eq!(wrap_text("a//b", 2), ["a/", "/b"]);
        assert_eq!(wrap_text("a--b", 2), ["a-", "-b"]);
        assert_eq!(wrap_text("a\u{200B}b", 1), ["a\u{200B}", "b"]);
        let family = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}";
        assert_eq!(wrap_text(&format!("{family}{family}"), 2), [family, family]);
        let flag = "\u{1F1FA}\u{1F1F8}";
        assert_eq!(wrap_text(&format!("{flag}{flag}"), 2), [flag, flag]);
        let keycap = "1\u{FE0F}\u{20E3}";
        assert_eq!(wrap_text(keycap, 2), [keycap]);
        assert_eq!(wrap_text("foo  bar baz", 8), ["foo  bar", "baz"]);
    }
    #[test]
    fn strips_csi_ending_in_a_digit_and_keeps_introducers_without_a_final_character() {
        let cases = [
            ("%\u{9b}(\u{1b}\\<0\u{9b}9:\\1", "%\u{9b}(\u{1b}\\<0:\\1"),
            ("\u{1b}A\u{7}z(KHBAH:#]/", "\u{7}z(KHBAH:#]/"),
            ("\u{9b}\u{7})@:\u{9b}z", "\u{9b}\u{7})@:\u{9b}z"),
            ("\u{e9}\u{1b})\u{9c}B30%", "\u{e9}\u{1b})\u{9c}B30%"),
            (
                "<9-?\u{1b}z.1--\u{e9}]\u{1b}\u{7}",
                "<9-?\u{1b}z.1--\u{e9}]\u{1b}\u{7}",
            ),
            (
                "m#0\u{9b}\u{9c}0:\u{9b}9&)1\u{1b}",
                "m#0\u{9b}\u{9c}0:&)1\u{1b}",
            ),
        ];
        for (text, expected) in cases {
            assert_eq!(strip_terminal_sequences(text), expected, "{text:?}");
        }
    }

    #[test]
    fn strips_escape_sequences_and_keeps_plain_text() {
        let cases = [
            ("\u{1b}[31mabc\u{1b}[39m", "abc"),
            ("\u{1b}[2m\u{1b}[0m", ""),
            ("ab\u{1b}]8;;http://x\u{7}link\u{1b}]8;;\u{7}", "ablink"),
            ("\u{1b}[", "\u{1b}["),
            ("\u{9b}31m", ""),
            ("x\u{1b}", "x\u{1b}"),
            ("\u{1b}[1;31;4mx\u{1b}[0m", "x"),
            ("\u{1b}(Bx", "x"),
            ("\u{1b}]0;title\u{1b}\\x", "x"),
            ("\r\n", "\r\n"),
        ];
        for (text, expected) in cases {
            assert_eq!(strip_terminal_sequences(text), expected, "{text:?}");
        }
        assert!(matches!(
            strip_terminal_sequences("plain"),
            std::borrow::Cow::Borrowed("plain")
        ));
    }
}
