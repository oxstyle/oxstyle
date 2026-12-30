//! Native JavaScript plugin host: a lazily started Node.js sidecar that runs
//! plugin modules against read-only projections of the Rust model.
//!
//! Node is started only for configurations that list `jsPlugins`. Each session
//! loads its plugin modules once and exchanges JSON-line requests with the Rust
//! core; Rust owns parsing, policy (severity, disables, quiet, fixes, rollback,
//! caching) and output.

use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::{Arc, Mutex, OnceLock},
    thread::JoinHandle,
};

use oxc_css_parser::{Span, Syntax};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{execute::hidden_from_rules, fix::Utf16Index};
use crate::{
    config::{LoadedConfig, ResolvedConfig},
    diagnostic::{Edit, Fix, FixKind, Issue, RunRule},
    lint::{
        JsMessageOverride, JsPluginSpec, JsRuleSetting, LintOptions,
        semantic::{AstKind, AstNode, AstType, CssSemantic},
    },
    rules::is_known_rule,
    utils::{ValueTokenKind, at_rule_prelude_span, decl_value_span, ident_span, value_tokens},
};

const RUNTIME: &str = include_str!("plugin_runtime.mjs");
const MARKER: &str = "__OXSTYLE_PLUGIN__:";
const DOCUMENT: &str = "Document";
const SUPPORTED_VIEWS: &[&str] = &["value", "selector", "prelude"];

type SessionCache = Mutex<HashMap<String, Arc<PluginSession>>>;
type RuleSettingsEntry<'a> = (String, String, &'a crate::rules::RuleSetting);
type PluginRuleGroup<'a> = (Vec<JsPluginSpec>, Vec<RuleSettingsEntry<'a>>);

fn session_cache() -> &'static SessionCache {
    static CACHE: OnceLock<SessionCache> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

#[derive(Debug, Clone, Default, Deserialize)]
struct HostRuleMeta {
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    fixable: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct HostRuleInterests {
    #[serde(default)]
    nodes: Vec<String>,
    #[serde(default)]
    views: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct HostRuleDescriptor {
    name: String,
    #[serde(default)]
    meta: HostRuleMeta,
    #[serde(default)]
    messages: HashMap<String, String>,
    #[serde(default)]
    interests: HostRuleInterests,
}

struct PluginRule {
    name: String,
    name_static: &'static str,
    meta: HostRuleMeta,
    messages: HashMap<String, String>,
    nodes: Vec<String>,
    views: Vec<String>,
}

struct PluginSession {
    rules: Vec<PluginRule>,
    rules_by_name: HashMap<String, usize>,
    process: Mutex<HostProcess>,
    validation_cache: Mutex<HashMap<String, Vec<HostIssue>>>,
}

#[derive(Debug, Clone, Deserialize)]
struct HostIssue {
    #[serde(default)]
    rule: String,
    message: String,
    #[serde(default)]
    path: Option<String>,
}

#[derive(Debug, Deserialize)]
struct InitResult {
    #[serde(default)]
    rules: Vec<HostRuleDescriptor>,
}

#[derive(Debug, Deserialize)]
struct ValidateResult {
    #[serde(default)]
    issues: Vec<HostIssue>,
}

#[derive(Debug, Deserialize)]
struct LintResult {
    #[serde(default)]
    findings: Vec<HostFinding>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HostFinding {
    rule: String,
    start: u32,
    end: u32,
    #[serde(default)]
    message_id: Option<String>,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    data: Option<Map<String, Value>>,
    #[serde(default)]
    fix: Option<HostFix>,
}

#[derive(Debug, Deserialize)]
struct HostFix {
    kind: String,
    #[serde(default)]
    edits: Vec<HostEdit>,
}

#[derive(Debug, Deserialize)]
struct HostEdit {
    start: u32,
    end: u32,
    text: String,
}

struct HostProcess {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
    stderr: Arc<Mutex<String>>,
    stderr_thread: Option<JoinHandle<()>>,
}

impl Drop for HostProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(thread) = self.stderr_thread.take() {
            let _ = thread.join();
        }
    }
}

impl HostProcess {
    fn start() -> Result<Self, String> {
        let mut child = Command::new("node")
            .arg("--input-type=module")
            .arg("--eval")
            .arg(RUNTIME)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| format!("Cannot start Node.js for jsPlugins: {error}"))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "Node.js plugin host has no stdin".to_owned())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "Node.js plugin host has no stdout".to_owned())?;
        let stderr_pipe = child
            .stderr
            .take()
            .ok_or_else(|| "Node.js plugin host has no stderr".to_owned())?;
        let stderr = Arc::new(Mutex::new(String::new()));
        let captured = Arc::clone(&stderr);
        let stderr_thread = std::thread::spawn(move || {
            let mut reader = BufReader::new(stderr_pipe);
            let mut line = String::new();
            let mut all = String::new();
            while reader.read_line(&mut line).unwrap_or(0) > 0 {
                all.push_str(&line);
                line.clear();
            }
            if let Ok(mut text) = captured.lock() {
                *text = all;
            }
        });
        Ok(Self {
            child,
            stdin,
            stdout: BufReader::new(stdout),
            next_id: 1,
            stderr,
            stderr_thread: Some(stderr_thread),
        })
    }

    fn request(&mut self, mut request: Value) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        if let Some(object) = request.as_object_mut() {
            object.insert("id".into(), Value::from(id));
        }
        let line = serde_json::to_string(&request)
            .map_err(|error| format!("Cannot serialize plugin host request: {error}"))?;
        self.stdin
            .write_all(line.as_bytes())
            .and_then(|()| self.stdin.write_all(b"\n"))
            .and_then(|()| self.stdin.flush())
            .map_err(|error| format!("Cannot write to Node.js plugin host: {error}"))?;
        let mut line = String::new();
        loop {
            line.clear();
            let read = self
                .stdout
                .read_line(&mut line)
                .map_err(|error| format!("Cannot read from Node.js plugin host: {error}"))?;
            if read == 0 {
                let stderr = self
                    .stderr
                    .lock()
                    .map(|text| text.trim().to_owned())
                    .unwrap_or_default();
                return Err(if stderr.is_empty() {
                    "Node.js plugin host exited unexpectedly".to_owned()
                } else {
                    format!("Node.js plugin host exited unexpectedly: {stderr}")
                });
            }
            let trimmed = line.trim();
            let Some(payload) = trimmed.strip_prefix(MARKER) else {
                continue;
            };
            let response: Value = serde_json::from_str(payload)
                .map_err(|error| format!("Invalid plugin host response: {error}"))?;
            if response.get("ok").and_then(Value::as_bool) == Some(true) {
                return Ok(response.get("result").cloned().unwrap_or(Value::Null));
            }
            let message = response
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("Plugin host request failed");
            return Err(message.to_owned());
        }
    }
}

impl PluginSession {
    fn start(specs: &[JsPluginSpec]) -> Result<Self, String> {
        let mut process = HostProcess::start()?;
        let plugins: Vec<Value> = specs
            .iter()
            .map(|spec| {
                json!({
                    "spec": spec.raw,
                    "path": spec.path.as_ref().map(|path| path.display().to_string()),
                    "baseDir": spec.base_dir.display().to_string(),
                })
            })
            .collect();
        let supported_nodes: Vec<&'static str> = supported_node_names()
            .iter()
            .copied()
            .chain(std::iter::once(DOCUMENT))
            .collect();
        let result = process.request(json!({
            "op": "init",
            "plugins": plugins,
            "supportedNodes": supported_nodes,
            "supportedViews": SUPPORTED_VIEWS,
        }))?;
        let init: InitResult = serde_json::from_value(result)
            .map_err(|error| format!("Invalid plugin host init response: {error}"))?;
        let mut rules = Vec::with_capacity(init.rules.len());
        let mut rules_by_name = HashMap::with_capacity(init.rules.len());
        for descriptor in init.rules {
            let name_static: &'static str = Box::leak(descriptor.name.clone().into_boxed_str());
            let index = rules.len();
            rules_by_name.insert(descriptor.name.clone(), index);
            rules.push(PluginRule {
                name: descriptor.name,
                name_static,
                meta: descriptor.meta,
                messages: descriptor.messages,
                nodes: descriptor.interests.nodes,
                views: descriptor.interests.views,
            });
        }
        Ok(Self {
            rules,
            rules_by_name,
            process: Mutex::new(process),
            validation_cache: Mutex::new(HashMap::new()),
        })
    }

    fn rule(&self, name: &str) -> Option<&PluginRule> {
        self.rules_by_name
            .get(name)
            .map(|&index| &self.rules[index])
    }

    fn validate(&self, rules: Value) -> Result<Vec<HostIssue>, String> {
        let cache_key = rules.to_string();
        if let Ok(cache) = self.validation_cache.lock()
            && let Some(cached) = cache.get(&cache_key)
        {
            return Ok(cached.clone());
        }
        let result = self
            .process
            .lock()
            .map_err(|_| "Node.js plugin host lock poisoned".to_owned())?
            .request(json!({"op": "validate", "rules": rules}))?;
        let parsed: ValidateResult = serde_json::from_value(result)
            .map_err(|error| format!("Invalid plugin host validate response: {error}"))?;
        if let Ok(mut cache) = self.validation_cache.lock() {
            cache.insert(cache_key, parsed.issues.clone());
        }
        Ok(parsed.issues)
    }

    fn lint(&self, request: Value) -> Result<Vec<HostFinding>, String> {
        let result = self
            .process
            .lock()
            .map_err(|_| "Node.js plugin host lock poisoned".to_owned())?
            .request(request)?;
        let parsed: LintResult = serde_json::from_value(result)
            .map_err(|error| format!("Invalid plugin host lint response: {error}"))?;
        Ok(parsed.findings)
    }
}

fn plugin_identity(spec: &JsPluginSpec) -> String {
    let mut text = match &spec.path {
        Some(path) => {
            let identity = fs::read(path)
                .map(|bytes| format!("{}:{:x}", bytes.len(), fnv1a64(&bytes)))
                .unwrap_or_else(|_| "missing".to_owned());
            format!("path:{}:{identity}", path.display())
        }
        None => format!("package:{}", spec.raw),
    };
    text.push('@');
    text.push_str(&spec.base_dir.display().to_string());
    text
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn session_key(specs: &[JsPluginSpec]) -> String {
    specs
        .iter()
        .map(plugin_identity)
        .collect::<Vec<_>>()
        .join("\u{1f}")
}

fn session_for(specs: &[JsPluginSpec]) -> Result<Arc<PluginSession>, String> {
    let key = session_key(specs);
    if let Ok(cache) = session_cache().lock()
        && let Some(session) = cache.get(&key)
    {
        return Ok(Arc::clone(session));
    }
    let session = Arc::new(PluginSession::start(specs)?);
    let mut cache = session_cache()
        .lock()
        .map_err(|_| "plugin session cache lock poisoned".to_owned())?;
    Ok(Arc::clone(
        cache.entry(key).or_insert_with(|| Arc::clone(&session)),
    ))
}

/// Validates native plugin modules, rule names and options for one loaded config.
///
/// Returns config issues so callers can present them through their existing config
/// error channel. No Node process is started when the config has no `jsPlugins`.
pub(crate) fn config_issues(config: &LoadedConfig, validate_options: bool) -> Vec<Issue> {
    let specs = config.config().all_js_plugins();
    if specs.is_empty() || !validate_options {
        return Vec::new();
    }
    let mut issues = Vec::new();
    let mut sessions: Vec<(Vec<JsPluginSpec>, Arc<PluginSession>)> = Vec::new();
    for specs in config.config().plugin_lists() {
        if specs.is_empty() || sessions.iter().any(|(loaded, _)| *loaded == specs) {
            continue;
        }
        match session_for(&specs) {
            Ok(session) => sessions.push((specs, session)),
            Err(message) => issues.push(Issue::error("jsPlugins", message)),
        }
    }
    let mut groups: Vec<PluginRuleGroup<'_>> = Vec::new();
    for entry in config.config().all_rule_settings() {
        let (path, name, _) = &entry;
        if is_known_rule(name) {
            continue;
        }
        let specs = config.config().plugin_specs_for_rule_path(path);
        if let Some((_, entries)) = groups.iter_mut().find(|(group, _)| *group == specs) {
            entries.push(entry);
        } else {
            groups.push((specs, vec![entry]));
        }
    }
    for (specs, entries) in groups {
        if specs.is_empty() {
            for (path, name, _) in entries {
                issues.push(Issue::error(path, format!("Unknown rule {name}")));
            }
            continue;
        }
        let session = sessions
            .iter()
            .find(|(loaded, _)| *loaded == specs)
            .map(|(_, session)| Arc::clone(session));
        let Some(session) = session else {
            continue;
        };
        let mut requests = Vec::new();
        for (path, name, setting) in entries {
            if session.rule(&name).is_none() {
                issues.push(Issue::error(path, format!("Unknown rule {name}")));
                continue;
            }
            requests.push((
                path,
                json!({
                    "name": name,
                    "options": setting.primary.clone().unwrap_or(Value::Null),
                    "secondary": setting.secondary.clone().map(Value::Object),
                }),
            ));
        }
        // Group requests by rule to keep validation fast; a host issue reports only
        // the rule name, so resolve it to the matching configured path.
        let host_requests: Vec<Value> = requests
            .iter()
            .map(|(_, request)| request.clone())
            .collect();
        if host_requests.is_empty() {
            continue;
        }
        match session.validate(Value::Array(host_requests)) {
            Ok(host_issues) => {
                for host_issue in host_issues {
                    let rule_path = requests
                        .iter()
                        .find(|(_, request)| {
                            request.get("name").and_then(Value::as_str)
                                == Some(host_issue.rule.as_str())
                        })
                        .map_or_else(
                            || format!("rules.{}", host_issue.rule),
                            |(path, _)| (*path).clone(),
                        );
                    let path = match host_issue.path {
                        Some(suffix) if !suffix.is_empty() => format!("{rule_path}.{suffix}"),
                        _ => rule_path,
                    };
                    issues.push(Issue::error(path, host_issue.message));
                }
            }
            Err(message) => issues.push(Issue::error("jsPlugins", message)),
        }
    }
    issues
}

/// Metadata for active native plugin rules, appended to `Linted.rules` so Node API
/// and LSP consumers see the same `ruleMetadata` entries as built-in rules.
pub(crate) fn run_rules(resolved: &ResolvedConfig) -> Vec<RunRule> {
    let options = resolved.options();
    if options.js_plugins.is_empty() {
        return Vec::new();
    }
    let Ok(session) = session_for(&options.js_plugins) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for setting in options.js_rules.iter() {
        let Some(rule) = session.rule(&setting.name) else {
            continue;
        };
        out.push(RunRule {
            name: rule.name.clone(),
            fixable: rule.meta.fixable,
            url: setting.url.clone(),
            metadata_url: rule.meta.url.clone(),
            descriptor: None,
        });
    }
    out
}

/// One plugin report resolved by the host but not yet filtered by severity,
/// disables, quiet mode or fix policy.
pub(crate) struct PluginReport {
    pub rule: String,
    pub rule_static: &'static str,
    pub span: Span,
    pub message: String,
    pub fix: Option<Fix>,
}

/// Runs active native plugin rules against a read-only projection of `semantic`.
///
/// Files with no node matching any active rule are skipped without a JS lint request.
pub(crate) fn collect_diagnostics(
    options: &LintOptions,
    source: &str,
    syntax: Syntax,
    semantic: &CssSemantic<'_>,
    path: Option<&Path>,
) -> Result<Vec<PluginReport>, String> {
    if options.js_plugins.is_empty() {
        return Ok(Vec::new());
    }
    let session = session_for(&options.js_plugins)?;
    let mut active: Vec<(&PluginRule, &JsRuleSetting)> = Vec::new();
    for setting in options.js_rules.iter() {
        let Some(rule) = session.rule(&setting.name) else {
            continue;
        };
        let relevant = rule.nodes.iter().any(|kind| {
            kind == DOCUMENT
                || semantic.nodes().iter().any(|node| {
                    !hidden_from_rules(node) && node_kind_name(node.ty()) == kind.as_str()
                })
        });
        if relevant {
            active.push((rule, setting));
        }
    }
    if active.is_empty() {
        return Ok(Vec::new());
    }

    let mut needed_kinds: HashSet<&str> = HashSet::new();
    let mut views_by_kind: HashMap<&str, HashSet<&str>> = HashMap::new();
    for (rule, _) in &active {
        for kind in &rule.nodes {
            needed_kinds.insert(kind.as_str());
            let views = views_by_kind.entry(kind.as_str()).or_default();
            for view in &rule.views {
                views.insert(view.as_str());
            }
        }
    }

    let utf16 = Utf16Index::new(source);
    let mut nodes = Vec::new();
    if needed_kinds.contains(DOCUMENT) {
        let end = u32::try_from(source.len()).unwrap_or(u32::MAX);
        let span = span_json(&utf16, Span { start: 0, end });
        nodes.push(json!({
            "kind": DOCUMENT,
            "span": span,
            "text": source,
            "source": source,
            "path": path.map(|path| path.display().to_string()),
            "syntax": syntax_name(syntax),
        }));
    }
    let empty_views = HashSet::new();
    for node in semantic.nodes().iter() {
        if hidden_from_rules(node) {
            continue;
        }
        let kind = node_kind_name(node.ty());
        if !needed_kinds.contains(kind) {
            continue;
        }
        let views = views_by_kind.get(kind).unwrap_or(&empty_views);
        nodes.push(project_node(source, &utf16, node, views));
    }

    let rules: Vec<Value> = active
        .iter()
        .map(|(rule, setting)| {
            json!({
                "name": rule.name,
                "options": setting.primary.clone().unwrap_or(Value::Null),
                "secondary": setting.secondary.clone().map(Value::Object),
            })
        })
        .collect();
    let request = json!({
        "op": "lint",
        "file": {
            "source": source,
            "syntax": syntax_name(syntax),
            "path": path.map(|path| path.display().to_string()),
        },
        "rules": rules,
        "nodes": nodes,
    });
    let findings = session.lint(request)?;
    let mut reports = Vec::with_capacity(findings.len());
    for finding in findings {
        let Some(setting) = options
            .js_rules
            .iter()
            .find(|setting| setting.name == finding.rule)
        else {
            continue;
        };
        let Some(rule) = session.rule(&finding.rule) else {
            continue;
        };
        let Some(start) = utf16.byte_offset(source, finding.start) else {
            continue;
        };
        let Some(end) = utf16.byte_offset(source, finding.end) else {
            continue;
        };
        if start > end {
            continue;
        }
        let span = Span {
            start: u32::try_from(start).map_err(|_| "span offset overflow".to_owned())?,
            end: u32::try_from(end).map_err(|_| "span offset overflow".to_owned())?,
        };
        let message = resolve_message(&finding, rule, setting)?;
        let fix = convert_fix(&finding.fix, source, &utf16);
        reports.push(PluginReport {
            rule: rule.name.clone(),
            rule_static: rule.name_static,
            span,
            message,
            fix,
        });
    }
    Ok(reports)
}

fn resolve_message(
    finding: &HostFinding,
    rule: &PluginRule,
    setting: &JsRuleSetting,
) -> Result<String, String> {
    let template = if let Some(id) = finding.message_id.as_deref() {
        rule.messages.get(id).cloned().ok_or_else(|| {
            format!(
                "Plugin rule \"{}\" reported unknown messageId \"{id}\"",
                rule.name
            )
        })?
    } else if let Some(message) = finding.message.as_deref() {
        message.to_owned()
    } else {
        return Err(format!(
            "Plugin rule \"{}\" reported no messageId or message",
            rule.name
        ));
    };
    let template = match &setting.custom_message {
        Some(JsMessageOverride::Single(message)) => message.to_string(),
        Some(JsMessageOverride::Keyed(map)) => finding
            .message_id
            .as_ref()
            .and_then(|id| map.get(id))
            .map_or(template, |message| message.to_string()),
        None => template,
    };
    Ok(interpolate(&template, finding.data.as_ref()))
}

fn interpolate(template: &str, data: Option<&Map<String, Value>>) -> String {
    let Some(data) = data else {
        return template.to_owned();
    };
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            out.push_str(&rest[start..]);
            return out;
        };
        let key = after[..end].trim();
        if let Some(value) = data.get(key) {
            match value {
                Value::String(text) => out.push_str(text),
                Value::Number(number) => out.push_str(&number.to_string()),
                Value::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
                _ => out.push_str(&after[..end]),
            }
        } else {
            out.push_str(&rest[start..start + 2 + end + 2]);
        }
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    out
}

fn convert_fix(fix: &Option<HostFix>, source: &str, utf16: &Utf16Index) -> Option<Fix> {
    let fix = fix.as_ref()?;
    let kind = match fix.kind.as_str() {
        "safe" => FixKind::Safe,
        "suggestion" => FixKind::Suggestion,
        _ => return None,
    };
    let mut edits = Vec::with_capacity(fix.edits.len());
    for edit in &fix.edits {
        let start = utf16.byte_offset(source, edit.start)?;
        let end = utf16.byte_offset(source, edit.end)?;
        if start > end {
            return None;
        }
        let start = u32::try_from(start).ok()?;
        let end = u32::try_from(end).ok()?;
        edits.push(Edit::new(Span { start, end }, edit.text.clone()));
    }
    if edits.is_empty() {
        return None;
    }
    let fix = Fix::from_edits(edits);
    Some(if kind == FixKind::Suggestion {
        fix.suggestion()
    } else {
        fix
    })
}

fn supported_node_names() -> &'static Vec<&'static str> {
    static NAMES: OnceLock<Vec<&'static str>> = OnceLock::new();
    NAMES.get_or_init(|| {
        AstType::ALL
            .iter()
            .map(|ty| -> &'static str { Box::leak(format!("{ty:?}").into_boxed_str()) })
            .collect()
    })
}

fn node_kind_name(ty: AstType) -> &'static str {
    supported_node_names()[ty.as_usize()]
}

fn syntax_name(syntax: Syntax) -> &'static str {
    match syntax {
        Syntax::Css => "css",
        Syntax::Scss => "scss",
        Syntax::Sass => "sass",
        Syntax::Less => "less",
    }
}

fn span_json(utf16: &Utf16Index, span: Span) -> Value {
    json!({
        "start": utf16.offset(span.start as usize),
        "end": utf16.offset(span.end as usize),
    })
}

fn project_node(
    source: &str,
    utf16: &Utf16Index,
    node: &AstNode<'_>,
    views: &HashSet<&str>,
) -> Value {
    let span = node.span();
    let mut object = Map::new();
    object.insert(
        "kind".into(),
        Value::String(node_kind_name(node.ty()).to_owned()),
    );
    object.insert("span".into(), span_json(utf16, span));
    object.insert("text".into(), Value::String(slice(source, span).to_owned()));
    match node.kind() {
        AstKind::Declaration(decl) => {
            let name_span = ident_span(&decl.name);
            object.insert(
                "prop".into(),
                Value::String(slice(source, name_span).to_owned()),
            );
            object.insert("propSpan".into(), span_json(utf16, name_span));
            object.insert("important".into(), Value::Bool(decl.important.is_some()));
            if views.contains("value")
                && let Some(value_span) = decl_value_span(source, decl)
            {
                let mut value = Map::new();
                value.insert(
                    "text".into(),
                    Value::String(slice(source, value_span).to_owned()),
                );
                value.insert("span".into(), span_json(utf16, value_span));
                value.insert("tokens".into(), tokens_json(source, utf16, value_span));
                object.insert("value".into(), Value::Object(value));
            }
        }
        AstKind::AtRule(at_rule) => {
            object.insert("name".into(), Value::String(at_rule.name.name.to_owned()));
            object.insert("nameSpan".into(), span_json(utf16, at_rule.name.span));
            if views.contains("prelude")
                && let Some(prelude_span) = at_rule_prelude_span(source, at_rule)
            {
                let mut prelude = Map::new();
                prelude.insert(
                    "text".into(),
                    Value::String(slice(source, prelude_span).to_owned()),
                );
                prelude.insert("span".into(), span_json(utf16, prelude_span));
                prelude.insert("tokens".into(), tokens_json(source, utf16, prelude_span));
                object.insert("prelude".into(), Value::Object(prelude));
            }
        }
        AstKind::QualifiedRule(rule) if views.contains("selector") => {
            let selector_span = rule.selector.span;
            let mut selector = Map::new();
            selector.insert(
                "text".into(),
                Value::String(slice(source, selector_span).to_owned()),
            );
            selector.insert("span".into(), span_json(utf16, selector_span));
            selector.insert("tokens".into(), tokens_json(source, utf16, selector_span));
            object.insert("selector".into(), Value::Object(selector));
        }
        _ => {}
    }
    Value::Object(object)
}

fn tokens_json(source: &str, utf16: &Utf16Index, span: Span) -> Value {
    let raw = value_tokens(source, span).collect::<Vec<_>>();
    let mut tokens = Vec::with_capacity(raw.len());
    let mut index = 0;
    while index < raw.len() {
        let token = raw[index];
        // `value_tokens` splits `#` from the following identifier; the projected
        // value view exposes a hash token such as `#fff` as one word, matching the
        // lexical unit plugin authors expect.
        if token.raw == "#"
            && let Some(next) = raw.get(index + 1)
            && next.span.start == token.span.end
            && matches!(
                next.kind,
                ValueTokenKind::Ident
                    | ValueTokenKind::Number
                    | ValueTokenKind::Dimension { .. }
                    | ValueTokenKind::Percentage
            )
        {
            let span = Span {
                start: token.span.start,
                end: next.span.end,
            };
            tokens.push(json!({
                "type": "word",
                "text": slice(source, span),
                "span": span_json(utf16, span),
            }));
            index += 2;
            continue;
        }
        tokens.push(json!({
            "type": token_kind_name(token.kind),
            "text": token.raw,
            "span": span_json(utf16, token.span),
        }));
        index += 1;
    }
    Value::Array(tokens)
}

fn token_kind_name(kind: ValueTokenKind) -> &'static str {
    match kind {
        ValueTokenKind::Ident => "ident",
        ValueTokenKind::Number => "number",
        ValueTokenKind::Percentage => "percentage",
        ValueTokenKind::Dimension { .. } => "dimension",
        ValueTokenKind::String => "string",
        ValueTokenKind::Function => "function",
        ValueTokenKind::Comma => "comma",
        ValueTokenKind::Slash => "slash",
        ValueTokenKind::Colon => "colon",
        ValueTokenKind::CloseParen => "close-paren",
        ValueTokenKind::Other => "other",
    }
}

fn slice(source: &str, span: Span) -> &str {
    source
        .get(span.start as usize..span.end as usize)
        .unwrap_or("")
}
