//! Stylelint-compatible result model and report formatters.
//!
//! The frontends build [`Report`] from engine results (or from arbitrary JSON for
//! the Node formatter API), resolve terminal capabilities once, and call
//! [`Report::render`] with an explicit [`RenderContext`]. Rendering never probes
//! the process environment.

mod format;
mod formatters;
mod render;
mod result;
mod style;
mod text;

pub use oxstyle::Formatter;
pub use render::RenderContext;
pub use result::{
    Deprecation, Fixable, FixedRule, InvalidOptionWarning, LintResult, ParseError, Report,
    RuleMetadata, Severity, Warning, WarningFix,
};
