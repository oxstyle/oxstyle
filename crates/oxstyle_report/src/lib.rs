//! Report model and output formatters for lint results.
//!
//! Callers build a [`Report`] from engine results or formatter JSON, resolve
//! terminal capabilities once, and pass them to [`Report::render`] through a
//! [`RenderContext`]. Rendering does not read environment variables or terminal
//! state; only the GitLab formatter checks for a `.git` directory on disk.

mod format;
mod formatters;
mod render;
mod result;
mod style;
mod text;

pub use oxstyle_diagnostics::Formatter;
pub use render::RenderContext;
pub use result::{
    Deprecation, Fixable, FixedRule, InvalidOptionWarning, LintResult, ParseError, Report,
    ReportParts, RuleDescriptor, RuleMetadata, Severity, Warning, WarningFix,
};
pub use text::strip_terminal_sequences;
