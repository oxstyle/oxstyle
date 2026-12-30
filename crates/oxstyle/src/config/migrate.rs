//! Stylelint config to oxstyle config migration.
//!
//! The migration is deliberately conservative: compatible keys are kept verbatim,
//! built-in plugin entries are stripped because the rules are compiled in, and every
//! unsupported piece is removed with a diagnostic and remediation instead of being
//! left in the output to fail validation later.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use super::{
    ConfigError, extend, jsonc, load, presets,
    raw::{self, is_builtin_plugin},
};
use crate::{
    diagnostic::Issue,
    lint::LanguageOptions,
    rules::{parse_rule_setting, validate_setting},
    utils::syntax::syntax_from_name,
};

/// Output format of a migrated config.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MigrationFormat {
    /// Strict JSON (`.json`).
    Json,
    /// JSON with comments and trailing commas (`.jsonc`).
    Jsonc,
    /// ESM JavaScript or TypeScript (`export default ...;`).
    Esm,
    /// CommonJS (`module.exports = ...;`).
    Cjs,
}

/// Kind of migration diagnostic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MigrationIssueKind {
    /// Automatically adapted with no action required (for example a stripped built-in
    /// plugin entry or an updated `$schema`).
    Adapted,
    /// Kept in the migrated config, but oxstyle still reports it as a configuration
    /// warning or the option should be reviewed.
    Warning,
    /// Removed because oxstyle cannot apply it; the user must decide how to restore
    /// the intent.
    Unsupported,
}

impl MigrationIssueKind {
    /// Human-readable label used in diagnostics.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Adapted => "adapted",
            Self::Warning => "warning",
            Self::Unsupported => "unsupported",
        }
    }
}

/// One migration diagnostic with the config path it refers to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MigrationIssue {
    pub kind: MigrationIssueKind,
    /// Config path such as `plugins[0]`, `rules.prettier/prettier` or
    /// `extends[0].overrides[2].customSyntax`.
    pub path: String,
    pub message: String,
}

/// Result of migrating one config file.
#[derive(Clone, Debug)]
pub struct Migration {
    /// The migrated config object.
    pub config: Value,
    /// Diagnostics collected while migrating, in config traversal order.
    pub issues: Vec<MigrationIssue>,
    /// Rendered output for the requested [`MigrationFormat`].
    pub text: String,
}

impl Migration {
    /// Whether the migration removed unsupported pieces or kept an item that still
    /// needs review. Such a migration exits with code `2`.
    #[must_use]
    pub fn requires_review(&self) -> bool {
        self.issues
            .iter()
            .any(|issue| issue.kind != MigrationIssueKind::Adapted)
    }
}

/// Migrates the Stylelint config at `path` and renders it in `format`.
///
/// JSON and JSONC files are read natively; JavaScript and TypeScript configs are
/// evaluated through Node.js by the existing config loader.
///
/// # Errors
///
/// Returns a [`ConfigError`] when the file cannot be read or parsed,
/// is not a config object, or an external `extends` target cannot be resolved or loaded.
pub fn migrate_file(path: &Path, format: MigrationFormat) -> Result<Migration, ConfigError> {
    let cwd = load::current_dir();
    let absolute = load::absolute(path);
    let source = load::load_for_migration(&absolute, &cwd)?;
    let Value::Object(table) = source.value.clone() else {
        return Err(ConfigError::NotAnObject { path: absolute });
    };
    let original = Value::Object(table.clone());
    let directory = load::parent_of(&absolute);
    let mut migrator = Migrator {
        cwd,
        issues: Vec::new(),
    };
    let mut stack = vec![absolute];
    let migrated = migrator.migrate_node(
        table,
        &directory,
        &directory,
        &mut stack,
        "",
        NodeOptions {
            strip_builtin_plugins: true,
            override_context: false,
        },
    )?;
    let config = Value::Object(migrated);
    let text = render(&config, format, &original, &source);
    Ok(Migration {
        config,
        issues: migrator.issues,
        text,
    })
}

fn render(
    config: &Value,
    format: MigrationFormat,
    original: &Value,
    source: &load::MigrationSource,
) -> String {
    let pretty = serde_json::to_string_pretty(config).unwrap_or_else(|_| "{}".to_owned());
    match format {
        MigrationFormat::Json => format!("{pretty}\n"),
        MigrationFormat::Jsonc => {
            if source.jsonc
                && let Some(text) = source.text.as_deref()
                && let Some(rewritten) = jsonc::rewrite_jsonc(text, original, config)
            {
                return if rewritten.ends_with('\n') {
                    rewritten
                } else {
                    format!("{rewritten}\n")
                };
            }
            format!("{pretty}\n")
        }
        MigrationFormat::Esm => format!("export default {pretty};\n"),
        MigrationFormat::Cjs => format!("module.exports = {pretty};\n"),
    }
}

#[derive(Clone, Copy)]
struct NodeOptions {
    strip_builtin_plugins: bool,
    override_context: bool,
}

struct Migrator {
    cwd: PathBuf,
    issues: Vec<MigrationIssue>,
}

impl Migrator {
    fn issue(
        &mut self,
        kind: MigrationIssueKind,
        path: impl Into<String>,
        message: impl Into<String>,
    ) {
        self.issues.push(MigrationIssue {
            kind,
            path: path.into(),
            message: message.into(),
        });
    }

    fn migrate_node(
        &mut self,
        map: Map<String, Value>,
        origin_dir: &Path,
        root_dir: &Path,
        stack: &mut Vec<PathBuf>,
        prefix: &str,
        options: NodeOptions,
    ) -> Result<Map<String, Value>, ConfigError> {
        let mut out = Map::new();
        for (key, value) in map {
            let path = join_path(prefix, &key);
            match key.as_str() {
                "rules" => {
                    if let Value::Object(rules) = value {
                        let was_empty = rules.is_empty();
                        let migrated = self.migrate_rules(rules, prefix);
                        if !migrated.is_empty() || was_empty {
                            out.insert(key, Value::Object(migrated));
                        }
                    } else {
                        self.issue(
                            MigrationIssueKind::Unsupported,
                            path,
                            "Removed \"rules\" because rule settings must be an object.",
                        );
                    }
                }
                "extends" => {
                    if let Some(migrated) =
                        self.migrate_extends(value, origin_dir, root_dir, stack, prefix)?
                    {
                        out.insert(key, migrated);
                    }
                }
                "overrides" => {
                    if let Some(migrated) =
                        self.migrate_overrides(value, origin_dir, root_dir, stack, prefix)?
                    {
                        out.insert(key, migrated);
                    }
                }
                "plugins" => {
                    if let Some(kept) =
                        self.migrate_plugins(value, &path, options.strip_builtin_plugins)
                    {
                        out.insert(key, kept);
                    }
                }
                "customSyntax" => {
                    if let Some(kept) = self.migrate_custom_syntax(value, &path) {
                        out.insert(key, kept);
                    }
                }
                "processors" => {
                    self.issue(
                        MigrationIssueKind::Unsupported,
                        path,
                        "Removed \"processors\": Stylelint processors are not executed by oxstyle. Process stylesheets in a separate build step and remove processors from the config.",
                    );
                }
                "defaultSeverity" => {
                    if value
                        .as_str()
                        .is_some_and(|severity| crate::rules::parse_severity(severity).is_some())
                    {
                        out.insert(key, value);
                    } else {
                        self.issue(
                            MigrationIssueKind::Unsupported,
                            path,
                            "Removed invalid \"defaultSeverity\"; use \"error\" or \"warning\".",
                        );
                    }
                }
                "ignoreFiles" => {
                    if is_string_or_strings(&value) {
                        out.insert(key, value);
                    } else {
                        self.issue(
                            MigrationIssueKind::Unsupported,
                            path,
                            "Removed \"ignoreFiles\" because it must be a string or an array of strings.",
                        );
                    }
                }
                "languageOptions" => {
                    let parsed = serde_json::from_value::<LanguageOptions>(value.clone());
                    let valid = match parsed {
                        Ok(options) => {
                            raw::directionality_error(&options.directionality).is_none()
                        }
                        Err(_) => false,
                    };
                    if valid {
                        out.insert(key, value);
                    } else {
                        self.issue(
                            MigrationIssueKind::Unsupported,
                            path,
                            "Removed invalid \"languageOptions\"; fix the syntax or directionality definition and re-add it.",
                        );
                    }
                }
                "referenceFiles" => {
                    out.insert(key, value);
                }
                "$schema" => {
                    if let Value::String(schema) = &value
                        && schema.to_ascii_lowercase().contains("stylelint")
                    {
                        self.issue(
                            MigrationIssueKind::Adapted,
                            path,
                            "Updated $schema to the oxstyle configuration schema.",
                        );
                        out.insert(
                            key,
                            Value::String(
                                "./node_modules/oxstyle/configuration_schema.json".into(),
                            ),
                        );
                    } else {
                        out.insert(key, value);
                    }
                }
                "$import" => {
                    if is_string_or_strings(&value) {
                        out.insert(key, value);
                    } else {
                        self.issue(
                            MigrationIssueKind::Unsupported,
                            path,
                            "Removed \"$import\" because it must be a string or an array of strings.",
                        );
                    }
                }
                "files" if options.override_context => {
                    out.insert(key, value);
                }
                "name" if options.override_context => {
                    if value.is_string() {
                        out.insert(key, value);
                    } else {
                        self.issue(
                            MigrationIssueKind::Unsupported,
                            path,
                            "Removed override \"name\" because it must be a string.",
                        );
                    }
                }
                key if is_supported_option(key) || is_inert_option(key) => {
                    out.insert(key.to_owned(), value);
                }
                key if is_unsupported_option(key) => {
                    self.issue(
                        MigrationIssueKind::Unsupported,
                        path,
                        format!(
                            "Removed \"{key}\": {}.",
                            option_remediation(key).trim_end_matches('.')
                        ),
                    );
                }
                _ => {
                    let message = if options.override_context {
                        format!(
                            "Removed unknown override property \"{key}\". Check the spelling or remove it; oxstyle rejects unknown override properties."
                        )
                    } else {
                        format!(
                            "Removed unknown Stylelint config property \"{key}\". Check the spelling or remove it; oxstyle rejects unknown config properties."
                        )
                    };
                    self.issue(MigrationIssueKind::Unsupported, path, message);
                }
            }
        }
        Ok(out)
    }

    fn migrate_rules(&mut self, rules: Map<String, Value>, prefix: &str) -> Map<String, Value> {
        let rules_path = join_path(prefix, "rules");
        let mut out = Map::new();
        for (name, value) in rules {
            let mut issues = Vec::new();
            let setting = parse_rule_setting(&name, value.clone(), &mut issues);
            validate_setting(&name, setting.as_ref(), &mut issues);
            let has_error = issues.iter().any(Issue::is_error);
            for issue in issues {
                let path = rule_issue_path(&issue.path, &rules_path);
                if issue.is_error() {
                    self.issue(
                        MigrationIssueKind::Unsupported,
                        path,
                        format!(
                            "{}; rule \"{name}\" was removed. {}",
                            issue.message,
                            rule_remediation(&name, &issue.message)
                        ),
                    );
                } else {
                    self.issue(
                        MigrationIssueKind::Warning,
                        path,
                        format!(
                            "{}; rule \"{name}\" was kept. {}",
                            issue.message,
                            rule_remediation(&name, &issue.message)
                        ),
                    );
                }
            }
            if !has_error {
                out.insert(name, value);
            }
        }
        out
    }

    fn migrate_plugins(&mut self, value: Value, path: &str, strip_builtin: bool) -> Option<Value> {
        match value {
            Value::String(name) => self
                .migrate_plugin_entry(name, path, strip_builtin)
                .map(Value::String),
            Value::Array(items) => {
                let mut kept = Vec::new();
                for (index, item) in items.into_iter().enumerate() {
                    let entry_path = format!("{path}[{index}]");
                    match item {
                        Value::String(name) => {
                            if let Some(name) =
                                self.migrate_plugin_entry(name, &entry_path, strip_builtin)
                            {
                                kept.push(Value::String(name));
                            }
                        }
                        _ => self.issue(
                            MigrationIssueKind::Unsupported,
                            entry_path,
                            "Removed plugin entry because plugins must be package names or paths.",
                        ),
                    }
                }
                (!kept.is_empty()).then_some(Value::Array(kept))
            }
            _ => {
                self.issue(
                    MigrationIssueKind::Unsupported,
                    path,
                    "Removed \"plugins\" because it must be a string or an array of strings.",
                );
                None
            }
        }
    }

    fn migrate_plugin_entry(
        &mut self,
        name: String,
        path: &str,
        strip_builtin: bool,
    ) -> Option<String> {
        if is_builtin_plugin(&name) {
            if strip_builtin {
                self.issue(
                    MigrationIssueKind::Adapted,
                    path,
                    format!(
                        "Removed built-in plugin \"{name}\": its rules are compiled into oxstyle and available without a plugin entry."
                    ),
                );
                None
            } else {
                Some(name)
            }
        } else {
            self.issue(
                MigrationIssueKind::Unsupported,
                path,
                format!(
                    "Removed plugin \"{name}\": oxstyle does not execute JavaScript plugins. Replace rules from this plugin with built-in rules or keep those checks in Stylelint."
                ),
            );
            None
        }
    }

    fn migrate_custom_syntax(&mut self, value: Value, path: &str) -> Option<Value> {
        match value {
            Value::String(name) => {
                if syntax_from_name(&name).is_some() {
                    Some(Value::String(name))
                } else {
                    let remediation = if name == "postcss-html" {
                        "oxstyle extracts and lints embedded styles in .html, .htm, .xhtml, .vue, .svelte and .astro files by extension, so remove customSyntax."
                    } else {
                        "oxstyle does not load JavaScript custom syntax modules; use a built-in syntax name (css, postcss, postcss-safe-parser, scss, postcss-scss, sass, sugarss, postcss-sass, less or postcss-less) or remove customSyntax."
                    };
                    self.issue(
                        MigrationIssueKind::Unsupported,
                        path,
                        format!("Removed unsupported customSyntax \"{name}\": {remediation}"),
                    );
                    None
                }
            }
            _ => {
                self.issue(
                    MigrationIssueKind::Unsupported,
                    path,
                    "Removed \"customSyntax\" because it must be a built-in syntax name string.",
                );
                None
            }
        }
    }

    fn migrate_extends(
        &mut self,
        value: Value,
        origin_dir: &Path,
        root_dir: &Path,
        stack: &mut Vec<PathBuf>,
        prefix: &str,
    ) -> Result<Option<Value>, ConfigError> {
        let extends_path = join_path(prefix, "extends");
        match value {
            Value::String(lookup) => {
                self.migrate_extend_lookup(lookup, origin_dir, root_dir, stack, &extends_path)
            }
            Value::Array(items) => {
                let mut kept = Vec::new();
                for (index, item) in items.into_iter().enumerate() {
                    let item_path = format!("{extends_path}[{index}]");
                    match item {
                        Value::String(lookup) => {
                            if let Some(migrated) = self.migrate_extend_lookup(
                                lookup, origin_dir, root_dir, stack, &item_path,
                            )? {
                                kept.push(migrated);
                            }
                        }
                        Value::Object(object) => {
                            let migrated = self.migrate_node(
                                object,
                                origin_dir,
                                root_dir,
                                stack,
                                &item_path,
                                NodeOptions {
                                    strip_builtin_plugins: true,
                                    override_context: false,
                                },
                            )?;
                            if migrated.is_empty() {
                                self.issue(
                                    MigrationIssueKind::Unsupported,
                                    item_path,
                                    "Removed inline extends object because no supported settings remain after migration.",
                                );
                            } else {
                                kept.push(Value::Object(migrated));
                            }
                        }
                        _ => self.issue(
                            MigrationIssueKind::Unsupported,
                            item_path,
                            "Removed extends entry because it must be a config name or object.",
                        ),
                    }
                }
                Ok((!kept.is_empty()).then_some(Value::Array(kept)))
            }
            Value::Object(object) => {
                let migrated = self.migrate_node(
                    object,
                    origin_dir,
                    root_dir,
                    stack,
                    &extends_path,
                    NodeOptions {
                        strip_builtin_plugins: true,
                        override_context: false,
                    },
                )?;
                if migrated.is_empty() {
                    self.issue(
                        MigrationIssueKind::Unsupported,
                        extends_path,
                        "Removed inline extends object because no supported settings remain after migration.",
                    );
                    Ok(None)
                } else {
                    Ok(Some(Value::Object(migrated)))
                }
            }
            _ => {
                self.issue(
                    MigrationIssueKind::Unsupported,
                    extends_path,
                    "Removed \"extends\" because it must be a string, object or array.",
                );
                Ok(None)
            }
        }
    }

    fn migrate_extend_lookup(
        &mut self,
        lookup: String,
        origin_dir: &Path,
        root_dir: &Path,
        stack: &mut Vec<PathBuf>,
        path: &str,
    ) -> Result<Option<Value>, ConfigError> {
        if presets::lookup(&lookup).is_some() {
            return Ok(Some(Value::String(lookup)));
        }
        let target = load::resolve_extend_target(&lookup, origin_dir, &self.cwd)?;
        if stack.iter().any(|entry| entry == &target) {
            return Err(ConfigError::CircularExtends { path: target });
        }
        stack.push(target.clone());
        let loaded = (|| {
            let mut import_stack = vec![target.clone()];
            match load::load_value(&target, &self.cwd, &mut import_stack)? {
                Some(Value::Object(map)) => Ok(map),
                Some(_) => Err(ConfigError::NotAnObject {
                    path: target.clone(),
                }),
                None => Ok(Map::new()),
            }
        })();
        let original = match loaded {
            Ok(map) => map,
            Err(error) => {
                stack.pop();
                return Err(error);
            }
        };
        let nested_dir = load::parent_of(&target);
        let migrated = self.migrate_node(
            original.clone(),
            &nested_dir,
            root_dir,
            stack,
            path,
            NodeOptions {
                strip_builtin_plugins: false,
                override_context: false,
            },
        );
        stack.pop();
        let migrated = migrated?;
        if original == migrated {
            return Ok(Some(Value::String(lookup)));
        }
        if migrated.is_empty() {
            self.issue(
                MigrationIssueKind::Unsupported,
                path,
                format!(
                    "Removed extends \"{lookup}\" because no supported settings remain after migration."
                ),
            );
            return Ok(None);
        }
        let mut migrated = migrated;
        rebase_inlined_paths(&mut migrated, &nested_dir, root_dir);
        self.issue(
            MigrationIssueKind::Adapted,
            path,
            format!(
                "Inlined \"{lookup}\" because it needed migration changes; review the nested migration diagnostics."
            ),
        );
        Ok(Some(Value::Object(migrated)))
    }

    fn migrate_overrides(
        &mut self,
        value: Value,
        origin_dir: &Path,
        root_dir: &Path,
        stack: &mut Vec<PathBuf>,
        prefix: &str,
    ) -> Result<Option<Value>, ConfigError> {
        let overrides_path = join_path(prefix, "overrides");
        let Value::Array(items) = value else {
            self.issue(
                MigrationIssueKind::Unsupported,
                overrides_path,
                "Removed \"overrides\" because it must be an array of override objects.",
            );
            return Ok(None);
        };
        let mut kept = Vec::new();
        for (index, item) in items.into_iter().enumerate() {
            let item_path = format!("{overrides_path}[{index}]");
            let Value::Object(object) = item else {
                self.issue(
                    MigrationIssueKind::Unsupported,
                    item_path,
                    "Removed override because every overrides entry must be an object.",
                );
                continue;
            };
            let migrated = self.migrate_node(
                object,
                origin_dir,
                root_dir,
                stack,
                &item_path,
                NodeOptions {
                    strip_builtin_plugins: true,
                    override_context: true,
                },
            )?;
            if !migrated.get("files").is_some_and(valid_files_value) {
                self.issue(
                    MigrationIssueKind::Unsupported,
                    item_path,
                    "Removed override because \"files\" must be a non-empty string or array of glob strings with at least one non-negated glob.",
                );
                continue;
            }
            let has_settings = migrated.keys().any(|key| key != "files" && key != "name");
            if !has_settings {
                self.issue(
                    MigrationIssueKind::Unsupported,
                    item_path,
                    "Removed override because no supported settings remain after migration.",
                );
                continue;
            }
            kept.push(Value::Object(migrated));
        }
        Ok((!kept.is_empty()).then_some(Value::Array(kept)))
    }
}

fn rebase_inlined_paths(map: &mut Map<String, Value>, from_dir: &Path, root_dir: &Path) {
    if from_dir == root_dir {
        return;
    }
    extend::rebase_top_level_paths(map, from_dir, root_dir);
    if let Some(Value::Array(overrides)) = map.get_mut("overrides") {
        for entry in overrides {
            if let Value::Object(object) = entry {
                extend::rebase_override_paths(object, from_dir, root_dir);
            }
        }
    }
    if let Some(extends) = map.get_mut("extends") {
        rebase_extends_value(extends, from_dir, root_dir);
    }
    if let Some(Value::Array(overrides)) = map.get_mut("overrides") {
        for entry in overrides {
            if let Value::Object(object) = entry
                && let Some(extends) = object.get_mut("extends")
            {
                rebase_extends_value(extends, from_dir, root_dir);
            }
        }
    }
}

fn rebase_extends_value(value: &mut Value, from_dir: &Path, root_dir: &Path) {
    match value {
        Value::String(lookup) => rebase_extend_lookup(lookup, from_dir, root_dir),
        Value::Array(items) => {
            for item in items {
                if let Value::String(lookup) = item {
                    rebase_extend_lookup(lookup, from_dir, root_dir);
                }
            }
        }
        _ => {}
    }
}

fn rebase_extend_lookup(lookup: &mut String, from_dir: &Path, root_dir: &Path) {
    let path = Path::new(&*lookup);
    if !(lookup.starts_with("./") || lookup.starts_with("../") || path.is_absolute()) {
        return;
    }
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        from_dir.join(path)
    };
    let relative = extend::relative_path(root_dir, &absolute);
    *lookup = if relative.starts_with("./")
        || relative.starts_with("../")
        || Path::new(&relative).is_absolute()
    {
        relative
    } else if relative == "." {
        "./".to_owned()
    } else {
        format!("./{relative}")
    };
}

fn valid_files_value(value: &Value) -> bool {
    match value {
        Value::String(pattern) => !pattern.is_empty() && !pattern.starts_with('!'),
        Value::Array(patterns) => {
            !patterns.is_empty()
                && patterns
                    .iter()
                    .all(|pattern| pattern.as_str().is_some_and(|pattern| !pattern.is_empty()))
                && patterns
                    .iter()
                    .filter_map(Value::as_str)
                    .any(|pattern| !pattern.starts_with('!'))
        }
        _ => false,
    }
}

fn is_string_or_strings(value: &Value) -> bool {
    match value {
        Value::String(_) => true,
        Value::Array(items) => items.iter().all(Value::is_string),
        _ => false,
    }
}

fn is_supported_option(key: &str) -> bool {
    matches!(
        key,
        "ignoreDisables"
            | "quiet"
            | "fix"
            | "computeEditInfo"
            | "configurationComment"
            | "reportNeedlessDisables"
            | "reportInvalidScopeDisables"
            | "reportDescriptionlessDisables"
            | "reportUnscopedDisables"
            | "formatter"
            | "maxWarnings"
            | "allowEmptyInput"
            | "cache"
            | "validate"
    )
}

fn is_inert_option(key: &str) -> bool {
    matches!(
        key,
        "cacheLocation" | "cacheStrategy" | "color" | "quietDeprecationWarnings"
    )
}

fn is_unsupported_option(key: &str) -> bool {
    matches!(
        key,
        "codeFilename"
            | "configBasedir"
            | "disableDefaultIgnores"
            | "globbyOptions"
            | "ignorePath"
            | "pluginFunctions"
    )
}

fn option_remediation(key: &str) -> &'static str {
    match key {
        "codeFilename" => {
            "pass a filename with --stdin-filename or the codeFilename Node API option instead"
        }
        "configBasedir" => "use --config-basedir or the configBasedir Node API option instead",
        "disableDefaultIgnores" => {
            "use --disable-default-ignores or the disableDefaultIgnores Node API option instead"
        }
        "globbyOptions" => "use --globby-options or the globbyOptions Node API option instead",
        "ignorePath" => "use --ignore-path or the ignorePath Node API option instead",
        "pluginFunctions" => {
            "JavaScript plugin functions are not executed by oxstyle; keep those checks in Stylelint or replace them with built-in rules"
        }
        _ => "oxstyle does not support this Stylelint config option",
    }
}

fn rule_issue_path(issue_path: &str, rules_path: &str) -> String {
    issue_path.strip_prefix("rules").map_or_else(
        || format!("{rules_path}.{issue_path}"),
        |rest| format!("{rules_path}{rest}"),
    )
}

fn rule_remediation(name: &str, message: &str) -> &'static str {
    if message.starts_with("Unknown rule ") {
        if name == "prettier/prettier" || name.ends_with("/prettier") {
            "Run Prettier as a separate tool and use oxstyle's @stylistic rules for CSS formatting."
        } else {
            "Replace it with a built-in rule (see `oxstyle --rules`) or keep that check in Stylelint; JavaScript plugin rules are not executed by oxstyle."
        }
    } else if message.contains("secondary option") || message.contains("Invalid primary") {
        "Update or remove the rule options; see the rule documentation for supported options and values."
    } else if message.contains("Unknown rule") {
        "Replace it with a built-in rule or remove it; see `oxstyle --rules`."
    } else {
        "Fix the rule options to a supported value or remove the rule; see the rule documentation."
    }
}

fn join_path(prefix: &str, key: &str) -> String {
    if prefix.is_empty() {
        key.to_owned()
    } else {
        format!("{prefix}.{key}")
    }
}
