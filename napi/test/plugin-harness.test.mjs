// End-to-end tests for the first-party plugin test harness. They require a
// built native binding (`pnpm --dir napi run build`) and run plugin modules
// through the production Rust parser, Node host and policy layer.

import assert from "node:assert/strict";
import {
  copyFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";
import { definePlugin } from "../src-js/plugin.js";
import {
  assertWarning,
  assertWarnings,
  testRule,
} from "../src-js/plugin-testing.js";
import sampleQuery from "./fixtures/plugins/sample-query.mjs";
import testSafety from "./fixtures/plugins/test-safety.mjs";
import sampleVisitor from "./fixtures/plugins/sample-visitor.mjs";

const pluginDirectory = new URL("./fixtures/plugins/", import.meta.url);

test("sample visitor rule passes fixtures through the production host", async () => {
  const summary = await testRule({
    plugin: sampleVisitor,
    rule: "sample/color-no-hex",
    syntax: "css",
    config: [true, { severity: "warning" }],
    accept: ["a { color: red; }", "a { color: currentColor; }"],
    reject: [
      {
        code: "a { color: #fff; }",
        message: 'Unexpected hex color "#fff".',
        rule: "sample/color-no-hex",
        line: 1,
        column: 12,
        endLine: 1,
        endColumn: 16,
        span: { start: 11, end: 15 },
        severity: "warning",
        fix: {
          kind: "safe",
          output: "a { color: currentColor; }",
        },
      },
      {
        code: ".\u{1f600} { color: #fff; }",
        message: 'Unexpected hex color "#fff".',
        line: 1,
        column: 14,
        endLine: 1,
        endColumn: 18,
        span: { start: 13, end: 17 },
        severity: "warning",
        fix: {
          kind: "safe",
          output: ".\u{1f600} { color: currentColor; }",
        },
      },
      {
        code: "a { color: #fff; color: #000; }",
        warnings: [
          {
            message: 'Unexpected hex color "#fff".',
            span: { start: 11, end: 15 },
            severity: "warning",
          },
          {
            message: 'Unexpected hex color "#000".',
            span: { start: 24, end: 28 },
            severity: "warning",
          },
        ],
      },
    ],
  });
  assert.deepEqual(summary, { accepted: 2, rejected: 3, configErrors: 0 });

  await testRule({
    plugin: fileURLToPath(new URL("sample-visitor.mjs", pluginDirectory)),
    rule: "sample/color-no-hex",
    accept: ["a { color: red; }"],
  });
});

test("sample query/sub-view rules read projected models without loading PostCSS or a JS parser", async (t) => {
  const dir = mkdtempSync(join(tmpdir(), "oxstyle-plugin-query-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));

  mkdirSync(join(dir, "node_modules", "oxstyle"), { recursive: true });
  writeFileSync(
    join(dir, "node_modules", "oxstyle", "package.json"),
    JSON.stringify({
      name: "oxstyle",
      type: "module",
      exports: { "./plugin": "./plugin.js" },
    }),
  );
  copyFileSync(
    new URL("../src-js/plugin.js", import.meta.url),
    join(dir, "node_modules", "oxstyle", "plugin.js"),
  );
  copyFileSync(
    new URL("./fixtures/plugins/sample-query.mjs", import.meta.url),
    join(dir, "sample-query.mjs"),
  );
  for (const name of ["postcss", "postcss-value-parser", "postcss-selector-parser"]) {
    const packageDir = join(dir, "node_modules", name);
    mkdirSync(packageDir, { recursive: true });
    writeFileSync(
      join(packageDir, "package.json"),
      JSON.stringify({ name, version: "1.0.0", type: "module", main: "index.js" }),
    );
    writeFileSync(
      join(packageDir, "index.js"),
      `import { writeFileSync } from "node:fs";\nwriteFileSync(${JSON.stringify(join(dir, `${name}.loaded`))}, "loaded");\nthrow new Error(${JSON.stringify(`${name} must not be loaded`)});\n`,
    );
  }

  const plugin = (await import(pathToFileURL(join(dir, "sample-query.mjs")).href)).default;
  const summary = await testRule({
    plugin,
    rule: "sample/selector-no-id",
    accept: [".card { color: red; }", "[data-id] { color: red; }"],
    reject: [
      {
        code: "#app { color: red; }",
        message: 'Unexpected id selector "#app".',
        line: 1,
        column: 1,
        endLine: 1,
        endColumn: 5,
        span: { start: 0, end: 4 },
        severity: "error",
      },
      {
        code: ".card #hero { color: red; }",
        message: 'Unexpected id selector "#hero".',
        span: { start: 6, end: 11 },
      },
    ],
  });
  assert.deepEqual(summary, { accepted: 2, rejected: 2, configErrors: 0 });

  await testRule({
    plugin,
    rule: "sample/media-prelude",
    accept: ["@media screen { a { color: red; } }"],
    reject: [
      {
        code: "@media print { a { color: red; } }",
        message: 'Unexpected deprecated media type "print".',
        line: 1,
        column: 8,
        endLine: 1,
        endColumn: 13,
        span: { start: 7, end: 12 },
      },
    ],
  });

  for (const name of ["postcss", "postcss-value-parser", "postcss-selector-parser"]) {
    assert.equal(
      existsSync(join(dir, `${name}.loaded`)),
      false,
      `${name} should not be loaded by the plugin host`,
    );
  }
});

test("fix assertions cover suggestions, rollback, fixed points and overlapping edits", async () => {
  await testRule({
    plugin: testSafety,
    rule: "test/suggestion",
    reject: [
      {
        code: "a { color: #fff; }",
        message: 'Prefer currentColor over "#fff".',
        span: { start: 11, end: 15 },
        fix: {
          kind: "suggestion",
          output: "a { color: currentColor; }",
        },
      },
    ],
  });

  await testRule({
    plugin: testSafety,
    rule: "test/rollback",
    reject: [
      {
        code: "a { color: red; }",
        message: "Replace the stylesheet.",
        span: { start: 0, end: 17 },
        fix: {
          kind: "safe",
          output: "a { color: red; }",
          rollback: true,
        },
      },
    ],
  });

  await testRule({
    plugin: testSafety,
    rule: "test/steps",
    reject: [
      {
        code: "a { color: one; }",
        message: "Advance one.",
        span: { start: 11, end: 14 },
        fix: {
          kind: "safe",
          output: "a { color: three; }",
        },
      },
    ],
  });

  await testRule({
    plugin: testSafety,
    rule: "test/overlap",
    reject: [
      {
        code: "a { color: #fff; }",
        warnings: [
          {
            message: "First overlapping fix.",
            span: { start: 11, end: 15 },
          },
          {
            message: "Second overlapping fix.",
            span: { start: 11, end: 15 },
          },
        ],
        fix: {
          kind: "safe",
          output: "a { color: #000; }",
        },
      },
    ],
  });
});

test("host policy covers disable comments, disabled ranges, ignoreDisables and quiet mode", async () => {
  await testRule({
    plugin: sampleVisitor,
    rule: "sample/color-no-hex",
    syntax: "css",
    config: [true, { severity: "warning" }],
    accept: [
      "/* oxstyle-disable-next-line sample/color-no-hex */\na { color: #fff; }",
      "/* stylelint-disable sample/color-no-hex */\na { color: #fff; }\n/* stylelint-enable sample/color-no-hex */",
    ],
    reject: [
      {
        code: "a { color: #fff; }\n/* oxstyle-disable sample/color-no-hex */\nb { color: #000; }\n/* oxstyle-enable sample/color-no-hex */\nc { color: #111; }",
        warnings: [
          {
            message: 'Unexpected hex color "#fff".',
            line: 1,
            column: 12,
            endLine: 1,
            endColumn: 16,
            span: { start: 11, end: 15 },
          },
          {
            message: 'Unexpected hex color "#111".',
            line: 5,
            column: 12,
            endLine: 5,
            endColumn: 16,
            span: { start: 132, end: 136 },
          },
        ],
      },
    ],
  });

  await testRule({
    plugin: sampleVisitor,
    rule: "sample/color-no-hex",
    config: true,
    ignoreDisables: true,
    reject: [
      {
        code: "/* oxstyle-disable-next-line sample/color-no-hex */\na { color: #fff; }",
        message: 'Unexpected hex color "#fff".',
        line: 2,
        column: 12,
        endLine: 2,
        endColumn: 16,
      },
    ],
  });

  await testRule({
    plugin: sampleVisitor,
    rule: "sample/color-no-hex",
    config: [true, { severity: "warning" }],
    quiet: true,
    accept: ["a { color: #fff; }"],
  });

  await testRule({
    plugin: sampleVisitor,
    rule: "sample/color-no-hex",
    config: true,
    quiet: true,
    reject: [
      {
        code: "a { color: #fff; }",
        message: 'Unexpected hex color "#fff".',
        severity: "error",
      },
    ],
  });
});

test("fixture matrix runs through CSS, SCSS, Sass and Less", async () => {
  const fixtures = [
    {
      syntax: "css",
      code: "a { color: #fff; }",
      accept: "a { color: red; }",
      line: 1,
      column: 12,
      endLine: 1,
      endColumn: 16,
      span: { start: 11, end: 15 },
    },
    {
      syntax: "scss",
      code: "$x: 1;\na { color: #fff; }",
      accept: "// note\n$y: 2;\na { color: red; }",
      line: 2,
      column: 12,
      endLine: 2,
      endColumn: 16,
      span: { start: 18, end: 22 },
    },
    {
      syntax: "less",
      code: "@x: 1;\na { color: #fff; }",
      accept: "@y: 2;\na { color: red; }",
      line: 2,
      column: 12,
      endLine: 2,
      endColumn: 16,
      span: { start: 18, end: 22 },
    },
    {
      syntax: "sass",
      code: "a\n  color: #fff\n",
      accept: "a\n  color: red\n",
      line: 2,
      column: 10,
      endLine: 2,
      endColumn: 14,
      span: { start: 11, end: 15 },
    },
  ];

  for (const fixture of fixtures) {
    await testRule({
      plugin: sampleVisitor,
      rule: "sample/color-no-hex",
      syntax: fixture.syntax,
      accept: [fixture.accept],
      reject: [
        {
          code: fixture.code,
          message: 'Unexpected hex color "#fff".',
          line: fixture.line,
          column: fixture.column,
          endLine: fixture.endLine,
          endColumn: fixture.endColumn,
          span: fixture.span,
          fix: {
            kind: "safe",
            output: fixture.code.replace("#fff", "currentColor"),
          },
        },
      ],
    });
  }
});

test("config validation errors and inline plugin objects use the real host", async () => {
  const summary = await testRule({
    plugin: sampleVisitor,
    rule: "sample/color-no-hex",
    config: true,
    configErrors: [
      {
        config: "not-true",
        path: "rules.sample/color-no-hex.primary",
        message: 'Expected true for "sample/color-no-hex".',
      },
      {
        config: "not-true",
        message: /Expected true/,
      },
      {
        rule: "sample/typo",
        config: true,
        message: /Unknown rule sample\/typo/,
      },
    ],
  });
  assert.deepEqual(summary, { accepted: 0, rejected: 0, configErrors: 3 });

  const inlinePlugin = definePlugin({
    rules: {
      "inline/no-red": {
        meta: { messages: { no: "No red." } },
        interests: { nodes: ["Declaration"], views: ["value"] },
        visit: {
          Declaration(decl, context) {
            if (decl.prop !== "color" || !decl.value) return;
            for (const token of decl.value.tokens) {
              if (token.text === "red") context.report({ node: token, messageId: "no" });
            }
          },
        },
      },
    },
  });
  await testRule({
    plugin: inlinePlugin,
    rule: "inline/no-red",
    accept: ["a { color: blue; }"],
    reject: [
      {
        code: "a { color: red; }",
        message: "No red.",
        span: { start: 11, end: 14 },
      },
    ],
  });
});

test("assertion helpers check warnings, messages, spans, severity and ordering", () => {
  const warning = {
    rule: "x/y",
    text: "Bad thing. (x/y)",
    severity: "warning",
    line: 1,
    column: 3,
    endLine: 1,
    endColumn: 6,
  };
  const code = "a bad thing";
  assertWarning(
    warning,
    {
      message: "Bad thing.",
      severity: "warning",
      span: [2, 5],
    },
    { code },
  );
  assertWarning(warning, { message: /^Bad thing\.$/ }, { code });
  assertWarnings([warning], [{ message: "Bad thing." }], { code, rule: "x/y" });
  assert.throws(
    () => assertWarning(warning, { message: "Other" }, { code }),
    /expected message Other/,
  );
  assert.throws(
    () => assertWarning(warning, { span: { start: 0, end: 2 } }, { code }),
    /expected UTF-16 span 0\.\.2/,
  );
  assert.throws(() => assertWarnings([warning], [], { code }), /expected 0 warning/);
});
