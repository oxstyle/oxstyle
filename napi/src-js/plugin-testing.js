// First-party test harness for native oxstyle JavaScript plugins.
//
// `testRule` does not mock nodes or build a PostCSS facade. It writes or
// resolves a real plugin module, configures it through the production
// `jsPlugins` key and runs every fixture through the same Node API, Rust parser,
// plugin host and policy layer as a normal lint run.

import assert from "node:assert/strict";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { lint } from "./index.js";

const PLUGIN_SOURCE = Symbol.for("oxstyle.plugin.source");
const SYNTAXES = new Set(["css", "scss", "sass", "less"]);
const EXPECTED_KEYS = [
  "rule",
  "message",
  "text",
  "line",
  "column",
  "endLine",
  "endColumn",
  "span",
  "severity",
  "url",
];

function fail(message) {
  const error = new Error(message);
  error.name = "AssertionError";
  throw error;
}

function isPathLike(spec) {
  return (
    spec.startsWith("./") ||
    spec.startsWith("../") ||
    spec.startsWith(".\\") ||
    spec.startsWith("..\\") ||
    spec.startsWith("/") ||
    path.isAbsolute(spec)
  );
}

function resolveSpec(spec, cwd) {
  if (spec.startsWith("file:")) return fileURLToPath(spec);
  if (isPathLike(spec)) return path.resolve(cwd, spec);
  return spec;
}

function functionSource(fn) {
  const source = Function.prototype.toString.call(fn).trim();
  if (source.includes("[native code]")) {
    throw new TypeError("Cannot serialize a native or bound plugin function");
  }
  if (source.startsWith("function") || source.startsWith("class") || source.includes("=>")) {
    return `(${source})`;
  }
  if (source.startsWith("async ")) {
    return `(async function ${source.slice("async ".length)})`;
  }
  // Method shorthand, e.g. `Declaration(decl, context) { ... }`.
  return `(function ${source})`;
}

function serializePluginValue(value, seen = new Set()) {
  if (value === null) return "null";
  const type = typeof value;
  if (type === "string") return JSON.stringify(value);
  if (type === "boolean") return value ? "true" : "false";
  if (type === "number") {
    if (Number.isNaN(value)) return "NaN";
    if (value === Infinity) return "Infinity";
    if (value === -Infinity) return "-Infinity";
    if (Object.is(value, -0)) return "-0";
    return String(value);
  }
  if (type === "undefined") return "undefined";
  if (type === "bigint") return `${value}n`;
  if (type === "function") return functionSource(value);
  if (value instanceof RegExp) return value.toString();
  if (type !== "object") {
    throw new TypeError(`Cannot serialize plugin value of type ${type}`);
  }
  if (seen.has(value)) throw new TypeError("Cannot serialize a cyclic plugin object");
  seen.add(value);
  try {
    if (Array.isArray(value)) {
      return `[${value.map((item) => serializePluginValue(item, seen)).join(",")}]`;
    }
    const entries = Object.entries(value).map(
      ([key, item]) => `${JSON.stringify(key)}:${serializePluginValue(item, seen)}`,
    );
    return `{${entries.join(",")}}`;
  } finally {
    seen.delete(value);
  }
}

async function resolvePluginSpec(plugin, cwd, getTempDir) {
  if (typeof plugin === "string") {
    if (plugin.length === 0) throw new TypeError("testRule plugin path must not be empty");
    return resolveSpec(plugin, cwd);
  }
  if (plugin === null || typeof plugin !== "object") {
    throw new TypeError("testRule requires a plugin object or module path");
  }
  const sourceUrl = plugin[PLUGIN_SOURCE];
  if (typeof sourceUrl === "string") {
    try {
      const moduleUrl = sourceUrl.startsWith("file:") ? sourceUrl : pathToFileURL(sourceUrl).href;
      const loaded = await import(moduleUrl);
      if (loaded.default === plugin) {
        return fileURLToPath(moduleUrl);
      }
      for (const [name, value] of Object.entries(loaded)) {
        if (name === "default" || value !== plugin) continue;
        const file = path.join(getTempDir(), `plugin-export-${Date.now()}-${Math.random().toString(36).slice(2)}.mjs`);
        writeFileSync(
          file,
          `import * as pluginModule from ${JSON.stringify(moduleUrl)};\nexport default pluginModule[${JSON.stringify(name)}];\n`,
        );
        return file;
      }
    } catch {
      // Fall back to an inline module below; the original module may not be importable
      // in this process (for example a generated plugin object).
    }
  }
  const file = path.join(getTempDir(), `plugin-inline-${Date.now()}-${Math.random().toString(36).slice(2)}.mjs`);
  writeFileSync(file, `export default (${serializePluginValue(plugin)});\n`);
  return file;
}

function messageText(warning) {
  const suffix = warning.rule ? ` (${warning.rule})` : "";
  if (suffix && typeof warning.text === "string" && warning.text.endsWith(suffix)) {
    return warning.text.slice(0, -suffix.length);
  }
  return warning.text;
}

function matches(expected, actual) {
  if (expected instanceof RegExp) {
    expected.lastIndex = 0;
    return expected.test(actual);
  }
  return actual === expected;
}

function normalizeSpan(span) {
  if (Array.isArray(span) && span.length === 2) {
    return { start: span[0], end: span[1] };
  }
  if (
    span !== null &&
    typeof span === "object" &&
    Number.isInteger(span.start) &&
    Number.isInteger(span.end)
  ) {
    return { start: span.start, end: span.end };
  }
  throw new TypeError("Expected span must be { start, end } or [start, end] with integer offsets");
}

function lineStarts(code) {
  const starts = [0];
  const pattern = /\r\n|\r|\n/g;
  let match;
  while ((match = pattern.exec(code)) !== null) {
    starts.push(match.index + match[0].length);
  }
  return starts;
}

function offsetAt(starts, line, column, code) {
  if (!Number.isInteger(line) || !Number.isInteger(column) || line < 1 || column < 1) {
    throw new TypeError(`Invalid position ${line}:${column}`);
  }
  if (line > starts.length) {
    throw new RangeError(`Line ${line} is outside the ${starts.length}-line fixture`);
  }
  const offset = starts[line - 1] + (column - 1);
  if (offset > code.length) {
    throw new RangeError(`Position ${line}:${column} is outside the fixture`);
  }
  return offset;
}

function warningSpan(code, warning) {
  const starts = lineStarts(code);
  const line = warning.line;
  const column = warning.column;
  const endLine = warning.endLine ?? line;
  const endColumn = warning.endColumn ?? column;
  return {
    start: offsetAt(starts, line, column, code),
    end: offsetAt(starts, endLine, endColumn, code),
  };
}

/**
 * Asserts that one Stylelint-compatible warning matches an expected fixture.
 *
 * `message` compares the message without the trailing ` (rule-name)` suffix.
 * `text` compares the full warning text. A `span` uses UTF-16 code-unit offsets
 * and requires the `code` option so positions can be converted.
 */
export function assertWarning(warning, expected = {}, options = {}) {
  if (warning === null || typeof warning !== "object") {
    fail(`${options.label ?? "warning"}: expected a warning object, got ${String(warning)}`);
  }
  if (typeof expected === "string") expected = { message: expected };
  if (expected === null || typeof expected !== "object" || Array.isArray(expected)) {
    throw new TypeError("Expected warning must be an object or message string");
  }
  const label = options.label ?? "warning";
  const rule = expected.rule ?? options.rule;
  if (rule !== undefined && warning.rule !== rule) {
    fail(`${label}: expected rule ${JSON.stringify(rule)}, got ${JSON.stringify(warning.rule)}`);
  }
  if (expected.message !== undefined) {
    const actual = messageText(warning);
    if (!matches(expected.message, actual)) {
      fail(
        `${label}: expected message ${String(expected.message)}, got ${JSON.stringify(actual)} (full text ${JSON.stringify(warning.text)})`,
      );
    }
  }
  if (expected.text !== undefined) {
    if (!matches(expected.text, warning.text)) {
      fail(`${label}: expected text ${String(expected.text)}, got ${JSON.stringify(warning.text)}`);
    }
  }
  for (const key of ["line", "column", "endLine", "endColumn"]) {
    if (expected[key] !== undefined && warning[key] !== expected[key]) {
      fail(`${label}: expected ${key} ${expected[key]}, got ${String(warning[key])}`);
    }
  }
  if (expected.severity !== undefined && warning.severity !== expected.severity) {
    fail(
      `${label}: expected severity ${JSON.stringify(expected.severity)}, got ${JSON.stringify(warning.severity)}`,
    );
  }
  if (expected.url !== undefined && warning.url !== expected.url) {
    fail(`${label}: expected url ${JSON.stringify(expected.url)}, got ${JSON.stringify(warning.url)}`);
  }
  if (expected.span !== undefined) {
    if (typeof options.code !== "string") {
      throw new TypeError("asserting a UTF-16 span requires the fixture `code`");
    }
    const expectedSpan = normalizeSpan(expected.span);
    const actualSpan = warningSpan(options.code, warning);
    try {
      assert.deepStrictEqual(actualSpan, expectedSpan);
    } catch {
      fail(
        `${label}: expected UTF-16 span ${expectedSpan.start}..${expectedSpan.end}, got ${actualSpan.start}..${actualSpan.end} (position ${warning.line}:${warning.column}-${warning.endLine ?? warning.line}:${warning.endColumn ?? warning.column})`,
      );
    }
  }
}

/**
 * Asserts the exact warning sequence, including count, order and each warning's
 * rule, message, position/UTF-16 span and severity.
 */
export function assertWarnings(warnings, expected, options = {}) {
  if (!Array.isArray(warnings)) throw new TypeError("assertWarnings expects an array of warnings");
  const expectedList = Array.isArray(expected) ? expected : [expected];
  const label = options.label ?? "warnings";
  if (warnings.length !== expectedList.length) {
    fail(
      `${label}: expected ${expectedList.length} warning(s), got ${warnings.length}:\n${JSON.stringify(warnings, null, 2)}`,
    );
  }
  for (let index = 0; index < expectedList.length; index += 1) {
    assertWarning(warnings[index], expectedList[index], {
      ...options,
      label: `${label}[${index}]`,
    });
  }
}

function expectedWarningsForFixture(fixture) {
  if (fixture.warnings !== undefined) {
    if (!Array.isArray(fixture.warnings)) {
      throw new TypeError("reject fixture `warnings` must be an array");
    }
    return fixture.warnings;
  }
  const expected = {};
  for (const key of EXPECTED_KEYS) {
    if (fixture[key] !== undefined) expected[key] = fixture[key];
  }
  return [expected];
}

function normalizeAcceptFixture(item, label) {
  if (typeof item === "string") return { code: item };
  if (item === null || typeof item !== "object" || Array.isArray(item)) {
    throw new TypeError(`${label}: accept fixtures are strings or { code } objects`);
  }
  if (typeof item.code !== "string") throw new TypeError(`${label}: accept fixture needs a code string`);
  return item;
}

function normalizeRejectFixture(item, label) {
  if (item === null || typeof item !== "object" || Array.isArray(item)) {
    throw new TypeError(`${label}: reject fixtures must be objects with a code string`);
  }
  if (typeof item.code !== "string") throw new TypeError(`${label}: reject fixture needs a code string`);
  const warnings = expectedWarningsForFixture(item);
  if (warnings.length === 0) throw new TypeError(`${label}: reject fixture must expect at least one warning`);
  return { fixture: item, warnings };
}

function assertParsed(result, label) {
  const parseErrors = (result?.parseErrors ?? []).map((item) => item.text ?? String(item));
  const parseWarnings = (result?.warnings ?? [])
    .filter((warning) => warning.rule === "CssSyntaxError" || warning.rule === "InternalError")
    .map((warning) => warning.text);
  if (parseErrors.length > 0 || parseWarnings.length > 0) {
    fail(`${label}: fixed output did not parse cleanly: ${[...parseErrors, ...parseWarnings].join("\n")}`);
  }
}

function assertNoInvalidOptions(result, label) {
  const invalid = (result?.invalidOptionWarnings ?? []).map((warning) => warning.text ?? String(warning));
  if (invalid.length > 0) {
    fail(`${label}: unexpected configuration warnings:\n${invalid.join("\n")}`);
  }
}

async function runLint(ctx, fixture, overrides = {}) {
  const syntax = fixture.syntax ?? ctx.syntax;
  const config = {
    jsPlugins: [overrides.plugin ?? ctx.pluginSpec],
    rules: {
      [overrides.rule ?? ctx.rule]:
        "config" in overrides ? overrides.config : fixture.config !== undefined ? fixture.config : ctx.config,
    },
  };
  if (ctx.defaultSeverity !== undefined) config.defaultSeverity = ctx.defaultSeverity;
  const quiet = overrides.quiet ?? fixture.quiet ?? ctx.quiet;
  const ignoreDisables = overrides.ignoreDisables ?? fixture.ignoreDisables ?? ctx.ignoreDisables;
  const request = {
    cwd: ctx.cwd,
    code: overrides.code ?? fixture.code,
    codeFilename: path.resolve(ctx.cwd, fixture.filename ?? `style.${syntax}`),
    config,
    customSyntax: syntax,
    validate: true,
  };
  if (quiet !== undefined) request.quiet = Boolean(quiet);
  if (ignoreDisables !== undefined) request.ignoreDisables = Boolean(ignoreDisables);
  if (overrides.fix) request.fix = true;
  if (overrides.computeEditInfo) request.computeEditInfo = true;
  return lint(request);
}

function applyEditInfo(code, warnings, label) {
  const edits = warnings.map((warning, index) => {
    if (!warning.fix || !Array.isArray(warning.fix.range) || warning.fix.range.length !== 2) {
      fail(`${label}: warning[${index}] has no edit info for its suggestion fix`);
    }
    const [start, end] = warning.fix.range;
    if (!Number.isInteger(start) || !Number.isInteger(end) || start < 0 || end < start || end > code.length) {
      fail(`${label}: warning[${index}] has invalid edit range ${JSON.stringify(warning.fix.range)}`);
    }
    return { start, end, text: warning.fix.text };
  });
  edits.sort((left, right) => left.start - right.start || left.end - right.end);
  for (let index = 1; index < edits.length; index += 1) {
    if (edits[index].start < edits[index - 1].end) {
      fail(`${label}: suggestion edit ranges overlap and cannot be applied together`);
    }
  }
  let output = code;
  for (let index = edits.length - 1; index >= 0; index -= 1) {
    const edit = edits[index];
    output = output.slice(0, edit.start) + edit.text + output.slice(edit.end);
  }
  return output;
}

async function assertFix(ctx, fixture, expectedWarnings, baseWarnings, label) {
  const fix = fixture.fix;
  if (fix === null || typeof fix !== "object" || Array.isArray(fix)) {
    throw new TypeError(`${label}: fix must be { kind, output }`);
  }
  if (fix.kind !== "safe" && fix.kind !== "suggestion") {
    throw new TypeError(`${label}: fix.kind must be "safe" or "suggestion"`);
  }
  if (typeof fix.output !== "string") {
    throw new TypeError(`${label}: fix.output must be a string`);
  }

  if (fix.kind === "safe") {
    if (fix.rollback) {
      if (fix.output !== fixture.code) {
        throw new TypeError(`${label}: a rolled back fix must keep the original output`);
      }
    } else if (fix.output === fixture.code) {
      throw new TypeError(
        `${label}: a safe fix that changes nothing must set fix.rollback: true or be an accept fixture`,
      );
    }
    const fixed = await runLint(ctx, fixture, { fix: true });
    assert.strictEqual(fixed.code, fix.output, `${label}: unexpected fixed output`);
    const fixedResult = fixed.results?.[0];
    assertParsed(fixedResult, `${label} (fixed)`);
    if (fix.rollback) {
      assert.notStrictEqual(
        fixedResult?.autofixed,
        true,
        `${label}: a rolled back fix must not report autofixed`,
      );
      assertWarnings(fixedResult?.warnings ?? [], expectedWarnings, {
        code: fixture.code,
        rule: ctx.rule,
        label: `${label} (after rollback)`,
      });
    } else if (fixedResult?.autofixed !== true) {
      fail(`${label}: a changed safe fix must report autofixed: true`);
    }

    const reparsed = await runLint(ctx, fixture, { code: fix.output });
    assertParsed(reparsed.results?.[0], `${label} (reparse)`);
    assertNoInvalidOptions(reparsed.results?.[0], `${label} (reparse)`);

    const stable = await runLint(ctx, fixture, { fix: true, code: fix.output });
    assert.strictEqual(stable.code, fix.output, `${label}: fixed output is not a stable fixed point`);
    assertParsed(stable.results?.[0], `${label} (fixed point)`);
    return;
  }

  const notApplied = await runLint(ctx, fixture, { fix: true });
  assert.strictEqual(
    notApplied.code,
    fixture.code,
    `${label}: suggestion fixes must not be applied by --fix`,
  );
  assertWarnings(notApplied.results?.[0]?.warnings ?? [], baseWarnings, {
    code: fixture.code,
    rule: ctx.rule,
    label: `${label} (suggestion not applied)`,
  });

  const withEditInfo = await runLint(ctx, fixture, { computeEditInfo: true });
  const warnings = withEditInfo.results?.[0]?.warnings ?? [];
  assertWarnings(warnings, expectedWarnings, {
    code: fixture.code,
    rule: ctx.rule,
    label: `${label} (suggestion edit info)`,
  });
  const applied = applyEditInfo(fixture.code, warnings, label);
  assert.strictEqual(applied, fix.output, `${label}: applying suggestion edit info produced unexpected output`);
}

function matchConfigText(actual, expected) {
  let remainder = actual;
  if (expected.path !== undefined) {
    const prefix = `${expected.path}:`;
    if (actual.startsWith(prefix)) {
      remainder = actual.slice(prefix.length).trimStart();
    } else if (actual.startsWith(expected.path)) {
      remainder = actual.slice(expected.path.length).trimStart();
    } else {
      return false;
    }
  }
  if (expected.message instanceof RegExp) {
    expected.message.lastIndex = 0;
    return expected.message.test(remainder) || expected.message.test(actual);
  }
  return remainder === expected.message || remainder.includes(expected.message) || actual === expected.message;
}

async function assertConfigError(ctx, entry, index, label) {
  if (entry === null || typeof entry !== "object" || Array.isArray(entry)) {
    throw new TypeError(`${label}[${index}]: configErrors entries must be objects`);
  }
  const message = entry.message;
  if (typeof message !== "string" && !(message instanceof RegExp)) {
    throw new TypeError(`${label}[${index}]: configErrors entry needs a message string or RegExp`);
  }
  const pluginSpec =
    typeof entry.plugin === "string" ? resolveSpec(entry.plugin, ctx.cwd) : ctx.pluginSpec;
  const ruleName = entry.rule ?? ctx.rule;
  const ruleConfig = "config" in entry ? entry.config : ctx.config;
  const config = { jsPlugins: [pluginSpec], rules: { [ruleName]: ruleConfig } };
  if (ctx.defaultSeverity !== undefined) config.defaultSeverity = ctx.defaultSeverity;
  const syntax = entry.syntax ?? ctx.syntax;
  const request = {
    cwd: ctx.cwd,
    code: entry.code ?? "a {}",
    codeFilename: path.resolve(ctx.cwd, entry.filename ?? `style.${syntax}`),
    config,
    customSyntax: syntax,
    validate: true,
  };
  let actuals;
  try {
    const result = await lint(request);
    actuals = result.results.flatMap((item) =>
      (item.invalidOptionWarnings ?? []).map((warning) => warning.text ?? String(warning)),
    );
    if (actuals.length === 0) {
      const warnings = result.results.flatMap((item) => item.warnings ?? []);
      if (warnings.length > 0) actuals = warnings.map((warning) => warning.text);
    }
  } catch (error) {
    actuals = [error instanceof Error ? error.message : String(error)];
  }
  if (!actuals.some((actual) => matchConfigText(actual, entry))) {
    fail(
      `${label}[${index}]: expected configuration error matching ${String(message)}${entry.path ? ` at ${entry.path}` : ""}, got:\n${actuals.join("\n") || "(no configuration error)"}`,
    );
  }
}

function normalizeTestRuleOptions(options) {
  if (options === null || typeof options !== "object" || Array.isArray(options)) {
    throw new TypeError("testRule expects an options object");
  }
  if (!("plugin" in options)) throw new TypeError("testRule requires `plugin`");
  if (typeof options.rule !== "string" || options.rule.length === 0) {
    throw new TypeError("testRule requires a non-empty `rule` string");
  }
  const syntax = options.syntax ?? "css";
  if (!SYNTAXES.has(syntax)) {
    throw new TypeError(`testRule syntax must be css, scss, sass or less; got ${JSON.stringify(syntax)}`);
  }
  if (options.accept !== undefined && !Array.isArray(options.accept)) {
    throw new TypeError("testRule `accept` must be an array");
  }
  if (options.reject !== undefined && !Array.isArray(options.reject)) {
    throw new TypeError("testRule `reject` must be an array");
  }
  if (options.configErrors !== undefined && !Array.isArray(options.configErrors)) {
    throw new TypeError("testRule `configErrors` must be an array");
  }
}

/**
 * Runs a native plugin rule through the production oxstyle host and asserts
 * accept/reject fixtures, fixes, host policy and configuration validation.
 *
 * @param {import("./plugin-testing.d.ts").TestRuleOptions} options
 * @returns {Promise<{ accepted: number, rejected: number, configErrors: number }>}
 */
export async function testRule(options) {
  normalizeTestRuleOptions(options);
  const cwd = path.resolve(options.cwd ?? process.cwd());
  let tempDir;
  const getTempDir = () => {
    if (tempDir === undefined) {
      tempDir = mkdtempSync(path.join(tmpdir(), "oxstyle-plugin-testing-"));
    }
    return tempDir;
  };
  try {
    const pluginSpec = await resolvePluginSpec(options.plugin, cwd, getTempDir);
    const ctx = {
      cwd,
      pluginSpec,
      rule: options.rule,
      syntax: options.syntax ?? "css",
      config: options.config === undefined ? true : options.config,
      quiet: options.quiet,
      ignoreDisables: options.ignoreDisables,
      defaultSeverity: options.defaultSeverity,
    };
    let accepted = 0;
    for (let index = 0; index < (options.accept ?? []).length; index += 1) {
      const label = `${ctx.rule}: accept[${index}]`;
      const fixture = normalizeAcceptFixture(options.accept[index], label);
      const result = await runLint(ctx, fixture);
      const lintResult = result.results?.[0];
      assertNoInvalidOptions(lintResult, label);
      if (fixture.ignored) {
        assert.strictEqual(lintResult?.ignored, true, `${label}: expected the fixture to be ignored`);
      } else if (lintResult?.ignored === true) {
        fail(`${label}: fixture was ignored by configuration`);
      }
      assertWarnings(lintResult?.warnings ?? [], [], {
        code: fixture.code,
        rule: ctx.rule,
        label,
      });
      accepted += 1;
    }
    let rejected = 0;
    for (let index = 0; index < (options.reject ?? []).length; index += 1) {
      const label = `${ctx.rule}: reject[${index}]`;
      const { fixture, warnings: expectedWarnings } = normalizeRejectFixture(options.reject[index], label);
      const result = await runLint(ctx, fixture);
      const lintResult = result.results?.[0];
      assertNoInvalidOptions(lintResult, label);
      if (lintResult?.ignored === true) {
        fail(`${label}: reject fixture was ignored by configuration`);
      }
      const warnings = lintResult?.warnings ?? [];
      assertWarnings(warnings, expectedWarnings, {
        code: fixture.code,
        rule: ctx.rule,
        label,
      });
      if (fixture.fix !== undefined) {
        await assertFix(ctx, fixture, expectedWarnings, warnings, label);
      }
      rejected += 1;
    }
    let configErrors = 0;
    for (let index = 0; index < (options.configErrors ?? []).length; index += 1) {
      await assertConfigError(ctx, options.configErrors[index], index, `${ctx.rule}: configErrors`);
      configErrors += 1;
    }
    return { accepted, rejected, configErrors };
  } finally {
    if (tempDir !== undefined) rmSync(tempDir, { recursive: true, force: true });
  }
}

const api = { assertWarning, assertWarnings, testRule };

export default api;
