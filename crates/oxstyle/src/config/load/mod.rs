//! Locating and reading config files.

use std::{fs, path::Path};

use serde_json::Value;

use super::{
    model::{Config, ConfigError},
    presets::{self, Preset},
    raw,
};
use crate::{diagnostic::Issue, rules::RuleSettings};

mod discover;
mod imports;
mod jsonc;
mod node;
mod package;
mod path;

pub(crate) use jsonc::strip_jsonc;
pub(super) use package::resolve_extend_target;
pub(crate) use path::absolute;
pub(super) use path::{current_dir, normalize, parent_of};

#[derive(Clone, Copy)]
enum Format {
    Json,
    Module,
    Unsupported,
}

/// Loader selection: `.json`/`.jsonc` use JSON with comments and trailing commas;
/// JavaScript/TypeScript modules are executed through Node.
fn format_of(path: &Path) -> Format {
    match path.extension().and_then(|extension| extension.to_str()) {
        Some(extension)
            if extension.eq_ignore_ascii_case("json")
                || extension.eq_ignore_ascii_case("jsonc") =>
        {
            Format::Json
        }
        Some(extension)
            if extension.eq_ignore_ascii_case("js")
                || extension.eq_ignore_ascii_case("cjs")
                || extension.eq_ignore_ascii_case("mjs")
                || extension.eq_ignore_ascii_case("ts")
                || extension.eq_ignore_ascii_case("cts")
                || extension.eq_ignore_ascii_case("mts") =>
        {
            Format::Module
        }
        _ => Format::Unsupported,
    }
}

fn io_error(path: &Path, source: std::io::Error) -> ConfigError {
    ConfigError::Io {
        path: path.to_path_buf(),
        source,
    }
}

fn parse_error(path: &Path, message: impl Into<String>) -> ConfigError {
    ConfigError::Parse {
        path: path.to_path_buf(),
        message: message.into(),
    }
}

/// Raw input for migration: the parsed config object plus the original JSON/JSONC text,
/// so comment-preserving edits stay byte-aligned with the source.
pub(super) struct MigrationSource {
    pub(super) value: Value,
    pub(super) text: Option<String>,
    pub(super) jsonc: bool,
}

/// Reads one config file without resolving `$import` or `extends`.
pub(super) fn load_for_migration(path: &Path, cwd: &Path) -> Result<MigrationSource, ConfigError> {
    match format_of(path) {
        Format::Json => {
            let bytes = fs::read(path).map_err(|source| io_error(path, source))?;
            let text = jsonc::decode_text(path, bytes)?;
            if text.trim().is_empty() {
                return Err(ConfigError::NotAnObject {
                    path: path.to_path_buf(),
                });
            }
            let value = jsonc::parse_json(&text).map_err(|message| parse_error(path, message))?;
            let jsonc = path
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| extension.eq_ignore_ascii_case("jsonc"));
            Ok(MigrationSource {
                value,
                text: Some(text),
                jsonc,
            })
        }
        Format::Module => {
            fs::metadata(path).map_err(|source| io_error(path, source))?;
            let value = node::load_module(path, cwd)?;
            Ok(MigrationSource {
                value,
                text: None,
                jsonc: false,
            })
        }
        Format::Unsupported => Err(ConfigError::Unsupported {
            path: path.to_path_buf(),
        }),
    }
}

/// Reads and parses one config file, applying `$import`. `Ok(None)` means an empty file
/// or `null`.
pub(super) fn load_value(
    path: &Path,
    cwd: &Path,
    stack: &mut Vec<std::path::PathBuf>,
) -> Result<Option<Value>, ConfigError> {
    let value = match format_of(path) {
        Format::Json => {
            let bytes = fs::read(path).map_err(|source| io_error(path, source))?;
            let text = jsonc::decode_text(path, bytes)?;
            if text.trim().is_empty() {
                return Ok(None);
            }
            jsonc::parse_json(&text).map_err(|message| parse_error(path, message))?
        }
        Format::Module => {
            fs::metadata(path).map_err(|source| io_error(path, source))?;
            let value = node::load_module(path, cwd)?;
            if value.is_null() {
                return Ok(None);
            }
            value
        }
        Format::Unsupported => {
            return Err(ConfigError::Unsupported {
                path: path.to_path_buf(),
            });
        }
    };
    imports::resolve_imports(path, value, cwd, stack)
}

/// Appends the identity of every configured plugin module (resolved path plus file
/// content) to the config fingerprint, so cache entries are invalidated when a plugin
/// file changes even though the config text did not.
fn attach_plugin_fingerprint(config: &mut Config, cwd: &Path) {
    let specs = config.all_js_plugins();
    if specs.is_empty() {
        return;
    }
    let mut parts = Vec::with_capacity(specs.len());
    for spec in specs {
        let resolved = spec
            .path
            .clone()
            .or_else(|| package::resolve_package(&spec.raw, &spec.base_dir, cwd));
        match resolved {
            Some(path) => {
                let identity = fs::read(&path)
                    .map(|bytes| format!("{}:{:x}", bytes.len(), fnv1a64(&bytes)))
                    .unwrap_or_else(|_| "missing".to_owned());
                parts.push(format!("{}:{identity}", path.display()));
            }
            None => parts.push(format!("unresolved:{}", spec.raw)),
        }
    }
    config.fingerprint.push_str("|jsPlugins:");
    config.fingerprint.push_str(&parts.join("|"));
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

impl Config {
    /// Reads and validates the config file at `path`.
    ///
    /// `.json` and `.jsonc` files use JSON with comments and trailing commas; JavaScript
    /// and TypeScript modules (`.js`, `.cjs`, `.mjs`, `.ts`, `.cts`, `.mts`) are loaded
    /// through Node. The module's default export must be a configuration object.
    ///
    /// `$import` is resolved first: its value is a path or a list of paths relative to
    /// the containing file. Imports are resolved recursively, plain objects are
    /// deep-merged and arrays concatenated in order, with the file's own keys applied
    /// last. Self-imports and cycles are errors.
    ///
    /// The second element of the result holds the problems found in the content;
    /// callers decide what to do with them.
    ///
    /// # Errors
    ///
    /// [`ConfigError::Unsupported`] for YAML or unknown extensions (checked before
    /// reading), [`ConfigError::Io`] if the file or an imported file cannot be read,
    /// [`ConfigError::Parse`] for invalid JSON, a failing Node module, or malformed
    /// `$import`, and [`ConfigError::NotAnObject`] if the top level (or an imported
    /// config) is not an object.
    pub fn from_file(path: &Path) -> Result<(Config, Vec<Issue>), ConfigError> {
        Self::from_file_with_basedir(path, None)
    }

    /// Like [`Config::from_file`], but resolves relative paths (`overrides[].files`,
    /// `referenceFiles`) against `basedir` instead of the config file's directory,
    /// mirroring Stylelint's `configBasedir`.
    ///
    /// # Errors
    ///
    /// Same as [`Config::from_file`].
    pub fn from_file_with_basedir(
        path: &Path,
        basedir: Option<&Path>,
    ) -> Result<(Config, Vec<Issue>), ConfigError> {
        Self::from_file_with_context(path, basedir, &current_dir())
    }

    pub(crate) fn from_file_with_context(
        path: &Path,
        basedir: Option<&Path>,
        cwd: &Path,
    ) -> Result<(Config, Vec<Issue>), ConfigError> {
        let path = absolute(path);
        if matches!(format_of(&path), Format::Unsupported) {
            return Err(ConfigError::Unsupported { path });
        }
        let mut stack = vec![path.clone()];
        let Some(value) = load_value(&path, cwd, &mut stack)? else {
            return Err(ConfigError::NotAnObject { path });
        };
        let Value::Object(table) = value else {
            return Err(ConfigError::NotAnObject { path });
        };
        let base_dir = basedir.map_or_else(|| parent_of(&path), Path::to_path_buf);
        let mut extend_stack = vec![path];
        let (node, extend_issues) =
            super::extend::resolve_root(table, &base_dir, cwd, &mut extend_stack)?;
        let (mut config, raw_issues) = raw::build_node(node, base_dir);
        attach_plugin_fingerprint(&mut config, cwd);
        let mut issues = extend_issues;
        issues.extend(raw_issues);
        Ok((config, issues))
    }

    /// The standard preset on its own.
    ///
    /// Config discovery uses the recommended preset when no config file exists; see
    /// [`super::ConfigPool`].
    #[must_use]
    pub fn standard() -> Config {
        let mut rules = RuleSettings::new();
        let mut issues = Vec::new();
        presets::apply(Preset::Standard, &mut rules, &mut issues);
        debug_assert!(
            issues.is_empty(),
            "built-in preset produced issues: {issues:?}"
        );
        Config {
            rules,
            ..Config::default()
        }
    }

    /// Builds a config from an already-parsed JSON object (inline configuration).
    /// Relative paths inside it resolve against `base_dir`.
    ///
    /// # Errors
    ///
    /// [`ConfigError::InlineNotAnObject`] if `value` is not an object.
    #[cfg(test)]
    pub(crate) fn from_json(
        value: Value,
        base_dir: &Path,
    ) -> Result<(Config, Vec<Issue>), ConfigError> {
        Self::from_json_with_cwd(value, base_dir, &current_dir())
    }

    pub(crate) fn from_json_with_cwd(
        value: Value,
        base_dir: &Path,
        cwd: &Path,
    ) -> Result<(Config, Vec<Issue>), ConfigError> {
        match value {
            Value::Object(table) => {
                let mut stack = Vec::new();
                let (node, extend_issues) =
                    super::extend::resolve_root(table, base_dir, cwd, &mut stack)?;
                let (mut config, raw_issues) = raw::build_node(node, base_dir.to_path_buf());
                attach_plugin_fingerprint(&mut config, cwd);
                let mut issues = extend_issues;
                issues.extend(raw_issues);
                Ok((config, issues))
            }
            _ => Err(ConfigError::InlineNotAnObject),
        }
    }

    /// Test-only: a config from a JSON object, with the working directory as base.
    #[cfg(test)]
    pub(crate) fn from_json_for_tests(value: Value) -> (Config, Vec<Issue>) {
        Self::from_json(value, &current_dir()).expect("test config must be an object")
    }
}

#[cfg(test)]
impl Config {
    /// Parses `json` for rule tests. Content errors (unknown rule, invalid option) panic:
    /// a test config that silently loses its rule would make the test pass vacuously.
    pub(crate) fn from_json_str(json: &str) -> Result<Config, serde_json::Error> {
        let value: serde_json::Value = serde_json::from_str(json)?;
        let (config, issues) = Self::from_json_for_tests(value);
        let errors: Vec<String> = issues
            .iter()
            .filter(|issue| issue.is_error())
            .map(ToString::to_string)
            .collect();
        assert!(errors.is_empty(), "invalid test config: {errors:?}");
        Ok(config)
    }
}

#[cfg(test)]
mod test_support {
    use std::{
        env, fs,
        path::{Path, PathBuf},
    };

    use crate::config::ConfigError;

    pub(super) const RULES: &str = r#"{ "rules": { "length-zero-no-unit": true } }"#;

    pub(super) struct TempDir(pub(super) PathBuf);

    impl TempDir {
        pub(super) fn new(name: &str) -> Self {
            let dir = env::temp_dir().join(format!("oxstyle-config-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("create temp dir");
            Self(dir)
        }

        /// Writes a file (creating parent directories) and returns its path.
        pub(super) fn write(&self, name: &str, text: &str) -> PathBuf {
            self.write_bytes(name, text.as_bytes())
        }

        pub(super) fn write_bytes(&self, name: &str, bytes: &[u8]) -> PathBuf {
            let path = self.0.join(name);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).expect("create parent dir");
            }
            fs::write(&path, bytes).expect("write file");
            path
        }

        pub(super) fn dir(&self, name: &str) -> PathBuf {
            let path = self.0.join(name);
            fs::create_dir_all(&path).expect("create dir");
            path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    pub(super) fn load_error(path: &Path) -> ConfigError {
        match crate::config::Config::from_file(path) {
            Err(error) => error,
            Ok(_) => panic!("loading {} must fail", path.display()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::{RULES, TempDir, load_error};
    use super::*;
    use crate::config::ConfigError;

    #[test]
    fn from_file_reads_json_and_sets_base_dir() {
        let dir = TempDir::new("from-file");
        let path = dir.write(".oxstylerc.json", RULES);
        let (config, issues) = Config::from_file(&path).expect("loads");
        assert!(issues.is_empty());
        assert!(config.rules.contains_key("length-zero-no-unit"));
        assert_eq!(config.base_dir(), dir.0);
    }

    #[test]
    fn from_file_resolves_dot_segments_in_the_path() {
        let dir = TempDir::new("from-file-dots");
        dir.write("a/.oxstylerc.json", RULES);
        let path = dir.0.join("a").join("..").join("a").join(".oxstylerc.json");
        let (config, _) = Config::from_file(&path).expect("loads");
        assert_eq!(config.base_dir(), dir.0.join("a"));
    }

    #[test]
    fn from_file_returns_content_issues_next_to_the_config() {
        let dir = TempDir::new("issues");
        let path = dir.write(".oxstylerc.json", r#"{ "bogus": 1 }"#);
        let (_, issues) = Config::from_file(&path).expect("loads");
        assert!(
            issues
                .iter()
                .any(|issue| issue.is_error() && issue.to_string().contains("bogus"))
        );
    }

    #[test]
    fn unknown_extensions_are_unsupported() {
        let dir = TempDir::new("unknown-extension");
        let path = dir.write("oxstyle.config.toml", RULES);
        assert!(matches!(load_error(&path), ConfigError::Unsupported { .. }));
    }

    #[test]
    fn unsupported_extension_is_reported_before_reading_and_ignoring_case() {
        // The file does not exist: the extension check must come first.
        let path = std::env::temp_dir().join("oxstyle-config-never-created.TOML");
        assert!(matches!(load_error(&path), ConfigError::Unsupported { .. }));
    }

    #[test]
    fn inline_config_resolves_against_the_given_base_dir() {
        let base = std::env::temp_dir().join("oxstyle-inline");
        let (config, issues) =
            Config::from_json(Value::Object(serde_json::Map::new()), &base).expect("object");
        assert!(issues.is_empty());
        assert_eq!(config.base_dir(), base);
    }

    #[test]
    fn inline_config_must_be_an_object() {
        let result = Config::from_json(Value::Array(Vec::new()), &std::env::temp_dir());
        assert!(matches!(result, Err(ConfigError::InlineNotAnObject)));
    }

    #[test]
    fn config_basedir_overrides_the_config_directory() {
        let dir = TempDir::new("basedir");
        let path = dir.write(
            ".oxstylerc.json",
            r#"{ "referenceFiles": "tokens.scss",
                 "overrides": [{ "files": "*.scss", "rules": { "block-no-empty": true } }] }"#,
        );
        let base = dir.dir("shared/base");
        let (config, issues) = Config::from_file_with_basedir(&path, Some(&base)).expect("loads");
        assert!(issues.is_empty(), "{issues:?}");
        assert_eq!(config.base_dir(), base);
        assert_eq!(
            config.reference_files[0].files.clone().unwrap_or_default(),
            [base.join("tokens.scss")]
        );
    }

    #[test]
    fn relative_extends_resolve_recursively_and_later_extends_win() {
        let dir = TempDir::new("extends-relative");
        dir.write(
            "nested/base.json",
            r#"{ "rules": {
                "block-no-empty": true,
                "length-zero-no-unit": true,
                "color-named": "always-where-possible",
                "number-max-precision": 2
            } }"#,
        );
        dir.write(
            "middle.json",
            r#"{ "extends": "./nested/base.json",
                 "rules": { "number-max-precision": 3 } }"#,
        );
        dir.write(
            "last.json",
            r#"{ "rules": {
                "block-no-empty": null,
                "number-max-precision": 4
            } }"#,
        );
        let path = dir.write(
            ".oxstylerc.json",
            r#"{ "extends": ["./middle.json", "./last.json"],
                 "rules": { "color-named": "never" } }"#,
        );
        let (config, issues) = Config::from_file(&path).expect("loads");
        assert!(issues.is_empty(), "{issues:?}");
        assert!(!config.rules.contains_key("block-no-empty"));
        assert!(config.null_rules.contains("block-no-empty"));
        assert!(config.rules.contains_key("length-zero-no-unit"));
        assert_eq!(
            config.rules["number-max-precision"].primary,
            Some(serde_json::json!(4))
        );
        assert_eq!(
            config.rules["color-named"].primary,
            Some(serde_json::json!("never"))
        );
    }

    #[test]
    fn extends_are_relative_to_config_basedir_and_rebase_ignore_files() {
        let dir = TempDir::new("extends-basedir");
        dir.write(
            "shared/base.json",
            r#"{ "ignoreFiles": "vendor/**",
                 "rules": { "block-no-empty": true } }"#,
        );
        let path = dir.write(
            "configs/.oxstylerc.json",
            r#"{ "extends": "../shared/base.json" }"#,
        );
        let (config, issues) = Config::from_file(&path).expect("loads");
        assert!(issues.is_empty(), "{issues:?}");
        assert!(config.rules.contains_key("block-no-empty"));
        assert_eq!(config.ignore_files, ["../shared/vendor/**"]);

        let other = dir.write(
            "other/.oxstylerc.json",
            r#"{ "extends": "./base-in-shared.json" }"#,
        );
        dir.write(
            "shared/base-in-shared.json",
            r#"{ "rules": { "length-zero-no-unit": true } }"#,
        );
        let (config, issues) =
            Config::from_file_with_basedir(&other, Some(&dir.0.join("shared"))).expect("loads");
        assert!(issues.is_empty(), "{issues:?}");
        assert!(config.rules.contains_key("length-zero-no-unit"));
        assert_eq!(config.base_dir(), dir.0.join("shared"));
    }

    #[test]
    fn extends_accepts_an_inline_object() {
        let dir = TempDir::new("extends-inline-object");
        let value = serde_json::json!({
            "extends": { "rules": { "block-no-empty": true } }
        });
        let (config, issues) = Config::from_json(value, &dir.0).expect("loads");
        assert!(issues.is_empty(), "{issues:?}");
        assert!(config.rules.contains_key("block-no-empty"));
    }

    #[test]
    fn validate_false_in_an_extended_config_skips_rule_validation() {
        let dir = TempDir::new("extends-validate");
        dir.write(
            "base.json",
            r#"{ "validate": false, "rules": { "no-such-rule": true } }"#,
        );
        let path = dir.write(".oxstylerc.json", r#"{ "extends": "./base.json" }"#);
        let (config, issues) = Config::from_file(&path).expect("loads");
        assert!(issues.is_empty(), "{issues:?}");
        assert!(config.rules.contains_key("no-such-rule"));
        assert_eq!(config.validate, Some(false));
    }

    #[test]
    fn circular_extends_is_an_error() {
        let dir = TempDir::new("extends-cycle");
        dir.write("b.json", r#"{ "extends": "./a.json" }"#);
        let path = dir.write("a.json", r#"{ "extends": "./b.json" }"#);
        let error = load_error(&path);
        assert!(matches!(error, ConfigError::CircularExtends { .. }));
    }

    fn primary(config: &Config, path: &Path, rule: &str) -> Value {
        let printed = config.print_value(path);
        printed["rules"][rule].clone()
    }

    #[test]
    fn matching_override_extends_apply_after_root_extends() {
        let dir = TempDir::new("extends-override-priority");
        dir.write(
            "precision-4.json",
            r#"{ "rules": { "number-max-precision": 4 } }"#,
        );
        dir.write(
            "precision-8.json",
            r#"{ "rules": { "number-max-precision": 8 } }"#,
        );
        let base = dir.0.clone();
        let file = base.join("style.css");

        let from_override = serde_json::json!({
            "extends": [base.join("precision-4.json")],
            "overrides": [{ "files": ["*.css"], "extends": [base.join("precision-8.json")] }]
        });
        let (config, issues) = Config::from_json(from_override, &base).expect("loads");
        assert!(issues.is_empty(), "{issues:?}");
        assert_eq!(
            primary(&config, &file, "number-max-precision"),
            serde_json::json!([8])
        );

        let own_rule_wins = serde_json::json!({
            "extends": [base.join("precision-4.json")],
            "rules": { "number-max-precision": 1 },
            "overrides": [{ "files": ["*.css"], "extends": [base.join("precision-8.json")] }]
        });
        let (config, _) = Config::from_json(own_rule_wins, &base).expect("loads");
        assert_eq!(
            primary(&config, &file, "number-max-precision"),
            serde_json::json!([1])
        );

        let override_rule_wins = serde_json::json!({
            "extends": [base.join("precision-4.json")],
            "rules": { "number-max-precision": 1 },
            "overrides": [{
                "files": ["*.css"],
                "extends": [base.join("precision-8.json")],
                "rules": { "number-max-precision": 2 }
            }]
        });
        let (config, _) = Config::from_json(override_rule_wins, &base).expect("loads");
        assert_eq!(
            primary(&config, &file, "number-max-precision"),
            serde_json::json!([2])
        );
    }

    #[test]
    fn override_extends_can_reference_a_config_with_its_own_overrides() {
        let dir = TempDir::new("extends-override-nested");
        dir.write(
            "simple-rule.json",
            r#"{ "rules": { "color-named": "always-where-possible" } }"#,
        );
        dir.write(
            "extending-simple-rule.json",
            r#"{ "extends": "./simple-rule.json",
                 "rules": { "block-no-empty": true },
                 "overrides": [{ "files": ["*.css"], "rules": { "color-named": "never" } }] }"#,
        );
        let path = dir.write(
            "extends-in-overrides.json",
            r#"{ "rules": {},
                 "overrides": [{
                     "files": ["*.css"],
                     "extends": "./extending-simple-rule.json"
                 }] }"#,
        );
        let (config, issues) = Config::from_file(&path).expect("loads");
        assert!(issues.is_empty(), "{issues:?}");
        let file = dir.0.join("style.css");
        assert_eq!(
            primary(&config, &file, "block-no-empty"),
            serde_json::json!([true])
        );
        assert_eq!(
            primary(&config, &file, "color-named"),
            serde_json::json!(["never"])
        );
    }

    #[test]
    fn root_own_rules_beat_overrides_from_extended_configs() {
        let dir = TempDir::new("extends-child-override");
        dir.write(
            "base.json",
            r#"{ "rules": { "length-zero-no-unit": true },
                 "overrides": [{ "files": ["*.css"], "rules": { "block-no-empty": null } }] }"#,
        );
        let path = dir.write(
            ".oxstylerc.json",
            r#"{ "extends": "./base.json",
                 "rules": { "block-no-empty": true } }"#,
        );
        let (config, issues) = Config::from_file(&path).expect("loads");
        assert!(issues.is_empty(), "{issues:?}");
        assert_eq!(
            primary(&config, &dir.0.join("style.css"), "block-no-empty"),
            serde_json::json!([true])
        );
    }

    #[test]
    fn standard_config_enables_the_standard_preset() {
        let config = Config::standard();
        assert!(config.rules.len() > 40);
        assert!(config.overrides.is_empty());
        assert!(config.ignore_files.is_empty());
    }

    #[test]
    fn from_json_str_reports_malformed_json_as_an_error() {
        assert!(Config::from_json_str("{").is_err());
    }

    #[test]
    #[should_panic(expected = "invalid test config")]
    fn from_json_str_panics_on_invalid_rule_configuration() {
        let _ = Config::from_json_str(r#"{ "rules": { "no-such-rule": true } }"#);
    }
}
