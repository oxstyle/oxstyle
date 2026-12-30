//! ANSI SGR styling and OSC 8 hyperlinks for the report formatters.

/// A foreground colour or text style used by the report formatters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Ink {
    Red,
    Yellow,
    Green,
    Blue,
    Dim,
    Underline,
}

/// The SGR open and close sequences for an [`Ink`].
const fn sgr(ink: Ink) -> (&'static str, &'static str) {
    match ink {
        Ink::Red => ("\u{1b}[31m", "\u{1b}[39m"),
        Ink::Yellow => ("\u{1b}[33m", "\u{1b}[39m"),
        Ink::Green => ("\u{1b}[32m", "\u{1b}[39m"),
        Ink::Blue => ("\u{1b}[34m", "\u{1b}[39m"),
        Ink::Dim => ("\u{1b}[2m", "\u{1b}[22m"),
        Ink::Underline => ("\u{1b}[4m", "\u{1b}[24m"),
    }
}

/// Writes `text` with SGR codes for `ink` into `output`.
pub(super) fn write_painted(output: &mut String, ink: Ink, text: &str, color: bool) {
    write_styled(output, ink, color, |output| output.push_str(text));
}

/// Writes arbitrary content surrounded by the SGR pair for `ink`.
pub(super) fn write_styled(
    output: &mut String,
    ink: Ink,
    color: bool,
    write: impl FnOnce(&mut String),
) {
    if !color {
        write(output);
        return;
    }
    let (open, close) = sgr(ink);
    output.push_str(open);
    write(output);
    output.push_str(close);
}

/// Writes an OSC 8 hyperlink around `write_text` when `enabled`, otherwise only
/// the visible content.
pub(super) fn write_hyperlink(
    output: &mut String,
    enabled: bool,
    write_target: impl FnOnce(&mut String),
    write_text: impl FnOnce(&mut String),
) {
    if !enabled {
        write_text(output);
        return;
    }
    output.push_str("\u{1b}]8;;");
    write_target(output);
    output.push('\u{7}');
    write_text(output);
    output.push_str("\u{1b}]8;;\u{7}");
}

/// Resolved SGR colour setting for one render.
#[derive(Clone, Copy, Debug)]
pub(super) struct Style {
    pub(super) color: bool,
}

impl Style {
    pub(super) fn new(color: bool) -> Self {
        Self { color }
    }

    pub(super) fn write(self, ink: Ink, output: &mut String, write: impl FnOnce(&mut String)) {
        write_styled(output, ink, self.color, write);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paint_emits_sgr_codes() {
        let mut output = String::new();
        for (ink, expected) in [
            (Ink::Red, "\u{1b}[31mx\u{1b}[39m"),
            (Ink::Yellow, "\u{1b}[33mx\u{1b}[39m"),
            (Ink::Green, "\u{1b}[32mx\u{1b}[39m"),
            (Ink::Blue, "\u{1b}[34mx\u{1b}[39m"),
            (Ink::Dim, "\u{1b}[2mx\u{1b}[22m"),
            (Ink::Underline, "\u{1b}[4mx\u{1b}[24m"),
        ] {
            output.clear();
            write_painted(&mut output, ink, "x", true);
            assert_eq!(output, expected);
        }
        output.clear();
        write_painted(&mut output, Ink::Red, "x", false);
        assert_eq!(output, "x", "disabled colour must emit no escape at all");
    }

    #[test]
    fn hyperlink_emits_osc8_with_bel() {
        let mut output = String::new();
        write_hyperlink(
            &mut output,
            true,
            |output| output.push_str("https://example.com"),
            |output| output.push_str("link"),
        );
        assert_eq!(
            output,
            "\u{1b}]8;;https://example.com\u{7}link\u{1b}]8;;\u{7}"
        );
        output.clear();
        write_hyperlink(
            &mut output,
            false,
            |output| output.push_str("https://example.com"),
            |output| output.push_str("link"),
        );
        assert_eq!(output, "link");
    }
}
