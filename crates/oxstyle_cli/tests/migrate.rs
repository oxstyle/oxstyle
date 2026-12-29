use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};

use serde_json::{Value, json};

static TEMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/migrate")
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
            "oxstyle-migrate-{}-{case}-{id}",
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

    fn write(&self, name: &str, text: &str) {
        let path = self.root.join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, text).unwrap();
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

fn stdout_text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr_text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn stdout_json(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "expected JSON on stdout: {error}\nstdout:\n{}\nstderr:\n{}",
            stdout_text(output),
            stderr_text(output)
        )
    })
}

fn write_output(project: &Project, name: &str, output: &Output) {
    fs::write(project.root.join(name), &output.stdout).unwrap();
}

fn lint_with_migrated_config(project: &Project, file: &str, without_node: bool) -> Output {
    if without_node {
        project.run_without_node(&["--formatter", "json", file])
    } else {
        project.run(&["--formatter", "json", file])
    }
}

#[test]
fn standard_preset_migrates_cleanly_and_output_lints() {
    let project = Project::new("standard");
    let output = project.run_without_node(&["--migrate", "stylelint.json"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    assert!(output.stderr.is_empty(), "{}", stderr_text(&output));
    let config = stdout_json(&output);
    assert_eq!(
        config,
        json!({
            "extends": ["stylelint-config-standard"],
            "defaultSeverity": "warning",
            "ignoreFiles": ["dist/**"],
            "rules": {
                "block-no-empty": true,
                "color-hex-length": ["short", { "severity": "error" }]
            }
        })
    );
    write_output(&project, ".oxstylerc.json", &output);
    let lint = lint_with_migrated_config(&project, "input.css", true);
    assert_eq!(lint.status.code(), Some(2), "{}", stderr_text(&lint));
    let report: Value = serde_json::from_slice(&lint.stderr).unwrap();
    assert_eq!(report[0]["warnings"][0]["rule"], "color-hex-length");
}

#[test]
fn stylistic_plugin_is_stripped_without_node() {
    let project = Project::new("stylistic");
    let output = project.run_without_node(&["--migrate", "stylelint.json"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    let config = stdout_json(&output);
    assert_eq!(
        config,
        json!({
            "rules": {
                "@stylistic/color-hex-case": "lower",
                "@stylistic/block-opening-brace-space-before": "always"
            }
        })
    );
    let stderr = stderr_text(&output);
    assert!(stderr.contains("plugins[0]"), "{stderr}");
    assert!(stderr.contains("adapted"), "{stderr}");
    assert!(stderr.contains("@stylistic/stylelint-plugin"), "{stderr}");
    write_output(&project, ".oxstylerc.json", &output);
    let lint = lint_with_migrated_config(&project, "input.css", true);
    assert_eq!(lint.status.code(), Some(2), "{}", stderr_text(&lint));
    let report: Value = serde_json::from_slice(&lint.stderr).unwrap();
    let rules: Vec<&str> = report[0]["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|warning| warning["rule"].as_str())
        .collect();
    assert!(rules.contains(&"@stylistic/color-hex-case"), "{rules:?}");
}

#[test]
fn scss_less_order_plugins_are_stripped_and_builtin_custom_syntax_is_kept() {
    let project = Project::new("plugins");
    let output = project.run_without_node(&["--migrate", "stylelint.json"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    let config = stdout_json(&output);
    assert_eq!(config.get("plugins"), None);
    assert_eq!(config["customSyntax"], "postcss-scss");
    assert_eq!(
        config["rules"],
        json!({
            "scss/at-rule-no-unknown": true,
            "less/no-duplicate-variables": true,
            "order/properties-alphabetical-order": true
        })
    );
    let stderr = stderr_text(&output);
    for plugin in ["stylelint-scss", "stylelint-less", "stylelint-order"] {
        assert!(stderr.contains(plugin), "{plugin}: {stderr}");
    }
    write_output(&project, ".oxstylerc.json", &output);
    let lint = lint_with_migrated_config(&project, "input.scss", true);
    assert_eq!(lint.status.code(), Some(2), "{}", stderr_text(&lint));
    let report: Value = serde_json::from_slice(&lint.stderr).unwrap();
    assert!(
        report[0]["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|warning| warning["rule"] == "order/properties-alphabetical-order"),
        "{report}"
    );
}

#[test]
fn stylistic_extends_is_preserved_through_node() {
    let project = Project::new("stylistic-extends");
    let output = project.run(&["--migrate", "stylelint.json"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    assert!(output.stderr.is_empty(), "{}", stderr_text(&output));
    assert_eq!(
        stdout_json(&output),
        json!({ "extends": ["@stylistic/stylelint-config"] })
    );
    write_output(&project, ".oxstylerc.json", &output);
    let lint = lint_with_migrated_config(&project, "input.css", false);
    assert_eq!(lint.status.code(), Some(2), "{}", stderr_text(&lint));
    let report: Value = serde_json::from_slice(&lint.stderr).unwrap();
    assert!(
        report[0]["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|warning| warning["rule"] == "@stylistic/color-hex-case"),
        "{report}"
    );

    let without_node = project.run_without_node(&["--migrate", "stylelint.json"]);
    assert_eq!(
        without_node.status.code(),
        Some(78),
        "{}",
        stderr_text(&without_node)
    );
    assert!(
        stderr_text(&without_node).contains("Cannot start Node.js"),
        "{}",
        stderr_text(&without_node)
    );
}

#[test]
fn prettier_plugin_and_rule_are_removed_with_remediation() {
    let project = Project::new("prettier");
    let output = project.run(&["--migrate", "stylelint.json"]);
    assert_eq!(output.status.code(), Some(2), "{}", stderr_text(&output));
    assert_eq!(
        stdout_json(&output),
        json!({ "rules": { "block-no-empty": true } })
    );
    let stderr = stderr_text(&output);
    assert!(stderr.contains("plugins[0]"), "{stderr}");
    assert!(stderr.contains("stylelint-prettier"), "{stderr}");
    assert!(stderr.contains("rules.prettier/prettier"), "{stderr}");
    assert!(
        stderr.contains("Run Prettier as a separate tool"),
        "{stderr}"
    );
    assert!(stderr.contains("unsupported"), "{stderr}");

    write_output(&project, ".oxstylerc.json", &output);
    let lint = lint_with_migrated_config(&project, "input.css", false);
    assert_eq!(lint.status.code(), Some(2), "{}", stderr_text(&lint));
    let report: Value = serde_json::from_slice(&lint.stderr).unwrap();
    assert_eq!(report[0]["warnings"][0]["rule"], "block-no-empty");
}

#[test]
fn prettier_recommended_extends_is_dropped_after_removing_unsupported_parts() {
    let project = Project::new("prettier-extends");
    let output = project.run(&["--migrate", "stylelint.json"]);
    assert_eq!(output.status.code(), Some(2), "{}", stderr_text(&output));
    assert_eq!(
        stdout_json(&output),
        json!({ "rules": { "block-no-empty": true } })
    );
    let stderr = stderr_text(&output);
    assert!(
        stderr.contains("extends[0].rules.prettier/prettier"),
        "{stderr}"
    );
    assert!(
        stderr.contains("Removed extends \"stylelint-prettier/recommended\""),
        "{stderr}"
    );
    write_output(&project, ".oxstylerc.json", &output);
    let lint = lint_with_migrated_config(&project, "input.css", false);
    assert_eq!(lint.status.code(), Some(2), "{}", stderr_text(&lint));
    let report: Value = serde_json::from_slice(&lint.stderr).unwrap();
    assert_eq!(report[0]["warnings"][0]["rule"], "block-no-empty");
}

#[test]
fn html_extends_and_postcss_html_are_removed_and_output_lints_without_node() {
    let project = Project::new("html");
    let output = project.run(&["--migrate", "stylelint.json"]);
    assert_eq!(output.status.code(), Some(2), "{}", stderr_text(&output));
    assert_eq!(
        stdout_json(&output),
        json!({ "rules": { "block-no-empty": true } })
    );
    let stderr = stderr_text(&output);
    assert!(
        stderr.contains("extends[0].overrides[0].customSyntax"),
        "{stderr}"
    );
    assert!(stderr.contains("postcss-html"), "{stderr}");
    assert!(stderr.contains("embedded styles"), "{stderr}");
    assert!(
        stderr.contains("Removed extends \"stylelint-config-html\""),
        "{stderr}"
    );
    write_output(&project, ".oxstylerc.json", &output);
    let lint = lint_with_migrated_config(&project, "input.html", true);
    assert_eq!(lint.status.code(), Some(2), "{}", stderr_text(&lint));
    let report: Value = serde_json::from_slice(&lint.stderr).unwrap();
    assert_eq!(report[0]["warnings"][0]["rule"], "block-no-empty");
}

#[test]
fn builtin_custom_syntax_reference_files_overrides_and_language_options_are_preserved() {
    let project = Project::new("custom-syntax");
    let output = project.run_without_node(&["--migrate", "stylelint.json"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    assert!(output.stderr.is_empty(), "{}", stderr_text(&output));
    let config = stdout_json(&output);
    assert_eq!(config["customSyntax"], "postcss-scss");
    assert_eq!(config["referenceFiles"][0]["customSyntax"], "postcss-html");
    assert_eq!(config["defaultSeverity"], "warning");
    assert_eq!(
        config["languageOptions"]["directionality"]["block"],
        "top-to-bottom"
    );
    assert_eq!(
        config["overrides"][0],
        json!({ "files": "*.css", "customSyntax": "scss" })
    );
    write_output(&project, ".oxstylerc.json", &output);
    project.write("input.css", "a { color: #fff; }\n");
    let check = project.run_without_node(&["--print-config", "input.css"]);
    assert_eq!(check.status.code(), Some(0), "{}", stderr_text(&check));
    let resolved: Value = serde_json::from_slice(&check.stdout).unwrap();
    assert_eq!(resolved["rules"]["block-no-empty"], json!([true]));
}

#[test]
fn unsupported_processors_and_stylelint_options_are_removed_with_remediation() {
    let project = Project::new("unsupported-options");
    let output = project.run_without_node(&["--migrate", "stylelint.json"]);
    assert_eq!(output.status.code(), Some(2), "{}", stderr_text(&output));
    assert_eq!(
        stdout_json(&output),
        json!({ "rules": { "block-no-empty": true } })
    );
    let stderr = stderr_text(&output);
    for (key, remediation) in [
        ("processors", "Stylelint processors are not executed"),
        ("ignorePath", "--ignore-path"),
        ("disableDefaultIgnores", "--disable-default-ignores"),
        ("globbyOptions", "--globby-options"),
        (
            "pluginFunctions",
            "JavaScript plugin functions are not executed",
        ),
        ("codeFilename", "--stdin-filename"),
        ("configBasedir", "--config-basedir"),
        ("totallyUnknown", "unknown Stylelint config property"),
    ] {
        assert!(stderr.contains(key), "{key}: {stderr}");
        assert!(
            stderr
                .to_ascii_lowercase()
                .contains(&remediation.to_ascii_lowercase()),
            "{key}: {stderr}"
        );
    }
    write_output(&project, ".oxstylerc.json", &output);
    project.write("input.css", "a {}\n");
    let lint = lint_with_migrated_config(&project, "input.css", true);
    assert_eq!(lint.status.code(), Some(2), "{}", stderr_text(&lint));
}

#[test]
fn javascript_and_typescript_configs_load_through_node_into_valid_output() {
    let js = Project::new("js");
    let output = js.run(&["--migrate", "stylelint.config.mjs"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    let text = stdout_text(&output);
    assert!(text.starts_with("export default "), "{text}");
    assert!(!text.contains("plugins"), "{text}");
    assert!(text.contains("scss/at-rule-no-unknown"), "{text}");
    let written = js.run(&[
        "--migrate",
        "stylelint.config.mjs",
        "--migrate-output",
        ".oxstylerc.json",
    ]);
    assert_eq!(written.status.code(), Some(0), "{}", stderr_text(&written));
    assert!(written.stdout.is_empty());
    let config: Value =
        serde_json::from_str(&fs::read_to_string(js.root.join(".oxstylerc.json")).unwrap())
            .unwrap();
    assert_eq!(
        config,
        json!({
            "rules": {
                "block-no-empty": true,
                "scss/at-rule-no-unknown": true
            }
        })
    );

    let ts = Project::new("ts");
    let output = ts.run(&["--migrate", "stylelint.config.ts"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    let text = stdout_text(&output);
    assert!(text.starts_with("export default "), "{text}");
    assert!(text.contains("\"color-hex-length\": \"short\""), "{text}");
    let written = ts.run(&[
        "--migrate",
        "stylelint.config.ts",
        "--migrate-output",
        ".oxstylerc.json",
    ]);
    assert_eq!(written.status.code(), Some(0), "{}", stderr_text(&written));
    ts.write("input.css", "a { color: #ffffff; }\n");
    let lint = lint_with_migrated_config(&ts, "input.css", true);
    assert_eq!(lint.status.code(), Some(2), "{}", stderr_text(&lint));
    let report: Value = serde_json::from_slice(&lint.stderr).unwrap();
    assert_eq!(report[0]["warnings"][0]["rule"], "color-hex-length");
}

#[test]
fn jsonc_migration_keeps_comments_and_stays_node_free() {
    let project = Project::new("jsonc");
    let output = project.run_without_node(&["--migrate", "stylelint.jsonc"]);
    assert_eq!(output.status.code(), Some(2), "{}", stderr_text(&output));
    let text = stdout_text(&output);
    assert!(
        text.contains("// Keep the standard preset and our comment."),
        "{text}"
    );
    assert!(text.contains("/* Rules for the project. */"), "{text}");
    assert!(
        text.contains("// Keep this rule: it is supported."),
        "{text}"
    );
    assert!(!text.contains("\"plugins\""), "{text}");
    assert!(!text.contains("\"prettier/prettier\""), "{text}");
    project.write(".oxstylerc.jsonc", &text);
    project.write("input.css", "a { color: #ffffff; }\n");
    let lint = project.run_without_node(&["--formatter", "json", "input.css"]);
    assert_eq!(lint.status.code(), Some(2), "{}", stderr_text(&lint));
    let report: Value = serde_json::from_slice(&lint.stderr).unwrap();
    assert!(
        report[0]["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|warning| warning["rule"] == "color-hex-length"),
        "{report}"
    );
}

#[test]
fn output_file_is_non_destructive_without_force() {
    let project = Project::new("standard");
    let dry_run = project.run_without_node(&["--migrate", "stylelint.json"]);
    assert_eq!(dry_run.status.code(), Some(0), "{}", stderr_text(&dry_run));
    assert!(!project.root.join(".oxstylerc.json").exists());

    let first = project.run_without_node(&[
        "--migrate",
        "stylelint.json",
        "--migrate-output",
        ".oxstylerc.json",
    ]);
    assert_eq!(first.status.code(), Some(0), "{}", stderr_text(&first));
    assert!(first.stdout.is_empty());
    let written = fs::read_to_string(project.root.join(".oxstylerc.json")).unwrap();
    assert!(written.contains("stylelint-config-standard"), "{written}");

    project.write(".oxstylerc.json", "sentinel\n");
    let second = project.run_without_node(&[
        "--migrate",
        "stylelint.json",
        "--migrate-output",
        ".oxstylerc.json",
    ]);
    assert_eq!(second.status.code(), Some(1), "{}", stderr_text(&second));
    assert!(
        stderr_text(&second).contains("--force"),
        "{}",
        stderr_text(&second)
    );
    assert_eq!(
        fs::read_to_string(project.root.join(".oxstylerc.json")).unwrap(),
        "sentinel\n"
    );

    let forced = project.run_without_node(&[
        "--migrate",
        "stylelint.json",
        "--migrate-output",
        ".oxstylerc.json",
        "--force",
    ]);
    assert_eq!(forced.status.code(), Some(0), "{}", stderr_text(&forced));
    let written = fs::read_to_string(project.root.join(".oxstylerc.json")).unwrap();
    assert!(written.contains("stylelint-config-standard"), "{written}");
    assert_ne!(written, "sentinel\n");
}

#[test]
fn invalid_rule_options_and_unknown_rules_are_removed_with_remediation() {
    let project = Project::new("invalid-rules");
    let output = project.run_without_node(&["--migrate", "stylelint.json"]);
    assert_eq!(output.status.code(), Some(2), "{}", stderr_text(&output));
    assert_eq!(
        stdout_json(&output),
        json!({
            "rules": {
                "block-no-empty": true,
                "color-hex-length": "long"
            }
        })
    );
    let stderr = stderr_text(&output);
    assert!(stderr.contains("rules.number-max-precision"), "{stderr}");
    assert!(
        stderr.contains("Invalid primary option for rule number-max-precision"),
        "{stderr}"
    );
    assert!(stderr.contains("rules.puppeteer/no-such-rule"), "{stderr}");
    assert!(
        stderr.contains("Unknown rule puppeteer/no-such-rule"),
        "{stderr}"
    );
    assert!(stderr.contains("oxstyle --rules"), "{stderr}");
    write_output(&project, ".oxstylerc.json", &output);
    project.write("input.css", "a { color: #fff; }\n");
    let lint = lint_with_migrated_config(&project, "input.css", true);
    assert_eq!(lint.status.code(), Some(2), "{}", stderr_text(&lint));
    let report: Value = serde_json::from_slice(&lint.stderr).unwrap();
    assert_eq!(report[0]["warnings"][0]["rule"], "color-hex-length");
}

#[test]
fn direct_unsupported_custom_syntax_is_removed_at_root_and_in_overrides() {
    let project = Project::new("custom-syntax-unsupported");
    let output = project.run_without_node(&["--migrate", "stylelint.json"]);
    assert_eq!(output.status.code(), Some(2), "{}", stderr_text(&output));
    assert_eq!(
        stdout_json(&output),
        json!({ "rules": { "block-no-empty": true } })
    );
    let stderr = stderr_text(&output);
    assert!(stderr.contains("customSyntax"), "{stderr}");
    assert!(stderr.contains("postcss-html"), "{stderr}");
    assert!(stderr.contains("embedded styles"), "{stderr}");
    assert!(stderr.contains("overrides[0].customSyntax"), "{stderr}");
    assert!(
        stderr.contains("Removed override because no supported settings remain"),
        "{stderr}"
    );
    write_output(&project, ".oxstylerc.json", &output);
    let lint = lint_with_migrated_config(&project, "input.css", true);
    assert_eq!(lint.status.code(), Some(2), "{}", stderr_text(&lint));
}

#[test]
fn migrate_cli_usage_and_load_errors_exit_64_and_78() {
    let project = Project::new("standard");
    let conflict = project.run(&["--migrate", "stylelint.json", "input.css"]);
    assert_eq!(
        conflict.status.code(),
        Some(64),
        "{}",
        stderr_text(&conflict)
    );
    let force = project.run(&["--migrate", "stylelint.json", "--force"]);
    assert_eq!(force.status.code(), Some(64), "{}", stderr_text(&force));

    let missing = project.run_without_node(&["--migrate", "missing.json"]);
    assert_eq!(missing.status.code(), Some(78), "{}", stderr_text(&missing));
    assert!(
        stderr_text(&missing).contains("Cannot read"),
        "{}",
        stderr_text(&missing)
    );

    project.write("stylelint.yaml", "rules:\n  block-no-empty: true\n");
    let unsupported = project.run_without_node(&["--migrate", "stylelint.yaml"]);
    assert_eq!(
        unsupported.status.code(),
        Some(78),
        "{}",
        stderr_text(&unsupported)
    );
    assert!(
        stderr_text(&unsupported).contains("Unsupported config format"),
        "{}",
        stderr_text(&unsupported)
    );
}
