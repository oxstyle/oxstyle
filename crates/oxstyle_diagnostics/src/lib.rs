//! Shared diagnostic, result and rule-metadata vocabulary for Oxstyle.
//!
//! The linter engine and the reporting frontends exchange these plain data
//! records without depending on each other. Engine-only concerns such as
//! parsing, fixes and orchestration stay in the `oxstyle` crate; rendering and
//! formatter behaviour stay in `oxstyle_report`.

mod diagnostic;
mod result;

pub use diagnostic::{
    EditInfo, Linted, RuleTiming, RunFile, RunRule, Severity as RuleSeverity, StylelintWarning,
};
pub use result::{
    Deprecation, Fixable, FixedRule, InvalidOptionWarning, LintResult, ParseError, RuleMetadata,
    Severity, Warning, WarningFix,
};
