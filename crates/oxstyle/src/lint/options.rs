//! Per-file lint options, the patch type used to merge configuration and CLI
//! overrides, and `languageOptions` (custom syntax definitions and directionality).
//!
//! Plain data plus case-insensitive lookups; lookups allocate only when the input
//! contains upper-case ASCII.

use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::Arc;

use cow_utils::CowUtils;
use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Deserializer, de::Error as _};

use super::reference::ReferenceRoots;
use crate::{
    diagnostic::Severity,
    utils::{OneOrMany, grammar::Grammar, rule_options::Matcher},
};

/// Stylelint's `DisableSettings`: `boolean | [boolean, { except?, severity? }]`, used by
/// `reportNeedlessDisables`, `reportInvalidScopeDisables`,
/// `reportDescriptionlessDisables` and `reportUnscopedDisables`.
#[derive(Debug, Clone, Default)]
pub struct DisableReportSetting {
    pub enabled: bool,
    /// With `enabled`, rules exempt from the check; without it, the only rules checked.
    /// The strings and regular expressions of the config, in order.
    pub(crate) except: Vec<Matcher>,
    /// The explicit `severity` option; `None` means the config's `defaultSeverity`,
    /// resolved when the config is built for a file.
    pub(crate) severity: Option<Severity>,
}

impl DisableReportSetting {
    /// Mirrors `optionsMatches(options, 'except', rule)`.
    pub(crate) fn excepts(&self, rule: &str) -> bool {
        self.except.iter().any(|matcher| matcher.is_match(rule))
    }

    /// The severity of the report; unresolved settings fall back to `error`.
    pub(crate) fn severity(&self) -> Severity {
        self.severity.unwrap_or_default()
    }
}

/// Host placement of one stylesheet section extracted from embedded markup.
#[derive(Debug, Clone, Default)]
pub(crate) struct EmbeddedInfo {
    /// The section is the value of an inline `style` attribute.
    pub inline: bool,
    /// A one-line `<style>` element closes on the host's line (no break in its text).
    pub closes_on_host_line: bool,
    /// Host code before this section, matching `postcss-html`'s `root.raws.codeBefore`.
    pub code_before: String,
    /// Host code after this section: the next section's `codeBefore`, or the
    /// document's `codeAfter` for the last section.
    pub code_after: String,
}

/// One native JavaScript plugin module configured through `jsPlugins`.
///
/// Path-like entries are resolved to an absolute path against the config directory; bare
/// package specifiers keep the directory their module lookup starts from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct JsPluginSpec {
    /// The entry as written in the configuration.
    pub raw: String,
    /// Absolute module path for path-like entries (`None` for package specifiers).
    pub path: Option<PathBuf>,
    /// Directory the entry resolves from (the config directory or `configBasedir`).
    pub base_dir: PathBuf,
}

/// A configured message override for a plugin rule (`message: string | { key: string }`).
#[derive(Debug, Clone)]
pub(crate) enum JsMessageOverride {
    Single(Arc<str>),
    Keyed(FxHashMap<String, Arc<str>>),
}

/// One enabled native plugin rule setting for a resolved file configuration.
#[derive(Debug, Clone)]
pub(crate) struct JsRuleSetting {
    pub name: String,
    pub primary: Option<serde_json::Value>,
    pub secondary: Option<serde_json::Map<String, serde_json::Value>>,
    pub severity: Severity,
    pub fix_disabled: bool,
    pub custom_message: Option<JsMessageOverride>,
    pub url: Option<Arc<str>>,
}

/// Effective run options for one file.
#[derive(Debug, Clone, Default)]
pub struct LintOptions {
    pub ignore_disables: bool,
    /// `quiet` from the config/override; a rule warning is dropped when true.
    pub quiet: bool,
    /// `fix` from the config/override; `true` fixes in strict mode unless a CLI/API
    /// `--fix[=lax|strict]` option overrides it.
    pub fix: bool,
    pub report_needless_disables: Option<DisableReportSetting>,
    pub report_invalid_scope_disables: Option<DisableReportSetting>,
    pub report_descriptionless_disables: Option<DisableReportSetting>,
    pub report_unscoped_disables: Option<DisableReportSetting>,
    pub compute_edit_info: bool,
    /// Follow local stylesheet imports as reference sources for project-aware rules.
    pub project_analysis: bool,
    pub configuration_comment: Option<String>,
    /// Collect per-rule execution timings for `--debug=timings`.
    pub collect_timings: bool,
    /// `languageOptions`, exposed to rules through `LintContext::language`.
    pub language: LanguageOptions,
    /// Parsed `referenceFiles`, exposed to rules through `LintContext::reference_roots`.
    pub(crate) reference_roots: Option<Arc<ReferenceRoots>>,
    /// Host placement when this stylesheet is a section of embedded markup.
    pub(crate) embedded: Option<EmbeddedInfo>,
    /// Native JavaScript plugin modules from `jsPlugins` (empty for plugin-free runs).
    pub(crate) js_plugins: Arc<[JsPluginSpec]>,
    /// Enabled rules with their resolved universal settings; the plugin host filters
    /// this list to the rules contributed by the configured plugins.
    pub(crate) js_rules: Arc<[JsRuleSetting]>,
}

/// Rule names the disable-comment reports need, computed once per resolved config.
#[derive(Debug, Default, Clone)]
pub struct DisableScope {
    enabled: FxHashSet<String>,
    report_disables: FxHashSet<String>,
}

impl DisableScope {
    /// `enabled`: every configured rule. `report_disables`: rules with `reportDisables: true`.
    #[must_use]
    pub fn new(enabled: FxHashSet<String>, report_disables: FxHashSet<String>) -> Self {
        Self {
            enabled,
            report_disables,
        }
    }

    /// Whether `rule` is enabled in the config.
    pub(crate) fn is_enabled(&self, rule: &str) -> bool {
        self.enabled.contains(rule)
    }

    /// Whether `reportDisables` is on for `rule`.
    pub(crate) fn reports_disables(&self, rule: &str) -> bool {
        self.report_disables.contains(rule)
    }
}

fn lower(text: &str) -> Cow<'_, str> {
    text.cow_to_ascii_lowercase()
}

/// Custom at-rule under `languageOptions.syntax.atRules[name]`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct AtRuleSyntaxDescriptor {
    /// Optional documentation string from Stylelint's syntax definition; not used by rules.
    #[serde(default)]
    pub comment: Option<String>,
    /// Prelude syntax definition.
    pub prelude: Option<String>,
    /// Allowed descriptors and their grammars (names lower-cased on load).
    pub descriptors: FxHashMap<String, String>,
}

/// Compiled at-rule syntax definitions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct CompiledAtRuleSyntax {
    pub(crate) prelude: Option<Grammar>,
    pub(crate) descriptors: FxHashMap<String, Grammar>,
}

/// Validated, compiled forms of the raw `languageOptions.syntax` grammars.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct CompiledSyntax {
    pub(crate) types: FxHashMap<String, Grammar>,
    pub(crate) properties: FxHashMap<String, Grammar>,
    pub(crate) extending_properties: FxHashSet<String>,
    pub(crate) at_rules: FxHashMap<String, CompiledAtRuleSyntax>,
}

/// `languageOptions.syntax`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyntaxOptions {
    /// Keys lower-cased, without a leading `@`.
    pub at_rules: FxHashMap<String, AtRuleSyntaxDescriptor>,
    /// Lower-cased.
    pub css_wide_keywords: FxHashSet<String>,
    /// Keys lower-cased.
    pub properties: FxHashMap<String, String>,
    /// Kept as written.
    pub types: FxHashMap<String, String>,
    /// `category -> units`, both lower-cased and trimmed.
    pub units: FxHashMap<String, Vec<String>>,
    /// Union of all categories, for O(1) lookup.
    pub all_custom_units: FxHashSet<String>,
    /// Compiled and validated grammar definitions.
    pub(crate) compiled: CompiledSyntax,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
struct RawSyntaxOptions {
    at_rules: FxHashMap<String, AtRuleSyntaxDescriptor>,
    css_wide_keywords: Vec<String>,
    properties: FxHashMap<String, String>,
    types: FxHashMap<String, String>,
    units: FxHashMap<String, OneOrMany<String>>,
}

impl<'de> Deserialize<'de> for SyntaxOptions {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = RawSyntaxOptions::deserialize(deserializer)?;
        let mut out = Self::default();
        for (name, descriptor) in raw.at_rules {
            let descriptors = descriptor
                .descriptors
                .into_iter()
                .map(|(key, grammar)| (key.cow_to_ascii_lowercase().into_owned(), grammar))
                .collect();
            out.at_rules.insert(
                name.trim_start_matches('@')
                    .cow_to_ascii_lowercase()
                    .into_owned(),
                AtRuleSyntaxDescriptor {
                    comment: descriptor.comment,
                    prelude: descriptor.prelude,
                    descriptors,
                },
            );
        }
        for keyword in raw.css_wide_keywords {
            out.css_wide_keywords
                .insert(keyword.cow_to_ascii_lowercase().into_owned());
        }
        for (property, grammar) in raw.properties {
            out.properties
                .insert(property.cow_to_ascii_lowercase().into_owned(), grammar);
        }
        out.types = raw.types;
        for (category, units) in raw.units {
            let mut normalized = Vec::with_capacity(units.len());
            for unit in units.into_vec() {
                let unit = unit.trim().cow_to_ascii_lowercase().into_owned();
                if unit.is_empty() {
                    continue;
                }
                out.all_custom_units.insert(unit.clone());
                normalized.push(unit);
            }
            out.units
                .insert(category.cow_to_ascii_lowercase().into_owned(), normalized);
        }
        out.compiled = compile_syntax_options(&out).map_err(D::Error::custom)?;
        Ok(out)
    }
}

fn compile_syntax_options(options: &SyntaxOptions) -> Result<CompiledSyntax, String> {
    let mut compiled = CompiledSyntax::default();
    for (name, grammar) in &options.types {
        let parsed = Grammar::parse(grammar).map_err(|error| {
            format!("invalid languageOptions.syntax.types.{name} grammar: {error}")
        })?;
        compiled.types.insert(name.clone(), parsed);
    }
    for (property, grammar) in &options.properties {
        let (parsed, extends) = Grammar::parse_property(grammar).map_err(|error| {
            format!("invalid languageOptions.syntax.properties.{property} grammar: {error}")
        })?;
        compiled.properties.insert(property.clone(), parsed);
        if extends {
            compiled.extending_properties.insert(property.clone());
        }
    }
    for (at_rule, descriptor) in &options.at_rules {
        let mut compiled_rule = CompiledAtRuleSyntax::default();
        if let Some(prelude) = &descriptor.prelude {
            compiled_rule.prelude = Some(Grammar::parse(prelude).map_err(|error| {
                format!("invalid languageOptions.syntax.atRules.{at_rule}.prelude grammar: {error}")
            })?);
        }
        for (name, grammar) in &descriptor.descriptors {
            let parsed = Grammar::parse(grammar).map_err(|error| {
                format!(
                    "invalid languageOptions.syntax.atRules.{at_rule}.descriptors.{name} grammar: {error}"
                )
            })?;
            compiled_rule.descriptors.insert(name.clone(), parsed);
        }
        compiled.at_rules.insert(at_rule.clone(), compiled_rule);
    }
    Ok(compiled)
}

/// `languageOptions.directionality`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct DirectionalityOptions {
    /// Block flow direction, e.g. `"top-to-bottom"`.
    pub block: Option<String>,
    /// Inline flow direction, `"left-to-right"` or `"right-to-left"`.
    pub inline: Option<String>,
}

/// `languageOptions`. Syntax additions merge across extended configs and overrides.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct LanguageOptions {
    pub syntax: SyntaxOptions,
    pub directionality: DirectionalityOptions,
}

impl LanguageOptions {
    /// Merges `higher` onto `self`: syntax additions accumulate and `higher` wins on
    /// conflicting keys. Overrides and configs that extend a preset can add project
    /// definitions without dropping the preset's syntax.
    pub(crate) fn merge(&mut self, higher: &Self) {
        for (name, rule) in &higher.syntax.at_rules {
            if let Some(existing) = self.syntax.at_rules.get_mut(name) {
                if rule.comment.is_some() {
                    existing.comment.clone_from(&rule.comment);
                }
                if rule.prelude.is_some() {
                    existing.prelude.clone_from(&rule.prelude);
                }
                for (key, grammar) in &rule.descriptors {
                    existing.descriptors.insert(key.clone(), grammar.clone());
                }
            } else {
                self.syntax.at_rules.insert(name.clone(), rule.clone());
            }
        }
        self.syntax
            .css_wide_keywords
            .extend(higher.syntax.css_wide_keywords.iter().cloned());
        self.syntax.properties.extend(
            higher
                .syntax
                .properties
                .iter()
                .map(|(k, v)| (k.clone(), v.clone())),
        );
        self.syntax.types.extend(
            higher
                .syntax
                .types
                .iter()
                .map(|(k, v)| (k.clone(), v.clone())),
        );
        for (category, units) in &higher.syntax.units {
            let entry = self.syntax.units.entry(category.clone()).or_default();
            for unit in units {
                if !entry.contains(unit) {
                    entry.push(unit.clone());
                }
            }
        }
        self.syntax
            .all_custom_units
            .extend(higher.syntax.all_custom_units.iter().cloned());

        self.syntax.compiled.types.extend(
            higher
                .syntax
                .compiled
                .types
                .iter()
                .map(|(k, v)| (k.clone(), v.clone())),
        );
        self.syntax.compiled.properties.extend(
            higher
                .syntax
                .compiled
                .properties
                .iter()
                .map(|(k, v)| (k.clone(), v.clone())),
        );
        for name in higher.syntax.compiled.properties.keys() {
            if higher.syntax.compiled.extending_properties.contains(name) {
                self.syntax
                    .compiled
                    .extending_properties
                    .insert(name.clone());
            } else {
                self.syntax.compiled.extending_properties.remove(name);
            }
        }
        for (name, rule) in &higher.syntax.compiled.at_rules {
            if let Some(existing) = self.syntax.compiled.at_rules.get_mut(name) {
                if rule.prelude.is_some() {
                    existing.prelude.clone_from(&rule.prelude);
                }
                for (key, grammar) in &rule.descriptors {
                    existing.descriptors.insert(key.clone(), grammar.clone());
                }
            } else {
                self.syntax
                    .compiled
                    .at_rules
                    .insert(name.clone(), rule.clone());
            }
        }

        if higher.directionality.block.is_some() {
            self.directionality
                .block
                .clone_from(&higher.directionality.block);
        }
        if higher.directionality.inline.is_some() {
            self.directionality
                .inline
                .clone_from(&higher.directionality.inline);
        }
    }

    /// Whether `name` (with or without a leading `@`) is a custom at-rule.
    #[must_use]
    pub fn is_custom_at_rule(&self, name: &str) -> bool {
        let at_rules = &self.syntax.at_rules;
        !at_rules.is_empty() && at_rules.contains_key(&*lower(name.trim_start_matches('@')))
    }

    /// Whether `name` (with or without a leading `@`) is a custom at-rule with at
    /// least one declared descriptor.
    #[must_use]
    pub fn is_custom_at_rule_with_descriptors(&self, name: &str) -> bool {
        let at_rules = &self.syntax.at_rules;
        !at_rules.is_empty()
            && at_rules
                .get(&*lower(name.trim_start_matches('@')))
                .is_some_and(|at| !at.descriptors.is_empty())
    }

    /// Whether `descriptor` is declared for the custom at-rule `at_rule`.
    #[must_use]
    pub fn is_custom_at_rule_descriptor(&self, at_rule: &str, descriptor: &str) -> bool {
        let at_rules = &self.syntax.at_rules;
        if at_rules.is_empty() {
            return false;
        }
        at_rules
            .get(&*lower(at_rule.trim_start_matches('@')))
            .is_some_and(|at| at.descriptors.contains_key(&*lower(descriptor)))
    }

    /// Whether `keyword` is a custom CSS-wide keyword.
    #[must_use]
    pub fn is_custom_css_wide_keyword(&self, keyword: &str) -> bool {
        let set = &self.syntax.css_wide_keywords;
        !set.is_empty() && set.contains(&*lower(keyword))
    }

    /// Whether `property` is a custom property name.
    #[must_use]
    pub fn is_custom_property_name(&self, property: &str) -> bool {
        let map = &self.syntax.properties;
        !map.is_empty() && map.contains_key(&*lower(property))
    }

    /// The custom grammar for `property`, if `languageOptions.syntax.properties`
    /// defines one. A grammar starting with `|` extends the default grammar.
    #[must_use]
    pub fn property_grammar(&self, property: &str) -> Option<&str> {
        self.syntax
            .properties
            .get(&*lower(property))
            .map(String::as_str)
    }

    /// The compiled custom grammar for `property` and whether it extends the
    /// default property grammar.
    #[must_use]
    pub(crate) fn compiled_property_grammar(&self, property: &str) -> Option<(&Grammar, bool)> {
        let key = lower(property);
        let grammar = self.syntax.compiled.properties.get(key.as_ref())?;
        let extends = self
            .syntax
            .compiled
            .extending_properties
            .contains(key.as_ref());
        Some((grammar, extends))
    }

    /// Whether `unit` is a custom unit of any category.
    #[must_use]
    pub fn is_custom_unit(&self, unit: &str) -> bool {
        let set = &self.syntax.all_custom_units;
        !set.is_empty() && set.contains(&*lower(unit))
    }
}

/// What a CLI rule filter does to its matching rules.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuleOverrideAction {
    /// Disable the rule (like a `null` rule setting).
    Allow,
    /// Enable the rule with `warning` severity.
    Warn,
    /// Enable the rule with `error` severity.
    Deny,
}

/// One ordered CLI rule filter (`-A`, `-W` or `-D`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuleOverride {
    pub action: RuleOverrideAction,
    /// `all`, a category name, or a rule name (including configured aliases).
    pub target: String,
}

/// A partial set of lint options: `None` leaves the current value alone. Patches are
/// applied in order and later ones win.
#[derive(Clone, Debug, Default)]
pub struct LintPatch {
    pub ignore_disables: Option<bool>,
    pub quiet: Option<bool>,
    pub fix: Option<bool>,
    pub report_needless_disables: Option<DisableReportSetting>,
    pub report_invalid_scope_disables: Option<DisableReportSetting>,
    pub report_descriptionless_disables: Option<DisableReportSetting>,
    pub report_unscoped_disables: Option<DisableReportSetting>,
    /// CLI severity override for every enabled `report*Disables` setting. Applied after
    /// the report settings above, so it wins over config, `defaultSeverity` and a CLI
    /// report flag, while preserving each setting's `enabled` and `except` values.
    pub report_disable_severity: Option<Severity>,
    pub compute_edit_info: Option<bool>,
    pub project_analysis: Option<bool>,
    pub configuration_comment: Option<String>,
    pub rule_overrides: Vec<RuleOverride>,
}

impl LintPatch {
    pub(crate) fn apply(&self, options: &mut LintOptions) {
        // Exhaustive on purpose: a new field that is not handled here fails to compile.
        let Self {
            ignore_disables,
            quiet,
            fix,
            report_needless_disables,
            report_invalid_scope_disables,
            report_descriptionless_disables,
            report_unscoped_disables,
            report_disable_severity,
            compute_edit_info,
            project_analysis,
            configuration_comment,
            rule_overrides: _,
        } = self;
        if let Some(value) = ignore_disables {
            options.ignore_disables = *value;
        }
        if let Some(value) = quiet {
            options.quiet = *value;
        }
        if let Some(value) = fix {
            options.fix = *value;
        }
        if let Some(value) = compute_edit_info {
            options.compute_edit_info = *value;
        }
        if let Some(value) = project_analysis {
            options.project_analysis = *value;
        }
        if let Some(comment) = configuration_comment {
            options.configuration_comment = Some(comment.clone());
        }
        assign_if_set(
            &mut options.report_needless_disables,
            report_needless_disables.as_ref(),
        );
        assign_if_set(
            &mut options.report_invalid_scope_disables,
            report_invalid_scope_disables.as_ref(),
        );
        assign_if_set(
            &mut options.report_descriptionless_disables,
            report_descriptionless_disables.as_ref(),
        );
        assign_if_set(
            &mut options.report_unscoped_disables,
            report_unscoped_disables.as_ref(),
        );
        if let Some(severity) = report_disable_severity {
            for slot in [
                &mut options.report_needless_disables,
                &mut options.report_invalid_scope_disables,
                &mut options.report_descriptionless_disables,
                &mut options.report_unscoped_disables,
            ] {
                if let Some(setting) = slot.as_mut() {
                    setting.severity = Some(*severity);
                }
            }
        }
    }
}

fn assign_if_set(slot: &mut Option<DisableReportSetting>, patch: Option<&DisableReportSetting>) {
    if let Some(setting) = patch {
        *slot = Some(setting.clone());
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn setting(except: &[&str]) -> DisableReportSetting {
        DisableReportSetting {
            except: except
                .iter()
                .map(|pattern| Matcher::parse(pattern).unwrap())
                .collect(),
            ..DisableReportSetting::default()
        }
    }

    #[test]
    fn except_matches_literals_and_regular_expressions() {
        let s = setting(&["color-hex-length", "/^at-rule-/"]);
        assert!(s.excepts("color-hex-length"));
        assert!(s.excepts("at-rule-no-unknown"));
        assert!(!s.excepts("block-no-empty"));
        assert!(!s.excepts("Color-Hex-Length"));
    }

    #[test]
    fn an_empty_except_list_excepts_nothing() {
        assert!(!setting(&[]).excepts("any-rule"));
    }

    #[test]
    fn a_setting_defaults_to_off_with_inherited_severity() {
        let s = DisableReportSetting::default();
        assert!(!s.enabled);
        assert_eq!(s.severity, None);
        assert_eq!(s.severity(), Severity::Error);
    }

    #[test]
    fn default_lint_options_are_inert() {
        let options = LintOptions::default();
        assert!(!options.ignore_disables && !options.compute_edit_info);
        assert!(!options.project_analysis);
        assert!(options.configuration_comment.is_none());
        assert!(options.report_needless_disables.is_none());
        assert!(options.report_invalid_scope_disables.is_none());
        assert!(options.report_descriptionless_disables.is_none());
        assert!(options.report_unscoped_disables.is_none());
        assert_eq!(options.language, LanguageOptions::default());
    }

    #[test]
    fn scope_lookups() {
        let scope = DisableScope::new(
            ["a".to_owned(), "b".to_owned()].into_iter().collect(),
            std::iter::once("a".to_owned()).collect(),
        );
        assert!(scope.is_enabled("b") && !scope.is_enabled("c"));
        assert!(scope.reports_disables("a") && !scope.reports_disables("b"));
    }

    #[test]
    fn the_default_scope_knows_no_rules() {
        let scope = DisableScope::default();
        assert!(!scope.is_enabled("a") && !scope.reports_disables("a"));
    }
}

#[cfg(test)]
mod language_tests {
    use super::*;
    use serde_json::{Value, json};

    fn parse(value: Value) -> LanguageOptions {
        serde_json::from_value(value).expect("valid languageOptions")
    }

    fn rejects(value: Value) -> bool {
        serde_json::from_value::<LanguageOptions>(value).is_err()
    }

    #[test]
    fn lower_borrows_unless_there_is_something_to_lower() {
        assert!(matches!(lower("custom-unit"), Cow::Borrowed(_)));
        assert!(matches!(lower(""), Cow::Borrowed(_)));
        assert!(matches!(lower("Custom"), Cow::Owned(ref s) if s == "custom"));
    }

    #[test]
    fn deserializes_and_normalizes() {
        let lang = parse(json!({
            "syntax": {
                "atRules": {
                    "custom-at": {
                        "comment": "documentation only",
                        "prelude": "<custom-ident>",
                        "descriptors": { "custom-desc": "<length>" }
                    }
                },
                "cssWideKeywords": ["custom-global"],
                "properties": { "custom-prop": "<color>" },
                "units": { "length": [" rpx ", "upx"] }
            },
            "directionality": { "block": "top-to-bottom", "inline": "left-to-right" }
        }));
        assert!(lang.is_custom_at_rule("custom-at"));
        assert!(lang.is_custom_at_rule("@CUSTOM-AT"));
        assert!(lang.is_custom_at_rule_descriptor("custom-at", "Custom-Desc"));
        assert!(!lang.is_custom_at_rule_descriptor("custom-at", "other"));
        assert!(lang.is_custom_css_wide_keyword("CUSTOM-GLOBAL"));
        assert!(lang.is_custom_property_name("Custom-Prop"));
        assert!(lang.is_custom_unit("rpx"));
        assert!(lang.is_custom_unit("UPX"));
        assert_eq!(lang.directionality.inline.as_deref(), Some("left-to-right"));
        assert_eq!(
            lang.syntax.at_rules["custom-at"].comment.as_deref(),
            Some("documentation only")
        );
    }

    #[test]
    fn language_option_keys_are_lower_cased_differs_from_stylelint() {
        // D14: Stylelint does not normalise these keys; oxstyle lower-cases them.
        let lang = parse(json!({"syntax": {
            "atRules": {"@Custom": {}},
            "cssWideKeywords": ["Custom-Global"],
            "properties": {"Custom-Prop": "<color>"},
            "units": {"Length": ["RPX"]}
        }}));
        assert!(lang.syntax.at_rules.contains_key("custom"));
        assert!(lang.syntax.css_wide_keywords.contains("custom-global"));
        assert!(lang.syntax.properties.contains_key("custom-prop"));
        assert!(lang.syntax.units.contains_key("length"));
    }

    #[test]
    fn at_rule_names_are_stored_lower_cased_without_the_at_sign() {
        let lang = parse(json!({"syntax": {"atRules": {"@Custom-At": {}}}}));
        assert!(lang.syntax.at_rules.contains_key("custom-at"));
        assert!(lang.is_custom_at_rule("custom-at"));
        assert!(lang.is_custom_at_rule("@custom-at"));
        assert!(!lang.is_custom_at_rule("custom"));
        assert!(!lang.is_custom_at_rule(""));
    }

    #[test]
    fn descriptors_belong_to_their_own_at_rule() {
        let lang = parse(json!({"syntax": {"atRules": {
            "one": {"descriptors": {"Alpha": "<length>"}},
            "two": {}
        }}}));
        assert!(lang.is_custom_at_rule_descriptor("@ONE", "alpha"));
        assert!(!lang.is_custom_at_rule_descriptor("two", "alpha"));
        assert!(!lang.is_custom_at_rule_descriptor("missing", "alpha"));
        assert!(lang.is_custom_at_rule_with_descriptors("@ONE"));
        assert!(!lang.is_custom_at_rule_with_descriptors("two"));
        assert!(!lang.is_custom_at_rule_with_descriptors("missing"));
    }

    #[test]
    fn units_accept_a_string_or_an_array_and_drop_blank_entries() {
        let lang = parse(json!({"syntax": {"units": {
            "Length": "RPX",
            "angle": ["TWIST", "  ", ""]
        }}}));
        assert!(lang.is_custom_unit("rpx"));
        assert!(lang.is_custom_unit("Twist"));
        assert!(!lang.is_custom_unit(""));
        assert_eq!(lang.syntax.units["length"], ["rpx"]);
        assert_eq!(lang.syntax.units["angle"], ["twist"]);
    }

    #[test]
    fn custom_units_are_the_union_of_every_category() {
        let lang = parse(json!({"syntax": {"units": {
            "length": ["rpx"],
            "resolution": ["ppu"]
        }}}));
        assert_eq!(lang.syntax.all_custom_units.len(), 2);
        assert!(lang.is_custom_unit("rpx") && lang.is_custom_unit("ppu"));
        assert!(!lang.is_custom_unit("px"));
    }

    #[test]
    fn keywords_and_properties_are_lower_cased_and_types_are_kept_as_written() {
        let lang = parse(json!({"syntax": {
            "cssWideKeywords": ["Custom-Global"],
            "properties": {"Custom-Prop": "<color>"},
            "types": {"MyType": "<length>"}
        }}));
        assert!(lang.is_custom_css_wide_keyword("custom-global"));
        assert!(lang.is_custom_property_name("CUSTOM-PROP"));
        assert!(!lang.is_custom_property_name("other"));
        assert_eq!(lang.syntax.types["MyType"], "<length>");
    }

    #[test]
    fn an_empty_object_is_the_default() {
        assert_eq!(parse(json!({})), LanguageOptions::default());
        assert_eq!(parse(json!({"syntax": {}})), LanguageOptions::default());
    }

    #[test]
    fn unknown_keys_are_rejected_at_every_level() {
        assert!(rejects(json!({"sytnax": {}})));
        assert!(rejects(json!({"syntax": {"unit": {}}})));
        assert!(rejects(
            json!({"syntax": {"atRules": {"a": {"prelud": "x"}}}})
        ));
        assert!(rejects(json!({"directionality": {"blok": "x"}})));
    }

    #[test]
    fn values_of_the_wrong_type_are_rejected() {
        assert!(rejects(json!({"syntax": {"cssWideKeywords": "x"}})));
        assert!(rejects(json!({"syntax": {"properties": {"a": 1}}})));
        assert!(rejects(json!({"syntax": "none"})));
    }

    #[test]
    fn empty_options_match_nothing() {
        let lang = LanguageOptions::default();
        assert!(!lang.is_custom_unit("px"));
        assert!(!lang.is_custom_at_rule("@x"));
        assert!(!lang.is_custom_at_rule_with_descriptors("@x"));
        assert!(!lang.is_custom_at_rule_descriptor("x", "y"));
        assert!(!lang.is_custom_css_wide_keyword("initial"));
        assert!(!lang.is_custom_property_name("--x"));
    }

    #[test]
    fn merge_accumulates_syntax_additions_and_higher_wins_conflicts() {
        let mut base = parse(json!({
            "syntax": {
                "atRules": {
                    "theme": { "prelude": "inline" },
                    "custom-at": {
                        "prelude": "<string>",
                        "descriptors": { "one": "<number>" }
                    }
                },
                "cssWideKeywords": ["base-keyword"],
                "properties": { "color": "<color>", "base-prop": "<length>" },
                "types": { "base-type": "<number>", "shared-type": "<number>" },
                "units": { "length": ["rpx"] }
            },
            "directionality": { "block": "top-to-bottom", "inline": "left-to-right" }
        }));
        let higher = parse(json!({
            "syntax": {
                "atRules": {
                    "theme": { "prelude": "inline | static" },
                    "custom-at": { "descriptors": { "two": "<color>" } },
                    "override-at": { "prelude": "<any-value>" }
                },
                "cssWideKeywords": ["higher-keyword"],
                "properties": { "shared-type": "<color>" },
                "types": { "shared-type": "<length>", "higher-type": "<string>" },
                "units": { "length": ["rpx", "upx"], "angle": ["turnx"] }
            },
            "directionality": { "block": "left-to-right", "inline": "top-to-bottom" }
        }));
        base.merge(&higher);

        assert_eq!(
            base.syntax.at_rules["theme"].prelude.as_deref(),
            Some("inline | static")
        );
        assert_eq!(
            base.syntax.at_rules["custom-at"].prelude.as_deref(),
            Some("<string>")
        );
        assert_eq!(base.syntax.at_rules["custom-at"].descriptors.len(), 2);
        assert_eq!(
            base.syntax.at_rules["override-at"].prelude.as_deref(),
            Some("<any-value>")
        );
        assert!(base.is_custom_css_wide_keyword("base-keyword"));
        assert!(base.is_custom_css_wide_keyword("higher-keyword"));
        assert_eq!(base.syntax.properties["shared-type"], "<color>");
        assert_eq!(base.syntax.types["shared-type"], "<length>");
        assert_eq!(base.syntax.units["length"], ["rpx", "upx"]);
        assert!(base.is_custom_unit("upx") && base.is_custom_unit("turnx"));
        assert_eq!(base.directionality.block.as_deref(), Some("left-to-right"));
        assert_eq!(base.directionality.inline.as_deref(), Some("top-to-bottom"));
        assert!(base.syntax.compiled.types.contains_key("higher-type"));
        assert!(
            base.syntax
                .compiled
                .at_rules
                .get("theme")
                .and_then(|rule| rule.prelude.as_ref())
                .is_some()
        );
    }

    #[test]
    fn compiles_valid_and_rejects_malformed_grammar_definitions() {
        let lang = parse(json!({"syntax": {
            "types": {
                "--alpha()": "--alpha( <color> / <percentage> )",
                "tailwindcss-color": "<color> | <--alpha()>"
            },
            "properties": {
                "color": "<tailwindcss-color>",
                "top": "| <--alpha()>"
            },
            "atRules": {
                "source": { "prelude": "not? [ <string> | inline( <string> ) ]" },
                "apply": {
                    "prelude": "<any-value>+",
                    "descriptors": { "foo": "<number> <length>?" }
                }
            }
        }}));
        assert!(lang.syntax.compiled.types.contains_key("tailwindcss-color"));
        assert!(lang.syntax.compiled.properties.contains_key("color"));
        assert!(lang.syntax.compiled.extending_properties.contains("top"));
        assert!(
            lang.syntax
                .compiled
                .at_rules
                .get("source")
                .is_some_and(|at_rule| at_rule.prelude.is_some())
        );

        for (syntax, expected) in [
            (
                json!({"types": {"broken": "<color"}}),
                "languageOptions.syntax.types.broken",
            ),
            (
                json!({"properties": {"color": "red |"}}),
                "languageOptions.syntax.properties.color",
            ),
            (
                json!({"properties": {"color": "|"}}),
                "languageOptions.syntax.properties.color",
            ),
            (
                json!({"atRules": {"source": {"prelude": "[ <string>"}}}),
                "languageOptions.syntax.atRules.source.prelude",
            ),
            (
                json!({"atRules": {"source": {"descriptors": {"foo": "a {1,2}"}}}}),
                "languageOptions.syntax.atRules.source.descriptors.foo",
            ),
        ] {
            let result = serde_json::from_value::<LanguageOptions>(json!({"syntax": syntax}));
            let error = result.expect_err("malformed grammar must fail").to_string();
            assert!(error.contains(expected), "{error}");
        }
    }
}

#[cfg(test)]
mod patch_tests {
    use super::*;

    fn report(enabled: bool) -> DisableReportSetting {
        DisableReportSetting {
            enabled,
            ..DisableReportSetting::default()
        }
    }

    type FieldReader = fn(&LintOptions) -> Option<bool>;

    #[test]
    fn only_set_fields_are_applied() {
        let mut options = LintOptions::default();
        let compute_before = options.compute_edit_info;
        let patch = LintPatch {
            ignore_disables: Some(true),
            ..LintPatch::default()
        };
        patch.apply(&mut options);
        assert!(options.ignore_disables);
        assert_eq!(options.compute_edit_info, compute_before);
    }

    #[test]
    fn empty_patch_keeps_every_existing_value() {
        let base = LintOptions::default();
        let mut options = LintOptions {
            ignore_disables: !base.ignore_disables,
            compute_edit_info: !base.compute_edit_info,
            configuration_comment: Some("base".into()),
            report_needless_disables: Some(report(true)),
            report_invalid_scope_disables: Some(report(true)),
            report_descriptionless_disables: Some(report(true)),
            report_unscoped_disables: Some(report(true)),
            ..base
        };
        let before = (options.ignore_disables, options.compute_edit_info);
        LintPatch::default().apply(&mut options);
        assert_eq!((options.ignore_disables, options.compute_edit_info), before);
        assert_eq!(options.configuration_comment.as_deref(), Some("base"));
        assert!(options.report_needless_disables.is_some());
        assert!(options.report_invalid_scope_disables.is_some());
        assert!(options.report_descriptionless_disables.is_some());
        assert!(options.report_unscoped_disables.is_some());
    }

    #[test]
    fn each_report_field_is_patched_independently() {
        let cases: [(LintPatch, FieldReader); 4] = [
            (
                LintPatch {
                    report_needless_disables: Some(report(true)),
                    ..LintPatch::default()
                },
                |o| o.report_needless_disables.as_ref().map(|s| s.enabled),
            ),
            (
                LintPatch {
                    report_invalid_scope_disables: Some(report(true)),
                    ..LintPatch::default()
                },
                |o| o.report_invalid_scope_disables.as_ref().map(|s| s.enabled),
            ),
            (
                LintPatch {
                    report_descriptionless_disables: Some(report(true)),
                    ..LintPatch::default()
                },
                |o| {
                    o.report_descriptionless_disables
                        .as_ref()
                        .map(|s| s.enabled)
                },
            ),
            (
                LintPatch {
                    report_unscoped_disables: Some(report(true)),
                    ..LintPatch::default()
                },
                |o| o.report_unscoped_disables.as_ref().map(|s| s.enabled),
            ),
        ];
        for (patched, (patch, _)) in cases.iter().enumerate() {
            let mut options = LintOptions::default();
            patch.apply(&mut options);
            for (field, (_, read)) in cases.iter().enumerate() {
                let expected = (field == patched).then_some(true);
                assert_eq!(read(&options), expected, "patch {patched}, field {field}");
            }
        }
    }

    #[test]
    fn a_patch_can_switch_a_report_off() {
        let mut options = LintOptions {
            report_needless_disables: Some(report(true)),
            ..LintOptions::default()
        };
        let patch = LintPatch {
            report_needless_disables: Some(report(false)),
            ..LintPatch::default()
        };
        patch.apply(&mut options);
        assert_eq!(
            options.report_needless_disables.as_ref().map(|s| s.enabled),
            Some(false)
        );
    }

    #[test]
    fn later_patches_win() {
        let mut options = LintOptions::default();
        let config = LintPatch {
            ignore_disables: Some(false),
            configuration_comment: Some("config".into()),
            ..LintPatch::default()
        };
        let cli = LintPatch {
            ignore_disables: Some(true),
            ..LintPatch::default()
        };
        config.apply(&mut options);
        cli.apply(&mut options);
        assert!(options.ignore_disables);
        // The CLI patch did not mention the comment, so the config's value stays.
        assert_eq!(options.configuration_comment.as_deref(), Some("config"));
    }

    #[test]
    fn configuration_comment_is_copied() {
        let mut options = LintOptions::default();
        let patch = LintPatch {
            configuration_comment: Some("oxstyle".into()),
            ..LintPatch::default()
        };
        patch.apply(&mut options);
        assert_eq!(options.configuration_comment.as_deref(), Some("oxstyle"));
    }

    #[test]
    fn a_severity_override_applies_to_configured_and_patched_reports_only() {
        let configured = |enabled: bool, severity: Option<Severity>| DisableReportSetting {
            enabled,
            severity,
            ..DisableReportSetting::default()
        };
        let mut options = LintOptions {
            report_needless_disables: Some(configured(true, Some(Severity::Warning))),
            report_invalid_scope_disables: Some(configured(false, None)),
            ..LintOptions::default()
        };
        let patch = LintPatch {
            report_descriptionless_disables: Some(report(true)),
            report_disable_severity: Some(Severity::Error),
            ..LintPatch::default()
        };
        patch.apply(&mut options);

        let needless = options
            .report_needless_disables
            .as_ref()
            .expect("configured needless setting stays");
        assert!(needless.enabled);
        assert_eq!(needless.severity(), Severity::Error);

        let invalid_scope = options
            .report_invalid_scope_disables
            .as_ref()
            .expect("configured invalid-scope setting stays");
        assert!(!invalid_scope.enabled);
        assert_eq!(invalid_scope.severity(), Severity::Error);

        let descriptionless = options
            .report_descriptionless_disables
            .as_ref()
            .expect("patched descriptionless setting is created");
        assert!(descriptionless.enabled);
        assert_eq!(descriptionless.severity(), Severity::Error);

        assert!(options.report_unscoped_disables.is_none());
    }

    #[test]
    fn a_severity_override_without_report_patches_enables_nothing() {
        let mut options = LintOptions::default();
        let patch = LintPatch {
            report_disable_severity: Some(Severity::Warning),
            ..LintPatch::default()
        };
        patch.apply(&mut options);
        assert!(options.report_needless_disables.is_none());
        assert!(options.report_invalid_scope_disables.is_none());
        assert!(options.report_descriptionless_disables.is_none());
        assert!(options.report_unscoped_disables.is_none());
    }
}
