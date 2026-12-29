use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};

use serde_json::{Value, json};

static TEMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/config-compatibility")
}

fn copy_dir(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        let target = dst.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&path, &target);
        } else {
            fs::copy(&path, &target).unwrap();
        }
    }
}

struct Project {
    root: PathBuf,
    no_node_path: PathBuf,
}

impl Project {
    fn new(case: &str) -> Self {
        let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "oxstyle-config-compatibility-{}-{case}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let fixtures = fixtures_dir();
        copy_dir(&fixtures.join("cases").join(case), &root);
        copy_dir(&fixtures.join("packages"), &root.join("node_modules"));
        let no_node_path = root.join("path-without-node");
        fs::create_dir_all(&no_node_path).unwrap();
        Self { root, no_node_path }
    }

    fn run(&self, args: &[&str]) -> Output {
        run_binary(&self.root, args, None)
    }

    fn run_without_node(&self, args: &[&str]) -> Output {
        run_binary(&self.root, args, Some(&self.no_node_path))
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn run_binary(dir: &Path, args: &[&str], path: Option<&Path>) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_oxstyle"));
    command.current_dir(dir).args(args);
    if let Some(path) = path {
        command.env("PATH", path);
    }
    command.output().unwrap()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn diagnostic(warning: &Value) -> Value {
    json!({
        "line": warning["line"],
        "column": warning["column"],
        "endLine": warning["endLine"],
        "endColumn": warning["endColumn"],
        "rule": warning["rule"],
        "severity": warning["severity"],
        "text": warning["text"],
    })
}

fn json_report(output: &Output) -> Vec<Value> {
    let report: Value = serde_json::from_slice(&output.stderr)
        .unwrap_or_else(|error| panic!("expected a JSON report: {error}\n{}", stderr(output)));
    report
        .as_array()
        .and_then(|files| files.first())
        .and_then(|file| file["warnings"].as_array())
        .map(|warnings| warnings.iter().map(diagnostic).collect())
        .unwrap_or_default()
}

fn hex_length_warning(line: usize) -> Value {
    json!({
        "line": line,
        "column": 12,
        "endLine": line,
        "endColumn": 19,
        "rule": "color-hex-length",
        "severity": "error",
        "text": "Expected \"#ffffff\" to be \"#fff\" (color-hex-length)",
    })
}

#[test]
fn builtin_standard_scss_and_less_presets_work_without_node() {
    let cases = [
        ("builtin-standard", "input.css", vec![hex_length_warning(1)]),
        (
            "builtin-standard-scss",
            "input.scss",
            vec![
                json!({
                    "line": 1,
                    "column": 1,
                    "endLine": 1,
                    "endColumn": 9,
                    "rule": "scss/dollar-variable-pattern",
                    "severity": "error",
                    "text": "Expected \"foo_Bar\" to match pattern \"^(-?[a-z][a-z0-9]*)(-[a-z0-9]+)*$\" (scss/dollar-variable-pattern)",
                }),
                hex_length_warning(2),
            ],
        ),
        (
            "builtin-standard-less",
            "input.less",
            vec![
                json!({
                    "line": 2,
                    "column": 2,
                    "endLine": 2,
                    "endColumn": 3,
                    "rule": "less/no-duplicate-variables",
                    "severity": "error",
                    "text": "unexpected duplicate property in \"a\" (less/no-duplicate-variables)",
                }),
                hex_length_warning(3),
            ],
        ),
    ];

    for (case, file, expected) in cases {
        let project = Project::new(case);
        let output = project.run_without_node(&["--formatter", "json", file]);
        assert_eq!(output.status.code(), Some(2), "{case}: {}", stderr(&output));
        assert_eq!(json_report(&output), expected, "{case}");
    }
}

#[test]
fn stylistic_stylelint_config_works_through_node() {
    let project = Project::new("stylistic-stylelint-config");
    let output = project.run(&["--formatter", "json", "input.css"]);
    assert_eq!(output.status.code(), Some(2), "{}", stderr(&output));
    assert_eq!(
        json_report(&output),
        vec![
            json!({
                "line": 1,
                "column": 1,
                "endLine": 1,
                "endColumn": 2,
                "rule": "@stylistic/block-opening-brace-space-before",
                "severity": "error",
                "text": "Expected single space before \"{\" (@stylistic/block-opening-brace-space-before)",
            }),
            json!({
                "line": 1,
                "column": 9,
                "endLine": 1,
                "endColumn": 13,
                "rule": "@stylistic/color-hex-case",
                "severity": "error",
                "text": "Expected \"#FFF\" to be \"#fff\" (@stylistic/color-hex-case)",
            }),
            json!({
                "line": 1,
                "column": 14,
                "endLine": 1,
                "endColumn": 15,
                "rule": "@stylistic/no-missing-end-of-source-newline",
                "severity": "error",
                "text": "Unexpected missing end-of-source newline (@stylistic/no-missing-end-of-source-newline)",
            }),
            json!({
                "line": 1,
                "column": 9,
                "endLine": 1,
                "endColumn": 10,
                "rule": "@stylistic/declaration-colon-space-after",
                "severity": "error",
                "text": "Expected single space after \":\" with a single-line declaration (@stylistic/declaration-colon-space-after)",
            }),
            json!({
                "line": 1,
                "column": 13,
                "endLine": 1,
                "endColumn": 14,
                "rule": "@stylistic/block-closing-brace-space-before",
                "severity": "error",
                "text": "Expected single space before \"}\" of a single-line block (@stylistic/block-closing-brace-space-before)",
            }),
            json!({
                "line": 1,
                "column": 3,
                "endLine": 1,
                "endColumn": 4,
                "rule": "@stylistic/block-opening-brace-space-after",
                "severity": "error",
                "text": "Expected single space after \"{\" of a single-line block (@stylistic/block-opening-brace-space-after)",
            }),
        ]
    );

    let without_node = project.run_without_node(&["--formatter", "json", "input.css"]);
    assert_eq!(without_node.status.code(), Some(78));
    assert!(
        stderr(&without_node).contains("Cannot start Node.js to load the configuration"),
        "{}",
        stderr(&without_node)
    );
}

#[test]
fn stylistic_stylelint_config_scss_and_less_differ_from_stylelint() {
    let project = Project::new("stylistic-stylelint-config");
    for (file, namespace) in [("input.scss", "scss"), ("input.less", "less")] {
        let output = project.run(&["--formatter", "json", file]);
        assert_eq!(output.status.code(), Some(2), "{file}: {}", stderr(&output));
        let warnings = json_report(&output);
        assert_eq!(warnings.len(), 12, "{file}: {warnings:?}");
        let rules: Vec<&str> = warnings
            .iter()
            .filter_map(|warning| warning["rule"].as_str())
            .collect();
        let scoped = format!("@stylistic/{namespace}/color-hex-case");
        assert!(rules.contains(&"@stylistic/color-hex-case"), "{file}");
        assert!(rules.contains(&scoped.as_str()), "{file}");
        let colors = warnings
            .iter()
            .filter(|warning| {
                warning["rule"] == "@stylistic/color-hex-case" || warning["rule"] == scoped
            })
            .count();
        assert_eq!(colors, 2, "{file}: {warnings:?}");
    }
}

#[test]
fn stylelint_config_html_reports_unsupported_postcss_html_syntax() {
    let project = Project::new("stylelint-config-html");
    let output = project.run(&["input.html"]);
    assert_eq!(output.status.code(), Some(78), "{}", stderr(&output));
    let text = stderr(&output);
    assert_eq!(
        text.matches("Unsupported customSyntax: postcss-html")
            .count(),
        6,
        "{text}"
    );
    assert!(text.contains("invalid configuration"), "{text}");
}

#[test]
fn stylelint_config_recommended_vue_reports_unsupported_postcss_html_syntax() {
    let project = Project::new("stylelint-config-recommended-vue");
    let output = project.run(&["input.vue"]);
    assert_eq!(output.status.code(), Some(78), "{}", stderr(&output));
    let text = stderr(&output);
    assert_eq!(
        text.matches("Unsupported customSyntax: postcss-html")
            .count(),
        6,
        "{text}"
    );
    assert!(text.contains("invalid configuration"), "{text}");
}

#[test]
fn stylelint_prettier_fails_on_unexecuted_plugin_rule() {
    let project = Project::new("stylelint-prettier");
    let output = project.run(&["input.css"]);
    assert_eq!(output.status.code(), Some(78), "{}", stderr(&output));
    let text = stderr(&output);
    assert!(
        text.contains("rules.prettier/prettier: Unknown rule prettier/prettier"),
        "{text}"
    );
    assert!(
        text.contains(
            "plugins: is a Stylelint option that oxstyle does not support; it is ignored"
        ),
        "{text}"
    );
}

#[test]
fn stale_stylelint_config_prettier_is_rejected_like_stylelint_18() {
    let project = Project::new("stylelint-config-prettier");
    let output = project.run(&["input.css"]);
    assert_eq!(output.status.code(), Some(78), "{}", stderr(&output));
    let text = stderr(&output);
    assert_eq!(text.matches("Unknown rule ").count(), 73, "{text}");
    assert!(
        text.contains("rules.indentation: Unknown rule indentation"),
        "{text}"
    );
    assert!(
        text.contains("rules.block-opening-brace-newline-after: Unknown rule block-opening-brace-newline-after"),
        "{text}"
    );
    assert!(text.contains("invalid configuration"), "{text}");
}
