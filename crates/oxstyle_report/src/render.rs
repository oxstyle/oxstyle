//! Explicit render context and report rendering entry point.

use std::path::Path;

use crate::Formatter;
use crate::format::{Context, render};
use crate::result::Report;

/// Everything the formatters need from their environment.
///
/// The frontends resolve the terminal, color and working-directory state once
/// and pass it here; rendering never probes the process environment.
///
/// `cwd` is `returnValue.cwd`; an empty path stands for "absent" and falls back
/// to `process_cwd`, as `(returnValue && returnValue.cwd) || process.cwd()`
/// does. `process_cwd` stands in for `process.cwd()`, which `path.relative()`
/// resolves non-absolute paths against.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RenderContext<'a> {
    /// `returnValue.cwd` used to shorten report paths.
    pub cwd: &'a Path,
    /// Process working directory used to resolve relative `cwd` and source paths.
    pub process_cwd: &'a Path,
    /// Terminal width in columns. The string formatter clamps narrower widths
    /// to [`Self::DEFAULT_COLUMNS`].
    pub columns: usize,
    /// Whether standard output is a terminal, which gates message wrapping.
    pub stdout_is_tty: bool,
    /// Whether ANSI styling is enabled.
    pub color: bool,
    /// Whether the Unicode symbol set may be used.
    pub unicode: bool,
    /// Whether OSC 8 hyperlinks may be emitted.
    pub hyperlinks: bool,
}

impl<'a> RenderContext<'a> {
    /// Default width for terminals with unknown reported width, and the minimum
    /// width assumed by the string formatter when wrapping.
    pub const DEFAULT_COLUMNS: usize = 80;

    /// Builds a context with no terminal capabilities and color disabled.
    #[must_use]
    pub fn new(cwd: &'a Path, process_cwd: &'a Path) -> Self {
        Self {
            cwd,
            process_cwd,
            columns: Self::DEFAULT_COLUMNS,
            stdout_is_tty: false,
            color: false,
            unicode: true,
            hyperlinks: false,
        }
    }
}

impl Report {
    /// Renders the report with the selected formatter and explicit context.
    ///
    /// # Panics
    ///
    /// Panics for a severity other than `error` or `warning` in the `string` and
    /// `verbose` formatters, as Stylelint throws for it.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    ///
    /// use oxstyle_report::{Formatter, LintResult, RenderContext, Report, Severity, Warning};
    ///
    /// let report = Report::from_results(vec![LintResult {
    ///     source: Some("a.css".into()),
    ///     warnings: vec![Warning {
    ///         line: Some(1),
    ///         column: Some(2),
    ///         rule: Some("color-no-invalid-hex".into()),
    ///         severity: Some(Severity::Error),
    ///         text: "Unexpected invalid hex color".to_owned(),
    ///         ..Warning::default()
    ///     }],
    ///     ..LintResult::default()
    /// }]);
    ///
    /// let context = RenderContext::new(Path::new("."), Path::new("."));
    /// assert_eq!(
    ///     report.render(Formatter::Compact, &context),
    ///     "a.css: line 1, col 2, error - Unexpected invalid hex color\n",
    /// );
    /// ```
    #[must_use]
    pub fn render(&self, formatter: Formatter, context: &RenderContext<'_>) -> String {
        let ctx = Context::new(context, &self.rule_metadata);
        render(formatter, &self.results, &ctx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Formatter, LintResult, Severity, Warning};

    #[test]
    fn report_render_uses_the_explicit_context() {
        let report = Report::from_results(vec![LintResult {
            source: Some("/work/a.css".into()),
            warnings: vec![Warning {
                line: Some(1),
                column: Some(1),
                rule: Some("r".into()),
                severity: Some(Severity::Error),
                text: "Oops".to_owned(),
                ..Warning::default()
            }],
            ..LintResult::default()
        }]);
        let context = RenderContext {
            cwd: Path::new("/work"),
            process_cwd: Path::new("/"),
            columns: 120,
            stdout_is_tty: true,
            color: true,
            unicode: false,
            hyperlinks: true,
        };
        let rendered = report.render(Formatter::String, &context);
        assert!(
            rendered.contains("\u{1b}]8;;file:///work/a.css\u{7}a.css\u{1b}]8;;\u{7}"),
            "{rendered:?}"
        );
        assert!(
            rendered.contains("\u{1b}[31m\u{d7}\u{1b}[39m"),
            "the explicit color and non-Unicode capabilities apply: {rendered:?}"
        );
        assert!(rendered.contains("Oops"), "{rendered:?}");
    }
}
