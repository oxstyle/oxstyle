//! Package and path lookup for `extends`.

use std::{
    fs,
    path::{Path, PathBuf},
};

use cow_utils::CowUtils;
use serde_json::Value;

use super::path::absolute;
use crate::config::model::ConfigError;

const PACKAGE_JSON: &str = "package.json";

fn is_path_lookup(lookup: &str) -> bool {
    lookup.starts_with("./") || lookup.starts_with("../") || Path::new(lookup).is_absolute()
}

fn append_extension(path: &Path, extension: &str) -> PathBuf {
    let mut text = path.as_os_str().to_os_string();
    text.push(".");
    text.push(extension);
    PathBuf::from(text)
}

fn resolve_existing_target(path: &Path) -> Option<PathBuf> {
    if path.is_file() {
        return Some(absolute(path));
    }
    for extension in ["json", "jsonc"] {
        let candidate = append_extension(path, extension);
        if candidate.is_file() {
            return Some(absolute(&candidate));
        }
    }
    None
}

fn exports_target(value: &Value) -> Option<&str> {
    match value {
        Value::String(target) => Some(target),
        Value::Object(map) => {
            if let Some(dot) = map.get(".") {
                return exports_target(dot);
            }
            for key in ["import", "default", "node", "require"] {
                if let Some(target) = map.get(key).and_then(exports_target) {
                    return Some(target);
                }
            }
            map.values().find_map(exports_target)
        }
        _ => None,
    }
}

fn package_manifest(package_dir: &Path) -> Option<Value> {
    let text = fs::read_to_string(package_dir.join(PACKAGE_JSON)).ok()?;
    serde_json::from_str(&text).ok()
}

fn resolve_package_target(package_dir: &Path, subpath: Option<&str>) -> Option<PathBuf> {
    let manifest = package_manifest(package_dir);
    if let Some(subpath) = subpath.filter(|subpath| !subpath.is_empty()) {
        if let Some(exports) = manifest
            .as_ref()
            .and_then(|manifest| manifest.get("exports"))
        {
            let key = format!("./{subpath}");
            if let Some(target) = exports.get(key).and_then(exports_target)
                && let Some(path) = resolve_existing_target(&package_dir.join(target))
            {
                return Some(path);
            }
        }
        return resolve_existing_target(&package_dir.join(subpath));
    }

    if let Some(manifest) = &manifest {
        if let Some(target) = manifest.get("exports").and_then(exports_target)
            && let Some(path) = resolve_existing_target(&package_dir.join(target))
        {
            return Some(path);
        }
        if let Some(target) = manifest.get("main").and_then(Value::as_str)
            && let Some(path) = resolve_existing_target(&package_dir.join(target))
        {
            return Some(path);
        }
    }
    for name in [
        "index.json",
        "index.jsonc",
        "index.js",
        "index.cjs",
        "index.mjs",
    ] {
        let candidate = package_dir.join(name);
        if candidate.is_file() {
            return Some(absolute(&candidate));
        }
    }
    None
}

pub(super) fn resolve_package(lookup: &str, config_dir: &Path, cwd: &Path) -> Option<PathBuf> {
    let normalized = lookup.cow_replace('\\', "/");
    let (package, subpath) = if let Some(rest) = normalized.strip_prefix('@') {
        let mut parts = rest.splitn(3, '/');
        let scope = parts.next()?;
        let name = parts.next()?;
        (format!("@{scope}/{name}"), parts.next())
    } else {
        let mut parts = normalized.splitn(2, '/');
        let name = parts.next()?;
        (name.to_owned(), parts.next())
    };

    for start in [config_dir, cwd] {
        for directory in start.ancestors() {
            let package_dir = directory.join("node_modules").join(&package);
            if package_dir.is_dir()
                && let Some(path) = resolve_package_target(&package_dir, subpath)
            {
                return Some(path);
            }
        }
    }
    None
}

/// Resolves an `extends` lookup against `config_dir`, falling back to `cwd` for
/// package modules. Path-like values resolve to a JSON file; bare names resolve
/// through `node_modules` using `exports`, `main`, or an index JSON file.
pub(in crate::config) fn resolve_extend_target(
    lookup: &str,
    config_dir: &Path,
    cwd: &Path,
) -> Result<PathBuf, ConfigError> {
    let path = if is_path_lookup(lookup) {
        // Stylelint resolves path-like lookups through Node's module resolver, which
        // requires the filename and extension to be present.
        let joined = config_dir.join(lookup);
        joined.is_file().then(|| absolute(&joined))
    } else {
        resolve_package(lookup, config_dir, cwd)
    };
    path.ok_or_else(|| ConfigError::NotFound {
        lookup: lookup.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{TempDir, load_error};
    use super::*;
    use crate::config::Config;

    #[test]
    fn extends_resolves_json_packages_from_node_modules_ancestors() {
        let dir = TempDir::new("extends-packages");
        dir.write(
            "node_modules/stylelint-config-json/package.json",
            r#"{ "name": "stylelint-config-json", "main": "index.json" }"#,
        );
        dir.write(
            "node_modules/stylelint-config-json/index.json",
            r#"{ "rules": { "block-no-empty": true } }"#,
        );
        dir.write(
            "node_modules/stylelint-config-field/package.json",
            r#"{ "name": "stylelint-config-field", "exports": "./config.json" }"#,
        );
        dir.write(
            "node_modules/stylelint-config-field/config.json",
            r#"{ "rules": { "length-zero-no-unit": true } }"#,
        );
        dir.write(
            "node_modules/@scope/stylelint-config/package.json",
            r#"{ "name": "@scope/stylelint-config", "exports": "./index.json" }"#,
        );
        dir.write(
            "node_modules/@scope/stylelint-config/index.json",
            r#"{ "rules": { "color-named": "never" } }"#,
        );
        let path = dir.write(
            "project/configs/.oxstylerc.json",
            r#"{ "extends": [
                "stylelint-config-json",
                "stylelint-config-field",
                "@scope/stylelint-config"
            ] }"#,
        );
        let (config, issues) = Config::from_file(&path).expect("loads");
        assert!(issues.is_empty(), "{issues:?}");
        assert!(config.rules.contains_key("block-no-empty"));
        assert!(config.rules.contains_key("length-zero-no-unit"));
        assert!(config.rules.contains_key("color-named"));
    }

    #[test]
    fn missing_package_extends_error_matches_stylelint() {
        let dir = TempDir::new("extends-missing-package");
        let path = dir.write(
            ".oxstylerc.json",
            r#"{ "extends": "stylelint-config-missing" }"#,
        );
        let error = load_error(&path);
        assert!(matches!(error, ConfigError::NotFound { .. }));
        assert_eq!(
            error.to_string(),
            "Could not find \"stylelint-config-missing\". Do you need to install the package, use the \"configBasedir\" option or add the filename and extension to the path?"
        );
    }

    #[test]
    fn path_extends_requires_the_filename_and_extension() {
        let dir = TempDir::new("extends-extension");
        dir.write("base.json", r#"{ "rules": { "block-no-empty": true } }"#);
        let path = dir.write(".oxstylerc.json", r#"{ "extends": "./base" }"#);
        assert!(matches!(load_error(&path), ConfigError::NotFound { .. }));
    }

    #[test]
    fn js_extends_resolve_through_node_modules_and_relative_paths() {
        let dir = TempDir::new("extends-js");
        dir.write(
            "base.mjs",
            "export default { rules: { 'block-no-empty': true } };",
        );
        let path = dir.write(".oxstylerc.json", r#"{ "extends": "./base.mjs" }"#);
        let (config, issues) = Config::from_file(&path).expect("loads JS extends");
        assert!(issues.is_empty(), "{issues:?}");
        assert!(config.rules.contains_key("block-no-empty"));

        dir.write(
            "node_modules/stylelint-config-js/package.json",
            r#"{ "name": "stylelint-config-js", "main": "index.cjs" }"#,
        );
        dir.write(
            "node_modules/stylelint-config-js/index.cjs",
            "module.exports = { rules: { 'length-zero-no-unit': true } };",
        );
        let path = dir.write(
            "extends-package.json",
            r#"{ "extends": "stylelint-config-js" }"#,
        );
        let (config, issues) = Config::from_file(&path).expect("loads JS package");
        assert!(issues.is_empty(), "{issues:?}");
        assert!(config.rules.contains_key("length-zero-no-unit"));
    }
}
