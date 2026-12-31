//! Canonical result model shared by the report and language-server crates.

use std::fmt;

use serde::{Serialize, Serializer};

use crate::diagnostic::{RuleDescriptor, is_synthetic_rule_id};

/// A warning severity, matching Stylelint's `Severity` union plus unknown values.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Severity {
    /// A problem that fails the run.
    #[default]
    Error,
    /// A problem that does not fail the run.
    Warning,
    /// Informational severity kept for JSON compatibility with arbitrary input.
    Info,
    /// Success severity kept for JSON compatibility with arbitrary input.
    Success,
    /// A severity outside the known set, preserved as Stylelint receives it.
    Unknown(String),
}

impl Severity {
    /// Stylelint string form; unknown severities are preserved as received.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
            Self::Info => "info",
            Self::Success => "success",
            Self::Unknown(name) => name,
        }
    }

    /// Parses a known severity name, preserving anything else as [`Severity::Unknown`].
    #[must_use]
    pub fn from_name(name: &str) -> Self {
        match name {
            "error" => Self::Error,
            "warning" => Self::Warning,
            "info" => Self::Info,
            "success" => Self::Success,
            _ => Self::Unknown(name.to_owned()),
        }
    }
}

impl fmt::Display for Severity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for Severity {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

/// How a rule can be fixed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Fixable {
    /// The rule is not fixable.
    #[default]
    No,
    /// The rule explicitly declares itself fixable.
    Yes,
    /// The rule's `fixable` metadata is truthy but not `true`.
    TruthyOnly,
}

impl Fixable {
    /// Strict `fixable === true` check.
    #[must_use]
    pub const fn is_strict(self) -> bool {
        matches!(self, Self::Yes)
    }

    /// Truthy `fixable` check.
    #[must_use]
    pub const fn is_truthy(self) -> bool {
        matches!(self, Self::Yes | Self::TruthyOnly)
    }
}

/// `stylelint`'s `RuleMeta`, reduced to the fields the formatters read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RuleMetadata {
    /// Documentation URL, when the rule has one.
    pub url: Option<String>,
    /// Whether the rule is deprecated.
    pub deprecated: bool,
    /// How the rule can be fixed.
    pub fixable: Fixable,
    /// Static catalogue metadata for built-in rules, supplied by the engine.
    pub descriptor: Option<RuleDescriptor>,
}

impl RuleMetadata {
    /// Builds metadata for a built-in Stylelint, `stylelint-order`, `stylelint-scss`,
    /// `stylelint-less` or stylelint-stylistic rule.
    #[must_use]
    pub fn new(name: &str, fixable: Fixable) -> Self {
        let url = if is_synthetic_rule_id(name) {
            None
        } else if let Some(rule) = name.strip_prefix("order/") {
            Some(format!(
                "https://github.com/hudochenkov/stylelint-order/blob/master/rules/{rule}/README.md"
            ))
        } else if let Some(rule) = name.strip_prefix("scss/") {
            Some(format!(
                "https://github.com/stylelint-scss/stylelint-scss/blob/master/src/rules/{rule}"
            ))
        } else if let Some(rule) = name.strip_prefix("less/") {
            Some(format!(
                "https://github.com/stylelint-less/stylelint-less/blob/main/packages/stylelint-less/src/rules/{rule}"
            ))
        } else if let Some(plugin_rule) = name.strip_prefix("@stylistic/") {
            let rule = plugin_rule
                .strip_prefix("scss/")
                .or_else(|| plugin_rule.strip_prefix("less/"))
                .unwrap_or(plugin_rule);
            Some(format!(
                "https://stylelint-stylistic.github.io/rules/{rule}"
            ))
        } else {
            Some(format!("https://stylelint.io/user-guide/rules/{name}/"))
        };
        Self {
            url,
            deprecated: false,
            fixable,
            descriptor: None,
        }
    }
}

/// The `fix` field of a warning.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct WarningFix {
    /// Half-open UTF-16 code unit range in the source text.
    pub range: [u32; 2],
    /// Replacement text for the range.
    pub text: String,
}

/// One lint warning, mirroring `stylelint`'s `Warning`.
///
/// Absent optional fields are `None`; `JSON.stringify` omits `undefined`
/// values, which is what `skip_serializing_if` reproduces.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Warning {
    /// Start line, or `None` when absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    /// Start column, or `None` when absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column: Option<usize>,
    /// End line, or `None` when absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_line: Option<usize>,
    /// End column, or `None` when absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_column: Option<usize>,
    /// Suggested fix, when the warning is fixable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<WarningFix>,
    /// Rule name, or `None` when absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule: Option<String>,
    /// Severity, or `None` when absent (Stylelint reports default it to `error`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub severity: Option<Severity>,
    /// The warning message.
    pub text: String,
    /// Rule documentation URL, when present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// One entry of `LintResult.parseErrors`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ParseError {
    /// Line where parsing failed, or `None` when unknown.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    /// Column where parsing failed, or `None` when unknown.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column: Option<usize>,
    /// Error type name, such as `CssSyntaxError`.
    pub stylelint_type: String,
    /// Parse error message.
    pub text: String,
}

/// One entry of `LintResult.deprecations`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Deprecation {
    /// Deprecation warning message.
    pub text: String,
    /// Optional reference or documentation URL.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
}

/// One entry of `LintResult.invalidOptionWarnings`.
///
/// The JSON shape is an object with a `text` field, not a bare string: the report
/// serializes each lint result as-is, so a plain `Vec<&str>` would drop a nesting level.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct InvalidOptionWarning {
    /// Rendered configuration issue text.
    pub text: String,
}

/// A rule that fixed at least one problem, as reported by `verboseFormatter`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FixedRule {
    /// The rule name.
    pub rule: String,
    /// Number of fixes the rule applied.
    pub count: usize,
}

/// One lint result, mirroring `stylelint`'s `LintResult`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LintResult {
    /// Display label for the linted source.
    pub source: Option<String>,
    /// Whether the result should fail the run.
    pub errored: bool,
    /// Lint warnings.
    pub warnings: Vec<Warning>,
    /// Parse errors.
    pub parse_errors: Vec<ParseError>,
    /// Deprecation notices.
    pub deprecations: Vec<Deprecation>,
    /// Configuration issues reported as invalid option warnings.
    pub invalid_option_warnings: Vec<InvalidOptionWarning>,
    /// Flattened `_postcssResult.stylelint.fixersData`, preserving entry order.
    pub fixed_rules: Vec<FixedRule>,
    /// Whether the source was ignored.
    pub ignored: bool,
    /// Whether any problem was fixed in place.
    pub autofixed: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn severity_preserves_unknown_values() {
        let fatal = Severity::from_name("fatal");
        assert_eq!(fatal, Severity::Unknown("fatal".to_owned()));
        assert_eq!(fatal.as_str(), "fatal");
        assert_eq!(fatal.to_string(), "fatal");
        assert_eq!(
            serde_json::to_string(&fatal).expect("serialisable"),
            "\"fatal\""
        );
        assert_eq!(Severity::from_name("error"), Severity::Error);
        assert_eq!(Severity::from_name("warning"), Severity::Warning);
        assert_eq!(Severity::from_name("info"), Severity::Info);
        assert_eq!(Severity::from_name("success"), Severity::Success);
        assert_eq!(Severity::Warning.to_string(), "warning");
        assert_eq!(Severity::Info.as_str(), "info");
        assert_eq!(Severity::Success.as_str(), "success");
        assert_eq!(
            serde_json::to_string(&Severity::Warning).expect("serialisable"),
            "\"warning\""
        );
        assert_eq!(
            serde_json::to_string(&Severity::Info).expect("serialisable"),
            "\"info\""
        );
        assert_eq!(
            serde_json::to_string(&Severity::Success).expect("serialisable"),
            "\"success\""
        );
    }

    #[test]
    fn rule_metadata_urls_follow_built_in_plugin_docs() {
        assert_eq!(
            RuleMetadata::new("color-hex-length", Fixable::No)
                .url
                .as_deref(),
            Some("https://stylelint.io/user-guide/rules/color-hex-length/")
        );
        assert_eq!(
            RuleMetadata::new("scss/at-if-no-null", Fixable::No)
                .url
                .as_deref(),
            Some(
                "https://github.com/stylelint-scss/stylelint-scss/blob/master/src/rules/at-if-no-null"
            )
        );
        assert_eq!(
            RuleMetadata::new("order/properties-order", Fixable::No)
                .url
                .as_deref(),
            Some(
                "https://github.com/hudochenkov/stylelint-order/blob/master/rules/properties-order/README.md"
            )
        );
        assert_eq!(
            RuleMetadata::new("less/color-no-hex", Fixable::No)
                .url
                .as_deref(),
            Some(
                "https://github.com/stylelint-less/stylelint-less/blob/main/packages/stylelint-less/src/rules/color-no-hex"
            )
        );
        assert_eq!(
            RuleMetadata::new("@stylistic/indentation", Fixable::Yes)
                .url
                .as_deref(),
            Some("https://stylelint-stylistic.github.io/rules/indentation")
        );
        assert_eq!(
            RuleMetadata::new("@stylistic/scss/indentation", Fixable::Yes)
                .url
                .as_deref(),
            Some("https://stylelint-stylistic.github.io/rules/indentation")
        );
    }
}
