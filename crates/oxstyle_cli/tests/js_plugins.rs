use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};

use serde_json::{Value, json};

static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let id = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "oxstyle-cli-plugins-{name}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn write(&self, name: &str, text: &str) -> PathBuf {
        let path = self.0.join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&path, text).unwrap();
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn plugin_source() -> String {
    r#"import { definePlugin, defineRule } from "oxstyle/plugin";

export default definePlugin({
  meta: { name: "acme-style", version: "1.0.0" },
  rules: {
    "acme-style/color-no-hex": defineRule({
      meta: {
        description: "Disallow hex colors in color properties.",
        fixable: "safe",
        messages: { unexpected: 'Unexpected hex color "{{color}}".' },
      },
      interests: { nodes: ["Declaration"], views: ["value"] },
      validateOptions(value) {
        return value === true ? [] : [{ message: 'Expected true for "acme-style/color-no-hex".' }];
      },
      visit: {
        Declaration(decl, context) {
          if (decl.prop !== "color") return;
          for (const token of decl.value.tokens) {
            if (!/^#[0-9a-f]+$/i.test(token.text)) continue;
            context.report({
              node: token,
              messageId: "unexpected",
              data: { color: token.text },
              fix: { kind: "safe", edits: [context.edit.replace(token.span, "currentColor")] },
            });
          }
        },
      },
    }),
  },
});
"#
    .to_owned()
}

fn suggestion_plugin_source() -> String {
    r##"import { definePlugin, defineRule } from "oxstyle/plugin";

export default definePlugin({
  meta: { name: "acme-style-suggest", version: "1.0.0" },
  rules: {
    "suggest/color": defineRule({
      meta: { messages: { no: "Use currentColor." }, fixable: "suggestion" },
      interests: { nodes: ["Declaration"], views: ["value"] },
      visit: {
        Declaration(decl, context) {
          if (decl.prop !== "color") return;
          const token = decl.value.tokens.find((item) => item.text === "#fff");
          if (!token) return;
          context.report({
            node: token,
            messageId: "no",
            fix: { kind: "suggestion", edits: [context.edit.replace(token.span, "currentColor")] },
          });
        },
      },
    }),
  },
});
"##
    .to_owned()
}

fn install_plugin_package(dir: &TempDir) {
    // Mirror the published package subpath export for `oxstyle/plugin`.
    let plugin_js = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../napi/src-js/plugin.js");
    let plugin_js = fs::read_to_string(plugin_js).unwrap();
    dir.write(
        "node_modules/oxstyle/package.json",
        r#"{
  "name": "oxstyle",
  "type": "module",
  "exports": { "./plugin": "./plugin.js" }
}"#,
    );
    dir.write("node_modules/oxstyle/plugin.js", &plugin_js);
}

fn run_cli(dir: &Path, args: &[&str], path_env: Option<&str>) -> std::process::Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_oxstyle"));
    command.args(args).current_dir(dir);
    if let Some(path) = path_env {
        command.env("PATH", path);
    }
    command.output().expect("run oxstyle binary")
}

#[test]
fn cli_lints_and_fixes_with_a_native_plugin() {
    let dir = TempDir::new("cli");
    install_plugin_package(&dir);
    dir.write("plugin.mjs", &plugin_source());
    dir.write(
        ".oxstylerc.json",
        &serde_json::to_string(&json!({
            "jsPlugins": ["./plugin.mjs"],
            "rules": {
                "acme-style/color-no-hex": [true, { "severity": "warning" }]
            }
        }))
        .unwrap(),
    );
    dir.write("style.css", "a { color: #fff; }");

    let result = run_cli(dir.path(), &["style.css", "-f", "json"], None);
    assert_eq!(result.status.code(), Some(0), "{:?}", result);
    assert!(result.stdout.is_empty(), "{:?}", result);
    let reports: Value = serde_json::from_slice(&result.stderr).unwrap();
    let warning = &reports[0]["warnings"][0];
    assert_eq!(warning["rule"], "acme-style/color-no-hex");
    assert_eq!(warning["severity"], "warning");
    assert_eq!(
        warning["text"],
        "Unexpected hex color \"#fff\". (acme-style/color-no-hex)"
    );
    assert_eq!(warning["line"], 1);
    assert_eq!(warning["column"], 12);
    assert_eq!(warning["endColumn"], 16);

    let fixed = run_cli(dir.path(), &["style.css", "--fix"], None);
    assert_eq!(fixed.status.code(), Some(0), "{:?}", fixed);
    assert_eq!(
        fs::read_to_string(dir.path().join("style.css")).unwrap(),
        "a { color: currentColor; }"
    );
}

#[test]
fn cli_fix_suggestions_opts_into_plugin_suggestion_fixes() {
    let dir = TempDir::new("suggest");
    install_plugin_package(&dir);
    dir.write("suggestion.mjs", &suggestion_plugin_source());
    dir.write(
        ".oxstylerc.json",
        &serde_json::to_string(&json!({
            "jsPlugins": ["./suggestion.mjs"],
            "rules": { "suggest/color": true }
        }))
        .unwrap(),
    );
    dir.write("style.css", "a { color: #fff; }");

    let safe_only = run_cli(dir.path(), &["style.css", "--fix"], None);
    assert_eq!(safe_only.status.code(), Some(2), "{:?}", safe_only);
    assert_eq!(
        fs::read_to_string(dir.path().join("style.css")).unwrap(),
        "a { color: #fff; }"
    );

    let with_suggestions = run_cli(dir.path(), &["style.css", "--fix-suggestions"], None);
    assert_eq!(
        with_suggestions.status.code(),
        Some(0),
        "{:?}",
        with_suggestions
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("style.css")).unwrap(),
        "a { color: currentColor; }"
    );

    // Combining the flag with an explicit mode keeps the chosen syntax mode.
    dir.write("style.css", "a { color: #fff; }");
    let lax = run_cli(
        dir.path(),
        &["style.css", "--fix=lax", "--fix-suggestions"],
        None,
    );
    assert_eq!(lax.status.code(), Some(0), "{:?}", lax);
    assert_eq!(
        fs::read_to_string(dir.path().join("style.css")).unwrap(),
        "a { color: currentColor; }"
    );
}

#[test]
fn cli_reports_plugin_config_errors_with_exit_78() {
    let dir = TempDir::new("config-error");
    install_plugin_package(&dir);
    dir.write("plugin.mjs", &plugin_source());
    dir.write(
        ".oxstylerc.json",
        r#"{"jsPlugins":["./plugin.mjs"],"rules":{"acme-style/color-no-hex":"bad"}}"#,
    );
    dir.write("style.css", "a { color: #fff; }");
    let result = run_cli(dir.path(), &["style.css"], None);
    assert_eq!(result.status.code(), Some(78), "{:?}", result);
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(stderr.contains("Expected true"), "{stderr}");
    assert!(stderr.contains("invalid configuration"), "{stderr}");
}

#[test]
fn cli_json_only_run_works_without_node_on_path() {
    let dir = TempDir::new("no-node");
    dir.write(".oxstylerc.json", r#"{"rules":{"color-no-hex":true}}"#);
    dir.write("style.css", "a { color: #fff; }");
    let result = run_cli(dir.path(), &["style.css", "-f", "json"], Some(""));
    assert_eq!(result.status.code(), Some(2), "{:?}", result);
    let reports: Value = serde_json::from_slice(&result.stderr).unwrap();
    assert_eq!(reports[0]["warnings"][0]["rule"], "color-no-hex");
}
