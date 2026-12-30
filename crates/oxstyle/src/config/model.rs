//! Configuration data. No parsing or merging logic lives here.

use cow_utils::CowUtils;

use std::{
    collections::BTreeSet,
    error::Error,
    fmt, io,
    path::{Path, PathBuf},
};

use ignore::overrides::Override;
use indexmap::IndexMap;
use serde_json::{Map, Value, json};

use crate::{
    Syntax,
    diagnostic::{DiagnosticCode, DiagnosticLocation, NativeDiagnostic, Remediation, Severity},
    lint::{JsPluginSpec, LanguageOptions, LintOptions, LintPatch},
    rules::{RuleSetting, RuleSettings},
    utils::path::normalize_lexical,
};

/// One `referenceFiles` entry after configuration parsing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReferenceFileEntry {
    /// Glob patterns absolutized against the config directory; `None` for an invalid entry.
    pub(crate) files: Option<Vec<PathBuf>>,
    pub(crate) custom_syntax: Option<String>,
    pub(crate) loader: Option<ReferenceLoader>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ReferenceLoader {
    Name(String),
    Unsupported,
}

/// Opt-in CSS-in-JS extraction from JS/JSX/TS/TSX tagged templates.
///
/// A callee pattern is a dot-separated chain matched against static identifier or
/// non-computed member chains (`css`, `styled.button`, `styled.*`), including the
/// callee chain of a call-wrapped tag such as `styled(Button)`. `*` as a whole
/// segment matches exactly one segment; every other segment is an exact match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CssInJsConfig {
    callees: Vec<CalleePattern>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CalleePattern {
    Segments(Vec<CalleeSegment>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CalleeSegment {
    Literal(String),
    Any,
}

impl CssInJsConfig {
    /// Builds a pattern set from the configured callee strings. Invalid patterns are
    /// rejected by the configuration parser before this is called.
    pub(crate) fn from_patterns(patterns: impl IntoIterator<Item = String>) -> Self {
        let callees = patterns
            .into_iter()
            .map(|pattern| {
                CalleePattern::Segments(
                    pattern
                        .split('.')
                        .map(|segment| {
                            if segment == "*" {
                                CalleeSegment::Any
                            } else {
                                CalleeSegment::Literal(segment.to_owned())
                            }
                        })
                        .collect(),
                )
            })
            .collect();
        Self { callees }
    }

    /// Whether `callee` (root identifier followed by static member names) matches any
    /// configured pattern.
    #[must_use]
    pub fn matches(&self, callee: &[&str]) -> bool {
        self.callees.iter().any(|pattern| match pattern {
            CalleePattern::Segments(segments) => {
                segments.len() == callee.len()
                    && segments
                        .iter()
                        .zip(callee)
                        .all(|(segment, part)| match segment {
                            CalleeSegment::Literal(literal) => literal == part,
                            CalleeSegment::Any => true,
                        })
            }
        })
    }

    /// Whether any callee pattern is configured.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.callees.is_empty()
    }
}

/// A parsed configuration: the enabled rules and the names of the rules set to `null`,
/// everything already validated and split into fields.
pub struct Config {
    pub(super) rules: RuleSettings,
    /// Rules the config sets to `null`. They do not run, but Stylelint keeps them among
    /// the keys of `config.rules`, which `invalidScopeDisables` reads.
    pub(super) null_rules: BTreeSet<String>,
    pub(super) ignore_files: Vec<String>,
    pub(super) overrides: Vec<ConfigOverride>,
    pub(super) base_dir: PathBuf,
    pub(super) language_options: LanguageOptions,
    pub(super) lint: LintOptions,
    pub(super) reference_files: Vec<ReferenceFileEntry>,
    /// Native JavaScript plugin modules from `jsPlugins`.
    pub(super) js_plugins: Vec<JsPluginSpec>,
    /// Built-in syntax selected by `customSyntax`.
    pub(super) custom_syntax: Option<Syntax>,
    /// Opt-in CSS-in-JS template extraction settings.
    pub(super) css_in_js: Option<CssInJsConfig>,
    /// The `defaultSeverity` of the config; `None` when it sets none.
    pub(super) default_severity: Option<Severity>,
    /// Global Stylelint options that can also come from a config file.
    pub(super) formatter: Option<String>,
    pub(super) max_warnings: Option<usize>,
    pub(super) allow_empty_input: Option<bool>,
    pub(super) cache: Option<bool>,
    /// The `validate` property as written; `None` means the default `true`.
    pub(super) validate: Option<bool>,
    /// Serialized source configuration used as the cache key.
    pub(super) fingerprint: String,
    /// The source object, kept in key order for `--print-config` and `resolveConfig`.
    pub(super) print: Map<String, Value>,
    /// The parsed config tree used to apply file-specific overrides and their `extends`.
    pub(super) node: ConfigNode,
}

/// The fields that take part in the `extends`/`overrides` merge for one config.
#[derive(Clone, Debug, Default)]
pub(super) struct ConfigFragment {
    pub(super) rules: IndexMap<String, Option<RuleSetting>>,
    pub(super) language_options: Option<LanguageOptions>,
    pub(super) reference_files: Option<Vec<ReferenceFileEntry>>,
    pub(super) js_plugins: Option<Vec<JsPluginSpec>>,
    pub(super) ignore_files: Option<Vec<String>>,
    pub(super) custom_syntax: Option<Syntax>,
    pub(super) css_in_js: Option<CssInJsConfig>,
    pub(super) lint: LintPatch,
    pub(super) default_severity: Option<Severity>,
}

impl ConfigFragment {
    /// Overlays an extended config: like [`Self::overlay`], but `jsPlugins` lists
    /// concatenate (deduplicated) instead of replacing the earlier config's list.
    pub(super) fn overlay_extends(&mut self, higher: &ConfigFragment) {
        let merged = match (&self.js_plugins, &higher.js_plugins) {
            (None, None) => None,
            (Some(base), None) => Some(base.clone()),
            (None, Some(next)) => Some(next.clone()),
            (Some(base), Some(next)) => {
                let mut merged = base.clone();
                for spec in next {
                    if !merged.contains(spec) {
                        merged.push(spec.clone());
                    }
                }
                Some(merged)
            }
        };
        self.overlay(higher);
        self.js_plugins = merged;
    }

    /// Overlays `higher` onto `self` following Stylelint's `mergeConfigs`.
    pub(super) fn overlay(&mut self, higher: &ConfigFragment) {
        for (name, setting) in &higher.rules {
            self.rules.insert(name.clone(), setting.clone());
        }
        if let Some(higher_language_options) = &higher.language_options {
            match &mut self.language_options {
                Some(language_options) => language_options.merge(higher_language_options),
                None => self.language_options = Some(higher_language_options.clone()),
            }
        }
        if higher.reference_files.is_some() {
            self.reference_files.clone_from(&higher.reference_files);
        }
        if higher.js_plugins.is_some() {
            self.js_plugins.clone_from(&higher.js_plugins);
        }
        if higher.ignore_files.is_some() {
            self.ignore_files.clone_from(&higher.ignore_files);
        }
        if higher.custom_syntax.is_some() {
            self.custom_syntax = higher.custom_syntax;
        }
        if higher.css_in_js.is_some() {
            self.css_in_js.clone_from(&higher.css_in_js);
        }
        if higher.default_severity.is_some() {
            self.default_severity = higher.default_severity;
        }
        overlay_lint(&mut self.lint, &higher.lint);
    }

    /// The fragment contributed by an override's own fields.
    fn from_override(entry: &ConfigOverride) -> Self {
        let mut rules = IndexMap::new();
        for (name, setting) in &entry.rules {
            rules.insert(name.clone(), setting.clone());
        }
        Self {
            rules,
            language_options: entry.language_options.clone(),
            reference_files: entry.reference_files.clone(),
            js_plugins: entry.js_plugins.clone(),
            ignore_files: entry.ignore_files.clone(),
            custom_syntax: entry.custom_syntax,
            css_in_js: entry.css_in_js.clone(),
            lint: entry.lint.clone(),
            default_severity: entry.default_severity,
        }
    }
}

fn overlay_lint(lower: &mut LintPatch, higher: &LintPatch) {
    let LintPatch {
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
    } = higher;
    if ignore_disables.is_some() {
        lower.ignore_disables = *ignore_disables;
    }
    if quiet.is_some() {
        lower.quiet = *quiet;
    }
    if fix.is_some() {
        lower.fix = *fix;
    }
    if compute_edit_info.is_some() {
        lower.compute_edit_info = *compute_edit_info;
    }
    if project_analysis.is_some() {
        lower.project_analysis = *project_analysis;
    }
    if configuration_comment.is_some() {
        lower
            .configuration_comment
            .clone_from(configuration_comment);
    }
    if report_needless_disables.is_some() {
        lower
            .report_needless_disables
            .clone_from(report_needless_disables);
    }
    if report_invalid_scope_disables.is_some() {
        lower
            .report_invalid_scope_disables
            .clone_from(report_invalid_scope_disables);
    }
    if report_descriptionless_disables.is_some() {
        lower
            .report_descriptionless_disables
            .clone_from(report_descriptionless_disables);
    }
    if report_unscoped_disables.is_some() {
        lower
            .report_unscoped_disables
            .clone_from(report_unscoped_disables);
    }
    if report_disable_severity.is_some() {
        lower.report_disable_severity = *report_disable_severity;
    }
}

/// A parsed config node: its own fields, extended configs and overrides.
#[derive(Clone, Default)]
pub(super) struct ConfigNode {
    pub(super) own: ConfigFragment,
    pub(super) ignore_files: Option<Vec<String>>,
    pub(super) formatter: Option<String>,
    pub(super) max_warnings: Option<usize>,
    pub(super) allow_empty_input: Option<bool>,
    pub(super) cache: Option<bool>,
    pub(super) validate: Option<bool>,
    pub(super) extends: Vec<ConfigNode>,
    pub(super) overrides: Vec<ConfigOverride>,
}

impl ConfigNode {
    /// Evaluates this config for a file with the given override-mask. Bit positions
    /// follow the pre-order assigned at parse time.
    pub(super) fn evaluate(&self, mask: u64) -> ConfigFragment {
        let mut own = self.own.clone();
        let mut override_extends: Vec<&ConfigNode> = Vec::new();
        for entry in &self.overrides {
            if (mask >> entry.slot) & 1 == 0 {
                continue;
            }
            own.overlay(&ConfigFragment::from_override(entry));
            for child in &entry.extends {
                override_extends.push(child);
            }
        }

        let mut extended = ConfigFragment::default();
        for child in &self.extends {
            extended.overlay_extends(&child.evaluate(mask));
        }
        for child in override_extends {
            extended.overlay_extends(&child.evaluate(mask));
        }
        extended.overlay(&own);
        extended
    }
}

/// One entry of `overrides[]`. The glob is compiled and the rules are parsed at load time.
#[derive(Clone)]
pub(super) struct ConfigOverride {
    pub(super) matcher: Override,
    /// Bit position in the override mask used by [`ConfigStore`](super::ConfigStore).
    pub(super) slot: usize,
    /// `None` means the rule is switched off in this override.
    pub(super) rules: IndexMap<String, Option<RuleSetting>>,
    pub(super) language_options: Option<LanguageOptions>,
    pub(super) reference_files: Option<Vec<ReferenceFileEntry>>,
    pub(super) js_plugins: Option<Vec<JsPluginSpec>>,
    pub(super) ignore_files: Option<Vec<String>>,
    pub(super) custom_syntax: Option<Syntax>,
    pub(super) css_in_js: Option<CssInJsConfig>,
    pub(super) lint: LintPatch,
    /// The `defaultSeverity` of this override; `None` when it sets none.
    pub(super) default_severity: Option<Severity>,
    /// Configs extended by this override.
    pub(super) extends: Vec<ConfigNode>,
    /// The raw override object without `files`, for `print_value`.
    pub(super) print: Map<String, Value>,
}

impl Config {
    /// The empty configuration: no rules, no overrides, rooted at `base_dir`.
    ///
    /// Performs no I/O; pass an absolute `base_dir`.
    #[must_use]
    pub fn empty(base_dir: PathBuf) -> Self {
        Self {
            rules: RuleSettings::new(),
            null_rules: BTreeSet::new(),
            ignore_files: Vec::new(),
            overrides: Vec::new(),
            base_dir,
            language_options: LanguageOptions::default(),
            lint: LintOptions::default(),
            reference_files: Vec::new(),
            js_plugins: Vec::new(),
            custom_syntax: None,
            css_in_js: None,
            default_severity: None,
            formatter: None,
            max_warnings: None,
            allow_empty_input: None,
            cache: None,
            validate: None,
            fingerprint: String::new(),
            print: Map::new(),
            node: ConfigNode::default(),
        }
    }

    /// `ignoreFiles` globs (relative to [`Config::base_dir`]).
    #[must_use]
    pub fn ignore_files(&self) -> &[String] {
        &self.ignore_files
    }

    /// The effective native plugin list for a rule config path (`rules.x` or
    /// `overrides[i].rules.x`). Top-level overrides replace the base plugin list when they
    /// set `jsPlugins`.
    pub(crate) fn plugin_specs_for_rule_path(&self, path: &str) -> Vec<JsPluginSpec> {
        if let Some(rest) = path.strip_prefix("overrides[") {
            let end = rest.find(']').unwrap_or(0);
            if let Ok(index) = rest[..end].parse::<usize>()
                && let Some(entry) = self.overrides.get(index)
                && let Some(specs) = &entry.js_plugins
            {
                return specs.clone();
            }
        }
        self.js_plugins.clone()
    }

    /// Effective native plugin lists for the base config and each top-level override.
    pub(crate) fn plugin_lists(&self) -> Vec<Vec<JsPluginSpec>> {
        let mut out = vec![self.js_plugins.clone()];
        for entry in &self.overrides {
            let specs = entry
                .js_plugins
                .clone()
                .unwrap_or_else(|| self.js_plugins.clone());
            if !out.contains(&specs) {
                out.push(specs);
            }
        }
        out
    }

    /// Every distinct native plugin spec in the base config and its overrides/extends,
    /// used for cache-key identity and configuration validation.
    pub(crate) fn all_js_plugins(&self) -> Vec<JsPluginSpec> {
        fn collect_node(node: &ConfigNode, out: &mut Vec<JsPluginSpec>) {
            if let Some(specs) = &node.own.js_plugins {
                push_unique(out, specs);
            }
            for entry in &node.overrides {
                if let Some(specs) = &entry.js_plugins {
                    push_unique(out, specs);
                }
                for child in &entry.extends {
                    collect_node(child, out);
                }
            }
            for child in &node.extends {
                collect_node(child, out);
            }
        }
        fn push_unique(out: &mut Vec<JsPluginSpec>, specs: &[JsPluginSpec]) {
            for spec in specs {
                if !out.iter().any(|existing| {
                    existing.raw == spec.raw
                        && existing.path == spec.path
                        && existing.base_dir == spec.base_dir
                }) {
                    out.push(spec.clone());
                }
            }
        }
        let mut out = Vec::new();
        push_unique(&mut out, &self.js_plugins);
        collect_node(&self.node, &mut out);
        out
    }

    /// Every configured rule setting together with its config path, including rules in
    /// overrides and extended configs. Used to validate native plugin rule names and
    /// options after the plugin modules report their descriptors.
    pub(crate) fn all_rule_settings(&self) -> Vec<(String, String, &RuleSetting)> {
        fn collect_node<'a>(
            node: &'a ConfigNode,
            index_path: &str,
            out: &mut Vec<(String, String, &'a RuleSetting)>,
        ) {
            for (name, setting) in &node.own.rules {
                if let Some(setting) = setting {
                    let prefix = if index_path.is_empty() {
                        String::new()
                    } else {
                        format!("{index_path}.")
                    };
                    out.push((format!("{prefix}rules.{name}"), name.clone(), setting));
                }
            }
            for (index, entry) in node.overrides.iter().enumerate() {
                let prefix = if index_path.is_empty() {
                    format!("overrides[{index}]")
                } else {
                    format!("{index_path}.overrides[{index}]")
                };
                for (name, setting) in &entry.rules {
                    if let Some(setting) = setting {
                        out.push((format!("{prefix}.rules.{name}"), name.clone(), setting));
                    }
                }
                for child in &entry.extends {
                    collect_node(child, &prefix, out);
                }
            }
            for child in &node.extends {
                collect_node(child, index_path, out);
            }
        }
        let mut out = Vec::new();
        collect_node(&self.node, "", &mut out);
        for (name, setting) in &self.rules {
            let path = format!("rules.{name}");
            if !out.iter().any(|(existing, _, _)| *existing == path) {
                out.push((path, name.clone(), setting));
            }
        }
        out
    }

    /// The directory that `ignoreFiles`, `overrides[].files` and relative `referenceFiles`
    /// are resolved against. Absolute unless the working directory could not be determined
    /// when the config was created.
    #[must_use]
    pub fn base_dir(&self) -> &Path {
        &self.base_dir
    }

    #[must_use]
    pub fn formatter(&self) -> Option<&str> {
        self.formatter.as_deref()
    }

    #[must_use]
    pub fn max_warnings(&self) -> Option<usize> {
        self.max_warnings
    }

    #[must_use]
    pub fn allow_empty_input(&self) -> Option<bool> {
        self.allow_empty_input
    }

    #[must_use]
    pub fn cache(&self) -> Option<bool> {
        self.cache
    }

    #[must_use]
    pub fn validate(&self) -> Option<bool> {
        self.validate
    }

    /// Stable serialized source configuration for cache invalidation.
    #[must_use]
    pub fn cache_key(&self) -> &str {
        &self.fingerprint
    }

    /// The effective Stylelint-shaped configuration for one file, used by `--print-config`
    /// and `resolveConfig`.
    #[must_use]
    pub fn print_value(&self, path: &Path) -> Value {
        let mut merged = self.print.clone();
        merged.remove("overrides");
        merged.remove("extends");
        let normalized_path = super::load::normalize(path);
        merge_matched_prints(&self.node, &normalized_path, &mut merged);

        let matchers = self.override_matchers();
        let mut mask = 0u64;
        for (index, matcher) in matchers.iter().enumerate() {
            if index < 64 && matcher.matched(&*normalized_path, false).is_whitelist() {
                mask |= 1u64 << index;
            }
        }
        let fragment = self.node.evaluate(mask);

        let mut raw_rule_keys: Vec<String> = merged
            .get("rules")
            .and_then(Value::as_object)
            .map(|rules| rules.keys().cloned().collect())
            .unwrap_or_default();
        for name in fragment.rules.keys() {
            if !raw_rule_keys.contains(name) {
                raw_rule_keys.push(name.clone());
            }
        }
        let has_js_plugins = !self.all_js_plugins().is_empty();
        let mut rules = Map::new();
        for name in raw_rule_keys {
            let value = rule_value_from_fragment(&fragment, &name, has_js_plugins);
            rules.insert(name, value);
        }
        if merged.contains_key("rules") || !rules.is_empty() {
            merged.insert("rules".into(), Value::Object(rules));
        }

        if let Some(value) = merged.get("ignoreFiles").cloned() {
            merged.insert(
                "ignoreFiles".into(),
                absolutize_ignore_files(&value, &self.base_dir),
            );
        }
        if let Some(value) = merged.get("referenceFiles").cloned() {
            merged.insert(
                "referenceFiles".into(),
                absolutize_reference_files(&value, &self.base_dir),
            );
        }
        Value::Object(merged)
    }

    /// Names of every rule the config enables, in the base rules or in any override.
    pub(crate) fn rule_names(&self) -> impl Iterator<Item = &str> {
        fn collect<'a>(node: &'a ConfigNode, names: &mut Vec<&'a str>) {
            for entry in &node.overrides {
                for (name, setting) in &entry.rules {
                    if setting.is_some() {
                        names.push(name.as_str());
                    }
                }
                for child in &entry.extends {
                    collect(child, names);
                }
            }
            for child in &node.extends {
                collect(child, names);
            }
        }
        let mut names = Vec::new();
        collect(&self.node, &mut names);
        self.rules
            .keys()
            .map(String::as_str)
            .chain(names)
            .collect::<Vec<_>>()
            .into_iter()
    }

    /// Override matchers in slot order, used to select the matching overrides for a file.
    pub(super) fn override_matchers(&self) -> Vec<Override> {
        fn collect(node: &ConfigNode, out: &mut Vec<Override>) {
            for entry in &node.overrides {
                out.push(entry.matcher.clone());
                for child in &entry.extends {
                    collect(child, out);
                }
            }
            for child in &node.extends {
                collect(child, out);
            }
        }
        let mut matchers = Vec::new();
        collect(&self.node, &mut matchers);
        matchers
    }

    /// The fragment that applies to a file; `None` means stdin and no overrides.
    pub(super) fn fragment_for(&self, mask: u64) -> ConfigFragment {
        self.node.evaluate(mask)
    }

    /// Enabled rule settings. Test-only: production code goes through `ConfigStore`.
    #[cfg(test)]
    pub(crate) fn rules(&self) -> &RuleSettings {
        &self.rules
    }
}

fn merge_matched_prints(node: &ConfigNode, path: &Path, target: &mut Map<String, Value>) {
    for child in &node.extends {
        merge_matched_prints(child, path, target);
    }
    for entry in &node.overrides {
        if !entry.matcher.matched(path, false).is_whitelist() {
            continue;
        }
        for child in &entry.extends {
            merge_matched_prints(child, path, target);
        }
        merge_config_maps(target, &entry.print);
    }
}

fn rule_value_from_fragment(fragment: &ConfigFragment, name: &str, has_js_plugins: bool) -> Value {
    if !crate::rules::is_known_rule(name) && (!has_js_plugins || !fragment.rules.contains_key(name))
    {
        return json!([]);
    }
    match fragment.rules.get(name) {
        Some(Some(setting)) => match (&setting.primary, &setting.secondary) {
            (Some(primary), Some(secondary)) => {
                json!([primary.clone(), Value::Object(secondary.clone())])
            }
            (Some(primary), None) => json!([primary.clone()]),
            (None, _) => json!([]),
        },
        Some(None) => Value::Null,
        None => json!([]),
    }
}

fn merge_config_maps(target: &mut Map<String, Value>, source: &Map<String, Value>) {
    for (key, value) in source {
        if key == "rules" {
            match (target.get_mut(key), value) {
                (Some(Value::Object(target_rules)), Value::Object(source_rules)) => {
                    for (name, rule) in source_rules {
                        target_rules.insert(name.clone(), rule.clone());
                    }
                }
                _ => {
                    target.insert(key.clone(), value.clone());
                }
            }
            continue;
        }
        if matches!(key.as_str(), "plugins" | "processors" | "extends")
            && let (Some(Value::Array(target_items)), Value::Array(source_items)) =
                (target.get_mut(key), value)
        {
            let mut combined = target_items.clone();
            for item in source_items {
                if !combined.contains(item) {
                    combined.push(item.clone());
                }
            }
            *target_items = combined;
            continue;
        }
        target.insert(key.clone(), value.clone());
    }
}

pub(super) fn absolutize_glob(pattern: &str, base_dir: &Path) -> String {
    let negated = pattern.starts_with('!');
    let positive = if negated { &pattern[1..] } else { pattern };
    let joined = if Path::new(positive).is_absolute() {
        PathBuf::from(positive)
    } else {
        base_dir.join(positive)
    };
    let mut text = normalize_lexical(&joined)
        .to_string_lossy()
        .cow_replace('\\', "/")
        .into_owned();
    if negated {
        text.insert(0, '!');
    }
    text
}

fn absolutize_ignore_files(value: &Value, base_dir: &Path) -> Value {
    match value {
        Value::String(pattern) => json!([absolutize_glob(pattern, base_dir)]),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| match item {
                    Value::String(pattern) => Value::String(absolutize_glob(pattern, base_dir)),
                    other => other.clone(),
                })
                .collect(),
        ),
        other => other.clone(),
    }
}

fn absolutize_files_value(files: &Value, base_dir: &Path) -> Value {
    match files {
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| match item {
                    Value::String(pattern) => Value::String(absolutize_glob(pattern, base_dir)),
                    other => other.clone(),
                })
                .collect(),
        ),
        Value::String(pattern) => json!([absolutize_glob(pattern, base_dir)]),
        other => json!([other.clone()]),
    }
}

fn absolutize_reference_files(value: &Value, base_dir: &Path) -> Value {
    let normalize_entry = |entry: &Value| -> Value {
        match entry {
            Value::String(pattern) => json!({
                "files": [absolutize_glob(pattern, base_dir)]
            }),
            Value::Object(object) => {
                let mut out = Map::new();
                let files = object.get("files").cloned().unwrap_or(Value::Null);
                out.insert("files".into(), absolutize_files_value(&files, base_dir));
                for (key, value) in object {
                    if key != "files" {
                        out.insert(key.clone(), value.clone());
                    }
                }
                Value::Object(out)
            }
            other => other.clone(),
        }
    };
    match value {
        Value::Array(items) => Value::Array(items.iter().map(normalize_entry).collect()),
        other => Value::Array(vec![normalize_entry(other)]),
    }
}

impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Config")
            .field("rules", &self.rules.keys().collect::<Vec<_>>())
            .field("null_rules", &self.null_rules)
            .field("ignore_files", &self.ignore_files)
            .field("overrides", &self.overrides.len())
            .field("base_dir", &self.base_dir)
            .field("reference_files", &self.reference_files)
            .field("js_plugins", &self.js_plugins.len())
            .field("custom_syntax", &self.custom_syntax)
            .field("css_in_js", &self.css_in_js)
            .finish_non_exhaustive()
    }
}

/// The empty configuration rooted at the working directory.
///
/// Reads the working directory; prefer [`Config::empty`] where the base is known.
/// Config discovery does not use this when no config file exists; it loads the
/// recommended preset instead.
impl Default for Config {
    fn default() -> Self {
        Self::empty(super::load::current_dir())
    }
}

/// Fatal load errors. Problems with the content of a config are `Issue`s, not `ConfigError`s.
#[derive(Debug)]
pub enum ConfigError {
    Io {
        path: PathBuf,
        source: io::Error,
    },
    Parse {
        path: PathBuf,
        message: String,
    },
    Unsupported {
        path: PathBuf,
    },
    NotAnObject {
        path: PathBuf,
    },
    /// An inline configuration (not read from a file) that is not a JSON object.
    InlineNotAnObject,
    NotFound {
        lookup: String,
    },
    CircularExtends {
        path: PathBuf,
    },
    /// A JavaScript/TypeScript config could not invoke `node`.
    NodeUnavailable {
        path: PathBuf,
        source: io::Error,
    },
}

impl ConfigError {
    /// Structured native diagnostic for frontends and human rendering.
    #[must_use]
    pub fn diagnostic(&self) -> NativeDiagnostic {
        match self {
            // The cause is available through `source()`; printing it here as well would
            // duplicate it in error-chain reports.
            Self::Io { path, .. } => NativeDiagnostic::error(
                DiagnosticCode::ConfigFileError,
                "Cannot read configuration",
            )
            .with_location(DiagnosticLocation::config(Some(path), None)),
            Self::Parse { path, message } => NativeDiagnostic::error(
                DiagnosticCode::ConfigFileError,
                format!("Cannot parse configuration: {message}"),
            )
            .with_location(DiagnosticLocation::config(Some(path), None)),
            Self::Unsupported { path } => NativeDiagnostic::error(
                DiagnosticCode::ConfigFileError,
                "Unsupported config format: use JSON, JSONC, JS or TS",
            )
            .with_location(DiagnosticLocation::config(Some(path), None))
            .with_remediation(
                Remediation::text(
                    "Use a JSON/JSONC config (.oxstylerc.json or .oxstylerc.jsonc), a supported JavaScript/TypeScript module, or remove the unsupported file.",
                )
                .with_docs("https://oxstyle.vercel.app/guide/configuration#file-formats"),
            ),
            Self::NotAnObject { path } => NativeDiagnostic::error(
                DiagnosticCode::ConfigFileError,
                "the configuration must be a JSON object",
            )
            .with_location(DiagnosticLocation::config(Some(path), None)),
            Self::InlineNotAnObject => NativeDiagnostic::error(
                DiagnosticCode::ConfigFileError,
                "The inline configuration must be a JSON object",
            ),
            Self::NotFound { lookup } => NativeDiagnostic::error(
                DiagnosticCode::ConfigFileError,
                format!(
                    "Could not find \"{lookup}\". Do you need to install the package, use the \"configBasedir\" option or add the filename and extension to the path?"
                ),
            ),
            Self::CircularExtends { path } => NativeDiagnostic::error(
                DiagnosticCode::ConfigFileError,
                "Circular extends detected",
            )
            .with_location(DiagnosticLocation::config(Some(path), None)),
            Self::NodeUnavailable { path, source } => NativeDiagnostic::error(
                DiagnosticCode::ConfigMissingNode,
                format!("Cannot start Node.js to load the configuration: {source}"),
            )
            .with_location(DiagnosticLocation::config(Some(path), None))
            .with_detail(
                "This is a JavaScript or TypeScript configuration file. Loading it requires Node.js on PATH.",
            )
            .with_remediation(
                Remediation::text(
                    "Install Node.js and make \"node\" available on PATH, or use a JSON/JSONC configuration file (.oxstylerc.json or .oxstylerc.jsonc).",
                )
                .with_docs("https://oxstyle.vercel.app/guide/config-reference#config-file-formats"),
            ),
        }
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.diagnostic().render())
    }
}

impl Error for ConfigError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io { source, .. } | Self::NodeUnavailable { source, .. } => Some(source),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::load::current_dir;

    fn path() -> PathBuf {
        PathBuf::from("cfg").join(".oxstylerc.json")
    }

    #[test]
    fn every_file_error_message_names_the_file() {
        let errors = [
            ConfigError::Io {
                path: path(),
                source: io::Error::new(io::ErrorKind::NotFound, "gone"),
            },
            ConfigError::Parse {
                path: path(),
                message: "bad".into(),
            },
            ConfigError::Unsupported { path: path() },
            ConfigError::NotAnObject { path: path() },
        ];
        for error in &errors {
            let text = error.to_string();
            assert!(text.contains(".oxstylerc.json"), "{text}");
            if matches!(error, ConfigError::Io { .. }) {
                assert!(error.source().is_some());
            } else {
                assert!(error.source().is_none(), "{text}");
            }
        }
        let unsupported = ConfigError::Unsupported { path: path() }.to_string();
        assert!(unsupported.contains("use JSON"), "{unsupported}");
        let inline = ConfigError::InlineNotAnObject;
        let text = inline.to_string();
        assert!(text.contains("inline"), "{text}");
        assert!(inline.source().is_none());
    }

    #[test]
    fn io_error_reports_its_cause_through_source_only() {
        let error = ConfigError::Io {
            path: path(),
            source: io::Error::new(io::ErrorKind::NotFound, "gone"),
        };
        assert!(!error.to_string().contains("gone"));
        let source = error.source().expect("io errors expose their cause");
        assert_eq!(source.to_string(), "gone");
    }

    #[test]
    fn node_unavailable_is_a_structured_config_diagnostic() {
        let error = ConfigError::NodeUnavailable {
            path: PathBuf::from("oxstyle.config.ts"),
            source: io::Error::new(io::ErrorKind::NotFound, "program not found"),
        };
        let diagnostic = error.diagnostic();
        assert_eq!(diagnostic.code, DiagnosticCode::ConfigMissingNode);
        assert_eq!(diagnostic.severity, crate::diagnostic::Level::Error);
        let location = diagnostic.location.as_ref().expect("config path");
        assert_eq!(
            location.path.as_deref(),
            Some(Path::new("oxstyle.config.ts"))
        );
        assert_eq!(location.json_path, None);
        assert_eq!(location.range, None);
        assert!(
            diagnostic.summary.contains("Cannot start Node.js"),
            "{diagnostic:?}"
        );
        assert!(
            diagnostic
                .detail
                .as_deref()
                .is_some_and(|detail| detail.contains("requires Node.js")),
            "{diagnostic:?}"
        );
        let remediation = diagnostic.remediation.as_ref().expect("remediation");
        assert!(
            remediation
                .text
                .as_deref()
                .is_some_and(|text| text.contains("JSON/JSONC") && text.contains(".oxstylerc.json")),
            "{remediation:?}"
        );
        let rendered = error.to_string();
        assert!(rendered.contains("oxstyle.config.ts"), "{rendered}");
        assert!(rendered.contains("JSON/JSONC"), "{rendered}");
        assert!(error.source().is_some());
    }

    #[test]
    fn empty_config_uses_the_given_base_dir() {
        let base = current_dir().join("somewhere");
        let config = Config::empty(base.clone());
        assert_eq!(config.base_dir(), base);
        assert!(config.rules.is_empty());
        assert!(config.overrides.is_empty());
        assert!(config.ignore_files().is_empty());
        assert!(config.reference_files.is_empty());
    }

    #[test]
    fn default_config_is_empty_and_rooted_in_the_working_directory() {
        let config = Config::default();
        assert!(config.rules.is_empty());
        assert!(config.overrides.is_empty());
        assert!(config.ignore_files().is_empty());
        assert!(config.reference_files.is_empty());
        assert_eq!(config.base_dir(), current_dir());
    }

    #[test]
    fn debug_output_summarises_instead_of_dumping_everything() {
        let text = format!("{:?}", Config::empty(current_dir()));
        assert!(text.starts_with("Config {"), "{text}");
    }
}
