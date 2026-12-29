// Native oxstyle plugin host runtime. It is embedded in the oxstyle binary and
// speaks one JSON request/response line per message with the Rust host. The
// runtime only loads plugin modules and invokes their read-only visitors; all
// lint policy (severity, messages, disables, fixes, caching) lives in Rust.

import { readFileSync } from "node:fs";
import * as nodeModule from "node:module";
import path from "node:path";
import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";

// The authoring helpers are typed identity functions. Resolve the package
// subpath normally when oxstyle is installed, and fall back to an embedded
// copy so a plugin still loads when its directory has no node_modules.
const PLUGIN_API_SOURCE =
  "export function defineRule(rule){return rule} export function definePlugin(plugin){return plugin} export default {definePlugin,defineRule}";
const PLUGIN_API_URL = `data:text/javascript,${encodeURIComponent(PLUGIN_API_SOURCE)}`;
const { createRequire, registerHooks } = nodeModule;
try {
  if (typeof registerHooks === "function") {
    registerHooks({
      resolve(specifier, context, nextResolve) {
        if (specifier === "oxstyle/plugin") {
          try {
            return nextResolve(specifier, context);
          } catch {
            return { url: PLUGIN_API_URL, shortCircuit: true };
          }
        }
        return nextResolve(specifier, context);
      },
    });
  }
} catch {
  // Older Node versions without synchronous hooks keep normal resolution.
}

const MARKER = "__OXSTYLE_PLUGIN__:";
const NODE_ALIASES = {
  Rule: "QualifiedRule",
  Root: "Stylesheet",
  Document: "Document",
};
const DOCUMENT = "Document";
const VIEW_KEYS = new Set(["value", "selector", "prelude"]);

const plugins = [];
const rules = new Map();
let supportedNodes = new Set();
let supportedViews = new Set();

function send(message) {
  process.stdout.write(`\n${MARKER}${JSON.stringify(message)}\n`);
}

function fail(id, error) {
  const message = error && error.stack ? error.stack : String(error);
  const firstLine = String(error && error.message ? error.message : message);
  send({ id, ok: false, error: firstLine });
}

function freezeDeep(value) {
  if (value === null || typeof value !== "object") return value;
  if (Object.isFrozen(value)) return value;
  if (Array.isArray(value)) {
    for (const item of value) freezeDeep(item);
    Object.freeze(value);
    return value;
  }
  for (const item of Object.values(value)) freezeDeep(item);
  return Object.freeze(value);
}

function cloneJson(value) {
  return value === undefined ? undefined : JSON.parse(JSON.stringify(value));
}

function canonicalNodeKind(kind) {
  return NODE_ALIASES[kind] ?? kind;
}

function isSpan(value) {
  return (
    value !== null &&
    typeof value === "object" &&
    Number.isInteger(value.start) &&
    Number.isInteger(value.end) &&
    value.start >= 0 &&
    value.end >= value.start
  );
}

function readSpan(value) {
  if (!value || typeof value !== "object") {
    throw new Error("span must be an object with numeric start and end");
  }
  const candidate = value.span !== undefined ? value.span : value;
  if (!isSpan(candidate)) {
    throw new Error("span must have integer start and end with start <= end");
  }
  return { start: candidate.start, end: candidate.end };
}

function freezeSpan(span) {
  return Object.freeze({ start: span.start, end: span.end });
}

function createEdit() {
  return Object.freeze({
    replace(span, text) {
      if (typeof text !== "string") throw new Error("edit text must be a string");
      return Object.freeze({ span: freezeSpan(readSpan(span)), text });
    },
    remove(span) {
      return Object.freeze({ span: freezeSpan(readSpan(span)), text: "" });
    },
    insert(offset, text) {
      if (!Number.isInteger(offset) || offset < 0) {
        throw new Error("insert offset must be a non-negative integer");
      }
      if (typeof text !== "string") throw new Error("edit text must be a string");
      return Object.freeze({ span: Object.freeze({ start: offset, end: offset }), text });
    },
  });
}

function normalizeFix(fix) {
  if (fix === undefined || fix === null) return undefined;
  if (typeof fix !== "object" || Array.isArray(fix)) {
    throw new Error("fix must be an object");
  }
  const kind = fix.kind === undefined ? "safe" : fix.kind;
  if (kind !== "safe" && kind !== "suggestion") {
    throw new Error('fix.kind must be "safe" or "suggestion"');
  }
  if (!Array.isArray(fix.edits)) throw new Error("fix.edits must be an array");
  const edits = fix.edits.map((edit) => {
    if (!edit || typeof edit !== "object") throw new Error("fix edit must be an object");
    if (typeof edit.text !== "string") throw new Error("fix edit text must be a string");
    const span = readSpan(edit.span ?? edit);
    return { start: span.start, end: span.end, text: edit.text };
  });
  return { kind, edits };
}

function makeContext(ruleState, request, findings) {
  const source = request.file.source;
  const sourceView = freezeDeep({
    text: source,
    length: source.length,
  });
  const document = freezeDeep({
    source,
    syntax: request.file.syntax,
    path: request.file.path ?? null,
  });
  const context = {
    options: freezeDeep(ruleState.options === null ? undefined : cloneJson(ruleState.options)),
    secondary: freezeDeep(
      ruleState.secondary === null ? undefined : cloneJson(ruleState.secondary),
    ),
    source: sourceView,
    document,
    edit: createEdit(),
    report(input) {
      if (!input || typeof input !== "object" || Array.isArray(input)) {
        throw new Error("context.report expects an object");
      }
      const target = input.node !== undefined ? input.node : input.span;
      const span = readSpan(target);
      const messageId = input.messageId;
      const message = input.message;
      if (messageId !== undefined && typeof messageId !== "string") {
        throw new Error("messageId must be a string");
      }
      if (message !== undefined && typeof message !== "string") {
        throw new Error("message must be a string");
      }
      if (messageId === undefined && message === undefined) {
        throw new Error("report requires messageId or message");
      }
      let data;
      if (input.data !== undefined) {
        if (!input.data || typeof input.data !== "object" || Array.isArray(input.data)) {
          throw new Error("report data must be an object");
        }
        data = {};
        for (const [key, value] of Object.entries(input.data)) {
          if (typeof value === "string" || typeof value === "number" || typeof value === "boolean") {
            data[key] = value;
          } else {
            throw new Error("report data values must be strings, numbers or booleans");
          }
        }
      }
      findings.push({
        rule: ruleState.name,
        start: span.start,
        end: span.end,
        messageId: messageId === undefined ? null : messageId,
        message: message === undefined ? null : message,
        data: data === undefined ? null : data,
        fix: normalizeFix(input.fix) ?? null,
      });
    },
  };
  return Object.freeze(context);
}

function resolvePluginEntry(entry) {
  if (entry.path) return entry.path;
  const spec = entry.spec;
  if (
    spec.startsWith("./") ||
    spec.startsWith("../") ||
    spec.startsWith(".\\") ||
    spec.startsWith("..\\") ||
    spec.startsWith("/") ||
    path.isAbsolute(spec)
  ) {
    return path.resolve(entry.baseDir, spec);
  }
  const require = createRequire(path.join(entry.baseDir, "__oxstyle_plugin_loader__.cjs"));
  try {
    return require.resolve(spec);
  } catch (error) {
    // Try a package's ESM `exports` target when `require` resolution has no match.
    const parts = spec.startsWith("@") ? spec.split("/").slice(0, 2) : spec.split("/").slice(0, 1);
    const packageName = parts.join("/");
    const subpath = spec.slice(packageName.length).replace(/^\//, "");
    let directory = entry.baseDir;
    while (true) {
      const packageDir = path.join(directory, "node_modules", packageName);
      try {
        const manifest = JSON.parse(readFileSync(path.join(packageDir, "package.json"), "utf8"));
        const target = resolvePackageTarget(manifest, subpath, packageDir);
        if (target) return target;
      } catch {}
      const parent = path.dirname(directory);
      if (parent === directory) break;
      directory = parent;
    }
    throw error;
  }
}

function resolvePackageTarget(manifest, subpath, packageDir) {
  const exportsValue = manifest.exports;
  const pick = (value) => {
    if (typeof value === "string") return value;
    if (!value || typeof value !== "object" || Array.isArray(value)) return undefined;
    for (const key of [".", "import", "default", "node", "require"]) {
      if (key in value) {
        const found = pick(value[key]);
        if (found) return found;
      }
    }
    for (const candidate of Object.values(value)) {
      const found = pick(candidate);
      if (found) return found;
    }
    return undefined;
  };
  if (exportsValue !== undefined) {
    if (subpath && typeof exportsValue === "object" && !Array.isArray(exportsValue)) {
      const key = `./${subpath}`;
      const target = pick(exportsValue[key]);
      if (target) return path.resolve(packageDir, target);
    } else {
      const target = pick(exportsValue);
      if (target) return path.resolve(packageDir, target);
    }
  }
  if (!subpath) {
    if (typeof manifest.main === "string") {
      return path.resolve(packageDir, manifest.main);
    }
    return path.resolve(packageDir, "index.js");
  }
  return path.resolve(packageDir, subpath);
}

function validateRuleShape(rule, name) {
  if (!rule || typeof rule !== "object" || Array.isArray(rule)) {
    throw new Error(`Rule "${name}" must be a rule object`);
  }
  const meta = rule.meta ?? {};
  if (typeof meta !== "object" || Array.isArray(meta)) {
    throw new Error(`Rule "${name}" meta must be an object`);
  }
  if (meta.messages !== undefined) {
    if (!meta.messages || typeof meta.messages !== "object" || Array.isArray(meta.messages)) {
      throw new Error(`Rule "${name}" meta.messages must be an object of templates`);
    }
    for (const [key, template] of Object.entries(meta.messages)) {
      if (typeof template !== "string") {
        throw new Error(`Rule "${name}" message "${key}" must be a string`);
      }
    }
  }
  if (
    meta.fixable !== undefined &&
    meta.fixable !== false &&
    meta.fixable !== true &&
    meta.fixable !== "safe" &&
    meta.fixable !== "suggestion"
  ) {
    throw new Error(`Rule "${name}" meta.fixable must be false, true, "safe" or "suggestion"`);
  }
  if (meta.url !== undefined && typeof meta.url !== "string") {
    throw new Error(`Rule "${name}" meta.url must be a string`);
  }
  if (typeof rule.validateOptions !== "undefined" && typeof rule.validateOptions !== "function") {
    throw new Error(`Rule "${name}" validateOptions must be a function`);
  }
  if (
    typeof rule.validateOptions === "function" &&
    rule.validateOptions.constructor?.name === "AsyncFunction"
  ) {
    throw new Error(`Rule "${name}" validateOptions must be synchronous`);
  }
  if (!rule.visit || typeof rule.visit !== "object" || Array.isArray(rule.visit)) {
    throw new Error(`Rule "${name}" must declare a visit object`);
  }
  const interests = rule.interests ?? {};
  if (typeof interests !== "object" || Array.isArray(interests)) {
    throw new Error(`Rule "${name}" interests must be an object`);
  }
  const rawNodes = interests.nodes ?? Object.keys(rule.visit);
  if (!Array.isArray(rawNodes) || rawNodes.some((kind) => typeof kind !== "string")) {
    throw new Error(`Rule "${name}" interests.nodes must be an array of node kinds`);
  }
  const nodes = [...new Set(rawNodes.map(canonicalNodeKind))];
  for (const kind of nodes) {
    if (!supportedNodes.has(kind)) {
      throw new Error(`Rule "${name}" declares unsupported node kind "${kind}"`);
    }
  }
  const rawViews = interests.views ?? [];
  if (!Array.isArray(rawViews) || rawViews.some((view) => typeof view !== "string")) {
    throw new Error(`Rule "${name}" interests.views must be an array of view names`);
  }
  for (const view of rawViews) {
    if (!supportedViews.has(view)) {
      throw new Error(`Rule "${name}" declares unsupported view "${view}"`);
    }
  }
  const visit = {};
  for (const [rawKind, handler] of Object.entries(rule.visit)) {
    const kind = canonicalNodeKind(rawKind);
    if (!supportedNodes.has(kind)) {
      throw new Error(`Rule "${name}" visits unsupported node kind "${rawKind}"`);
    }
    if (typeof handler !== "function") {
      throw new Error(`Rule "${name}" visit.${rawKind} must be a function`);
    }
    if (handler.constructor?.name === "AsyncFunction") {
      throw new Error(`Rule "${name}" visit.${rawKind} must be synchronous`);
    }
    visit[kind] = handler;
  }
  const messages = {};
  for (const [key, template] of Object.entries(meta.messages ?? {})) {
    messages[key] = template;
  }
  const fixable =
    meta.fixable === true || meta.fixable === "safe" || meta.fixable === "suggestion";
  return {
    meta: {
      description: typeof meta.description === "string" ? meta.description : "",
      url: typeof meta.url === "string" ? meta.url : null,
      fixable,
    },
    messages,
    interests: { nodes, views: [...new Set(rawViews)] },
    visit,
    validateOptions: rule.validateOptions,
  };
}

async function init(request) {
  supportedNodes = new Set(request.supportedNodes);
  supportedViews = new Set(request.supportedViews);
  for (const entry of request.plugins) {
    const resolved = resolvePluginEntry(entry);
    const loaded = await import(pathToFileURL(resolved).href);
    let plugin = loaded.default !== undefined ? loaded.default : loaded;
    if (
      plugin &&
      typeof plugin === "object" &&
      plugin.rules === undefined &&
      plugin.default &&
      typeof plugin.default === "object"
    ) {
      plugin = plugin.default;
    }
    if (!plugin || typeof plugin !== "object" || !plugin.rules || typeof plugin.rules !== "object") {
      throw new Error(`Plugin "${entry.spec}" must export an object with a rules map`);
    }
    if (Array.isArray(plugin.rules)) {
      throw new Error(`Plugin "${entry.spec}" rules must be an object keyed by rule name`);
    }
    const pluginName =
      plugin.meta && typeof plugin.meta.name === "string" ? plugin.meta.name : entry.spec;
    for (const [name, rawRule] of Object.entries(plugin.rules)) {
      if (rules.has(name)) {
        throw new Error(`Duplicate plugin rule "${name}"`);
      }
      const shape = validateRuleShape(rawRule, name);
      const state = {
        name,
        pluginName,
        rule: rawRule,
        ...shape,
        options: undefined,
        secondary: undefined,
      };
      rules.set(name, state);
      plugins.push({ name: pluginName, spec: entry.spec, resolved });
    }
  }
  return {
    rules: [...rules.values()].map((state) => ({
      name: state.name,
      plugin: state.pluginName,
      meta: state.meta,
      messages: state.messages,
      interests: state.interests,
      hasValidator: typeof state.validateOptions === "function",
    })),
  };
}

async function validate(request) {
  const issues = [];
  for (const item of request.rules) {
    const state = rules.get(item.name);
    if (!state) continue;
    if (typeof state.validateOptions !== "function") continue;
    const result = state.validateOptions(
      item.options === null ? undefined : cloneJson(item.options),
    );
    if (result && typeof result.then === "function") {
      throw new Error(`Rule "${item.name}" validateOptions must be synchronous`);
    }
    if (result === undefined || result === null) continue;
    if (!Array.isArray(result)) {
      throw new Error(`Rule "${item.name}" validateOptions must return an array`);
    }
    for (const issue of result) {
      if (typeof issue === "string") {
        issues.push({ rule: item.name, message: issue });
      } else if (issue && typeof issue === "object" && typeof issue.message === "string") {
        issues.push({
          rule: item.name,
          message: issue.message,
          path: typeof issue.path === "string" ? issue.path : null,
        });
      } else {
        throw new Error(
          `Rule "${item.name}" validateOptions issues must be strings or { message, path? } objects`,
        );
      }
    }
  }
  return { issues };
}

async function lint(request) {
  const findings = [];
  const nodes = request.nodes.map((node) => freezeDeep(node));
  const requested = [];
  for (const item of request.rules) {
    const state = rules.get(item.name);
    if (!state) throw new Error(`Rule "${item.name}" was not loaded by the plugin host`);
    state.options = item.options;
    state.secondary = item.secondary;
    requested.push(state);
  }
  const contexts = new Map();
  const viewCaches = new Map();
  for (const state of requested) {
    contexts.set(state.name, makeContext(state, request, findings));
    viewCaches.set(state.name, new WeakMap());
  }
  const viewForRule = (state, node) => {
    if (node.kind === DOCUMENT) return node;
    const views = state.interests.views;
    let needsFiltering = false;
    for (const key of VIEW_KEYS) {
      if (node[key] !== undefined && !views.includes(key)) {
        needsFiltering = true;
        break;
      }
    }
    if (!needsFiltering) return node;
    const cache = viewCaches.get(state.name);
    const cached = cache.get(node);
    if (cached) return cached;
    const filtered = {};
    for (const [key, value] of Object.entries(node)) {
      if (VIEW_KEYS.has(key) && !views.includes(key)) continue;
      filtered[key] = value;
    }
    Object.freeze(filtered);
    cache.set(node, filtered);
    return filtered;
  };
  const handlersByNode = new Map();
  for (const node of nodes) {
    if (node.kind === DOCUMENT) {
      for (const state of requested) {
        const handler = state.visit[DOCUMENT];
        if (!handler) continue;
        try {
          const result = handler(node, contexts.get(state.name));
          if (result && typeof result.then === "function") {
            throw new Error("visitors must be synchronous");
          }
        } catch (error) {
          throw new Error(`Rule "${state.name}" failed: ${error?.message ?? String(error)}`);
        }
      }
      continue;
    }
    const key = node.kind;
    let handlers = handlersByNode.get(key);
    if (!handlers) {
      handlers = [];
      for (const state of requested) {
        if (state.visit[key]) handlers.push([state, state.visit[key]]);
      }
      handlersByNode.set(key, handlers);
    }
    for (const [state, handler] of handlers) {
      try {
        const result = handler(viewForRule(state, node), contexts.get(state.name));
        if (result && typeof result.then === "function") {
          throw new Error("visitors must be synchronous");
        }
      } catch (error) {
        throw new Error(`Rule "${state.name}" failed: ${error?.message ?? String(error)}`);
      }
    }
  }
  return { findings };
}

async function handle(request) {
  try {
    let result;
    switch (request.op) {
      case "init":
        result = await init(request);
        break;
      case "validate":
        result = await validate(request);
        break;
      case "lint":
        result = await lint(request);
        break;
      default:
        throw new Error(`Unknown plugin host operation "${request.op}"`);
    }
    send({ id: request.id, ok: true, result });
  } catch (error) {
    fail(request.id, error);
  }
}

let queue = Promise.resolve();
const lines = createInterface({ input: process.stdin, crlfDelay: Infinity });
lines.on("line", (line) => {
  if (!line.trim()) return;
  let request;
  try {
    request = JSON.parse(line);
  } catch (error) {
    send({ id: null, ok: false, error: `Invalid plugin host request: ${error.message}` });
    return;
  }
  queue = queue.then(() => handle(request));
});
lines.on("close", () => {
  queue.then(() => process.exit(0));
});
