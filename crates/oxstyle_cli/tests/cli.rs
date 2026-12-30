use std::{
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
};

use serde_json::Value;

struct TempDir(PathBuf);

static TEMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

impl TempDir {
    fn new(name: &str) -> Self {
        let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "oxstyle-cli-test-{}-{name}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn write(dir: &Path, name: &str, text: &str) {
    let path = dir.join(name);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, text).unwrap();
}

fn run(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_oxstyle"))
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap()
}

fn run_with_stdin(dir: &Path, args: &[&str], input: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_oxstyle"))
        .current_dir(dir)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    child.wait_with_output().unwrap()
}

fn stderr_text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn ci_formatters_produce_valid_reports() {
    let dir = TempDir::new("formatters");
    write(
        dir.path(),
        ".oxstylerc.json",
        r#"{"rules":{"block-no-empty":true}}"#,
    );
    write(dir.path(), "a.css", "a {}");

    let output = run(dir.path(), &["--formatter", "checkstyle", "a.css"]);
    assert_eq!(output.status.code(), Some(2));
    let text = stderr_text(&output);
    assert!(text.starts_with("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n"));
    assert!(text.contains("<file name=\"a.css\">"), "{text}");
    assert!(text.contains("source=\"block-no-empty\""), "{text}");
    assert!(text.contains("severity=\"error\""), "{text}");

    let output = run(dir.path(), &["--formatter", "junit", "a.css"]);
    assert_eq!(output.status.code(), Some(2));
    let text = stderr_text(&output);
    assert!(
        text.contains("<testsuites name=\"Oxstyle\" tests=\"1\" failures=\"0\" errors=\"1\">"),
        "{text}"
    );
    assert!(
        text.contains("<testcase name=\"block-no-empty\">"),
        "{text}"
    );
    assert!(text.contains("<error message="), "{text}");

    let output = run(dir.path(), &["--formatter", "sarif", "a.css"]);
    assert_eq!(output.status.code(), Some(2));
    let value: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(value["version"], "2.1.0");
    let run = &value["runs"][0];
    assert_eq!(run["tool"]["driver"]["name"], "oxstyle");
    assert_eq!(run["results"][0]["ruleId"], "block-no-empty");
    assert_eq!(run["results"][0]["level"], "error");
    assert_eq!(run["columnKind"], "utf16CodeUnits");
}

#[test]
fn suppress_options_create_apply_and_validate_suppressions() {
    let dir = TempDir::new("suppressions");
    write(
        dir.path(),
        ".oxstylerc.json",
        r#"{"rules":{"block-no-empty":true,"color-no-invalid-hex":true}}"#,
    );
    write(dir.path(), "a.css", "a { color: #12; } b {}");
    let location = dir.path().join("custom-suppressions.json");

    let output = run(
        dir.path(),
        &[
            "--suppress=block-no-empty",
            &format!("--suppress-location={}", location.display()),
            "a.css",
        ],
    );
    assert_eq!(output.status.code(), Some(2));
    let stderr = stderr_text(&output);
    assert!(
        stderr.contains("The suppressions feature is experimental"),
        "{stderr}"
    );
    assert!(stderr.contains("color-no-invalid-hex"), "{stderr}");
    assert!(!stderr.contains("block-no-empty"), "{stderr}");
    let saved: Value = serde_json::from_str(&fs::read_to_string(&location).unwrap()).unwrap();
    assert_eq!(saved["a.css"]["block-no-empty"]["count"], 1, "{saved}");

    let output = run(
        dir.path(),
        &[
            &format!("--suppress-location={}", location.display()),
            "a.css",
        ],
    );
    assert_eq!(output.status.code(), Some(2));
    let stderr = stderr_text(&output);
    assert!(
        stderr.contains("The suppressions feature is experimental"),
        "{stderr}"
    );
    assert!(!stderr.contains("block-no-empty"), "{stderr}");
    assert!(stderr.contains("color-no-invalid-hex"), "{stderr}");

    let output = run(
        dir.path(),
        &[
            "--suppress",
            &format!("--suppress-location={}", location.display()),
            "a.css",
        ],
    );
    assert_eq!(output.status.code(), Some(0));
    let saved: Value = serde_json::from_str(&fs::read_to_string(&location).unwrap()).unwrap();
    assert_eq!(saved.as_object().unwrap().len(), 1, "{saved}");
    assert_eq!(saved["a.css"]["block-no-empty"]["count"], 1, "{saved}");
    assert_eq!(
        saved["a.css"]["color-no-invalid-hex"]["count"], 1,
        "{saved}"
    );

    let output = run(
        dir.path(),
        &["--suppress", "--suppress=block-no-empty", "a.css"],
    );
    assert_eq!(output.status.code(), Some(64));
    assert!(stderr_text(&output).contains("cannot be used together"));

    let output = run_with_stdin(dir.path(), &["--suppress"], b"a {}");
    assert_eq!(output.status.code(), Some(64));
    assert!(stderr_text(&output).contains("cannot be used with piped-in code"));

    let missing = dir.path().join("missing.json");
    let output = run(
        dir.path(),
        &[
            &format!("--suppress-location={}", missing.display()),
            "a.css",
        ],
    );
    assert_eq!(output.status.code(), Some(64));
    assert!(stderr_text(&output).contains("suppressions file does not exist"));

    let default_location = dir.path().join("oxstyle-suppressions.json");
    let output = run(dir.path(), &["--suppress", "a.css"]);
    assert_eq!(output.status.code(), Some(0));
    assert!(stderr_text(&output).contains("The suppressions feature is experimental"));
    let saved: Value =
        serde_json::from_str(&fs::read_to_string(&default_location).unwrap()).unwrap();
    assert_eq!(saved["a.css"]["block-no-empty"]["count"], 1);
}

#[test]
fn globby_options_filter_input_globs_and_report_errors() {
    let dir = TempDir::new("globby-options");
    write(
        dir.path(),
        ".oxstylerc.json",
        r#"{"rules":{"block-no-empty":true}}"#,
    );
    write(dir.path(), "a.css", "a {}");
    write(dir.path(), ".hidden/b.css", "b {}");

    let output = run(dir.path(), &["**/*.css"]);
    assert_eq!(output.status.code(), Some(2));
    let stderr = stderr_text(&output);
    assert!(stderr.contains("a.css"), "{stderr}");
    assert!(!stderr.contains("b.css"), "{stderr}");

    let output = run(
        dir.path(),
        &[r#"--globby-options={"dot":true}"#, "**/*.css"],
    );
    assert_eq!(output.status.code(), Some(2));
    let stderr = stderr_text(&output);
    assert!(stderr.contains("a.css"), "{stderr}");
    assert!(stderr.contains("b.css"), "{stderr}");

    let output = run(
        dir.path(),
        &[
            r#"--globby-options={"dot":true,"ignore":["a.css"]}"#,
            "**/*.css",
        ],
    );
    assert_eq!(output.status.code(), Some(2));
    let stderr = stderr_text(&output);
    assert!(!stderr.contains("a.css"), "{stderr}");
    assert!(stderr.contains("b.css"), "{stderr}");

    let output = run(dir.path(), &["--globby-options=wrong", "a.css"]);
    assert_eq!(output.status.code(), Some(64));
    assert!(
        stderr_text(&output).contains(
            r#"Invalid option "--globby-options". The value "wrong" is not valid JSON object."#
        ),
        "{}",
        stderr_text(&output)
    );

    let output = run(dir.path(), &[r#"--globby-options={"cwd":"."}"#, "a.css"]);
    assert_eq!(output.status.code(), Some(78));
    assert!(
        stderr_text(&output).contains(r#"unknown option "cwd""#),
        "{}",
        stderr_text(&output)
    );
}

#[test]
fn rule_filters_deny_warnings_and_silent_work_end_to_end() {
    let dir = TempDir::new("filters");
    write(
        dir.path(),
        ".oxstylerc.json",
        r#"{"rules":{"block-no-empty":true}}"#,
    );
    write(dir.path(), "a.css", "a {}");

    let output = run(
        dir.path(),
        &["--formatter", "json", "-W", "block-no-empty", "a.css"],
    );
    assert_eq!(output.status.code(), Some(0));
    let value: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(value[0]["warnings"][0]["severity"], "warning");

    let output = run(
        dir.path(),
        &[
            "--formatter",
            "json",
            "-W",
            "block-no-empty",
            "--deny-warnings",
            "a.css",
        ],
    );
    assert_eq!(output.status.code(), Some(2));

    let output = run(
        dir.path(),
        &[
            "-W",
            "block-no-empty",
            "--deny-warnings",
            "--silent",
            "a.css",
        ],
    );
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert!(output.stderr.is_empty(), "{}", stderr_text(&output));

    let output = run(
        dir.path(),
        &["--formatter", "json", "-A", "block-no-empty", "a.css"],
    );
    assert_eq!(output.status.code(), Some(0));
    let value: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert!(value[0]["warnings"].as_array().unwrap().is_empty());

    let output = run(
        dir.path(),
        &[
            "--formatter",
            "json",
            "-A",
            "all",
            "-D",
            "block-no-empty",
            "a.css",
        ],
    );
    assert_eq!(output.status.code(), Some(2));
    let value: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(value[0]["warnings"][0]["rule"], "block-no-empty");
    assert_eq!(value[0]["warnings"][0]["severity"], "error");
}

#[test]
fn debug_timings_and_threads_work_end_to_end() {
    let dir = TempDir::new("timings");
    write(
        dir.path(),
        ".oxstylerc.json",
        r#"{"rules":{"block-no-empty":true}}"#,
    );
    write(dir.path(), "a.css", "a {}");

    let output = run(dir.path(), &["--debug=timings", "--threads", "1", "a.css"]);
    assert_eq!(output.status.code(), Some(2));
    let text = stderr_text(&output);
    assert!(text.contains("Rule timings:"), "{text}");
    assert!(text.contains("Time (ms)"), "{text}");
    let row = text
        .lines()
        .find(|line| line.trim_start().starts_with("block-no-empty"))
        .unwrap_or_else(|| panic!("missing timing row: {text}"));
    let fields: Vec<&str> = row.split_whitespace().collect();
    assert_eq!(fields.len(), 4, "{row}");
    assert_eq!(fields[0], "block-no-empty");
    fields[1].parse::<f64>().unwrap();
    assert!(fields[2].ends_with('%'), "{row}");
    assert!(fields[3].parse::<usize>().unwrap() >= 1, "{row}");
}

#[test]
fn no_ignore_kinds_filter_the_right_sources() {
    let dir = TempDir::new("no-ignore");
    write(
        dir.path(),
        ".oxstylerc.json",
        r#"{"rules":{"block-no-empty":true},"ignoreFiles":["config-ignored.css"]}"#,
    );
    write(dir.path(), ".oxstyleignore", "ignored.css\n");
    write(dir.path(), "a.css", "a {}");
    write(dir.path(), "ignored.css", "a {}");
    write(dir.path(), "config-ignored.css", "a {}");
    write(dir.path(), "node_modules/n.css", "a {}");

    let output = run(dir.path(), &["--debug=files", "."]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "a.css\n");

    let output = run(dir.path(), &["--debug=files", "--no-ignore=cli", "."]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "a.css\nignored.css\n"
    );

    let output = run(dir.path(), &["--debug=files", "--no-ignore=config", "."]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "a.css\nconfig-ignored.css\n"
    );

    let output = run(
        dir.path(),
        &[
            "--debug=files",
            "--no-ignore=all",
            "--disable-default-ignores",
            ".",
        ],
    );
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "a.css\nconfig-ignored.css\nignored.css\nnode_modules/n.css\n"
    );

    let output = run(
        dir.path(),
        &[
            "--formatter",
            "json",
            "--no-ignore=config",
            "config-ignored.css",
        ],
    );
    assert_eq!(output.status.code(), Some(2));
    let value: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(value[0]["warnings"][0]["rule"], "block-no-empty");

    let output = run(dir.path(), &["--formatter", "json", "config-ignored.css"]);
    assert_eq!(output.status.code(), Some(0));
}

#[test]
fn no_nested_config_uses_the_root_config_for_files_stdin_and_embedded_styles() {
    let dir = TempDir::new("no-nested-config");
    write(
        dir.path(),
        ".oxstylerc.json",
        r#"{"rules":{"block-no-empty":true}}"#,
    );
    write(
        dir.path(),
        "nested/.oxstylerc.json",
        r#"{"rules":{"color-hex-length":"short"}}"#,
    );
    write(dir.path(), "nested/a.css", "a { color: #FFFFFF; } b {}");
    write(
        dir.path(),
        "nested/page.vue",
        "<template><p/></template>\n<style>\na { color: #FFFFFF; }\nb {}\n</style>\n",
    );

    let json_rules = |output: &Output| -> Vec<String> {
        let value: Value = serde_json::from_slice(&output.stderr).unwrap();
        value
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|file| file["warnings"].as_array().unwrap())
            .map(|warning| warning["rule"].as_str().unwrap().to_owned())
            .collect()
    };

    let output = run(dir.path(), &["--formatter", "json", "nested/a.css"]);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(json_rules(&output), ["color-hex-length"]);

    let output = run(
        dir.path(),
        &["--formatter", "json", "--no-nested-config", "nested/a.css"],
    );
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(json_rules(&output), ["block-no-empty"]);

    let output = run(
        dir.path(),
        &[
            "--formatter",
            "json",
            "--disable-nested-config",
            "nested/a.css",
        ],
    );
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(json_rules(&output), ["block-no-empty"]);

    let output = run(dir.path(), &["--formatter", "json", "nested/page.vue"]);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(json_rules(&output), ["color-hex-length"]);

    let output = run(
        dir.path(),
        &[
            "--formatter",
            "json",
            "--no-nested-config",
            "nested/page.vue",
        ],
    );
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(json_rules(&output), ["block-no-empty"]);

    let stdin = b"a { color: #FFFFFF; } b {}";
    let output = run_with_stdin(
        dir.path(),
        &[
            "--formatter",
            "json",
            "--stdin-filename",
            "nested/stdin.css",
        ],
        stdin,
    );
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(json_rules(&output), ["color-hex-length"]);

    let output = run_with_stdin(
        dir.path(),
        &[
            "--formatter",
            "json",
            "--no-nested-config",
            "--stdin-filename",
            "nested/stdin.css",
        ],
        stdin,
    );
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(json_rules(&output), ["block-no-empty"]);
}

#[test]
fn no_nested_config_respects_explicit_config_and_reports_config_errors() {
    let dir = TempDir::new("no-nested-config-explicit");
    write(
        dir.path(),
        ".oxstylerc.json",
        r#"{"rules":{"block-no-empty":true}}"#,
    );
    write(
        dir.path(),
        "nested/.oxstylerc.json",
        r#"{"rules":{"color-hex-length":"short"}}"#,
    );
    write(
        dir.path(),
        "custom.json",
        r#"{"rules":{"length-zero-no-unit":true}}"#,
    );
    write(dir.path(), "nested/a.css", "a { top: 0px; } b {}");

    let output = run(
        dir.path(),
        &[
            "--formatter",
            "json",
            "--config",
            "custom.json",
            "--no-nested-config",
            "nested/a.css",
        ],
    );
    assert_eq!(output.status.code(), Some(2));
    let value: Value = serde_json::from_slice(&output.stderr).unwrap();
    let rules: Vec<&str> = value[0]["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|warning| warning["rule"].as_str().unwrap())
        .collect();
    assert_eq!(rules, ["length-zero-no-unit"]);

    let output = run(
        dir.path(),
        &[
            "--config",
            "custom.json",
            "--no-nested-config",
            "--print-config",
            "nested/a.css",
        ],
    );
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        value["rules"]["length-zero-no-unit"],
        serde_json::json!([true])
    );
    assert!(value["rules"].get("block-no-empty").is_none());

    let output = run(dir.path(), &["--print-config", "nested/a.css"]);
    assert_eq!(output.status.code(), Some(0));
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        value["rules"]["color-hex-length"],
        serde_json::json!(["short"])
    );

    let output = run(
        dir.path(),
        &["--no-nested-config", "--print-config", "nested/a.css"],
    );
    assert_eq!(output.status.code(), Some(0));
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["rules"]["block-no-empty"], serde_json::json!([true]));
    assert!(value["rules"].get("color-hex-length").is_none());

    let broken_nested = TempDir::new("no-nested-config-broken-nested");
    write(
        broken_nested.path(),
        ".oxstylerc.json",
        r#"{"rules":{"block-no-empty":true}}"#,
    );
    write(
        broken_nested.path(),
        "nested/.oxstylerc.json",
        r#"{"rules":"#,
    );
    write(broken_nested.path(), "nested/a.css", "a {}");

    let output = run(broken_nested.path(), &["nested/a.css"]);
    assert_eq!(output.status.code(), Some(78));
    assert!(
        stderr_text(&output).contains(".oxstylerc.json"),
        "{}",
        stderr_text(&output)
    );

    let output = run(
        broken_nested.path(),
        &["--no-nested-config", "nested/a.css"],
    );
    assert_eq!(output.status.code(), Some(2), "{}", stderr_text(&output));
    assert!(
        stderr_text(&output).contains("block-no-empty"),
        "{}",
        stderr_text(&output)
    );

    let broken_root = TempDir::new("no-nested-config-broken-root");
    write(broken_root.path(), ".oxstylerc.json", r#"{"rules":"#);
    write(
        broken_root.path(),
        "nested/.oxstylerc.json",
        r#"{"rules":{"color-hex-length":"short"}}"#,
    );
    write(broken_root.path(), "nested/a.css", "a { color: #fff; }");
    let output = run(broken_root.path(), &["--no-nested-config", "nested/a.css"]);
    assert_eq!(output.status.code(), Some(78));
    assert!(stderr_text(&output).contains(".oxstylerc.json"));

    let output = run(
        dir.path(),
        &[
            "--no-nested-config",
            "--config",
            "missing.json",
            "nested/a.css",
        ],
    );
    assert_eq!(output.status.code(), Some(78));

    let basedir = TempDir::new("no-nested-config-basedir");
    write(
        basedir.path(),
        ".oxstylerc.json",
        r#"{"extends":["./base.json"]}"#,
    );
    write(
        basedir.path(),
        "shared/base.json",
        r#"{"rules":{"length-zero-no-unit":true}}"#,
    );
    write(
        basedir.path(),
        "nested/.oxstylerc.json",
        r#"{"rules":{"block-no-empty":true}}"#,
    );
    write(basedir.path(), "nested/a.css", "a { top: 0px; }");
    let output = run(
        basedir.path(),
        &[
            "--formatter",
            "json",
            "--no-nested-config",
            "--config-basedir",
            "shared",
            "nested/a.css",
        ],
    );
    assert_eq!(output.status.code(), Some(2), "{}", stderr_text(&output));
    let value: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(
        value[0]["warnings"][0]["rule"],
        serde_json::json!("length-zero-no-unit")
    );
}

#[test]
fn no_nested_config_cache_uses_the_selected_config_identity() {
    let dir = TempDir::new("no-nested-config-cache");
    write(
        dir.path(),
        ".oxstylerc.json",
        r#"{"rules":{"color-no-hex":true}}"#,
    );
    write(dir.path(), "nested/.oxstylerc.json", r#"{"rules":{}}"#);
    write(dir.path(), "nested/a.css", "a { color: #fff; }");

    let output = run(dir.path(), &["--cache", "nested/a.css"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));

    let output = run(
        dir.path(),
        &["--cache", "--no-nested-config", "nested/a.css"],
    );
    assert_eq!(output.status.code(), Some(2), "{}", stderr_text(&output));
    assert!(
        stderr_text(&output).contains("color-no-hex"),
        "{}",
        stderr_text(&output)
    );

    let reverse = TempDir::new("no-nested-config-cache-reverse");
    write(reverse.path(), ".oxstylerc.json", r#"{"rules":{}}"#);
    write(
        reverse.path(),
        "nested/.oxstylerc.json",
        r#"{"rules":{"block-no-empty":true}}"#,
    );
    write(reverse.path(), "nested/a.css", "a {}");

    let output = run(
        reverse.path(),
        &["--cache", "--no-nested-config", "nested/a.css"],
    );
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));

    let output = run(reverse.path(), &["--cache", "nested/a.css"]);
    assert_eq!(output.status.code(), Some(2), "{}", stderr_text(&output));
    assert!(
        stderr_text(&output).contains("block-no-empty"),
        "{}",
        stderr_text(&output)
    );
}

#[test]
fn no_nested_config_applies_root_ignore_files_in_debug_files() {
    let dir = TempDir::new("no-nested-config-debug-files");
    write(
        dir.path(),
        ".oxstylerc.json",
        r#"{"ignoreFiles":["nested/ignored.css"]}"#,
    );
    write(
        dir.path(),
        "nested/.oxstylerc.json",
        r#"{"ignoreFiles":[]}"#,
    );
    write(dir.path(), "nested/a.css", "");
    write(dir.path(), "nested/ignored.css", "");

    let output = run(dir.path(), &["--debug=files", "."]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "nested/a.css\nnested/ignored.css\n"
    );

    let output = run(dir.path(), &["--debug=files", "--no-nested-config", "."]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "nested/a.css\n");
}

#[test]
fn print_config_and_error_exit_codes_work_end_to_end() {
    let dir = TempDir::new("print-config");
    write(
        dir.path(),
        ".oxstylerc.json",
        r#"{"rules":{"block-no-empty":true}}"#,
    );
    write(dir.path(), "a.css", "a {}");

    let output = run(dir.path(), &["--print-config", "a.css"]);
    assert_eq!(output.status.code(), Some(0));
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["rules"]["block-no-empty"], serde_json::json!([true]));
    assert!(output.stderr.is_empty(), "{}", stderr_text(&output));

    let no_config = TempDir::new("print-config-none");
    write(no_config.path(), "a.css", "a {}");
    let output = run(no_config.path(), &["--print-config", "a.css"]);
    assert_eq!(output.status.code(), Some(0));
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["rules"]["block-no-empty"], serde_json::json!([true]));
    assert!(output.stderr.is_empty(), "{}", stderr_text(&output));

    let output = run(dir.path(), &["--custom-syntax", "unknown-syntax", "a.css"]);
    assert_eq!(output.status.code(), Some(64));
    assert!(
        stderr_text(&output).contains("Unsupported customSyntax: unknown-syntax"),
        "{}",
        stderr_text(&output)
    );

    let bad = TempDir::new("bad-config");
    write(bad.path(), ".oxstylerc.json", r#"{"rules":"#);
    write(bad.path(), "a.css", "a {}");
    let output = run(bad.path(), &["a.css"]);
    assert_eq!(output.status.code(), Some(78));
    let stderr = stderr_text(&output);
    assert!(stderr.contains("Cannot parse"), "{stderr}");
    assert!(stderr.contains(".oxstylerc.json"), "{stderr}");

    let bad_option = TempDir::new("bad-option");
    write(
        bad_option.path(),
        ".oxstylerc.json",
        r#"{"rules":{"block-no-empty":"bogus"}}"#,
    );
    write(bad_option.path(), "a.css", "a {}");
    let output = run(bad_option.path(), &["a.css"]);
    assert_eq!(output.status.code(), Some(78));
    let stderr = stderr_text(&output);
    assert!(stderr.contains("config error"), "{stderr}");
    assert!(stderr.contains("invalid configuration"), "{stderr}");
}

#[test]
fn max_warnings_notice_and_output_file_work_end_to_end() {
    let dir = TempDir::new("finish-branches");
    write(
        dir.path(),
        ".oxstylerc.json",
        r#"{"rules":{"block-no-empty":true}}"#,
    );
    write(dir.path(), "a.css", "a {}");

    let output = run(
        dir.path(),
        &[
            "--formatter",
            "json",
            "-W",
            "block-no-empty",
            "--max-warnings",
            "0",
            "a.css",
        ],
    );
    assert_eq!(output.status.code(), Some(2));
    let stderr = stderr_text(&output);
    assert!(stderr.contains("\"severity\":\"warning\""), "{stderr}");
    assert!(
        stderr.contains("Max warnings exceeded: 1 found. 0 allowed"),
        "{stderr}"
    );

    let output = run(
        dir.path(),
        &[
            "--formatter",
            "json",
            "--output-file",
            "report.txt",
            "a.css",
        ],
    );
    assert_eq!(output.status.code(), Some(2));
    let written = fs::read_to_string(dir.path().join("report.txt")).unwrap();
    assert!(written.starts_with("[{\"source\":"), "{written}");
    assert!(written.contains("\"rule\":\"block-no-empty\""), "{written}");
}

#[test]
fn disable_report_severity_parses_validates_and_formats_end_to_end() {
    let dir = TempDir::new("disable-severity");
    write(
        dir.path(),
        ".oxstylerc.json",
        r#"{"rules":{"block-no-empty":true}}"#,
    );
    write(
        dir.path(),
        "a.css",
        "/* stylelint-disable block-no-empty */\na { color: red; }\n",
    );

    for args in [
        &["--report-disable-severity", "loud", "a.css"][..],
        &["--report-disable-severity"][..],
    ] {
        let output = run(dir.path(), args);
        assert_eq!(output.status.code(), Some(64), "{args:?}");
        let stderr = stderr_text(&output);
        assert!(stderr.contains("--report-disable-severity"), "{stderr}");
    }

    let output = run(
        dir.path(),
        &[
            "--formatter",
            "json",
            "--report-needless-disables",
            "--report-disable-severity",
            "warning",
            "a.css",
        ],
    );
    assert_eq!(output.status.code(), Some(0));
    let value: Value = serde_json::from_slice(&output.stderr).unwrap();
    let warnings = value[0]["warnings"].as_array().unwrap();
    assert!(
        warnings.iter().any(|warning| {
            warning["rule"] == "--report-needless-disables" && warning["severity"] == "warning"
        }),
        "{warnings:?}"
    );

    let output = run(
        dir.path(),
        &[
            "--formatter",
            "checkstyle",
            "--report-needless-disables",
            "--report-disable-severity",
            "warning",
            "a.css",
        ],
    );
    assert_eq!(output.status.code(), Some(0));
    let text = stderr_text(&output);
    assert!(
        text.contains("source=\"--report-needless-disables\""),
        "{text}"
    );
    assert!(text.contains("severity=\"warning\""), "{text}");

    let output = run(
        dir.path(),
        &[
            "--formatter",
            "json",
            "--report-needless-disables",
            "--report-disable-severity",
            "error",
            "a.css",
        ],
    );
    assert_eq!(output.status.code(), Some(2));
    let value: Value = serde_json::from_slice(&output.stderr).unwrap();
    let warnings = value[0]["warnings"].as_array().unwrap();
    assert!(
        warnings.iter().any(|warning| {
            warning["rule"] == "--report-needless-disables" && warning["severity"] == "error"
        }),
        "{warnings:?}"
    );

    let output = run(
        dir.path(),
        &["--formatter", "json", "--report-needless-disables", "a.css"],
    );
    assert_eq!(output.status.code(), Some(2));
    let value: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(value[0]["warnings"][0]["severity"], "error");
}

#[test]
fn all_disable_reports_use_the_cli_severity_end_to_end() {
    let dir = TempDir::new("disable-severity-all-reports");
    write(
        dir.path(),
        ".oxstylerc.json",
        r#"{"rules":{"block-no-empty":true}}"#,
    );
    write(
        dir.path(),
        "a.css",
        "/* stylelint-disable block-no-empty */\n/* stylelint-disable unknown-rule */\n/* stylelint-disable */\na { color: red; }\n",
    );

    let output = run(
        dir.path(),
        &[
            "--formatter",
            "json",
            "--report-needless-disables",
            "--report-invalid-scope-disables",
            "--report-descriptionless-disables",
            "--report-unscoped-disables",
            "--report-disable-severity",
            "warning",
            "a.css",
        ],
    );
    assert_eq!(output.status.code(), Some(0));
    let value: Value = serde_json::from_slice(&output.stderr).unwrap();
    let warnings = value[0]["warnings"].as_array().unwrap();
    for rule in [
        "--report-needless-disables",
        "--report-invalid-scope-disables",
        "--report-descriptionless-disables",
        "--report-unscoped-disables",
    ] {
        assert!(
            warnings
                .iter()
                .any(|warning| { warning["rule"] == rule && warning["severity"] == "warning" }),
            "missing {rule}: {warnings:?}"
        );
    }
}

#[test]
fn disable_report_severity_overrides_config_severity_end_to_end() {
    let dir = TempDir::new("disable-severity-config");
    write(
        dir.path(),
        ".oxstylerc.json",
        r#"{
            "rules":{"block-no-empty":true},
            "reportNeedlessDisables":[true,{"severity":"warning"}]
        }"#,
    );
    write(
        dir.path(),
        "a.css",
        "/* stylelint-disable block-no-empty */\na { color: red; }\n",
    );

    let output = run(dir.path(), &["--formatter", "json", "a.css"]);
    assert_eq!(output.status.code(), Some(0));
    let value: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(value[0]["warnings"][0]["severity"], "warning");

    let output = run(
        dir.path(),
        &[
            "--formatter",
            "json",
            "--report-disable-severity",
            "error",
            "a.css",
        ],
    );
    assert_eq!(output.status.code(), Some(2));
    let value: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(value[0]["warnings"][0]["severity"], "error");
}

#[test]
fn disable_report_severity_interacts_with_quiet_deny_and_max_warnings() {
    let dir = TempDir::new("disable-severity-gates");
    write(
        dir.path(),
        ".oxstylerc.json",
        r#"{"rules":{"block-no-empty":true}}"#,
    );
    write(
        dir.path(),
        "a.css",
        "/* stylelint-disable block-no-empty */\na { color: red; }\n",
    );

    let output = run(
        dir.path(),
        &[
            "--formatter",
            "json",
            "--report-needless-disables",
            "--report-disable-severity",
            "warning",
            "--quiet",
            "a.css",
        ],
    );
    assert_eq!(output.status.code(), Some(0));
    let value: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert!(
        value[0]["warnings"].as_array().unwrap().is_empty(),
        "{value}"
    );

    let output = run(
        dir.path(),
        &[
            "--formatter",
            "json",
            "--report-needless-disables",
            "--report-disable-severity",
            "error",
            "--quiet",
            "a.css",
        ],
    );
    assert_eq!(output.status.code(), Some(2));
    let value: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(value[0]["warnings"][0]["severity"], "error");

    let output = run(
        dir.path(),
        &[
            "--formatter",
            "json",
            "--report-needless-disables",
            "--report-disable-severity",
            "warning",
            "--deny-warnings",
            "a.css",
        ],
    );
    assert_eq!(output.status.code(), Some(2));
    let value: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(value[0]["warnings"][0]["severity"], "warning");

    let output = run(
        dir.path(),
        &[
            "--formatter",
            "json",
            "--report-needless-disables",
            "--report-disable-severity",
            "warning",
            "--max-warnings",
            "0",
            "a.css",
        ],
    );
    assert_eq!(output.status.code(), Some(2));
    let stderr = stderr_text(&output);
    assert!(stderr.contains("\"severity\":\"warning\""), "{stderr}");
    assert!(
        stderr.contains("Max warnings exceeded: 1 found. 0 allowed"),
        "{stderr}"
    );

    let output = run(
        dir.path(),
        &[
            "--formatter",
            "json",
            "--report-needless-disables",
            "--report-disable-severity",
            "warning",
            "--max-warnings",
            "1",
            "a.css",
        ],
    );
    assert_eq!(output.status.code(), Some(0));
    let stderr = stderr_text(&output);
    assert!(!stderr.contains("Max warnings exceeded"), "{stderr}");
}

#[test]
fn stdin_fix_restores_a_byte_order_mark() {
    let dir = TempDir::new("stdin-bom");
    write(
        dir.path(),
        ".oxstylerc.json",
        r#"{"rules":{"color-hex-length":"short"}}"#,
    );

    let mut input = vec![0xEF, 0xBB, 0xBF];
    input.extend_from_slice(b"a { color: #ffffff; }");
    let output = run_with_stdin(dir.path(), &["--fix"], &input);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    let mut expected = vec![0xEF, 0xBB, 0xBF];
    expected.extend_from_slice(b"a { color: #fff; }");
    assert_eq!(output.stdout, expected);

    let output = run_with_stdin(dir.path(), &["--fix"], b"a { color: #ffffff; }");
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    assert_eq!(output.stdout, b"a { color: #fff; }");
}
