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
use crate::diagnostic::{Linted, RunFile, StylelintWarning};

const DEFAULT_SUPPRESSION_FILENAME: &str = "oxstyle-suppressions.json";
pub(crate) const STALE_SUPPRESSION_RULE: &str = "suppressions";
type RuleSuppressions = BTreeMap<String, u64>;
type SuppressionMap = BTreeMap<String, RuleSuppressions>;

#[derive(Debug, Default)]
struct StaleSuppressions {
    /// File keys with stale rules; an empty rule list marks a stale file entry.
    files: BTreeMap<String, Vec<String>>,
}

impl StaleSuppressions {
    fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    fn diagnostic_message(&self, command: &str) -> String {
        let file_count = self.files.len();
        let file_word = if file_count == 1 { "file" } else { "files" };
        let entries = self
            .files
            .iter()
            .map(|(file, rules)| {
                if rules.is_empty() {
                    format!("{file} (empty rule map)")
                } else {
                    format!("{file} ({})", rules.join(", "))
                }
            })
            .collect::<Vec<_>>()
            .join(", ");
        let pronoun = if file_count == 1 { "it" } else { "them" };
        format!(
            "Stale suppressions in {file_count} {file_word}: {entries}. Run `{command}` to remove {pronoun}. ({STALE_SUPPRESSION_RULE})"
        )
    }
}

fn shell_quote(arg: &str) -> String {
    if !arg.is_empty()
        && arg.chars().all(|character| {
            character.is_ascii_alphanumeric()
                || matches!(
                    character,
                    '_' | '-' | '.' | '/' | '\\' | ':' | '@' | '%' | '+' | '=' | ',' | '~'
                )
        })
    {
        arg.to_owned()
    } else {
        format!("\"{}\"", arg.replace('"', "\\\""))
    }
}

fn prune_command(options: &SuppressionOptions, targets: &[PathBuf]) -> String {
    let mut parts = vec!["oxstyle".to_owned(), "--prune-suppressions".to_owned()];
    if let Some(location) = options.location.as_deref() {
        parts.push(shell_quote(&format!("--suppress-location={location}")));
    }
    if targets.is_empty() {
        parts.push(".".to_owned());
    } else {
        parts.extend(targets.iter().map(|target| {
            let target = target.to_string_lossy();
            shell_quote(&target)
        }));
    }
    parts.join(" ")
}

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

fn suppressions_parse_error(path: &Path, detail: impl std::fmt::Display) -> ProjectError {
    ProjectError::Lint(LintError::Suppressions(format!(
        "Failed to parse suppressions file at {}: {detail}. The file was left unchanged.",
        path.display()
    )))
}

fn json_path_key(base: &str, key: &str) -> String {
    if !key.is_empty()
        && key
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '_')
    {
        format!("{base}.{key}")
    } else {
        let quoted = serde_json::to_string(key).unwrap_or_else(|_| format!("{key:?}"));
        format!("{base}[{quoted}]")
    }
}

fn load_suppressions(path: &Path) -> Result<SuppressionMap, ProjectError> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(SuppressionMap::new()),
        Err(error) => {
            return Err(ProjectError::Lint(LintError::Suppressions(format!(
                "Failed to read suppressions file at {}: {error}. The file was left unchanged.",
                path.display()
            ))));
        }
    };
    let value: Value = serde_json::from_str(&text)
        .map_err(|error| suppressions_parse_error(path, format!("invalid JSON: {error}")))?;
    let root = value
        .as_object()
        .ok_or_else(|| suppressions_parse_error(path, "expected a JSON object at schema path $"))?;
    let mut suppressions = SuppressionMap::new();
    for (file, rules) in root {
        let file_path = json_path_key("$", file);
        let rules = rules.as_object().ok_or_else(|| {
            suppressions_parse_error(
                path,
                format!("expected an object of rule counts at schema path {file_path}"),
            )
        })?;
        let mut parsed_rules = RuleSuppressions::new();
        for (rule, data) in rules {
            let rule_path = json_path_key(&file_path, rule);
            let data = data.as_object().ok_or_else(|| {
                suppressions_parse_error(
                    path,
                    format!("expected an object with a \"count\" field at schema path {rule_path}"),
                )
            })?;
            let count_path = format!("{rule_path}.count");
            let count = data
                .get("count")
                .ok_or_else(|| {
                    suppressions_parse_error(
                        path,
                        format!("missing \"count\" at schema path {count_path}"),
                    )
                })?
                .as_u64()
                .ok_or_else(|| {
                    suppressions_parse_error(
                        path,
                        format!("expected a non-negative integer at schema path {count_path}"),
                    )
                })?;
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

fn suppression_file_exists(cwd: &Path, key: &str) -> bool {
    let path = Path::new(key);
    let resolved = if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    };
    resolved.try_exists().unwrap_or(false)
}

fn collect_stale_suppressions(
    files: &[RunFile],
    cwd: &Path,
    suppressions: &SuppressionMap,
) -> StaleSuppressions {
    let mut linted_counts: BTreeMap<String, RuleSuppressions> = BTreeMap::new();
    for file in files {
        let Some(linted) = &file.linted else {
            continue;
        };
        let key = suppression_relative_path(cwd, &file.source);
        let counts = suppression_counts(&linted.warnings);
        let entry = linted_counts.entry(key).or_default();
        for (rule, count) in counts {
            *entry.entry(rule).or_default() += count;
        }
    }

    let mut stale = StaleSuppressions::default();
    for (file_key, rules) in suppressions {
        if rules.is_empty() {
            stale.files.insert(file_key.clone(), Vec::new());
        } else if let Some(actual) = linted_counts.get(file_key) {
            let stale_rules: Vec<String> = rules
                .keys()
                .filter(|rule| actual.get(*rule).copied().unwrap_or(0) == 0)
                .cloned()
                .collect();
            if !stale_rules.is_empty() {
                stale.files.insert(file_key.clone(), stale_rules);
            }
        } else if !suppression_file_exists(cwd, file_key) {
            stale
                .files
                .insert(file_key.clone(), rules.keys().cloned().collect());
        }
    }
    stale
}

fn prune_stale_suppressions(suppressions: &mut SuppressionMap, stale: &StaleSuppressions) -> bool {
    let mut changed = false;
    for (file, stale_rules) in &stale.files {
        let Some(file_rules) = suppressions.get_mut(file) else {
            continue;
        };
        for rule in stale_rules {
            if file_rules.remove(rule).is_some() {
                changed = true;
            }
        }
    }
    let empty_rule_maps = suppressions
        .values()
        .filter(|rules| rules.is_empty())
        .count();
    suppressions.retain(|_, rules| !rules.is_empty());
    changed || empty_rule_maps > 0
}

fn push_stale_suppression_warning(linted: &mut Linted, message: String) {
    linted.warnings.push(StylelintWarning {
        line: 1,
        column: 1,
        end_line: 1,
        end_column: 1,
        rule: STALE_SUPPRESSION_RULE,
        severity: "warning",
        text: message,
        fix: None,
    });
    if !linted.edit_infos.is_empty() {
        linted.edit_infos.push(None);
    }
}

fn attach_stale_suppression_diagnostic(
    files: &mut Vec<RunFile>,
    cwd: &Path,
    path: &Path,
    options: &SuppressionOptions,
    targets: &[PathBuf],
    stale: &StaleSuppressions,
    quiet: &[bool],
) {
    if stale.is_empty() {
        return;
    }
    let run_quiet = !quiet.is_empty() && quiet.iter().all(|quiet| *quiet);
    if run_quiet {
        return;
    }
    let command = prune_command(options, targets);
    let message = stale.diagnostic_message(&command);
    let mut any_linted_stale = false;
    let mut attached = false;
    for (index, file) in files.iter_mut().enumerate() {
        if file.linted.is_none()
            || !stale
                .files
                .contains_key(&suppression_relative_path(cwd, &file.source))
        {
            continue;
        }
        any_linted_stale = true;
        if quiet.get(index).copied().unwrap_or(false) {
            continue;
        }
        if let Some(linted) = file.linted.as_mut() {
            push_stale_suppression_warning(linted, message.clone());
            attached = true;
        }
    }
    if attached || any_linted_stale || files.is_empty() {
        return;
    }
    let mut linted = Linted {
        warnings: Vec::new(),
        edit_infos: Vec::new(),
        fixed: None,
        autofixed: false,
        fixed_rules: Vec::new(),
        rules: Vec::new(),
        cached: false,
        rule_timings: Vec::new(),
    };
    push_stale_suppression_warning(&mut linted, message);
    files.push(RunFile {
        source: path.display().to_string(),
        linted: Some(linted),
        invalid_option_warnings: Vec::new(),
    });
}

pub(crate) fn apply_suppressions(
    files: &mut Vec<RunFile>,
    cwd: &Path,
    options: &SuppressionOptions,
    targets: &[PathBuf],
    quiet: &[bool],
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
    if options.prune && !exists {
        return Err(ProjectError::Usage(
            UsageError::SuppressionFileNotFoundForPrune(path),
        ));
    }
    if options.location.is_some()
        && !exists
        && !options.all
        && options.rules.is_empty()
        && !options.prune
    {
        return Err(ProjectError::Usage(UsageError::SuppressionFileNotFound(
            path,
        )));
    }
    if !(options.all || !options.rules.is_empty() || options.prune || exists) {
        return Ok(false);
    }
    let mut suppressions = load_suppressions(&path)?;
    if options.prune {
        let stale = collect_stale_suppressions(files, cwd, &suppressions);
        let changed = prune_stale_suppressions(&mut suppressions, &stale);
        let _ = apply_to_results(files, cwd, &suppressions);
        if changed {
            write_suppressions(&path, &suppressions)?;
        }
        return Ok(true);
    }
    if options.all || !options.rules.is_empty() {
        let rules = (!options.rules.is_empty()).then_some(options.rules.as_slice());
        suppress_results(files, cwd, &mut suppressions, rules);
        let unused = apply_to_results(files, cwd, &suppressions);
        prune_suppressions(&mut suppressions, &unused);
        write_suppressions(&path, &suppressions)?;
    } else {
        let stale = collect_stale_suppressions(files, cwd, &suppressions);
        let _ = apply_to_results(files, cwd, &suppressions);
        attach_stale_suppression_diagnostic(files, cwd, &path, options, targets, &stale, quiet);
    }
    Ok(true)
}
