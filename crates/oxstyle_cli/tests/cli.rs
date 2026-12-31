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

/// A `PATH` that contains no `node` executable: an empty directory, plus the system
/// directory on Windows so process startup still finds the system libraries.
fn node_free_path(empty_bin: &Path) -> std::ffi::OsString {
    #[cfg(windows)]
    {
        if let Some(system_root) = std::env::var_os("SystemRoot") {
            let system32 = PathBuf::from(system_root).join("System32");
            if system32.is_dir() {
                let mut path = empty_bin.as_os_str().to_os_string();
                path.push(";");
                path.push(system32.as_os_str());
                return path;
            }
        }
    }
    empty_bin.as_os_str().to_os_string()
}

fn run_without_node(dir: &Path, args: &[&str]) -> Output {
    let empty_bin = dir.join("empty-bin");
    fs::create_dir_all(&empty_bin).unwrap();
    let path = node_free_path(&empty_bin);
    let mut command = Command::new(env!("CARGO_BIN_EXE_oxstyle"));
    command.current_dir(dir).args(args).env("PATH", &path);
    #[cfg(windows)]
    command.env("Path", &path);
    command.output().unwrap()
}

fn stderr_text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// Extracts the arguments of the first backtick-quoted `oxstyle ...` command in a message.
fn recommended_command_args(message: &str) -> Vec<String> {
    let start = message.find('`').expect("message contains a command") + 1;
    let rest = &message[start..];
    let end = rest.find('`').expect("command is closed") + start;
    let command = &message[start..end];
    let mut args = Vec::new();
    let mut chars = command.chars().peekable();
    while let Some(&character) = chars.peek() {
        if character.is_whitespace() {
            chars.next();
            continue;
        }
        let mut arg = String::new();
        if character == '"' {
            chars.next();
            while let Some(next) = chars.next() {
                if next == '"' {
                    break;
                }
                if next == '\\' && chars.peek() == Some(&'"') {
                    chars.next();
                    arg.push('"');
                } else {
                    arg.push(next);
                }
            }
        } else {
            while let Some(&next) = chars.peek() {
                if next.is_whitespace() {
                    break;
                }
                chars.next();
                arg.push(next);
            }
        }
        args.push(arg);
    }
    assert_eq!(
        args.first().map(String::as_str),
        Some("oxstyle"),
        "{command}"
    );
    args.remove(0);
    args
}

fn run_args(dir: &Path, args: &[String]) -> Output {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    run(dir, &args)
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
    let rule = &run["tool"]["driver"]["rules"][0];
    assert_eq!(rule["shortDescription"]["text"], "Disallow empty blocks.");
    assert_eq!(rule["properties"]["category"], "suspicious");
    assert_eq!(rule["properties"]["fix"], "none");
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
fn prune_suppressions_removes_stale_entries_and_preserves_active_counts() {
    let dir = TempDir::new("prune-suppressions");
    write(
        dir.path(),
        ".oxstylerc.json",
        r#"{"rules":{"block-no-empty":true,"color-no-invalid-hex":true}}"#,
    );
    write(dir.path(), "a.css", "a {}");
    write(dir.path(), "clean.css", "a { color: red; }");
    let location = dir.path().join("suppressions.json");
    let original = r#"{
  "a.css": {
    "block-no-empty": { "count": 2 },
    "color-no-invalid-hex": { "count": 1 }
  }
}
"#;
    fs::write(&location, original).unwrap();

    let output = run(
        dir.path(),
        &[
            &format!("--suppress-location={}", location.display()),
            "a.css",
        ],
    );
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    let stderr = stderr_text(&output);
    assert!(
        stderr.contains("The suppressions feature is experimental"),
        "{stderr}"
    );
    assert!(stderr.contains("Stale suppressions in 1 file"), "{stderr}");
    assert!(stderr.contains("color-no-invalid-hex"), "{stderr}");
    assert!(stderr.contains("--prune-suppressions"), "{stderr}");
    assert!(!stderr.contains("block-no-empty"), "{stderr}");
    assert_eq!(fs::read_to_string(&location).unwrap(), original);

    fs::write(
        &location,
        r#"{
  "a.css": {
    "block-no-empty": { "count": 2 },
    "color-no-invalid-hex": { "count": 1 }
  },
  "clean.css": {},
  "gone.css": { "block-no-empty": { "count": 1 } }
}"#,
    )
    .unwrap();
    let args = [
        "--prune-suppressions",
        &format!("--suppress-location={}", location.display()),
        "a.css",
        "clean.css",
    ];
    let output = run(dir.path(), &args);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    assert!(
        stderr_text(&output).contains("The suppressions feature is experimental"),
        "{}",
        stderr_text(&output)
    );
    let saved: Value = serde_json::from_str(&fs::read_to_string(&location).unwrap()).unwrap();
    assert_eq!(
        saved,
        serde_json::json!({
            "a.css": {
                "block-no-empty": { "count": 2 }
            }
        })
    );
    let after_first = fs::read_to_string(&location).unwrap();
    let output = run(dir.path(), &args);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    assert_eq!(fs::read_to_string(&location).unwrap(), after_first);

    let output = run(
        dir.path(),
        &[
            &format!("--suppress-location={}", location.display()),
            "a.css",
        ],
    );
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    assert!(!stderr_text(&output).contains("--prune-suppressions"));
    assert_eq!(fs::read_to_string(&location).unwrap(), after_first);

    let directory = dir.path().join("suppressions-dir");
    fs::create_dir_all(&directory).unwrap();
    let directory_file = directory.join("oxstyle-suppressions.json");
    fs::write(
        &directory_file,
        r#"{"clean.css":{"block-no-empty":{"count":1}}}"#,
    )
    .unwrap();
    let output = run(
        dir.path(),
        &[
            "--prune-suppressions",
            &format!("--suppress-location={}", directory.display()),
            "clean.css",
        ],
    );
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    let saved: Value = serde_json::from_str(&fs::read_to_string(&directory_file).unwrap()).unwrap();
    assert_eq!(saved, serde_json::json!({}));
}

#[test]
fn prune_suppressions_reports_missing_and_malformed_files_and_conflicts() {
    let dir = TempDir::new("prune-suppressions-errors");
    write(
        dir.path(),
        ".oxstylerc.json",
        r#"{"rules":{"block-no-empty":true}}"#,
    );
    write(dir.path(), "a.css", "a {}");

    let output = run(dir.path(), &["--prune-suppressions", "a.css"]);
    assert_eq!(output.status.code(), Some(64), "{}", stderr_text(&output));
    assert!(
        stderr_text(&output).contains("suppressions file does not exist"),
        "{}",
        stderr_text(&output)
    );
    assert!(!dir.path().join("oxstyle-suppressions.json").exists());

    let missing = dir.path().join("missing.json");
    let output = run(
        dir.path(),
        &[
            "--prune-suppressions",
            &format!("--suppress-location={}", missing.display()),
            "a.css",
        ],
    );
    assert_eq!(output.status.code(), Some(64), "{}", stderr_text(&output));
    assert!(
        stderr_text(&output).contains("suppressions file does not exist"),
        "{}",
        stderr_text(&output)
    );
    assert!(!missing.exists());

    let location = dir.path().join("oxstyle-suppressions.json");
    fs::write(&location, "not json").unwrap();
    let output = run(dir.path(), &["--prune-suppressions", "a.css"]);
    assert_eq!(output.status.code(), Some(1), "{}", stderr_text(&output));
    assert!(
        stderr_text(&output).contains("Failed to parse suppressions file at"),
        "{}",
        stderr_text(&output)
    );
    assert_eq!(fs::read_to_string(&location).unwrap(), "not json");

    let output = run(dir.path(), &["--prune-suppressions", "--suppress", "a.css"]);
    assert_eq!(output.status.code(), Some(64), "{}", stderr_text(&output));
    assert!(
        stderr_text(&output).contains("cannot be combined"),
        "{}",
        stderr_text(&output)
    );

    let output = run_with_stdin(dir.path(), &["--prune-suppressions"], b"a {}");
    assert_eq!(output.status.code(), Some(64), "{}", stderr_text(&output));
    assert!(
        stderr_text(&output).contains("cannot be used with piped-in code"),
        "{}",
        stderr_text(&output)
    );
}

#[test]
fn stale_suppression_command_includes_targets_and_custom_location_and_prunes() {
    let dir = TempDir::new("prune-command");
    write(
        dir.path(),
        ".oxstylerc.json",
        r#"{"rules":{"block-no-empty":true,"color-no-invalid-hex":true}}"#,
    );
    write(dir.path(), "a.css", "a {}");
    write(dir.path(), "clean.css", "a { color: red; }");
    let location = dir.path().join("custom-suppressions.json");
    let original = r#"{
  "a.css": {
    "block-no-empty": { "count": 2 },
    "color-no-invalid-hex": { "count": 1 }
  },
  "clean.css": {},
  "gone.css": { "block-no-empty": { "count": 1 } }
}"#;
    fs::write(&location, original).unwrap();

    let output = run(
        dir.path(),
        &[
            &format!("--suppress-location={}", location.display()),
            "a.css",
            "clean.css",
        ],
    );
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    let stderr = stderr_text(&output);
    assert!(stderr.contains("Stale suppressions in 3 files"), "{stderr}");
    assert!(stderr.contains("a.css (color-no-invalid-hex)"), "{stderr}");
    assert!(stderr.contains("clean.css (empty rule map)"), "{stderr}");
    assert!(stderr.contains("gone.css (block-no-empty)"), "{stderr}");
    let args = recommended_command_args(&stderr);
    assert_eq!(
        args[0], "--prune-suppressions",
        "args should start with prune: {args:?}"
    );
    assert!(
        args.contains(&format!("--suppress-location={}", location.display())),
        "{args:?}"
    );
    assert!(args.contains(&"a.css".to_owned()), "{args:?}");
    assert!(args.contains(&"clean.css".to_owned()), "{args:?}");
    assert_eq!(fs::read_to_string(&location).unwrap(), original);

    let pruned = run_args(dir.path(), &args);
    assert_eq!(pruned.status.code(), Some(0), "{}", stderr_text(&pruned));
    let saved: Value = serde_json::from_str(&fs::read_to_string(&location).unwrap()).unwrap();
    assert_eq!(
        saved,
        serde_json::json!({
            "a.css": {
                "block-no-empty": { "count": 2 }
            }
        })
    );
    let after_first = fs::read_to_string(&location).unwrap();
    let rerun = run_args(dir.path(), &args);
    assert_eq!(rerun.status.code(), Some(0), "{}", stderr_text(&rerun));
    assert_eq!(fs::read_to_string(&location).unwrap(), after_first);

    let output = run(
        dir.path(),
        &[
            &format!("--suppress-location={}", location.display()),
            "a.css",
            "clean.css",
        ],
    );
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    assert!(!stderr_text(&output).contains("Stale suppressions"));
}

#[test]
fn stale_diagnostics_honor_quiet_silent_deny_and_max_warnings_and_keep_json_parseable() {
    let dir = TempDir::new("stale-machine-output");
    write(
        dir.path(),
        ".oxstylerc.json",
        r#"{"rules":{"block-no-empty":true}}"#,
    );
    write(dir.path(), "clean.css", "a { color: red; }");
    write(
        dir.path(),
        "oxstyle-suppressions.json",
        r#"{"gone.css":{"block-no-empty":{"count":1}}}"#,
    );

    let output = run(
        dir.path(),
        &[
            "--formatter",
            "json",
            "--deny-warnings",
            "--max-warnings",
            "0",
            "clean.css",
        ],
    );
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    let stderr = stderr_text(&output);
    assert!(
        !stderr.contains("The suppressions feature is experimental"),
        "JSON output must not be preceded by prose: {stderr}"
    );
    let value: Value = serde_json::from_str(&stderr).unwrap();
    let results = value.as_array().unwrap();
    assert_eq!(results.len(), 2, "{value}");
    let clean = results
        .iter()
        .find(|result| result["source"].as_str().unwrap().ends_with("clean.css"))
        .unwrap();
    assert_eq!(clean["warnings"].as_array().unwrap().len(), 0);
    let maintenance = results
        .iter()
        .find(|result| {
            result["source"]
                .as_str()
                .unwrap()
                .ends_with("oxstyle-suppressions.json")
        })
        .unwrap();
    let warnings = maintenance["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 1, "{maintenance}");
    assert_eq!(warnings[0]["rule"], "suppressions");
    assert_eq!(warnings[0]["severity"], "warning");
    let message = warnings[0]["text"].as_str().unwrap();
    assert!(message.contains("gone.css"), "{message}");
    assert!(message.contains("clean.css"), "{message}");
    assert!(message.contains("--prune-suppressions"), "{message}");

    let output = run(dir.path(), &["--quiet", "clean.css"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    assert!(
        !stderr_text(&output).contains("Stale suppressions"),
        "{}",
        stderr_text(&output)
    );

    let output = run(
        dir.path(),
        &["--silent", "--formatter", "json", "clean.css"],
    );
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    assert!(output.stderr.is_empty(), "{}", stderr_text(&output));
    assert!(output.stdout.is_empty());

    let output = run(dir.path(), &["--silent", "clean.css"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    assert!(output.stderr.is_empty(), "{}", stderr_text(&output));

    let quiet_dir = TempDir::new("stale-config-quiet");
    write(
        quiet_dir.path(),
        ".oxstylerc.json",
        r#"{"quiet":true,"rules":{"block-no-empty":true}}"#,
    );
    write(quiet_dir.path(), "clean.css", "a { color: red; }");
    write(
        quiet_dir.path(),
        "oxstyle-suppressions.json",
        r#"{"gone.css":{"block-no-empty":{"count":1}}}"#,
    );
    let output = run(quiet_dir.path(), &["clean.css"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    assert!(
        !stderr_text(&output).contains("Stale suppressions"),
        "{}",
        stderr_text(&output)
    );

    let warning_dir = TempDir::new("stale-real-warning");
    write(
        warning_dir.path(),
        ".oxstylerc.json",
        r#"{"rules":{"block-no-empty":true}}"#,
    );
    write(warning_dir.path(), "a.css", "a {}");
    write(
        warning_dir.path(),
        "oxstyle-suppressions.json",
        r#"{"gone.css":{"block-no-empty":{"count":1}}}"#,
    );
    let output = run(
        warning_dir.path(),
        &[
            "--formatter",
            "json",
            "-W",
            "block-no-empty",
            "--deny-warnings",
            "a.css",
        ],
    );
    assert_eq!(output.status.code(), Some(2), "{}", stderr_text(&output));
    let value: Value = serde_json::from_str(&stderr_text(&output)).unwrap();
    let warnings: Vec<_> = value
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|result| result["warnings"].as_array().unwrap())
        .collect();
    assert_eq!(warnings.len(), 2, "{value}");
    assert!(warnings.iter().any(|w| w["rule"] == "block-no-empty"));
    assert!(warnings.iter().any(|w| w["rule"] == "suppressions"));
}

#[test]
fn suppression_errors_include_paths_details_and_accurate_remediation() {
    let dir = TempDir::new("suppression-error-details");
    write(
        dir.path(),
        ".oxstylerc.json",
        r#"{"rules":{"block-no-empty":true}}"#,
    );
    write(dir.path(), "a.css", "a {}");

    let missing = dir.path().join("missing.json");
    let output = run(
        dir.path(),
        &[
            "--prune-suppressions",
            &format!("--suppress-location={}", missing.display()),
            "a.css",
        ],
    );
    assert_eq!(output.status.code(), Some(64), "{}", stderr_text(&output));
    let stderr = stderr_text(&output);
    assert!(stderr.contains(&missing.display().to_string()), "{stderr}");
    assert!(
        stderr.contains("Choose an existing file or directory"),
        "{stderr}"
    );
    assert!(stderr.contains("\"{}\""), "{stderr}");
    assert!(!stderr.contains("Please run"), "{stderr}");

    let output = run(dir.path(), &["--prune-suppressions", "a.css"]);
    assert_eq!(output.status.code(), Some(64), "{}", stderr_text(&output));
    let stderr = stderr_text(&output);
    assert!(
        stderr.contains(
            &dir.path()
                .join("oxstyle-suppressions.json")
                .display()
                .to_string()
        ),
        "{stderr}"
    );

    let location = dir.path().join("oxstyle-suppressions.json");
    fs::write(&location, "not json").unwrap();
    let output = run(dir.path(), &["--prune-suppressions", "a.css"]);
    assert_eq!(output.status.code(), Some(1), "{}", stderr_text(&output));
    let stderr = stderr_text(&output);
    assert!(stderr.contains(&location.display().to_string()), "{stderr}");
    assert!(stderr.contains("line 1"), "{stderr}");
    assert!(stderr.contains("left unchanged"), "{stderr}");
    assert_eq!(fs::read_to_string(&location).unwrap(), "not json");

    let invalid = r#"{"a.css":{"block-no-empty":{"count":"many"}}}"#;
    fs::write(&location, invalid).unwrap();
    let output = run(dir.path(), &["--prune-suppressions", "a.css"]);
    assert_eq!(output.status.code(), Some(1), "{}", stderr_text(&output));
    let stderr = stderr_text(&output);
    assert!(stderr.contains(&location.display().to_string()), "{stderr}");
    assert!(
        stderr.contains(r#"$["a.css"]["block-no-empty"].count"#),
        "{stderr}"
    );
    assert!(stderr.contains("left unchanged"), "{stderr}");
    assert_eq!(fs::read_to_string(&location).unwrap(), invalid);

    let output = run_with_stdin(dir.path(), &["--prune-suppressions"], b"a {}");
    assert_eq!(output.status.code(), Some(64), "{}", stderr_text(&output));
    let stderr = stderr_text(&output);
    assert!(stderr.contains("requires file paths or globs"), "{stderr}");
    assert!(
        stderr.contains("cannot be used with piped-in code"),
        "{stderr}"
    );
}

#[test]
fn fix_does_not_auto_prune_suppressions_and_warnings_stay_untracked() {
    let dir = TempDir::new("prune-suppressions-fix");
    write(
        dir.path(),
        ".oxstylerc.json",
        r#"{"rules":{"color-hex-length":"short"}}"#,
    );
    write(dir.path(), "a.css", "a { color: #ffffff; }");
    let location = dir.path().join("oxstyle-suppressions.json");
    let original = r#"{"a.css":{"color-hex-length":{"count":1}}}"#;
    fs::write(&location, original).unwrap();

    let output = run(dir.path(), &["--fix", "a.css"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    assert_eq!(
        fs::read_to_string(dir.path().join("a.css")).unwrap(),
        "a { color: #fff; }"
    );
    assert_eq!(fs::read_to_string(&location).unwrap(), original);
    assert!(
        stderr_text(&output).contains("--prune-suppressions"),
        "{}",
        stderr_text(&output)
    );

    let warning_dir = TempDir::new("suppress-warning");
    write(
        warning_dir.path(),
        ".oxstylerc.json",
        r#"{"defaultSeverity":"warning","rules":{"block-no-empty":true}}"#,
    );
    write(warning_dir.path(), "a.css", "a {}");
    let output = run(warning_dir.path(), &["--suppress", "a.css"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    assert!(
        stderr_text(&output).contains("block-no-empty"),
        "{}",
        stderr_text(&output)
    );
    let saved: Value = serde_json::from_str(
        &fs::read_to_string(warning_dir.path().join("oxstyle-suppressions.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(saved, serde_json::json!({}));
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
fn config_capability_warnings_keep_json_clean_and_respect_silent() {
    let dir = TempDir::new("config-warning");
    write(
        dir.path(),
        ".oxstylerc.json",
        r#"{"plugins":["stylelint-prettier"],"rules":{}}"#,
    );
    write(dir.path(), "a.css", "a {}");

    let output = run(dir.path(), &["--formatter", "json", "a.css"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    let value: Value = serde_json::from_slice(&output.stderr).unwrap_or_else(|error| {
        panic!(
            "stderr must be valid JSON ({error}): {}",
            stderr_text(&output)
        )
    });
    let result = &value[0];
    assert_eq!(result["errored"], false);
    let warnings = result["invalidOptionWarnings"]
        .as_array()
        .expect("warnings");
    assert_eq!(warnings.len(), 1, "{value}");
    let text = warnings[0]["text"].as_str().unwrap();
    assert!(text.contains(".oxstylerc.json"), "{text}");
    assert!(text.contains("stylelint-prettier"), "{text}");
    assert!(
        text.contains("JavaScript plugins are not executed"),
        "{text}"
    );

    let output = run(dir.path(), &["--formatter", "json", "--silent", "a.css"]);
    assert_eq!(output.status.code(), Some(0));
    assert!(output.stderr.is_empty(), "{}", stderr_text(&output));

    let output = run(dir.path(), &["a.css"]);
    assert_eq!(output.status.code(), Some(0));
    let stderr = stderr_text(&output);
    assert!(stderr.contains("config warning"), "{stderr}");
    assert!(stderr.contains("stylelint-prettier"), "{stderr}");
    assert!(stderr.contains("help: Remove"), "{stderr}");

    let output = run(dir.path(), &["--silent", "a.css"]);
    assert_eq!(output.status.code(), Some(0));
    assert!(output.stderr.is_empty(), "{}", stderr_text(&output));

    let output = run(dir.path(), &["--custom-syntax", "postcss-html", "a.css"]);
    assert_eq!(output.status.code(), Some(64));
    let stderr = stderr_text(&output);
    assert!(
        stderr.contains("Unsupported customSyntax: postcss-html"),
        "{stderr}"
    );
    assert!(
        stderr.contains("Supported built-in syntaxes: css"),
        "{stderr}"
    );
    assert!(
        stderr.contains("Remove the postcss-html override"),
        "{stderr}"
    );
    assert!(stderr.contains("embedded-style support"), "{stderr}");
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
fn custom_syntax_sass_aliases_lint_indented_at_rules() {
    let dir = TempDir::new("sass-aliases");
    write(
        dir.path(),
        ".oxstylerc.json",
        r#"{
            "rules": {
                "at-rule-prelude-no-invalid": true,
                "at-rule-no-unknown": true
            },
            "languageOptions": {
                "syntax": {
                    "atRules": {
                        "theme": { "prelude": "inline | static" },
                        "utility": { "prelude": "<any-value>" }
                    }
                }
            }
        }"#,
    );
    write(
        dir.path(),
        "fixture.css",
        "@theme\n  --color-brand: red\n\n@utility tab\n  tab-size: 4",
    );

    for alias in ["sass", "sugarss", "postcss-sass"] {
        let output = run(dir.path(), &["--custom-syntax", alias, "fixture.css"]);
        assert_eq!(
            output.status.code(),
            Some(0),
            "{alias}: {}",
            stderr_text(&output)
        );
        assert!(
            output.stderr.is_empty(),
            "{alias}: {}",
            stderr_text(&output)
        );
    }

    write(
        dir.path(),
        "fixture.css",
        "@theme bogus\n  --color-brand: red\n\n@utility tab\n  tab-size: 4",
    );
    for alias in ["sass", "sugarss", "postcss-sass"] {
        let output = run(dir.path(), &["--custom-syntax", alias, "fixture.css"]);
        assert_eq!(
            output.status.code(),
            Some(2),
            "{alias}: {}",
            stderr_text(&output)
        );
        let stderr = stderr_text(&output);
        assert!(
            stderr.contains("Invalid prelude \"bogus\" for at-rule \"@theme\""),
            "{alias}: {stderr}"
        );
        assert!(!stderr.contains("--color-brand"), "{alias}: {stderr}");
    }
}

#[test]
fn tailwind_preset_json_config_lints_without_node_packages() {
    let dir = TempDir::new("tailwind-preset");
    write(
        dir.path(),
        ".oxstylerc.json",
        r#"{
            "extends": "oxstyle:tailwind",
            "rules": {
                "at-rule-no-unknown": true,
                "at-rule-descriptor-no-unknown": true,
                "at-rule-descriptor-value-no-unknown": true,
                "at-rule-prelude-no-invalid": true,
                "property-no-unknown": true,
                "function-no-unknown": true,
                "declaration-property-value-no-unknown": true
            }
        }"#,
    );
    write(
        dir.path(),
        "fixture.css",
        r#"@import "tailwindcss";
@reference "./theme.css";
@source "../src";

@theme inline {
  --color-mint-500: oklch(0.72 0.11 178);
}

@custom-variant dark (&:where(.dark, .dark *));

@utility tab-4 {
  tab-size: 4;
}

.button {
  @apply rounded-md bg-mint-500 px-4 py-2;
  color: --alpha(var(--color-mint-500) / 50%);
  padding: --spacing(4);
}

@variant dark {
  .button {
    color: var(--color-mint-500);
  }
}
"#,
    );

    let output = run(dir.path(), &["fixture.css"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    assert!(output.stderr.is_empty(), "{}", stderr_text(&output));

    write(
        dir.path(),
        "bad.css",
        r#"@them {
  --color-brand: red;
}

.button {
  @appply px-4;
  color: --alph(red / 50%);
}
"#,
    );
    let output = run(dir.path(), &["bad.css"]);
    assert_eq!(output.status.code(), Some(2));
    let stderr = stderr_text(&output);
    assert!(stderr.contains("Unknown at-rule \"@them\""), "{stderr}");
    assert!(stderr.contains("Unknown at-rule \"@appply\""), "{stderr}");
    assert!(
        stderr.contains("Unknown value") && stderr.contains("for property \"color\""),
        "{stderr}"
    );
}

#[test]
fn css_in_js_extracts_maps_and_fixes_typescript_templates() {
    let dir = TempDir::new("css-in-js");
    write(
        dir.path(),
        ".oxstylerc.json",
        r#"{"cssInJs":{"callees":["styled","styled.*"]},"rules":{"color-no-hex":true}}"#,
    );
    let source = "import styled from \"styled-components\"\n\nconst Button = styled.button`\n  color: #fff;\n  padding: ${({ size }) => size ?? 8}px;\n`;\n";
    write(dir.path(), "Button.tsx", source);
    write(
        dir.path(),
        "other.tsx",
        "const note = html`color: #fff;`;\n",
    );

    let output = run(dir.path(), &["--formatter", "json", "."]);
    assert_eq!(output.status.code(), Some(2), "{}", stderr_text(&output));
    let report: Value = serde_json::from_slice(&output.stderr).unwrap();
    let results = report.as_array().unwrap();
    let warnings: Vec<&Value> = results
        .iter()
        .flat_map(|result| result["warnings"].as_array().unwrap())
        .collect();
    assert_eq!(warnings.len(), 1, "{report}");
    let warning = warnings[0];
    assert_eq!(warning["rule"], "color-no-hex");
    assert_eq!(warning["line"], 4);
    assert_eq!(warning["column"], 10);
    assert_eq!(warning["endLine"], 4);
    assert_eq!(warning["endColumn"], 14);

    write(
        dir.path(),
        ".oxstylerc.json",
        r#"{"cssInJs":{"callees":["styled.*"]},"rules":{"color-hex-length":"short"}}"#,
    );
    let output = run(dir.path(), &["--fix", "Button.tsx"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    let fixed = fs::read_to_string(dir.path().join("Button.tsx")).unwrap();
    assert!(fixed.contains("  color: #fff;"), "{fixed}");
    assert!(
        fixed.contains("  padding: ${({ size }) => size ?? 8}px;"),
        "{fixed}"
    );

    // Without cssInJs the same file is not extracted or reported on.
    write(
        dir.path(),
        ".oxstylerc.json",
        r#"{"rules":{"color-no-hex":true}}"#,
    );
    write(dir.path(), "Button.tsx", source);
    let output = run(dir.path(), &["--formatter", "json", "Button.tsx"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    let stderr = stderr_text(&output);
    assert!(!stderr.contains("color-no-hex"), "{stderr}");
    assert!(!stderr.contains("CssSyntaxError"), "{stderr}");
    if !stderr.trim().is_empty() {
        let report: Value = serde_json::from_str(&stderr).unwrap();
        assert!(
            report.as_array().is_some_and(|results| results
                .iter()
                .all(|result| result["warnings"].as_array().is_some_and(Vec::is_empty))),
            "{report}"
        );
    }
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

// JSON and JSONC configs are read natively, so they must keep working when no Node.js
// executable is reachable. The clean file exits 0; the violating file still reports
// its warning, which proves the config was actually loaded without Node.
#[test]
fn json_configs_do_not_require_node() {
    for (name, config) in [
        (".oxstylerc.json", r#"{"rules":{"block-no-empty":true}}"#),
        (
            ".oxstylerc.jsonc",
            "{\n// comment\n\"rules\": {\"block-no-empty\": true,},\n}",
        ),
    ] {
        let dir = TempDir::new("json-without-node");
        write(dir.path(), name, config);
        write(dir.path(), "a.css", "a {}");
        write(dir.path(), "clean.css", "a { color: red; }");

        let output = run_without_node(dir.path(), &["clean.css"]);
        assert_eq!(output.status.code(), Some(0), "{name}");
        assert!(output.stdout.is_empty(), "{name}");
        assert!(output.stderr.is_empty(), "{name}: {}", stderr_text(&output));

        let output = run_without_node(dir.path(), &["a.css"]);
        assert_eq!(output.status.code(), Some(2), "{name}");
        let stderr = stderr_text(&output);
        assert!(stderr.contains("Empty block"), "{name}: {stderr}");
        assert!(stderr.contains("block-no-empty"), "{name}: {stderr}");

        let output = run_without_node(dir.path(), &["--print-config", "a.css"]);
        assert_eq!(output.status.code(), Some(0), "{name}");
        assert!(output.stderr.is_empty(), "{name}: {}", stderr_text(&output));
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(value["rules"]["block-no-empty"], serde_json::json!([true]));
    }
}

// JavaScript and TypeScript configs are evaluated through Node, so without Node they
// must fail with the configuration error and exit code 78 instead of linting.
#[test]
fn module_configs_without_node_fail_with_a_config_error() {
    for name in ["config.mjs", "config.js", "config.ts"] {
        let dir = TempDir::new("module-without-node");
        write(
            dir.path(),
            name,
            "export default { rules: { 'block-no-empty': true } };",
        );
        write(dir.path(), "a.css", "a {}");

        let output = run_without_node(dir.path(), &["--config", name, "a.css"]);
        assert_eq!(output.status.code(), Some(78), "{name}");
        let stderr = stderr_text(&output);
        assert!(
            stderr.contains("Cannot start Node.js to load the configuration:"),
            "{name}: {stderr}"
        );
        assert!(stderr.contains(name), "{name}: {stderr}");
    }

    let dir = TempDir::new("module-discovery-without-node");
    write(
        dir.path(),
        "oxstyle.config.mts",
        "export default { rules: { 'block-no-empty': true } };",
    );
    write(dir.path(), "a.css", "a {}");
    let output = run_without_node(dir.path(), &["a.css"]);
    assert_eq!(output.status.code(), Some(78));
    let stderr = stderr_text(&output);
    assert!(
        stderr.contains("Cannot start Node.js to load the configuration:"),
        "{stderr}"
    );
    assert!(stderr.contains("oxstyle.config.mts"), "{stderr}");
}
