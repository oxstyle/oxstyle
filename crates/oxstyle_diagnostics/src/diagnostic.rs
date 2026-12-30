//! Engine-facing records shared with reporting frontends.

use std::{sync::Arc, time::Duration};

use serde::{Deserialize, Serialize};

/// Rule IDs Stylelint-compatible reporting uses for non-rule diagnostics.
/// They have no rule documentation and must not become rule metadata.
#[must_use]
pub fn is_synthetic_rule_id(rule: &str) -> bool {
    matches!(
        rule,
        "configuration"
            | "suppressions"
            | "CssSyntaxError"
            | "reportDisables"
            | "--report-needless-disables"
            | "--report-invalid-scope-disables"
            | "--report-descriptionless-disables"
            | "--report-unscoped-disables"
    )
}

/// Rule severity parsed from the configuration: an error or a warning.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    #[default]
    Error,
    Warning,
}

impl Severity {
    #[inline]
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
        }
    }
}

/// Accumulated execution time for one rule across the linted files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuleTiming {
    pub rule: String,
    pub duration: Duration,
    pub calls: usize,
}

/// `EditInfo` attached to a warning when `computeEditInfo` is enabled.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditInfo {
    /// Half-open UTF-16 code unit range `[start, end]`.
    pub range: [u32; 2],
    /// Replacement text for the range.
    pub text: String,
}

/// Static catalogue metadata for a built-in rule, used by report descriptors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RuleDescriptor {
    /// Optional one-line rule summary, empty when the rule has none.
    pub description: &'static str,
    /// Rule category name (`correctness`, `suspicious`, `style` or `restriction`).
    pub category: &'static str,
    /// Auto-fix capability name (`none`, `fixable` or `conditional`).
    pub fix: &'static str,
}

/// A rule that ran on a text, as Stylelint lists it in `ruleMetadata`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunRule {
    /// The rule name.
    pub name: String,
    /// Whether Stylelint declares the rule `fixable`.
    pub fixable: bool,
    /// The `url` secondary option of the rule, which Stylelint puts on the warnings of that rule.
    pub url: Option<Arc<str>>,
    /// Documentation URL from the rule's metadata (native plugin `meta.url`).
    pub metadata_url: Option<String>,
    /// Static catalogue metadata when the rule is a built-in rule.
    pub descriptor: Option<RuleDescriptor>,
}

/// One Stylelint warning record.
///
/// `F` is the engine-specific fix payload; reporting frontends use the default
/// `()` because they consume [`EditInfo`] values instead of applying fixes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(bound(serialize = ""))]
pub struct StylelintWarning<F = ()> {
    pub line: usize,
    pub column: usize,
    #[serde(rename = "endLine")]
    pub end_line: usize,
    #[serde(rename = "endColumn")]
    pub end_column: usize,
    pub rule: &'static str,
    pub severity: &'static str,
    pub text: String,
    #[serde(skip)]
    pub fix: Option<F>,
}

/// The result of linting one text.
///
/// `F` is the engine-specific fix payload stored on each warning.
#[derive(Debug)]
pub struct Linted<F = ()> {
    pub warnings: Vec<StylelintWarning<F>>,
    /// Parallel to `warnings`; empty unless edit info was requested and is meaningful.
    pub edit_infos: Vec<Option<EditInfo>>,
    /// The final text; `Some` only when fixing.
    pub fixed: Option<String>,
    pub autofixed: bool,
    /// Rules that applied at least one fix, with the number of applied fixes.
    pub fixed_rules: Vec<(String, usize)>,
    /// The rules that ran; empty when the text does not parse, as in Stylelint.
    pub rules: Vec<RunRule>,
    /// True for a clean result reused from the file cache.
    pub cached: bool,
    /// Per-rule execution timings, empty unless timings were requested.
    pub rule_timings: Vec<RuleTiming>,
}

impl<F> Linted<F> {
    /// The empty result Stylelint returns for a file that has not changed since the last run.
    #[must_use]
    pub fn cached() -> Self {
        Self {
            warnings: Vec::new(),
            edit_infos: Vec::new(),
            fixed: None,
            autofixed: false,
            fixed_rules: Vec::new(),
            rules: Vec::new(),
            cached: true,
            rule_timings: Vec::new(),
        }
    }
}

/// A configuration problem carried on a [`RunFile`] for report conversion.
pub trait ConfigIssue {
    /// The rendered diagnostic text shown in `invalidOptionWarnings`.
    fn text(&self) -> String;
    /// Whether this issue makes the lint result errored.
    fn is_error(&self) -> bool;
}

impl ConfigIssue for String {
    fn text(&self) -> String {
        self.clone()
    }

    fn is_error(&self) -> bool {
        true
    }
}

/// One file's lint result.
///
/// `F` is the engine-specific fix payload stored on each warning and `I` is the
/// frontend-specific configuration issue type.
#[derive(Debug)]
pub struct RunFile<F = (), I = String> {
    /// The display label the result and formatters use as `source`.
    pub source: String,
    /// `None` when the config's `ignoreFiles` exclude the file.
    pub linted: Option<Linted<F>>,
    /// Config issues reported as `invalidOptionWarnings` when validation is enabled.
    pub invalid_option_warnings: Vec<I>,
}
