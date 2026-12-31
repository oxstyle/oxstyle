//! Engine-facing records shared with the reporting crates.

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
pub enum RuleSeverity {
    /// A rule violation that makes the result errored.
    #[default]
    Error,
    /// A rule violation that does not fail the run.
    Warning,
}

impl RuleSeverity {
    /// The lowercase severity name used in reports.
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
    /// The rule name.
    pub rule: String,
    /// Total time spent running the rule.
    pub duration: Duration,
    /// Number of times the rule ran.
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
/// `Fix` is the engine-specific fix payload; callers that only render results use
/// the default `()` because they consume [`EditInfo`] values instead of applying fixes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(bound(serialize = ""))]
pub struct StylelintWarning<Fix = ()> {
    /// Start line of the warning.
    pub line: usize,
    /// Start column of the warning.
    pub column: usize,
    /// End line of the warning.
    #[serde(rename = "endLine")]
    pub end_line: usize,
    /// End column of the warning.
    #[serde(rename = "endColumn")]
    pub end_column: usize,
    /// The rule name.
    pub rule: &'static str,
    /// The severity name (`error` or `warning`).
    pub severity: &'static str,
    /// The warning message.
    pub text: String,
    /// The engine-specific fix payload, when one was produced.
    #[serde(skip)]
    pub fix: Option<Fix>,
}

/// The result of linting one text.
///
/// `Fix` is the engine-specific fix payload stored on each warning.
#[derive(Debug)]
pub struct Linted<Fix = ()> {
    /// Warnings produced while linting the text.
    pub warnings: Vec<StylelintWarning<Fix>>,
    /// Parallel to `warnings`; empty unless edit info was requested and is meaningful.
    pub edit_infos: Vec<Option<EditInfo>>,
    /// The final text; `Some` only when fixing.
    pub fixed: Option<String>,
    /// Whether at least one fix was applied.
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

impl<Fix> Linted<Fix> {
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
/// `Fix` is the engine-specific fix payload stored on each warning and `Issue` is the
/// caller-specific configuration issue type.
#[derive(Debug)]
pub struct RunFile<Fix = (), Issue = String> {
    /// The display label the result and formatters use as `source`.
    pub source: String,
    /// `None` when the config's `ignoreFiles` exclude the file.
    pub linted: Option<Linted<Fix>>,
    /// Config issues reported as `invalidOptionWarnings` when validation is enabled.
    pub invalid_option_warnings: Vec<Issue>,
}
