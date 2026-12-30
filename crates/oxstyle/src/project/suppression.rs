//! Reading, matching, pruning and writing suppression files.

use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

use serde_json::{Map, Value};

use super::{
    absolute,
    error::{LintError, ProjectError, UsageError},
    run::SuppressionOptions,
};
use crate::diagnostic::{RunFile, StylelintWarning};

const DEFAULT_SUPPRESSION_FILENAME: &str = "oxstyle-suppressions.json";
type RuleSuppressions = BTreeMap<String, u64>;
type SuppressionMap = BTreeMap<String, RuleSuppressions>;

fn suppression_relative_path(cwd: &Path, source: &str) -> String {
    let path = Path::new(source);
    if !path.is_absolute() {
        return path.to_string_lossy().replace('\\', "/");
    }
    let cwd_components: Vec<_> = cwd.components().collect();
    let path_components: Vec<_> = path.components().collect();
    let common = cwd_components
        .iter()
        .zip(&path_components)
        .take_while(|(left, right)| left == right)
        .count();
    if common == 0 {
        return path.to_string_lossy().replace('\\', "/");
    }
    let mut relative = PathBuf::new();
    for _ in common..cwd_components.len() {
        relative.push("..");
    }
    for component in &path_components[common..] {
        relative.push(component.as_os_str());
    }
    if relative.as_os_str().is_empty() {
        relative.push(".");
    }
    relative.to_string_lossy().replace('\\', "/")
}

fn suppression_counts(warnings: &[StylelintWarning]) -> RuleSuppressions {
    let mut counts = RuleSuppressions::new();
    for warning in warnings {
        if warning.severity == "error" && !warning.rule.is_empty() {
            *counts.entry(warning.rule.to_owned()).or_default() += 1;
        }
    }
    counts
}

fn load_suppressions(path: &Path) -> Result<SuppressionMap, ProjectError> {
    let invalid = || {
        ProjectError::Lint(LintError::Suppressions(format!(
            "Failed to parse suppressions file at {}",
            path.display()
        )))
    };
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(SuppressionMap::new()),
        Err(_) => return Err(invalid()),
    };
    let value: Value = serde_json::from_str(&text).map_err(|_| invalid())?;
    let root = value.as_object().ok_or_else(invalid)?;
    let mut suppressions = SuppressionMap::new();
    for (file, rules) in root {
        let rules = rules.as_object().ok_or_else(invalid)?;
        let mut parsed_rules = RuleSuppressions::new();
        for (rule, data) in rules {
            let count = data
                .get("count")
                .and_then(Value::as_u64)
                .ok_or_else(invalid)?;
            parsed_rules.insert(rule.clone(), count);
        }
        suppressions.insert(file.clone(), parsed_rules);
    }
    Ok(suppressions)
}

fn write_suppressions(path: &Path, suppressions: &SuppressionMap) -> Result<(), ProjectError> {
    let mut root = Map::new();
    for (file, rules) in suppressions {
        let mut rule_map = Map::new();
        for (rule, count) in rules {
            let mut data = Map::new();
            data.insert("count".into(), Value::from(*count));
            rule_map.insert(rule.clone(), Value::Object(data));
        }
        root.insert(file.clone(), Value::Object(rule_map));
    }
    let mut text = serde_json::to_string_pretty(&Value::Object(root))
        .map_err(|error| ProjectError::Lint(LintError::Serialization(error.to_string())))?;
    text.push('\n');
    fs::write(path, text).map_err(|error| ProjectError::io(path, error))
}

fn suppress_results(
    files: &[RunFile],
    cwd: &Path,
    suppressions: &mut SuppressionMap,
    rules: Option<&[String]>,
) {
    for file in files {
        let Some(linted) = &file.linted else {
            continue;
        };
        let key = suppression_relative_path(cwd, &file.source);
        let counts = suppression_counts(&linted.warnings);
        for (rule, count) in counts {
            if rules.is_some_and(|rules| !rules.contains(&rule)) {
                continue;
            }
            suppressions
                .entry(key.clone())
                .or_default()
                .insert(rule, count);
        }
    }
}

fn apply_to_results(
    files: &mut [RunFile],
    cwd: &Path,
    suppressions: &SuppressionMap,
) -> SuppressionMap {
    let mut unused = SuppressionMap::new();
    for file in files {
        let Some(linted) = &mut file.linted else {
            continue;
        };
        let key = suppression_relative_path(cwd, &file.source);
        let Some(file_rules) = suppressions.get(&key) else {
            continue;
        };
        let counts = suppression_counts(&linted.warnings);
        for (rule, suppressed) in file_rules {
            let problems = counts.get(rule).copied().unwrap_or(0);
            if problems > 0 && problems <= *suppressed {
                linted.warnings.retain(|warning| warning.rule != rule);
            }
            if problems == 0 || problems < *suppressed {
                unused
                    .entry(key.clone())
                    .or_default()
                    .insert(rule.clone(), suppressed - problems);
            }
        }
    }
    unused
}

fn prune_suppressions(suppressions: &mut SuppressionMap, unused: &SuppressionMap) {
    for (file, unused_rules) in unused {
        let mut remove_file = false;
        if let Some(file_rules) = suppressions.get_mut(file) {
            for (rule, unused_count) in unused_rules {
                let Some(saved) = file_rules.get_mut(rule) else {
                    continue;
                };
                if *saved == *unused_count {
                    file_rules.remove(rule);
                } else {
                    *saved -= *unused_count;
                }
            }
            remove_file = file_rules.is_empty();
        }
        if remove_file {
            suppressions.remove(file);
        }
    }
}

pub(crate) fn apply_suppressions(
    files: &mut [RunFile],
    cwd: &Path,
    options: &SuppressionOptions,
) -> Result<bool, ProjectError> {
    let raw_location = options
        .location
        .as_deref()
        .unwrap_or(DEFAULT_SUPPRESSION_FILENAME);
    let looks_like_directory = raw_location.ends_with(['/', '\\']);
    let resolved = absolute(cwd, Path::new(raw_location));
    let path = if looks_like_directory || resolved.is_dir() {
        resolved.join(DEFAULT_SUPPRESSION_FILENAME)
    } else {
        resolved
    };
    let exists = path.try_exists().unwrap_or(false);
    if options.location.is_some() && !exists && !options.all && options.rules.is_empty() {
        return Err(ProjectError::Usage(UsageError::SuppressionFileNotFound));
    }
    if !(options.all || !options.rules.is_empty() || exists) {
        return Ok(false);
    }
    let mut suppressions = load_suppressions(&path)?;
    if options.all || !options.rules.is_empty() {
        let rules = (!options.rules.is_empty()).then_some(options.rules.as_slice());
        suppress_results(files, cwd, &mut suppressions, rules);
        let unused = apply_to_results(files, cwd, &suppressions);
        prune_suppressions(&mut suppressions, &unused);
        write_suppressions(&path, &suppressions)?;
    } else {
        let _ = apply_to_results(files, cwd, &suppressions);
    }
    Ok(true)
}
