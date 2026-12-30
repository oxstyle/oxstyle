use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use oxstyle::{
    Formatter, GlobOptions, LintSettings, LoadedConfig, ProjectError, RunCache, RunConfig, RunFile,
    RunIgnores, RunInput, RunOutput, RunOverrides, RunRequest, SuppressionOptions, lint_source,
    runner::FixMode,
};
use serde_json::{Value, json};

static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let id = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "oxstyle-js-plugins-{name}-{}-{id}",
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

fn plugin_import() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../napi/src-js/plugin.js")
        .canonicalize()
        .expect("plugin author module exists");
    let text = path.display().to_string().replace('\\', "/");
    let text = text.strip_prefix("//?/").unwrap_or(&text).to_owned();
    let url = if text.starts_with('/') {
        format!("file://{text}")
    } else {
        format!("file:///{text}")
    };
    format!("import {{ definePlugin, defineRule }} from {url:?};\n")
}

fn color_plugin() -> String {
    format!(
        "{}export default definePlugin({{
  meta: {{ name: \"acme-style\", version: \"1.0.0\" }},
  rules: {{
    \"acme-style/color-no-hex\": defineRule({{
      meta: {{
        description: \"Disallow hex colors in color properties.\",
        fixable: \"safe\",
        messages: {{ unexpected: 'Unexpected hex color \"{{{{color}}}}\".' }},
      }},
      interests: {{ nodes: [\"Declaration\"], views: [\"value\"] }},
      validateOptions(value) {{
        return value === true ? [] : [{{ message: 'Expected true for \"acme-style/color-no-hex\".' }}];
      }},
      visit: {{
        Declaration(decl, context) {{
          if (decl.prop !== \"color\") return;
          for (const token of decl.value.tokens) {{
            if (!/^#[0-9a-f]+$/i.test(token.text)) continue;
            context.report({{
              node: token,
              messageId: \"unexpected\",
              data: {{ color: token.text }},
              fix: {{ kind: \"safe\", edits: [context.edit.replace(token.span, \"currentColor\")] }},
            }});
          }}
        }},
      }},
    }}),
  }},
}});\n",
        plugin_import()
    )
}

fn suggestion_plugin() -> String {
    format!(
        "{}export default definePlugin({{
  rules: {{
    \"suggest/color\": defineRule({{
      meta: {{ messages: {{ no: \"Use currentColor.\" }}, fixable: \"suggestion\" }},
      interests: {{ nodes: [\"Declaration\"], views: [\"value\"] }},
      visit: {{ Declaration(decl, context) {{
        if (decl.prop !== \"color\") return;
        const token = decl.value.tokens.find((item) => item.text === \"#fff\");
        if (!token) return;
        context.report({{
          node: token,
          messageId: \"no\",
          fix: {{ kind: \"suggestion\", edits: [context.edit.replace(token.span, \"currentColor\")] }},
        }});
      }} }},
    }}),
  }},
}});\n",
        plugin_import()
    )
}

fn suggestion_config(rule: Value) -> Value {
    json!({
        "jsPlugins": ["./suggestion.mjs"],
        "rules": { "suggest/color": rule }
    })
}

fn plugin_config(rule: Value) -> Value {
    json!({
        "jsPlugins": ["./plugin.mjs"],
        "rules": { "acme-style/color-no-hex": rule }
    })
}

fn run_request(
    dir: &Path,
    config: Value,
    input: RunInput,
    settings: LintSettings,
    abort_on_config_error: bool,
) -> Result<RunOutput, ProjectError> {
    oxstyle::run(RunRequest {
        cwd: dir.to_path_buf(),
        input,
        config: RunConfig::Inline {
            value: config,
            basedir: Some(dir.to_path_buf()),
        },
        patch: oxstyle::LintPatch::default(),
        settings,
        overrides: RunOverrides {
            validate: Some(true),
            ..RunOverrides::default()
        },
        default_formatter: Formatter::Json,
        ignores: RunIgnores {
            default_ignores: true,
            ignore_files: false,
            ..RunIgnores::default()
        },
        globby_options: GlobOptions::default(),
        suppressions: SuppressionOptions::default(),
        cache: RunCache::default(),
        disable_nested_config: false,
        abort_on_config_error,
    })
}

fn run_code(dir: &Path, config: Value, code: &str, settings: LintSettings) -> RunOutput {
    run_request(
        dir,
        config,
        RunInput::Code {
            text: code.to_owned(),
            filename: Some(dir.join("style.css")),
        },
        settings,
        false,
    )
    .expect("lint run succeeds")
}

fn first_file(output: &RunOutput) -> &RunFile {
    output.files.first().expect("one result file")
}

fn fixing() -> LintSettings {
    LintSettings {
        fix: Some(FixMode::Strict),
        ..LintSettings::default()
    }
}

#[test]
fn plugin_rule_reports_template_message_span_and_severity() {
    let dir = TempDir::new("report");
    dir.write("plugin.mjs", &color_plugin());
    let output = run_code(
        dir.path(),
        plugin_config(json!([true, { "severity": "warning" }])),
        "a { color: #fff; }",
        LintSettings::default(),
    );
    let linted = first_file(&output).linted.as_ref().expect("linted");
    assert_eq!(linted.warnings.len(), 1, "{:?}", linted.warnings);
    let warning = &linted.warnings[0];
    assert_eq!(warning.rule, "acme-style/color-no-hex", "{}", warning.text);
    assert_eq!(warning.severity, "warning");
    assert_eq!(
        warning.text,
        "Unexpected hex color \"#fff\". (acme-style/color-no-hex)"
    );
    assert_eq!(
        (
            warning.line,
            warning.column,
            warning.end_line,
            warning.end_column
        ),
        (1, 12, 1, 16)
    );
    assert!(linted.rules.iter().any(|rule| {
        rule.name == "acme-style/color-no-hex" && rule.fixable && rule.metadata_url.is_none()
    }));
}

#[test]
fn safe_fixes_apply_and_suggestion_fixes_are_not_auto_applied() {
    let dir = TempDir::new("fix");
    dir.write("plugin.mjs", &color_plugin());
    let output = run_code(
        dir.path(),
        plugin_config(json!(true)),
        "a { color: #fff; }",
        fixing(),
    );
    assert_eq!(
        output.fixed_code.as_deref(),
        Some("a { color: currentColor; }")
    );
    let linted = first_file(&output).linted.as_ref().unwrap();
    assert!(linted.autofixed);
    assert!(linted.warnings.is_empty());

    let suggestion = format!(
        "{}export default definePlugin({{
  rules: {{
    \"suggest/color\": defineRule({{
      meta: {{ messages: {{ no: \"Use currentColor.\" }}, fixable: \"suggestion\" }},
      interests: {{ nodes: [\"Declaration\"], views: [\"value\"] }},
      visit: {{ Declaration(decl, context) {{
        const token = decl.value.tokens.find((item) => item.text === \"#fff\");
        if (!token) return;
        context.report({{
          node: token,
          messageId: \"no\",
          fix: {{ kind: \"suggestion\", edits: [context.edit.replace(token.span, \"currentColor\")] }},
        }});
      }} }},
    }}),
  }},
}});\n",
        plugin_import()
    );
    dir.write("suggestion.mjs", &suggestion);
    let source = "a { color: #fff; }";
    let output = run_code(
        dir.path(),
        json!({
            "jsPlugins": ["./suggestion.mjs"],
            "rules": { "suggest/color": true }
        }),
        source,
        fixing(),
    );
    assert_eq!(output.fixed_code.as_deref(), Some(source));
    let linted = first_file(&output).linted.as_ref().unwrap();
    assert!(!linted.autofixed);
    assert_eq!(linted.warnings.len(), 1);
}

#[test]
fn suggestion_fixes_apply_only_with_explicit_opt_in() {
    let dir = TempDir::new("suggestion-opt-in");
    dir.write("suggestion.mjs", &suggestion_plugin());
    let source = "a { color: #fff; }";
    let config = suggestion_config(json!(true));

    // `fix` without the opt-in remains safe-only.
    let safe_only = run_code(dir.path(), config.clone(), source, fixing());
    assert_eq!(safe_only.fixed_code.as_deref(), Some(source));
    let linted = first_file(&safe_only).linted.as_ref().unwrap();
    assert!(!linted.autofixed);
    assert!(linted.fixed_rules.is_empty());
    assert_eq!(linted.warnings.len(), 1);

    // The opt-in implies strict fixing when no fix mode is set.
    let with_suggestions = run_code(
        dir.path(),
        config.clone(),
        source,
        LintSettings {
            fix_suggestions: true,
            ..LintSettings::default()
        },
    );
    assert_eq!(
        with_suggestions.fixed_code.as_deref(),
        Some("a { color: currentColor; }")
    );
    let linted = first_file(&with_suggestions).linted.as_ref().unwrap();
    assert!(linted.autofixed);
    assert!(linted.warnings.is_empty());
    assert_eq!(linted.fixed_rules, [("suggest/color".to_owned(), 1)]);

    // It composes with an explicit syntax mode and keeps `disableFix` authoritative.
    let lax = run_code(
        dir.path(),
        config.clone(),
        source,
        LintSettings {
            fix: Some(FixMode::Lax),
            fix_suggestions: true,
            ..LintSettings::default()
        },
    );
    assert_eq!(
        lax.fixed_code.as_deref(),
        Some("a { color: currentColor; }")
    );
    let disabled = run_code(
        dir.path(),
        suggestion_config(json!([true, { "disableFix": true }])),
        source,
        LintSettings {
            fix_suggestions: true,
            ..LintSettings::default()
        },
    );
    assert_eq!(disabled.fixed_code.as_deref(), Some(source));
    let linted = first_file(&disabled).linted.as_ref().unwrap();
    assert!(!linted.autofixed);
    assert_eq!(linted.warnings.len(), 1);

    // Safe and suggestion fixes combine while the safe-only policy keeps suggestion
    // rules out of the applied fixer report.
    let combined_config = json!({
        "jsPlugins": ["./suggestion.mjs"],
        "rules": { "suggest/color": true, "length-zero-no-unit": true }
    });
    let combined_source = "a { color: #fff; margin: 0px; }";
    let safe_only = run_code(
        dir.path(),
        combined_config.clone(),
        combined_source,
        fixing(),
    );
    assert_eq!(
        safe_only.fixed_code.as_deref(),
        Some("a { color: #fff; margin: 0; }")
    );
    let linted = first_file(&safe_only).linted.as_ref().unwrap();
    assert_eq!(linted.warnings.len(), 1);
    assert_eq!(linted.warnings[0].rule, "suggest/color");
    assert_eq!(linted.fixed_rules, [("length-zero-no-unit".to_owned(), 1)]);
    let both = run_code(
        dir.path(),
        combined_config,
        combined_source,
        LintSettings {
            fix: Some(FixMode::Strict),
            fix_suggestions: true,
            ..LintSettings::default()
        },
    );
    assert_eq!(
        both.fixed_code.as_deref(),
        Some("a { color: currentColor; margin: 0; }")
    );
    let linted = first_file(&both).linted.as_ref().unwrap();
    assert!(linted.warnings.is_empty());
    let rules: Vec<&str> = linted
        .fixed_rules
        .iter()
        .map(|(rule, _)| rule.as_str())
        .collect();
    assert!(rules.contains(&"length-zero-no-unit"), "{rules:?}");
    assert!(rules.contains(&"suggest/color"), "{rules:?}");

    // Strict mode leaves recoverable syntax errors untouched; lax mode applies the
    // same suggestion fixes and repairs the result.
    let malformed = "a { color: #fff; } a {";
    let strict = run_code(
        dir.path(),
        config.clone(),
        malformed,
        LintSettings {
            fix: Some(FixMode::Strict),
            fix_suggestions: true,
            ..LintSettings::default()
        },
    );
    assert_eq!(strict.fixed_code.as_deref(), Some(malformed));
    let lax_malformed = run_code(
        dir.path(),
        config,
        malformed,
        LintSettings {
            fix: Some(FixMode::Lax),
            fix_suggestions: true,
            ..LintSettings::default()
        },
    );
    assert_eq!(
        lax_malformed.fixed_code.as_deref(),
        Some("a { color: currentColor; } a {}")
    );
}

#[test]
fn suggestion_fixes_reach_a_fixed_point_and_roll_back_on_broken_syntax() {
    let dir = TempDir::new("suggestion-passes");
    let multi = format!(
        "{}export default definePlugin({{
  rules: {{
    \"steps/suggest\": defineRule({{
      meta: {{ messages: {{ step: \"step\" }}, fixable: \"suggestion\" }},
      interests: {{ nodes: [\"Declaration\"], views: [\"value\"] }},
      visit: {{ Declaration(decl, context) {{
        for (const token of decl.value.tokens) {{
          if (token.text === \"one\" || token.text === \"two\") {{
            context.report({{
              node: token,
              messageId: \"step\",
              fix: {{ kind: \"suggestion\", edits: [context.edit.replace(token.span, token.text === \"one\" ? \"two\" : \"three\")] }},
            }});
          }}
        }}
      }} }},
    }}),
  }},
}});\n",
        plugin_import()
    );
    dir.write("steps-suggest.mjs", &multi);
    let config = json!({
        "jsPlugins": ["./steps-suggest.mjs"],
        "rules": { "steps/suggest": true }
    });
    let source = "a { color: one; }";
    let safe_only = run_code(dir.path(), config.clone(), source, fixing());
    assert_eq!(safe_only.fixed_code.as_deref(), Some(source));
    let output = run_code(
        dir.path(),
        config,
        source,
        LintSettings {
            fix: Some(FixMode::Strict),
            fix_suggestions: true,
            ..LintSettings::default()
        },
    );
    assert_eq!(output.fixed_code.as_deref(), Some("a { color: three; }"));
    let linted = first_file(&output).linted.as_ref().unwrap();
    assert!(linted.autofixed);
    assert!(linted.warnings.is_empty());
    assert_eq!(linted.fixed_rules, [("steps/suggest".to_owned(), 2)]);

    let broken = format!(
        "{}export default definePlugin({{
  rules: {{
    \"broken/suggest\": defineRule({{
      meta: {{ messages: {{ bad: \"broken\" }}, fixable: \"suggestion\" }},
      interests: {{ nodes: [\"Stylesheet\"] }},
      visit: {{ Stylesheet(node, context) {{
        context.report({{
          node,
          messageId: \"bad\",
          fix: {{ kind: \"suggestion\", edits: [context.edit.replace(node.span, \"a {{\")] }},
        }});
      }} }},
    }}),
  }},
}});\n",
        plugin_import()
    );
    dir.write("broken-suggest.mjs", &broken);
    let config = json!({
        "jsPlugins": ["./broken-suggest.mjs"],
        "rules": { "broken/suggest": true }
    });
    let source = "a { color: red; }";
    let output = run_code(
        dir.path(),
        config,
        source,
        LintSettings {
            fix: Some(FixMode::Strict),
            fix_suggestions: true,
            ..LintSettings::default()
        },
    );
    assert_eq!(output.fixed_code.as_deref(), Some(source));
    let linted = first_file(&output).linted.as_ref().unwrap();
    assert!(!linted.autofixed);
    assert!(linted.fixed_rules.is_empty());
    assert_eq!(linted.warnings.len(), 1);
}

#[test]
fn host_policy_applies_disables_quiet_message_url_and_disable_fix() {
    let dir = TempDir::new("policy");
    dir.write("plugin.mjs", &color_plugin());
    let disabled = "/* oxstyle-disable-next-line acme-style/color-no-hex */\na { color: #fff; }\n";
    let output = run_code(
        dir.path(),
        plugin_config(json!(true)),
        disabled,
        LintSettings::default(),
    );
    assert!(
        first_file(&output)
            .linted
            .as_ref()
            .unwrap()
            .warnings
            .is_empty()
    );

    let ignored = run_code(
        dir.path(),
        json!({
            "jsPlugins": ["./plugin.mjs"],
            "ignoreDisables": true,
            "rules": { "acme-style/color-no-hex": true }
        }),
        disabled,
        LintSettings::default(),
    );
    assert_eq!(
        first_file(&ignored).linted.as_ref().unwrap().warnings.len(),
        1
    );

    let quiet = run_code(
        dir.path(),
        plugin_config(json!([true, { "severity": "warning" }])),
        "a { color: #fff; }",
        LintSettings {
            quiet: true,
            ..LintSettings::default()
        },
    );
    assert!(
        first_file(&quiet)
            .linted
            .as_ref()
            .unwrap()
            .warnings
            .is_empty()
    );

    let custom = run_code(
        dir.path(),
        json!({
            "jsPlugins": ["./plugin.mjs"],
            "rules": {
                "acme-style/color-no-hex": [true, { "message": "No hex, please", "url": "https://example.com/rule" }]
            }
        }),
        "a { color: #fff; }",
        LintSettings::default(),
    );
    let linted = first_file(&custom).linted.as_ref().unwrap();
    assert_eq!(
        linted.warnings[0].text,
        "No hex, please (acme-style/color-no-hex)"
    );
    let meta = linted
        .rules
        .iter()
        .find(|rule| rule.name == "acme-style/color-no-hex")
        .unwrap();
    assert_eq!(meta.url.as_deref(), Some("https://example.com/rule"));

    let disabled_fix = run_code(
        dir.path(),
        json!({
            "jsPlugins": ["./plugin.mjs"],
            "rules": {
                "acme-style/color-no-hex": [true, { "disableFix": true }]
            }
        }),
        "a { color: #fff; }",
        fixing(),
    );
    let linted = first_file(&disabled_fix).linted.as_ref().unwrap();
    assert_eq!(
        disabled_fix.fixed_code.as_deref(),
        Some("a { color: #fff; }")
    );
    assert!(!linted.autofixed);
    assert_eq!(linted.warnings.len(), 1);
}

#[test]
fn plugin_options_validation_surfaces_config_issues() {
    let dir = TempDir::new("validate");
    let config_path = dir.write(
        ".oxstylerc.json",
        &serde_json::to_string(&json!({
            "jsPlugins": ["./plugin.mjs"],
            "rules": { "acme-style/color-no-hex": "not-true" }
        }))
        .unwrap(),
    );
    dir.write("plugin.mjs", &color_plugin());
    let loaded = LoadedConfig::from_file(&config_path, oxstyle::LintPatch::default()).unwrap();
    let issues = oxstyle::plugin_config_issues(&loaded);
    assert_eq!(issues.len(), 1, "{issues:?}");
    assert!(issues[0].is_error());
    assert!(issues[0].message.contains("Expected true"));

    let output = oxstyle::run(RunRequest {
        cwd: dir.path().to_path_buf(),
        input: RunInput::Code {
            text: "a { color: #fff; }".into(),
            filename: None,
        },
        config: RunConfig::File {
            path: None,
            basedir: None,
        },
        patch: oxstyle::LintPatch::default(),
        settings: LintSettings::default(),
        overrides: RunOverrides {
            validate: Some(true),
            ..RunOverrides::default()
        },
        default_formatter: Formatter::Json,
        ignores: RunIgnores {
            default_ignores: true,
            ignore_files: false,
            ..RunIgnores::default()
        },
        globby_options: GlobOptions::default(),
        suppressions: SuppressionOptions::default(),
        cache: RunCache::default(),
        disable_nested_config: false,
        abort_on_config_error: true,
    })
    .unwrap();
    assert!(
        output.config_error_path.is_some(),
        "{:?}",
        output.config_issues
    );
    assert!(output.files.is_empty());

    let output = oxstyle::run(RunRequest {
        cwd: dir.path().to_path_buf(),
        input: RunInput::Code {
            text: "a { color: #fff; }".into(),
            filename: None,
        },
        config: RunConfig::File {
            path: None,
            basedir: None,
        },
        patch: oxstyle::LintPatch::default(),
        settings: LintSettings::default(),
        overrides: RunOverrides {
            validate: Some(true),
            ..RunOverrides::default()
        },
        default_formatter: Formatter::Json,
        ignores: RunIgnores {
            default_ignores: true,
            ignore_files: false,
            ..RunIgnores::default()
        },
        globby_options: GlobOptions::default(),
        suppressions: SuppressionOptions::default(),
        cache: RunCache::default(),
        disable_nested_config: false,
        abort_on_config_error: false,
    })
    .unwrap();
    assert!(
        first_file(&output)
            .invalid_option_warnings
            .iter()
            .any(|warning| warning.text().contains("Expected true")),
        "{:?}",
        first_file(&output).invalid_option_warnings
    );
}

#[test]
fn unknown_plugin_rules_and_missing_modules_are_config_errors() {
    let dir = TempDir::new("plugin-errors");
    dir.write("plugin.mjs", &color_plugin());
    dir.write(
        ".oxstylerc.json",
        r#"{"jsPlugins":["./plugin.mjs"],"rules":{"acme-style/typo":true}}"#,
    );
    let config_path = dir.path().join(".oxstylerc.json");
    let loaded = LoadedConfig::from_file(&config_path, oxstyle::LintPatch::default()).unwrap();
    let issues = oxstyle::plugin_config_issues(&loaded);
    assert!(
        issues
            .iter()
            .any(|issue| issue.is_error() && issue.message.contains("Unknown rule acme-style/typo")),
        "{issues:?}"
    );

    dir.write(
        ".oxstylerc.json",
        r#"{"jsPlugins":["./missing.mjs"],"rules":{}}"#,
    );
    let loaded = LoadedConfig::from_file(&config_path, oxstyle::LintPatch::default()).unwrap();
    let issues = oxstyle::plugin_config_issues(&loaded);
    assert!(
        issues
            .iter()
            .any(|issue| issue.is_error() && issue.to_string().contains("jsPlugins")),
        "{issues:?}"
    );
}

#[test]
fn overrides_replace_the_base_plugin_list() {
    let dir = TempDir::new("override-plugins");
    dir.write("plugin.mjs", &color_plugin());
    let override_plugin = format!(
        "{}export default definePlugin({{
  rules: {{
    \"acme-style/no-red\": defineRule({{
      meta: {{ messages: {{ red: \"No red.\" }} }},
      interests: {{ nodes: [\"Declaration\"], views: [\"value\"] }},
      visit: {{ Declaration(decl, context) {{
        if (decl.prop !== \"color\") return;
        for (const token of decl.value.tokens) {{
          if (token.text === \"red\") context.report({{ node: token, messageId: \"red\" }});
        }}
      }} }},
    }}),
  }},
}});\n",
        plugin_import()
    );
    dir.write("override.mjs", &override_plugin);
    let config = json!({
        "jsPlugins": ["./plugin.mjs"],
        "rules": { "acme-style/color-no-hex": true },
        "overrides": [{
            "files": ["*.scss"],
            "jsPlugins": ["./override.mjs"],
            "rules": {
                "acme-style/color-no-hex": null,
                "acme-style/no-red": true
            }
        }]
    });
    let output = run_request(
        dir.path(),
        config,
        RunInput::Code {
            text: "a { color: red; }".into(),
            filename: Some(dir.path().join("style.scss")),
        },
        LintSettings::default(),
        false,
    )
    .unwrap();
    let warning = &first_file(&output).linted.as_ref().unwrap().warnings[0];
    assert_eq!(warning.rule, "acme-style/no-red");
    assert_eq!(warning.text, "No red. (acme-style/no-red)");

    let output = run_code(
        dir.path(),
        plugin_config(json!(true)),
        "a { color: #fff; }",
        LintSettings::default(),
    );
    let warning = &first_file(&output).linted.as_ref().unwrap().warnings[0];
    assert_eq!(warning.rule, "acme-style/color-no-hex");
}

#[test]
fn overrides_may_replace_a_plugin_with_the_same_rule_name() {
    let dir = TempDir::new("override-same-rule");
    dir.write("plugin.mjs", &color_plugin());
    let override_plugin = format!(
        "{}export default definePlugin({{
  rules: {{
    \"acme-style/color-no-hex\": defineRule({{
      meta: {{ messages: {{ unexpected: 'Override hex \"{{{{color}}}}\".' }}, fixable: \"safe\" }},
      interests: {{ nodes: [\"Declaration\"], views: [\"value\"] }},
      visit: {{ Declaration(decl, context) {{
        if (decl.prop !== \"color\") return;
        for (const token of decl.value.tokens) {{
          if (!/^#[0-9a-f]+$/i.test(token.text)) continue;
          context.report({{ node: token, messageId: \"unexpected\", data: {{ color: token.text }} }});
        }}
      }} }},
    }}),
  }},
}});\n",
        plugin_import()
    );
    dir.write("override-same.mjs", &override_plugin);
    let config = json!({
        "jsPlugins": ["./plugin.mjs"],
        "rules": { "acme-style/color-no-hex": true },
        "overrides": [{
            "files": ["*.scss"],
            "jsPlugins": ["./override-same.mjs"],
            "rules": { "acme-style/color-no-hex": true }
        }]
    });
    let output = run_request(
        dir.path(),
        config,
        RunInput::Code {
            text: "a { color: #fff; }".into(),
            filename: Some(dir.path().join("style.scss")),
        },
        LintSettings::default(),
        false,
    )
    .unwrap();
    assert!(
        output.files[0].invalid_option_warnings.is_empty(),
        "{:?}",
        output.files[0].invalid_option_warnings
    );
    let warning = &first_file(&output).linted.as_ref().unwrap().warnings[0];
    assert_eq!(
        warning.text,
        "Override hex \"#fff\". (acme-style/color-no-hex)"
    );
}

#[test]
fn extended_configs_rebase_relative_plugin_paths() {
    let dir = TempDir::new("extended-plugin");
    dir.write("configs/plugin.mjs", &color_plugin());
    dir.write(
        "configs/base.json",
        r#"{"jsPlugins":["./plugin.mjs"],"rules":{"acme-style/color-no-hex":true}}"#,
    );
    dir.write(".oxstylerc.json", r#"{"extends":["./configs/base.json"]}"#);
    let config_path = dir.path().join(".oxstylerc.json");
    let loaded = LoadedConfig::from_file(&config_path, oxstyle::LintPatch::default()).unwrap();
    assert!(loaded.issues().is_empty(), "{:?}", loaded.issues());
    let linted = lint_source(
        "a { color: #fff; }",
        Some(&dir.path().join("style.css")),
        &loaded,
        LintSettings::default(),
    );
    assert_eq!(linted.warnings.len(), 1);
    assert_eq!(linted.warnings[0].rule, "acme-style/color-no-hex");
}

#[test]
fn plugin_without_matching_nodes_is_not_visited_for_that_file() {
    let dir = TempDir::new("skip");
    let plugin = format!(
        "{}import {{ appendFileSync }} from \"node:fs\";
import {{ fileURLToPath }} from \"node:url\";
const log = fileURLToPath(new URL(\"./visits.log\", import.meta.url));
export default definePlugin({{
  rules: {{
    \"at/no-media\": defineRule({{
      meta: {{ messages: {{ found: \"Found @{{{{name}}}}.\" }} }},
      interests: {{ nodes: [\"AtRule\"], views: [] }},
      visit: {{ AtRule(node, context) {{
        if (node.name !== \"media\") return;
        appendFileSync(log, \"visit\\n\");
        context.report({{ node, messageId: \"found\", data: {{ name: node.name }} }});
      }} }},
    }}),
  }},
}});\n",
        plugin_import()
    );
    dir.write("at.mjs", &plugin);
    let config = json!({
        "jsPlugins": ["./at.mjs"],
        "rules": { "at/no-media": true }
    });
    let output = run_code(
        dir.path(),
        config.clone(),
        "a { color: red; }",
        LintSettings::default(),
    );
    assert!(
        first_file(&output)
            .linted
            .as_ref()
            .unwrap()
            .warnings
            .is_empty()
    );
    assert!(!dir.path().join("visits.log").exists());

    let output = run_code(
        dir.path(),
        config,
        "@media screen { a { color: red; } }",
        LintSettings::default(),
    );
    let linted = first_file(&output).linted.as_ref().unwrap();
    assert_eq!(linted.warnings.len(), 1);
    assert_eq!(linted.warnings[0].text, "Found @media. (at/no-media)");
    assert!(dir.path().join("visits.log").exists());
}

#[test]
fn undeclared_views_are_hidden_from_a_rule() {
    let dir = TempDir::new("views");
    let plugin = "import { definePlugin, defineRule } from \"oxstyle/plugin\";
export default definePlugin({
  rules: {
    \"views/check\": defineRule({
      meta: { messages: { bad: \"value visible\" } },
      interests: { nodes: [\"Declaration\"] },
      visit: { Declaration(decl, context) {
        if (decl.value !== undefined) context.report({ node: decl, messageId: \"bad\" });
      } },
    }),
  },
});
"
    .to_owned();
    dir.write("views.mjs", &plugin);
    let output = run_code(
        dir.path(),
        json!({
            "jsPlugins": ["./views.mjs"],
            "rules": { "views/check": true }
        }),
        "a { color: #fff; }",
        LintSettings::default(),
    );
    assert!(
        first_file(&output)
            .linted
            .as_ref()
            .unwrap()
            .warnings
            .is_empty()
    );
}

#[test]
fn document_selector_and_prelude_views_are_projected() {
    let dir = TempDir::new("views-query");
    let plugin = format!(
        "{}export default definePlugin({{
  rules: {{
    \"views/document\": defineRule({{
      meta: {{ messages: {{ doc: \"{{{{syntax}}}} {{{{path}}}} {{{{source}}}}\" }} }},
      interests: {{ nodes: [\"Document\"] }},
      visit: {{ Document(node, context) {{
        context.report({{
          node,
          messageId: \"doc\",
          data: {{ syntax: context.document.syntax, path: context.document.path ?? \"\", source: context.source.text }},
        }});
      }} }},
    }}),
    \"views/selector\": defineRule({{
      meta: {{ messages: {{ sel: \"selector={{{{text}}}}\" }} }},
      interests: {{ nodes: [\"QualifiedRule\"], views: [\"selector\"] }},
      visit: {{ QualifiedRule(node, context) {{
        context.report({{ node, messageId: \"sel\", data: {{ text: node.selector.text }} }});
      }} }},
    }}),
    \"views/prelude\": defineRule({{
      meta: {{ messages: {{ pre: \"prelude={{{{text}}}}\" }} }},
      interests: {{ nodes: [\"AtRule\"], views: [\"prelude\"] }},
      visit: {{ AtRule(node, context) {{
        if (!node.prelude) return;
        context.report({{ node, messageId: \"pre\", data: {{ text: node.prelude.text }} }});
      }} }},
    }}),
  }},
}});\n",
        plugin_import()
    );
    dir.write("views-query.mjs", &plugin);
    let source = "@media screen { .a { color: red; } }";
    let output = run_code(
        dir.path(),
        json!({
            "jsPlugins": ["./views-query.mjs"],
            "rules": {
                "views/document": true,
                "views/selector": true,
                "views/prelude": true
            }
        }),
        source,
        LintSettings::default(),
    );
    let linted = first_file(&output).linted.as_ref().unwrap();
    let texts: Vec<&str> = linted
        .warnings
        .iter()
        .map(|warning| warning.text.as_str())
        .collect();
    let expected_path = dir.path().join("style.css").display().to_string();
    assert!(
        texts
            .iter()
            .any(|text| text.contains(&format!("css {expected_path} {source}"))),
        "{texts:?}"
    );
    assert!(
        texts.iter().any(|text| text.contains("selector=.a")),
        "{texts:?}"
    );
    assert!(
        texts.iter().any(|text| text.contains("prelude=screen")),
        "{texts:?}"
    );
}

#[test]
fn fixes_roll_back_on_broken_syntax_and_multiple_passes_reach_a_fixed_point() {
    let dir = TempDir::new("rollback");
    let rollback = format!(
        "{}export default definePlugin({{
  rules: {{
    \"broken/fix\": defineRule({{
      meta: {{ messages: {{ bad: \"broken\" }}, fixable: \"safe\" }},
      interests: {{ nodes: [\"Stylesheet\"] }},
      visit: {{ Stylesheet(node, context) {{
        context.report({{
          node,
          messageId: \"bad\",
          fix: {{ kind: \"safe\", edits: [context.edit.replace(node.span, \"a {{\")] }},
        }});
      }} }},
    }}),
  }},
}});\n",
        plugin_import()
    );
    dir.write("broken.mjs", &rollback);
    let source = "a { color: red; }";
    let output = run_code(
        dir.path(),
        json!({
            "jsPlugins": ["./broken.mjs"],
            "rules": { "broken/fix": true }
        }),
        source,
        fixing(),
    );
    assert_eq!(output.fixed_code.as_deref(), Some(source));
    let linted = first_file(&output).linted.as_ref().unwrap();
    assert!(!linted.autofixed);
    assert_eq!(linted.warnings.len(), 1);

    let multi = format!(
        "{}export default definePlugin({{
  rules: {{
    \"steps/fix\": defineRule({{
      meta: {{ messages: {{ step: \"step\" }}, fixable: \"safe\" }},
      interests: {{ nodes: [\"Declaration\"], views: [\"value\"] }},
      visit: {{ Declaration(decl, context) {{
        for (const token of decl.value.tokens) {{
          if (token.text === \"one\" || token.text === \"two\") {{
            context.report({{
              node: token,
              messageId: \"step\",
              fix: {{ kind: \"safe\", edits: [context.edit.replace(token.span, token.text === \"one\" ? \"two\" : \"three\")] }},
            }});
          }}
        }}
      }} }},
    }}),
  }},
}});\n",
        plugin_import()
    );
    dir.write("steps.mjs", &multi);
    let output = run_code(
        dir.path(),
        json!({
            "jsPlugins": ["./steps.mjs"],
            "rules": { "steps/fix": true }
        }),
        "a { color: one; }",
        fixing(),
    );
    assert_eq!(output.fixed_code.as_deref(), Some("a { color: three; }"));
    assert!(
        first_file(&output)
            .linted
            .as_ref()
            .unwrap()
            .warnings
            .is_empty()
    );
}

#[test]
fn overlapping_fixes_are_resolved_without_corrupting_output() {
    let dir = TempDir::new("overlap");
    let plugin = format!(
        "{}export default definePlugin({{
  rules: {{
    \"overlap/one\": defineRule({{
      meta: {{ messages: {{ bad: \"one\" }}, fixable: \"safe\" }},
      interests: {{ nodes: [\"Declaration\"], views: [\"value\"] }},
      visit: {{ Declaration(decl, context) {{
        const token = decl.value.tokens.find((item) => item.text === \"#fff\");
        if (!token) return;
        context.report({{ node: token, messageId: \"bad\", fix: {{ kind: \"safe\", edits: [context.edit.replace(token.span, \"#000\")] }} }});
      }} }},
    }}),
    \"overlap/two\": defineRule({{
      meta: {{ messages: {{ bad: \"two\" }}, fixable: \"safe\" }},
      interests: {{ nodes: [\"Declaration\"], views: [\"value\"] }},
      visit: {{ Declaration(decl, context) {{
        const token = decl.value.tokens.find((item) => item.text === \"#fff\");
        if (!token) return;
        context.report({{ node: token, messageId: \"bad\", fix: {{ kind: \"safe\", edits: [context.edit.replace(token.span, \"#111\")] }} }});
      }} }},
    }}),
  }},
}});\n",
        plugin_import()
    );
    dir.write("overlap.mjs", &plugin);
    let output = run_code(
        dir.path(),
        json!({
            "jsPlugins": ["./overlap.mjs"],
            "rules": { "overlap/one": true, "overlap/two": true }
        }),
        "a { color: #fff; }",
        fixing(),
    );
    assert_eq!(output.fixed_code.as_deref(), Some("a { color: #000; }"));
}

#[test]
fn utf16_spans_fixes_bom_crlf_and_non_ascii_round_trip() {
    let dir = TempDir::new("utf16");
    dir.write("plugin.mjs", &color_plugin());
    let source = "\u{feff}.\u{1f600} { color: #fff; }\r\n";
    let file = dir.write("style.css", source);
    let output = run_request(
        dir.path(),
        plugin_config(json!(true)),
        RunInput::Files(vec![file.clone()]),
        fixing(),
        false,
    )
    .unwrap();
    let linted = first_file(&output).linted.as_ref().unwrap();
    assert!(linted.autofixed);
    let fixed = fs::read_to_string(&file).unwrap();
    assert_eq!(fixed, "\u{feff}.\u{1f600} { color: currentColor; }\r\n");

    // Without fixing, positions count UTF-16 code units.
    let plain = ".\u{1f600} { color: #fff; }";
    let output = run_code(
        dir.path(),
        plugin_config(json!(true)),
        plain,
        LintSettings::default(),
    );
    let warning = &first_file(&output).linted.as_ref().unwrap().warnings[0];
    assert_eq!(
        (
            warning.line,
            warning.column,
            warning.end_line,
            warning.end_column
        ),
        (1, 14, 1, 18)
    );

    // Parser fallback sanitized input must not leak placeholders or break fixes.
    let fallback = "@charset utf-8;\na { color: #fff; }";
    let output = run_code(dir.path(), plugin_config(json!(true)), fallback, fixing());
    assert_eq!(
        output.fixed_code.as_deref(),
        Some("@charset utf-8;\na { color: currentColor; }")
    );
}

#[test]
fn edit_info_uses_utf16_ranges_for_plugin_fixes() {
    let dir = TempDir::new("edit-info");
    dir.write("plugin.mjs", &color_plugin());
    let config_path = dir.write(
        ".oxstylerc.json",
        &serde_json::to_string(&json!({
            "jsPlugins": ["./plugin.mjs"],
            "rules": { "acme-style/color-no-hex": true }
        }))
        .unwrap(),
    );
    let config = LoadedConfig::from_file(&config_path, oxstyle::LintPatch::default()).unwrap();
    let linted = lint_source(
        ".\u{1f600} { color: #fff; }",
        Some(&dir.path().join("style.css")),
        &config,
        LintSettings {
            compute_edit_info: true,
            ..LintSettings::default()
        },
    );
    assert_eq!(linted.warnings.len(), 1);
    assert_eq!(linted.edit_infos.len(), 1);
    let info = linted.edit_infos[0].as_ref().expect("edit info");
    assert_eq!(info.range, [13, 17]);
}

#[test]
fn plugin_file_identity_enters_the_config_cache_key() {
    let dir = TempDir::new("cache-key");
    dir.write(
        ".oxstylerc.json",
        r#"{"jsPlugins":["./plugin.mjs"],"rules":{"acme-style/color-no-hex":true}}"#,
    );
    let plugin = dir.write("plugin.mjs", &color_plugin());
    let config_path = dir.path().join(".oxstylerc.json");
    let file = dir.path().join("style.css");
    let first = LoadedConfig::from_file(&config_path, oxstyle::LintPatch::default()).unwrap();
    let first_key = first.cache_key(&file);
    let updated = fs::read_to_string(&plugin).unwrap() + "\n// changed\n";
    fs::write(&plugin, updated).unwrap();
    let second = LoadedConfig::from_file(&config_path, oxstyle::LintPatch::default()).unwrap();
    let second_key = second.cache_key(&file);
    assert_ne!(first_key, second_key);
}

#[test]
fn plugin_free_json_config_does_not_need_node() {
    let dir = TempDir::new("no-node");
    let config_path = dir.write(".oxstylerc.json", r#"{"rules":{"color-no-hex":true}}"#);
    let config = LoadedConfig::from_file(&config_path, oxstyle::LintPatch::default()).unwrap();
    assert!(oxstyle::plugin_config_issues(&config).is_empty());
    let linted = lint_source("a { color: #fff; }", None, &config, LintSettings::default());
    assert_eq!(linted.warnings.len(), 1);
    assert_eq!(linted.warnings[0].rule, "color-no-hex");
}

#[test]
fn sample_plugin_fixtures_read_projected_views_across_syntaxes() {
    let dir = TempDir::new("sample-plugins");
    dir.write(
        "sample-visitor.mjs",
        include_str!("../../../napi/test/fixtures/plugins/sample-visitor.mjs"),
    );
    dir.write(
        "sample-query.mjs",
        include_str!("../../../napi/test/fixtures/plugins/sample-query.mjs"),
    );
    let config = json!({
        "jsPlugins": ["./sample-visitor.mjs", "./sample-query.mjs"],
        "rules": {
            "sample/color-no-hex": true,
            "sample/selector-no-id": true,
            "sample/media-prelude": true
        }
    });

    for (filename, code) in [
        ("style.css", "a { color: #fff; }"),
        ("style.scss", "$x: 1;\na { color: #fff; }"),
        ("style.less", "@x: 1;\na { color: #fff; }"),
        ("style.sass", "a\n  color: #fff\n"),
    ] {
        let output = run_request(
            dir.path(),
            config.clone(),
            RunInput::Code {
                text: code.to_owned(),
                filename: Some(dir.path().join(filename)),
            },
            LintSettings::default(),
            false,
        )
        .unwrap();
        let warnings = &first_file(&output).linted.as_ref().unwrap().warnings;
        assert_eq!(warnings.len(), 1, "{filename}: {warnings:?}");
        assert_eq!(warnings[0].rule, "sample/color-no-hex");
        assert_eq!(
            warnings[0].text,
            "Unexpected hex color \"#fff\". (sample/color-no-hex)"
        );
    }

    let output = run_request(
        dir.path(),
        config.clone(),
        RunInput::Code {
            text: "#app { color: red; }\n@media print { a { color: red; } }".to_owned(),
            filename: Some(dir.path().join("style.css")),
        },
        LintSettings::default(),
        false,
    )
    .unwrap();
    let warnings = &first_file(&output).linted.as_ref().unwrap().warnings;
    let rules: Vec<&str> = warnings.iter().map(|warning| warning.rule).collect();
    assert_eq!(rules, vec!["sample/selector-no-id", "sample/media-prelude"]);
}

#[test]
fn js_plugins_config_shape_and_path_resolution() {
    let dir = TempDir::new("config-shape");
    let loaded = LoadedConfig::from_json(
        json!({ "jsPlugins": 5 }),
        dir.path(),
        oxstyle::LintPatch::default(),
    )
    .unwrap();
    assert!(
        loaded
            .issues()
            .iter()
            .any(|issue| issue.to_string().contains("jsPlugins")),
        "{:?}",
        loaded.issues()
    );

    // Overrides replace the base list, and relative paths resolve against the config dir.
    let nested = dir.path().join("configs");
    fs::create_dir_all(&nested).unwrap();
    let loaded = LoadedConfig::from_json(
        json!({
            "jsPlugins": ["./base.mjs"],
            "overrides": [{ "files": ["*.scss"], "jsPlugins": ["./override.mjs"] }]
        }),
        &nested,
        oxstyle::LintPatch::default(),
    )
    .unwrap();
    assert!(
        loaded.issues().iter().all(|issue| !issue.is_error()),
        "{:?}",
        loaded.issues()
    );
}
