---
title: Native JavaScript plugins
description: Write oxstyle rules in JavaScript through the jsPlugins API
outline: deep
---

# Native JavaScript plugins

Oxstyle can run rules written in JavaScript through a small, typed plugin API. Native plugins are loaded from the oxstyle-specific `jsPlugins` configuration key, which is separate from Stylelint's `plugins` key. They are not Stylelint plugins: the bridge exposes only read-only projections of oxstyle's Rust model, not PostCSS nodes or a synthetic `stylelint` module.

## Capability matrix

| Feature | Status in oxstyle |
| --- | --- |
| Built-in Stylelint, `stylelint-scss`, `stylelint-less`, `stylelint-order` and `@stylistic` rules | Supported; compiled into the Rust binary. |
| Native oxstyle JS plugins through `jsPlugins` | Supported; synchronous, single-file rules over read-only model views. |
| Existing Stylelint JS plugins (`plugins`) | Not executed. Port the rules to the native API or leave them unsupported; a non-built-in `plugins` entry warns and is ignored. |
| PostCSS custom syntax modules (`customSyntax: "./plugin"`) | Not supported. Use the built-in `customSyntax` names. |
| PostCSS processors (`processors`) | Not supported; ignored with a warning. |
| JavaScript custom parsers | Not supported. |
| Async rules, multi-file state, type-aware plugins | Deferred and rejected; plugins are synchronous and single-file. |

The syntax layer belongs to Rust: one parse produces one model shared by built-in rules, the language server, the Node API and JS plugins. If a model view is missing, report the gap in the parser coverage register instead of adding a JavaScript parser (`postcss-selector-parser`, `postcss-value-parser`, media-query parsers and similar) to a plugin.

## Configuration

```json
{
  "jsPlugins": ["./tools/acme-style.mjs"],
  "rules": {
    "acme-style/color-no-hex": [true, { "severity": "warning" }]
  }
}
```

- `jsPlugins` accepts a non-empty string or an array of non-empty strings. Any other shape is a configuration error.
- Path-like entries (starting with `./`, `../` or an absolute path) resolve against the configuration directory, or `configBasedir` when set. Bare package names resolve as modules from `node_modules` above the configuration directory and working directory.
- `extends` concatenates `jsPlugins` lists (deduplicated). A matching override replaces the base `jsPlugins` list when it sets `jsPlugins`.
- Plugin rule names are configured in `rules` like built-in rules and support the usual primary option, secondary options (`severity`, `message`, `url`, `reportDisables`, `disableFix`, plus plugin-specific options), `null` to disable and CLI `-A`/`-W`/`-D` filters.
- Node.js starts lazily only when `jsPlugins` is configured. Plugin-free runs, including JSON/JSONC-only runs, keep the native no-Node path.
- The cache key includes each plugin module's resolved path and content fingerprint, so editing a plugin invalidates cached results.

## Writing a plugin

`oxstyle/plugin` exports `definePlugin` and `defineRule`. Both are typed identity helpers: the returned object is the value passed in.

```ts
import { definePlugin, defineRule } from "oxstyle/plugin";

export default definePlugin({
  meta: { name: "acme-style", version: "1.0.0" },
  rules: {
    "acme-style/color-no-hex": defineRule({
      meta: {
        description: "Disallow hex colors in color properties.",
        fixable: "safe",
        messages: {
          unexpected: 'Unexpected hex color "{{color}}".',
        },
      },
      interests: {
        nodes: ["Declaration"],
        views: ["value"],
      },
      validateOptions(value) {
        if (value !== true) {
          return [{ message: 'Expected true for "acme-style/color-no-hex".' }];
        }
        return [];
      },
      visit: {
        Declaration(decl, context) {
          for (const token of decl.value.tokens) {
            if (!/^#[0-9a-f]+$/i.test(token.text)) continue;
            context.report({
              node: token,
              messageId: "unexpected",
              data: { color: token.text },
              fix: {
                kind: "safe",
                edits: [context.edit.replace(token.span, "currentColor")],
              },
            });
          }
        },
      },
    }),
  },
});
```

Save the module and point `jsPlugins` at it. For a file `a { color: #fff; } ` with `"acme-style/color-no-hex": true`, oxstyle reports `Unexpected hex color "#fff". (acme-style/color-no-hex)` at the token span, and `--fix` rewrites it to `a { color: currentColor; }`.

### Rule metadata and interests

- `meta.messages` maps message ids to templates with `{{name}}` placeholders. `meta.fixable` is `false`, `true`, `"safe"` or `"suggestion"` and drives `ruleMetadata`. `meta.url` is the documentation URL exposed in warning/rule metadata. `meta.description` is informational.
- `interests.nodes` lists the node kinds the rule visits. `"Document"` visits the whole file once; other kinds use the Rust AST names (`Declaration`, `AtRule`, `QualifiedRule`, `Stylesheet`, and the selector/value nodes listed in `plugin.d.ts`). `Rule`/`Root` are accepted aliases for `QualifiedRule`/`Stylesheet`.
- `interests.views` lists the expensive projections the rule reads: `"value"` on declarations, `"prelude"` on at-rules and `"selector"` on qualified rules. Views that a rule does not declare are not present on the node the rule receives.
- A file with no node matching any active plugin rule's interests is skipped without a JS lint request or model projection.
- `validateOptions(value)` receives the rule's primary option. Return strings or `{ message, path? }` objects for invalid options. It must be synchronous; a Promise is rejected.

### Node and value views

Every node has `kind`, `span` and `text`. Declarations also have read-only `prop`, `propSpan`, `important` and, with the `"value"` view, `value: { text, span, tokens }`. Each token has `type`, `text` and its own `span`. At-rules have `name`, `nameSpan` and, with the `"prelude"` view, `prelude`. Qualified rules expose `selector` with the `"selector"` view. All spans are UTF-16 code-unit offsets from the start of the linted text (the same units as JavaScript string indices and LSP ranges), and all view objects are frozen before a visitor sees them.

The `Document` node carries `source`, `path` and `syntax`. Rule contexts also expose read-only `source` (`text`, `length`) and `document` (`source`, `syntax`, `path`) views, the configured `options` (primary) and `secondary` objects, and edit constructors:

- `context.edit.replace(span, text)`
- `context.edit.remove(span)`
- `context.edit.insert(offset, text)`

### Reporting and host policy

`context.report({ node, messageId?, message?, data?, fix? })` returns a raw finding. Plugins never decide final severity, apply disable comments, read `ignoreDisables`, implement quiet mode or `disableFix`, handle ignore files, resolve fix overlaps or write files.

The Rust host owns all policy:

- severity from the rule's secondary option and `defaultSeverity`;
- message templates, interpolation data and the `message` secondary override;
- `url` metadata and docs URLs;
- `oxstyle-disable`/`stylelint-disable` filtering, `ignoreDisables` and all `report*Disables` checks;
- `quiet` mode and `disableFix`;
- `ignoreFiles` and ignore patterns;
- fix selection (`--fix` applies only `safe` fixes; `--fix-suggestions` or Node API `fixSuggestions: true` opts into `suggestion` fixes, which otherwise appear only in edit info), multi-edit non-overlap, rollback when a fixed file fails to reparse or validation, and repeated fixpoint passes;
- warning ordering and every CLI, Node API and LSP output shape;
- cache keys.

A fix is `{ kind: "safe" | "suggestion", edits: Edit[] }`. Edits within one fix must not overlap and are applied atomically; a multi-edit fix cannot interleave with another rule's edits. Fixes are mapped back to the original source with UTF-16 spans, including BOM-prefixed, CRLF and non-ASCII files; parser-only sanitized placeholders from the Rust fallback parser are never exposed as source text or rewritten. Invalid or reversed spans are dropped rather than corrupting output.

### Safe and suggestion fixes

With `--fix`, only fixes reported as `kind: "safe"` are applied to files. A rule can report `kind: "suggestion"` instead:

```ts
context.report({
  node: token,
  messageId: "unexpected",
  fix: {
    kind: "suggestion",
    edits: [context.edit.replace(token.span, "currentColor")],
  },
});
```

Suggestion fixes stay visible through `--compute-edit-info` and editor quick fixes, but `--fix` leaves the file unchanged. Opt in to applying them with `--fix-suggestions`:

```sh
npx oxstyle "src/**/*.css" --fix-suggestions
npx oxstyle "src/**/*.css" --fix=lax --fix-suggestions
```

The Node API equivalent is `fixSuggestions: true`, which implies strict fixing unless `fix` selects `"strict"` or `"lax"`; `fix: false` conflicts with `fixSuggestions: true`.

```js
const result = await lint({
  files: "src/**/*.css",
  fixSuggestions: true,
  // fix: "lax", // optional syntax mode
});
```

Safe and suggestion fixes share the same overlap resolution, multi-edit normalization, rollback, strict/lax handling and repeated fixpoint passes. `--fix-suggestions` can rewrite more than safe fixes, so review the result and avoid applying it blindly. Plugin fixes with `kind: "suggestion"` follow the same opt-in through the Node host path.

## Testing plugins

`oxstyle/plugin/testing` is the first-party test harness. It runs rules through the same Node API, Rust parser, Node plugin host and host policy as production. It does not mock PostCSS nodes, expose a Stylelint rule interface or require `stylelint-test-rule-node`, and it does not load a JavaScript parser or PostCSS.

```sh
npm install --save-dev oxstyle
```

```ts
import { testRule } from "oxstyle/plugin/testing";
import plugin from "../tools/acme-style.mjs";

await testRule({
  plugin,
  rule: "acme-style/color-no-hex",
  syntax: "css",
  config: [true, { severity: "warning" }],
  accept: [
    "a { color: red; }",
    "a { color: currentColor; }",
  ],
  reject: [
    {
      code: "a { color: #fff; }",
      message: 'Unexpected hex color "#fff".',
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
  ],
});
```

`testRule` resolves the plugin object's defining module and loads it through the production `jsPlugins` configuration, so imports, closures and the real host/runtime path are preserved. A module path string is accepted directly, and an inline plugin object is serialized into a temporary module (keep inline functions self-contained).

### Fixtures

- `plugin`: a plugin object created with `definePlugin` or a module path.
- `rule`: the plugin rule id to configure and assert.
- `syntax`: `"css"`, `"scss"`, `"sass"` or `"less"`; the extension is also used as the fixture filename.
- `config`: the rule setting value, such as `true`, `[true, { severity: "warning" }]` or `null`.
- `accept`: strings or `{ code, filename?, syntax?, config?, quiet?, ignoreDisables?, ignored? }`.
- `reject`: fixtures with `code` and either the expected warning fields at the top level or a `warnings` array in exact order.
- `configErrors`: cases asserting configuration validation failures, with `{ config?, rule?, plugin?, message, path? }`.
- `quiet`, `ignoreDisables` and `defaultSeverity`: host options applied to the run.

A reject fixture can assert any combination of `rule`, `message` (without the trailing ` (rule-name)` suffix), `text` (full warning text), `line`, `column`, `endLine`, `endColumn`, a UTF-16 `span` (`{ start, end }` or `[start, end]`), `severity` and `url`. Warning arrays are compared in order, including count.

Disable comments and disabled ranges are tested with normal fixtures:

```ts
await testRule({
  plugin,
  rule: "acme-style/color-no-hex",
  accept: [
    "/* oxstyle-disable-next-line acme-style/color-no-hex */\na { color: #fff; }",
  ],
  reject: [
    {
      code: "/* oxstyle-disable acme-style/color-no-hex */\na { color: #fff; }\n/* oxstyle-enable acme-style/color-no-hex */\nb { color: #000; }",
      message: 'Unexpected hex color "#000".',
      line: 4,
      column: 12,
      endColumn: 16,
    },
  ],
});
```

### Fix fixtures

Set `fix` on a reject fixture to run the production fix pipeline:

- `{ kind: "safe", output }` asserts that `--fix` produces `output`, that the output reparses, that `autofixed` is reported and that fixing the output again reaches a stable fixed point.
- `{ kind: "suggestion", output }` asserts that `--fix` leaves the source unchanged while the warning's edit info applies to `output`.
- `{ kind: "safe", output: code, rollback: true }` asserts that a fix that would break the parse is rolled back and the warning remains.

Safe fixes are also exercised for overlap resolution and repeated passes; suggestion fixes never enter the automatic fix result.

### Assertion helpers

`assertWarning(warning, expected, options?)` and `assertWarnings(warnings, expected, options?)` are exported for tests that already have `lint()` output. `options.code` is required when asserting a UTF-16 `span`; `options.rule` supplies the default rule id and `options.label` prefixes failures. `message` compares the warning text with the ` (rule-name)` suffix removed, and `assertWarnings` compares the entire sequence in order.

```ts
import { assertWarnings } from "oxstyle/plugin/testing";

assertWarnings(linted.results[0].warnings, [
  {
    rule: "acme-style/color-no-hex",
    message: 'Unexpected hex color "#fff".',
    severity: "warning",
    span: { start: 11, end: 15 },
  },
], { code: "a { color: #fff; }" });
```

## Security and limits

Plugins are ordinary Node modules with the same trust as a configuration file. Version 1 runs synchronous single-file rules only: no async visitors or validators, no shared multi-file state and no type-aware APIs. A plugin error is reported as an `oxstyle-plugin-error` problem for that file instead of crashing the linter.
