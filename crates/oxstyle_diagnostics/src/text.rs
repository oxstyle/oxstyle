//! Terminal-control text helpers shared by the engine and report formatters.

use std::borrow::Cow;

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
    let mut best = None;
    let mut states = Vec::new();
    let mut consider = |position: usize| {
        if position < bytes.len() && is_final_byte(bytes[position]) {
            let end = position + 1;
            best = Some(best.map_or(end, |current: usize| current.max(end)));
        }
    };

    if params < bytes.len() && bytes[params].is_ascii_digit() {
        let mut index = params;
        let mut digits = 0;
        while index < bytes.len() && bytes[index].is_ascii_digit() && digits < 4 {
            index += 1;
            digits += 1;
            states.push(index);
            consider(index);
        }
    }

    let mut next = 0;
    while next < states.len() {
        let position = states[next];
        next += 1;
        if position < bytes.len() && matches!(bytes[position], b';' | b':') {
            let separator_end = position + 1;
            states.push(separator_end);
            consider(separator_end);
            let mut index = separator_end;
            let mut digits = 0;
            while index < bytes.len() && bytes[index].is_ascii_digit() && digits < 4 {
                index += 1;
                digits += 1;
                states.push(index);
                consider(index);
            }
        }
    }

    if best.is_some() {
        return best;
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
mod strip_terminal_sequences_tests {
    use super::strip_terminal_sequences;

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
