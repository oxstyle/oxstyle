//! Node module loading for JavaScript/TypeScript configs.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

use super::parse_error;
use super::path::{absolute, parent_of};
use crate::config::model::ConfigError;

const MODULE_MARKER: &str = "__OXSTYLE_CONFIG_JSON__:";
const NODE_LOADER: &str = r#"
import { pathToFileURL } from "node:url";
const file = process.argv[1];
const loaded = await import(pathToFileURL(file).href);
const value = loaded.default;
if (value === undefined) {
  throw new Error("The configuration file must have a default export");
}
const json = JSON.stringify(value, (_key, item) =>
  item instanceof RegExp ? item.toString() : item
);
if (json === undefined) {
  throw new Error("The configuration file default export must be an object");
}
process.stdout.write("\n" + "__OXSTYLE_CONFIG_JSON__:" + json + "\n");
"#;

pub(super) fn load_module(path: &Path, cwd: &Path) -> Result<Value, ConfigError> {
    let mut command = Command::new("node");
    command
        .arg("--input-type=module")
        .arg("--eval")
        .arg(NODE_LOADER)
        .arg(path);
    if cwd.is_dir() {
        command.current_dir(cwd);
    }
    let output = command.output().map_err(|error| {
        parse_error(
            path,
            format!("Cannot start Node.js to load the configuration: {error}"),
        )
    })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        let message = if stderr.is_empty() { stdout } else { stderr };
        return Err(parse_error(
            path,
            if message.is_empty() {
                "Node.js failed to load the configuration".to_owned()
            } else {
                message
            },
        ));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let Some(marker) = stdout.rfind(MODULE_MARKER) else {
        return Err(parse_error(
            path,
            "Node.js did not return a configuration value",
        ));
    };
    let rest = &stdout[marker + MODULE_MARKER.len()..];
    let payload = rest.lines().next().unwrap_or(rest);
    serde_json::from_str(payload).map_err(|error| parse_error(path, error.to_string()))
}

fn import_shape_error(containing: &Path) -> ConfigError {
    parse_error(
        containing,
        "Key $import must contain a string or a list of strings",
    )
}

/// Validates and resolves import paths against `containing`, checking for self-imports
/// and cycles in `stack`. `stack` contains `containing` as its last element.
pub(super) fn validate_imports(
    containing: &Path,
    imports: Value,
    stack: &[PathBuf],
) -> Result<Vec<PathBuf>, ConfigError> {
    let names = match imports {
        Value::String(name) => vec![name],
        Value::Array(items) => {
            let mut names = Vec::with_capacity(items.len());
            for item in items {
                let Value::String(name) = item else {
                    return Err(import_shape_error(containing));
                };
                names.push(name);
            }
            names
        }
        _ => return Err(import_shape_error(containing)),
    };

    let directory = parent_of(containing);
    let mut resolved_paths = Vec::with_capacity(names.len());
    for name in names {
        let resolved = absolute(&directory.join(name));
        if resolved.as_path() == containing {
            return Err(parse_error(
                containing,
                format!("Self-import detected in {}", containing.display()),
            ));
        }
        if let Some(index) = stack.iter().position(|entry| entry == &resolved) {
            let mut chain: Vec<String> = stack[index..]
                .iter()
                .map(|entry| entry.display().to_string())
                .collect();
            chain.push(resolved.display().to_string());
            let numbered = chain
                .iter()
                .enumerate()
                .map(|(number, entry)| format!("{}. {entry}", number + 1))
                .collect::<Vec<_>>()
                .join("\n");
            return Err(parse_error(
                containing,
                format!(
                    "Circular import detected:\n{numbered} (same as {})",
                    index + 1
                ),
            ));
        }
        resolved_paths.push(resolved);
    }
    Ok(resolved_paths)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::test_support::TempDir;
    use crate::config::Config;

    #[test]
    fn javascript_configs_are_loaded_through_node() {
        let dir = TempDir::new("js-config");
        let path = dir.write(
            "oxstyle.config.mjs",
            "export default { rules: { 'length-zero-no-unit': true } };",
        );
        let (config, issues) = Config::from_file(&path).expect("loads ESM");
        assert!(issues.is_empty(), "{issues:?}");
        assert!(config.rules.contains_key("length-zero-no-unit"));

        let path = dir.write(
            "config.cjs",
            "module.exports = { rules: { 'block-no-empty': true } };",
        );
        let (config, issues) = Config::from_file(&path).expect("loads CJS");
        assert!(issues.is_empty(), "{issues:?}");
        assert!(config.rules.contains_key("block-no-empty"));

        let path = dir.write(
            "split.mjs",
            "export default { rules: { 'color-named': /never/ } };",
        );
        let (config, _) = Config::from_file(&path).expect("loads RegExp");
        assert_eq!(
            config.print_value(&dir.0.join("a.css"))["rules"]["color-named"],
            json!(["/never/"])
        );
    }
}
