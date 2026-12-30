use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::format::Context;
use crate::result::{LintResult, Severity};

use super::path::{absolute_context_cwd, resolve_against_base, write_relative_path};
use super::{
    PreparedWarning, append_prepared_warnings, max_entry_warnings, warning_without_rule_suffix,
};

fn find_git_root(start: &Path) -> Option<PathBuf> {
    start
        .ancestors()
        .find(|directory| directory.join(".git").exists())
        .map(Path::to_path_buf)
}

fn forward_slashes(path: &Path) -> String {
    let text = path.to_string_lossy();
    if cfg!(windows) {
        text.replace('\\', "/")
    } else {
        text.into_owned()
    }
}

fn gitlab_source_path<'context>(
    source: Option<&str>,
    ctx: &Context<'context>,
    cwd: &Path,
    git_root: Option<&Path>,
) -> String {
    let Some(source) = source.filter(|source| !source.is_empty()) else {
        return String::new();
    };
    if source.starts_with('<') {
        return source.to_owned();
    }
    let path = Path::new(source);
    let absolute = resolve_against_base(path, cwd);
    if let Some(root) = git_root
        && let Ok(relative) = absolute.strip_prefix(root)
    {
        return forward_slashes(relative);
    }
    if path.is_absolute() {
        let mut output = String::new();
        write_relative_path(&mut output, cwd, &absolute, ctx.render.process_cwd);
        return output;
    }
    forward_slashes(path)
}

fn gitlab_severity(severity: &Severity) -> &'static str {
    match severity {
        Severity::Error => "critical",
        Severity::Warning => "major",
        Severity::Info => "minor",
        Severity::Success => "info",
        Severity::Unknown(_) => "major",
    }
}

#[derive(Serialize)]
struct GitlabLocationLines {
    begin: usize,
    end: usize,
}

#[derive(Serialize)]
struct GitlabLocation {
    path: String,
    lines: GitlabLocationLines,
}

#[derive(Serialize)]
struct GitlabIssue {
    description: String,
    check_name: String,
    fingerprint: String,
    severity: &'static str,
    location: GitlabLocation,
}

fn gitlab_fingerprint(
    warning: &PreparedWarning<'_>,
    rule: Option<&str>,
    path: &str,
    description: &str,
    severity: &str,
) -> String {
    let line = warning.line.unwrap_or(0);
    let column = warning.column.unwrap_or(0);
    let end_line = warning.end_line.unwrap_or(line);
    let end_column = warning.end_column.unwrap_or(column);
    let mut hasher = DefaultHasher::new();
    line.hash(&mut hasher);
    column.hash(&mut hasher);
    end_line.hash(&mut hasher);
    end_column.hash(&mut hasher);
    path.hash(&mut hasher);
    rule.hash(&mut hasher);
    description.hash(&mut hasher);
    severity.hash(&mut hasher);
    format!("{:x}", hasher.finish())
}

/// Outputs a GitLab Code Quality report.
pub(crate) fn gitlab_report<'context>(entries: &[LintResult], ctx: &Context<'context>) -> String {
    let cwd = absolute_context_cwd(ctx);
    let git_root = find_git_root(&cwd);
    let mut issues = Vec::new();
    let mut prepared_warnings = Vec::with_capacity(max_entry_warnings(entries));
    for entry in entries {
        let path = gitlab_source_path(entry.source.as_deref(), ctx, &cwd, git_root.as_deref());
        prepared_warnings.clear();
        append_prepared_warnings(entry, &mut prepared_warnings);
        for warning in &prepared_warnings {
            let rule = warning.rule.filter(|rule| !rule.is_empty());
            let description = warning_without_rule_suffix(warning.rule, warning.text.as_ref());
            let severity = gitlab_severity(warning.severity);
            let line = warning.line.unwrap_or(0);
            let end_line = warning.end_line.unwrap_or(line);
            let fingerprint = gitlab_fingerprint(warning, rule, &path, description, severity);
            issues.push(GitlabIssue {
                description: description.to_owned(),
                check_name: rule.unwrap_or("").to_owned(),
                fingerprint,
                severity,
                location: GitlabLocation {
                    path: path.clone(),
                    lines: GitlabLocationLines {
                        begin: line,
                        end: end_line,
                    },
                },
            });
        }
    }
    serde_json::to_string_pretty(&issues).expect("a GitLab report is always serializable")
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::Path;

    use super::*;
    use crate::formatters::test_support::{context, context_at, entry, warning};
    use crate::result::{Severity, Warning};

    #[test]
    fn gitlab_report_prints_code_quality_json() {
        let metadata = BTreeMap::default();
        let ctx = context(&metadata);
        assert_eq!(gitlab_report(&[], &ctx), "[]");
        let mut error = warning(
            Some(1),
            Some(2),
            "color-no-invalid-hex",
            Severity::Error,
            "Unexpected invalid hex color \"#00\" (color-no-invalid-hex)",
        );
        error.end_line = Some(1);
        error.end_column = Some(5);
        let data = entry("a.css", vec![error]);
        let text = gitlab_report(std::slice::from_ref(&data), &ctx);
        let value: serde_json::Value = serde_json::from_str(&text).expect("valid JSON");
        let issues = value.as_array().expect("array");
        assert_eq!(issues.len(), 1);
        let issue = issues[0].as_object().expect("issue object");
        assert_eq!(issue.len(), 5);
        assert_eq!(issue["description"], "Unexpected invalid hex color \"#00\"");
        assert_eq!(issue["check_name"], "color-no-invalid-hex");
        assert_eq!(issue["severity"], "critical");
        assert_eq!(issue["location"]["path"], "a.css");
        assert_eq!(issue["location"]["lines"]["begin"], 1);
        assert_eq!(issue["location"]["lines"]["end"], 1);
        let fingerprint = issue["fingerprint"].as_str().expect("fingerprint");
        assert!(!fingerprint.is_empty());
        assert!(
            fingerprint
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()),
            "fingerprint is lowercase hex: {fingerprint}"
        );
        assert_eq!(
            gitlab_report(std::slice::from_ref(&data), &ctx),
            text,
            "identical input produces the same fingerprint"
        );
    }

    #[test]
    fn gitlab_report_maps_severities_and_keeps_distinct_fingerprints() {
        let metadata = BTreeMap::default();
        let ctx = context(&metadata);
        let data = entry(
            "a.css",
            vec![
                warning(Some(1), Some(1), "error-rule", Severity::Error, "Error"),
                warning(Some(1), Some(1), "warning-rule", Severity::Warning, "Warn"),
                warning(Some(1), Some(1), "info-rule", Severity::Info, "Info"),
                warning(Some(1), Some(1), "success-rule", Severity::Success, "Ok"),
                warning(
                    Some(1),
                    Some(1),
                    "unknown-rule",
                    Severity::Unknown("fatal".to_owned()),
                    "Unknown",
                ),
            ],
        );
        let value: serde_json::Value =
            serde_json::from_str(&gitlab_report(&[data], &ctx)).expect("valid JSON");
        let severities: Vec<&str> = value
            .as_array()
            .expect("array")
            .iter()
            .map(|issue| issue["severity"].as_str().expect("severity"))
            .collect();
        assert_eq!(severities, ["critical", "major", "minor", "info", "major"]);
        let fingerprints: std::collections::BTreeSet<&str> = value
            .as_array()
            .expect("array")
            .iter()
            .map(|issue| issue["fingerprint"].as_str().expect("fingerprint"))
            .collect();
        assert_eq!(fingerprints.len(), 5);

        let fingerprint = |source: &str, warning: Warning| -> String {
            let report = gitlab_report(&[entry(source, vec![warning])], &ctx);
            let value: serde_json::Value = serde_json::from_str(&report).expect("valid JSON");
            value[0]["fingerprint"]
                .as_str()
                .expect("fingerprint")
                .to_owned()
        };
        let base = |rule: &str, line: Option<usize>, severity: Severity, text: &str| {
            warning(line, Some(1), rule, severity, text)
        };
        let baseline = fingerprint("a.css", base("rule-a", Some(1), Severity::Error, "Message"));
        assert_eq!(
            fingerprint("a.css", base("rule-a", Some(1), Severity::Error, "Message")),
            baseline,
            "same warning hashes identically"
        );
        assert_ne!(
            fingerprint("a.css", base("rule-b", Some(1), Severity::Error, "Message")),
            baseline,
            "rule changes the fingerprint"
        );
        assert_ne!(
            fingerprint("a.css", base("rule-a", Some(2), Severity::Error, "Message")),
            baseline,
            "location changes the fingerprint"
        );
        assert_ne!(
            fingerprint(
                "a.css",
                base("rule-a", Some(1), Severity::Warning, "Message")
            ),
            baseline,
            "severity changes the fingerprint"
        );
        assert_ne!(
            fingerprint("a.css", base("rule-a", Some(1), Severity::Error, "Other")),
            baseline,
            "description changes the fingerprint"
        );
        assert_ne!(
            fingerprint("b.css", base("rule-a", Some(1), Severity::Error, "Message")),
            baseline,
            "path changes the fingerprint"
        );
    }

    #[test]
    fn gitlab_report_paths_are_relative_to_the_git_root() {
        let dir =
            std::env::temp_dir().join(format!("oxstyle-report-gitlab-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let repo = dir.join("repo");
        let subdir = repo.join("packages").join("foo");
        std::fs::create_dir_all(&subdir).expect("create temp dirs");
        std::fs::create_dir_all(repo.join(".git")).expect("create fake git dir");
        let metadata = BTreeMap::default();
        let ctx = context_at(&subdir, Path::new("/"), &metadata);
        let source = subdir.join("a.css").display().to_string();
        let data = entry(
            &source,
            vec![warning(Some(1), Some(1), "r", Severity::Error, "Oops")],
        );
        let value: serde_json::Value =
            serde_json::from_str(&gitlab_report(&[data], &ctx)).expect("valid JSON");
        assert_eq!(value[0]["location"]["path"], "packages/foo/a.css");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
