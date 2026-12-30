//! `$import` resolution and merging.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use super::node::validate_imports;
use super::{load_value, parse_error};
use crate::config::model::ConfigError;

fn merge_into(target: &mut Map<String, Value>, source: Map<String, Value>) {
    for (key, value) in source {
        // Same guard as cosmiconfig's merge: `constructor`/`__proto__` are never copied.
        if key == "__proto__" || key == "constructor" {
            continue;
        }
        match target.get_mut(&key) {
            Some(existing) => merge_value(existing, value),
            None => {
                target.insert(key, value);
            }
        }
    }
}

fn merge_value(target: &mut Value, source: Value) {
    match (target, source) {
        (Value::Array(target), Value::Array(source)) => target.extend(source),
        (Value::Object(target), Value::Object(source)) => merge_into(target, source),
        (target, source) => *target = source,
    }
}

pub(super) fn resolve_imports(
    path: &Path,
    value: Value,
    cwd: &Path,
    stack: &mut Vec<PathBuf>,
) -> Result<Option<Value>, ConfigError> {
    let Value::Object(mut own) = value else {
        return Ok(Some(value));
    };
    let Some(imports) = own.remove("$import") else {
        return Ok(Some(Value::Object(own)));
    };

    let import_paths = validate_imports(path, imports, stack)?;
    let mut merged = Map::new();
    for import_path in import_paths {
        stack.push(import_path.clone());
        let loaded = load_value(&import_path, cwd, stack);
        stack.pop();
        let loaded = loaded?;
        let Some(imported) = loaded else {
            return Err(parse_error(&import_path, "imported configuration is empty"));
        };
        let Value::Object(imported) = imported else {
            return Err(ConfigError::NotAnObject { path: import_path });
        };
        // cosmiconfig's `mergeImportArrays` defaults to true: arrays concatenate,
        // plain objects merge recursively, later imports and own keys win for scalars.
        merge_into(&mut merged, imported);
    }
    merge_into(&mut merged, own);
    Ok(Some(Value::Object(merged)))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::test_support::{TempDir, load_error};
    use super::*;
    use crate::config::Config;

    #[test]
    fn imports_merge_in_order_and_concatenate_arrays() {
        let dir = TempDir::new("imports-order");
        dir.write(
            "base1.json",
            r#"{ "ignoreFiles": ["a/**"], "rules": { "block-no-empty": true, "number-max-precision": 2 } }"#,
        );
        dir.write(
            "base2.json",
            r#"{ "ignoreFiles": ["b/**"], "rules": { "length-zero-no-unit": true } }"#,
        );
        let path = dir.write(
            ".oxstylerc.json",
            r#"{
                "$import": ["./base1.json", "./base2.json"],
                "ignoreFiles": ["c/**"],
                "rules": { "number-max-precision": 3 }
            }"#,
        );
        let (config, issues) = Config::from_file(&path).expect("loads");
        assert!(issues.is_empty(), "{issues:?}");
        assert_eq!(config.ignore_files, ["a/**", "b/**", "c/**"]);
        assert!(config.rules.contains_key("block-no-empty"));
        assert!(config.rules.contains_key("length-zero-no-unit"));
        assert_eq!(config.rules["number-max-precision"].primary, Some(json!(3)));
    }

    #[test]
    fn single_import_resolves_relative_to_the_importing_file() {
        let dir = TempDir::new("import-relative");
        dir.write("shared.json", r#"{ "rules": { "block-no-empty": true } }"#);
        let path = dir.write(
            "configs/.oxstylerc.json",
            r#"{ "$import": "../shared.json", "rules": { "length-zero-no-unit": true } }"#,
        );
        let (config, issues) = Config::from_file(&path).expect("loads");
        assert!(issues.is_empty(), "{issues:?}");
        assert!(config.rules.contains_key("block-no-empty"));
        assert!(config.rules.contains_key("length-zero-no-unit"));
        assert_eq!(config.base_dir(), dir.0.join("configs"));
    }

    #[test]
    fn nested_imports_are_resolved() {
        let dir = TempDir::new("import-nested");
        dir.write("c.json", r#"{ "rules": { "block-no-empty": true } }"#);
        dir.write(
            "b.json",
            r#"{ "$import": "./c.json", "rules": { "length-zero-no-unit": true } }"#,
        );
        let path = dir.write(
            "a.json",
            r#"{ "$import": "./b.json", "rules": { "number-max-precision": 2 } }"#,
        );
        let (config, issues) = Config::from_file(&path).expect("loads");
        assert!(issues.is_empty(), "{issues:?}");
        assert!(config.rules.contains_key("block-no-empty"));
        assert!(config.rules.contains_key("length-zero-no-unit"));
        assert!(config.rules.contains_key("number-max-precision"));
    }

    #[test]
    fn self_import_is_an_error() {
        let dir = TempDir::new("import-self");
        let path = dir.write("self.json", r#"{ "$import": "./self.json" }"#);
        let error = load_error(&path);
        assert!(matches!(error, ConfigError::Parse { .. }));
        assert!(error.to_string().contains("Self-import"), "{error}");
    }

    #[test]
    fn circular_imports_are_an_error() {
        let dir = TempDir::new("import-cycle");
        dir.write("b.json", r#"{ "$import": "./a.json" }"#);
        let path = dir.write("a.json", r#"{ "$import": "./b.json" }"#);
        let error = load_error(&path);
        assert!(matches!(error, ConfigError::Parse { .. }));
        let text = error.to_string();
        assert!(text.contains("Circular import"), "{text}");
        assert!(text.contains("same as 1"), "{text}");
    }

    #[test]
    fn bad_import_shapes_are_errors() {
        let dir = TempDir::new("import-shapes");
        for (name, contents) in [
            ("one.json", r#"{ "$import": 1 }"#),
            ("list.json", r#"{ "$import": [1] }"#),
            ("null.json", r#"{ "$import": null }"#),
        ] {
            let path = dir.write(name, contents);
            let error = load_error(&path);
            assert!(matches!(error, ConfigError::Parse { .. }), "{name}");
            assert!(error.to_string().contains("$import"), "{name}: {error}");
        }
    }

    #[test]
    fn missing_import_is_an_io_error() {
        let dir = TempDir::new("import-missing");
        let path = dir.write(".oxstylerc.json", r#"{ "$import": "./nope.json" }"#);
        assert!(matches!(load_error(&path), ConfigError::Io { .. }));
    }

    #[test]
    fn imported_config_must_be_non_empty_object() {
        let dir = TempDir::new("import-empty");
        dir.write("empty.json", "  \n");
        let path = dir.write("uses-empty.json", r#"{ "$import": "./empty.json" }"#);
        let error = load_error(&path);
        assert!(matches!(error, ConfigError::Parse { .. }));
        assert!(error.to_string().contains("empty"), "{error}");

        dir.write("array.json", "[]");
        let path = dir.write("uses-array.json", r#"{ "$import": "./array.json" }"#);
        assert!(matches!(load_error(&path), ConfigError::NotAnObject { .. }));
    }
}
