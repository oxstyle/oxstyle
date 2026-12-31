//! Shared diagnostic, result and rule-metadata vocabulary for Oxstyle.
//!
//! The linter engine and the reporting crates exchange these plain data records
//! without depending on each other. Engine-only behaviour such as parsing,
//! applying fixes and orchestration stays in the `oxstyle` crate; rendering and
//! formatter behaviour stay in `oxstyle_report`.

mod diagnostic;
mod formatter;
mod result;

pub use diagnostic::{
    ConfigIssue, EditInfo, Linted, RuleDescriptor, RuleSeverity, RuleTiming, RunFile, RunRule,
    StylelintWarning, is_synthetic_rule_id,
};
pub use formatter::{Formatter, INVALID_FORMATTER_OPTION_MESSAGE, UnknownFormatter};
pub use result::{
    Deprecation, Fixable, FixedRule, InvalidOptionWarning, LintResult, ParseError, RuleMetadata,
    Severity, Warning, WarningFix,
};
