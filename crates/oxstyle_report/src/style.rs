//! ANSI SGR styling and OSC 8 hyperlinks for the report formatters.

/// A foreground colour or text effect used by the report formatters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TextStyle {
    Red,
    Yellow,
    Green,
    Blue,
    Dim,
    Underline,
}

/// The SGR open and close sequences for a [`TextStyle`].
const fn sgr_codes(text_style: TextStyle) -> (&'static str, &'static str) {
    match text_style {
        TextStyle::Red => ("\u{1b}[31m", "\u{1b}[39m"),
        TextStyle::Yellow => ("\u{1b}[33m", "\u{1b}[39m"),
        TextStyle::Green => ("\u{1b}[32m", "\u{1b}[39m"),
        TextStyle::Blue => ("\u{1b}[34m", "\u{1b}[39m"),
        TextStyle::Dim => ("\u{1b}[2m", "\u{1b}[22m"),
        TextStyle::Underline => ("\u{1b}[4m", "\u{1b}[24m"),
    }
}

/// Terminal capabilities resolved for one render.
#[derive(Clone, Copy, Debug)]
pub(super) struct Painter {
    pub(super) color: bool,
    pub(super) hyperlinks: bool,
}

impl Painter {
    /// Writes `text` with SGR codes for `text_style` when colour is enabled.
    pub(super) fn paint(self, output: &mut String, text_style: TextStyle, text: &str) {
        self.write_styled(output, text_style, |output| output.push_str(text));
    }

    /// Writes arbitrary content surrounded by the SGR pair for `text_style` when
    /// colour is enabled.
    pub(super) fn write_styled(
        self,
        output: &mut String,
        text_style: TextStyle,
        write: impl FnOnce(&mut String),
    ) {
        if !self.color {
            write(output);
            return;
        }
        let (open, close) = sgr_codes(text_style);
        output.push_str(open);
        write(output);
        output.push_str(close);
    }

    /// Writes an OSC 8 hyperlink around the visible content when hyperlinks
    /// are enabled.
    pub(super) fn hyperlink(
        self,
        output: &mut String,
        write_target: impl FnOnce(&mut String),
        write_text: impl FnOnce(&mut String),
    ) {
        if !self.hyperlinks {
            write_text(output);
            return;
        }
        output.push_str("\u{1b}]8;;");
        write_target(output);
        output.push('\u{7}');
        write_text(output);
        output.push_str("\u{1b}]8;;\u{7}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paint_emits_sgr_codes() {
        let mut output = String::new();
        for (text_style, expected) in [
            (TextStyle::Red, "\u{1b}[31mx\u{1b}[39m"),
            (TextStyle::Yellow, "\u{1b}[33mx\u{1b}[39m"),
            (TextStyle::Green, "\u{1b}[32mx\u{1b}[39m"),
            (TextStyle::Blue, "\u{1b}[34mx\u{1b}[39m"),
            (TextStyle::Dim, "\u{1b}[2mx\u{1b}[22m"),
            (TextStyle::Underline, "\u{1b}[4mx\u{1b}[24m"),
        ] {
            output.clear();
            Painter {
                color: true,
                hyperlinks: false,
            }
            .paint(&mut output, text_style, "x");
            assert_eq!(output, expected);
        }
        output.clear();
        Painter {
            color: false,
            hyperlinks: false,
        }
        .paint(&mut output, TextStyle::Red, "x");
        assert_eq!(output, "x", "disabled colour must emit no escape at all");
    }

    #[test]
    fn hyperlink_emits_osc8_with_bel() {
        let mut output = String::new();
        Painter {
            color: false,
            hyperlinks: true,
        }
        .hyperlink(
            &mut output,
            |output| output.push_str("https://example.com"),
            |output| output.push_str("link"),
        );
        assert_eq!(
            output,
            "\u{1b}]8;;https://example.com\u{7}link\u{1b}]8;;\u{7}"
        );
        output.clear();
        Painter {
            color: false,
            hyperlinks: false,
        }
        .hyperlink(
            &mut output,
            |output| output.push_str("https://example.com"),
            |output| output.push_str("link"),
        );
        assert_eq!(output, "link");
    }
}
