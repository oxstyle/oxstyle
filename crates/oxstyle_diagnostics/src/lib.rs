//! Shared diagnostic, result and rule-metadata vocabulary for Oxstyle.
//!
//! The linter engine and the reporting frontends exchange these plain data
//! records without depending on each other. Engine-only concerns such as
//! parsing, fixes and orchestration stay in the `oxstyle` crate; rendering and
//! formatter behaviour stay in `oxstyle_report`.

mod diagnostic;
mod formatter;
mod result;
mod text;

pub use diagnostic::{
    ConfigIssue, EditInfo, Linted, RuleDescriptor, RuleTiming, RunFile, RunRule,
    Severity as RuleSeverity, StylelintWarning, is_synthetic_rule_id,
};
pub use formatter::{Formatter, INVALID_FORMATTER_OPTION_MESSAGE, UnknownFormatter};
pub use result::{
    Deprecation, Fixable, FixedRule, InvalidOptionWarning, LintResult, ParseError, RuleMetadata,
    Severity, Warning, WarningFix,
};
pub use text::strip_terminal_sequences;
