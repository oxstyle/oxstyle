---
title: From Stylelint
description: Move an existing Stylelint setup to Oxstyle and know what is supported
outline: deep
---

# Migrate from Stylelint

Oxstyle is a drop-in replacement for Stylelint. Rule names, option shapes, warning text, positions, fixes, formatters and exit codes follow Stylelint, and the configuration shape matches Stylelint 18.2.0. Most projects migrate by changing the config filename and the command that runs the linter.

## Automated migration with `--migrate`

`oxstyle --migrate <PATH>` converts a Stylelint JSON, JSONC, JavaScript or TypeScript config into an oxstyle config and reports the pieces it could not carry over:

```sh
# Dry run: print the migrated config to stdout and diagnostics to stderr.
npx oxstyle --migrate .stylelintrc.json

# Write a new config file. Existing files are never overwritten without --force.
npx oxstyle --migrate stylelint.config.mjs --migrate-output .oxstylerc.json

# Write to an existing path explicitly.
npx oxstyle --migrate .stylelintrc.jsonc --migrate-output .oxstylerc.jsonc --force
```

The output format follows the source extension, unless `--migrate-output` selects another one:

| Source or output extension | Format |
| --- | --- |
| `.json` | Strict JSON |
| `.jsonc` | JSONC with comments and trailing commas; comments outside changed entries are preserved |
| `.js`, `.mjs`, `.ts`, `.mts` | ESM `export default { ... };` |
| `.cjs`, `.cts` | CommonJS `module.exports = { ... };` |

JSON and JSONC configs and built-in extends are migrated without Node.js. JavaScript and TypeScript configs, and external JavaScript config packages they extend, are evaluated through Node.js by the same loader `oxstyle --config` uses.

### Before and after

A typical Stylelint config that uses built-in plugin packs only needs its plugin entries removed and its Stylelint schema updated. `stylelint-scss`, `stylelint-less`, `stylelint-order` and `@stylistic/stylelint-plugin` rules stay as written because those rules are compiled into Oxstyle:

```json
// .stylelintrc.json (before)
{
  "$schema": "https://json.schemastore.org/stylelintrc.json",
  "extends": ["stylelint-config-standard-scss"],
  "plugins": ["stylelint-scss", "@stylistic/stylelint-plugin"],
  "rules": {
    "scss/at-rule-no-unknown": true,
    "@stylistic/color-hex-case": "lower"
  }
}
```

```json
// .oxstylerc.json (after)
{
  "$schema": "./node_modules/oxstyle/configuration_schema.json",
  "extends": ["stylelint-config-standard-scss"],
  "rules": {
    "scss/at-rule-no-unknown": true,
    "@stylistic/color-hex-case": "lower"
  }
}
```

Unsupported entries are removed from the output and reported with their config path, reason and remediation:

```sh
$ npx oxstyle --migrate .stylelintrc.json
oxstyle: migrate: plugins[0]: unsupported: Removed plugin "stylelint-prettier": oxstyle does not execute JavaScript plugins. Replace rules from this plugin with built-in rules or keep those checks in Stylelint.
oxstyle: migrate: rules.prettier/prettier: unsupported: Unknown rule prettier/prettier; rule "prettier/prettier" was removed. Run Prettier as a separate tool and use oxstyle's @stylistic rules for CSS formatting.
{
  "rules": {
    "block-no-empty": true
  }
}
```

### Migration policy

| Input | Migrated behavior |
| --- | --- |
| `rules` with known rule names and valid options | Preserved verbatim. Unknown rules and invalid options are removed and reported. |
| `extends` for built-in presets | Preserved. |
| External `extends` packages | Evaluated when possible. Compatible packages stay as `extends`; packages that need changes are migrated, rebased and inlined, or dropped when nothing supported remains. Unresolved or unreadable `extends` targets are configuration errors (exit `78`). |
| `plugins` with `stylelint-scss`, `stylelint-less`, `stylelint-order` or `@stylistic/stylelint-plugin` | Stripped because their rules are compiled into Oxstyle. Reported as `adapted`. |
| Other `plugins` entries | Removed and reported as `unsupported`. Plugin rules are removed too. |
| `customSyntax` with a built-in name (`css`, `postcss`, `postcss-safe-parser`, `scss`, `postcss-scss`, `sass`, `sugarss`, `postcss-sass`, `less`, `postcss-less`) | Preserved at the root and in `overrides`. |
| Unsupported `customSyntax` such as `postcss-html` or JavaScript modules | Removed and reported with remediation. Embedded styles in `.html`, `.vue`, `.svelte` and `.astro` files are already handled by extension. |
| `processors`, `ignorePath`, `disableDefaultIgnores`, `globbyOptions`, `codeFilename`, `configBasedir`, `pluginFunctions` | Removed and reported with the CLI or Node API option to use instead, or why there is no equivalent. |
| `overrides`, `ignoreFiles`, `languageOptions`, `defaultSeverity`, `referenceFiles`, `$import`, linter options and inert keys | Preserved when valid. Invalid shapes and unknown keys are removed and reported. |
| `$schema` pointing at a Stylelint schema | Updated to the Oxstyle schema and reported as `adapted`. |
| JSONC comments and formatting | Preserved outside changed entries when practical; unchanged configs round-trip unchanged. |

After migration, every report still needs a decision from you. Removed rules and plugins are not silently replaced. A migration with only automatic adaptations (`adapted` diagnostics) exits `0`. A migration that removed unsupported entries or kept an item that needs review exits `2`, whether or not it wrote to stdout or `--migrate-output`. Fatal failures exit `1`, bad command-line usage exits `64`, and unreadable or invalid config files exit `78`.

Migrated configs are ordinary Oxstyle configs: write the output next to the project as `.oxstylerc.json` or `.oxstylerc.jsonc` (or point `--config` at it), then lint a file to confirm the effective configuration.

## What carries over

- Rule names and options, including `stylelint-scss`, `stylelint-less`, `stylelint-order` and `@stylistic/stylelint-plugin` namespaces.
- Configuration objects: `rules`, `extends`, `overrides`, `ignoreFiles`, `defaultSeverity`, `languageOptions`, `referenceFiles`, `$import` and the linter options.
- `stylelint-disable*` comments, including rule lists, `--` descriptions and the `report*Disables` checks.
- `.stylelintignore` as a fallback when `.oxstyleignore` is absent.
- Built-in formatters `agent`, `compact`, `github`, `gitlab`, `json`, `string`, `tap`,
  `unix` and `verbose`.
- CLI behavior such as reports on stderr, exit codes and `--stdin --fix` writing fixed code to stdout.

## Migration steps

### 1. Install Oxstyle

```sh
npm install --save-dev oxstyle
```

Keep Stylelint installed while you compare results, then remove it once the switch is complete. The npm package is ESM-only and supports Node.js `^22.22.2 || ^24.15.0 || >=26.0.0`, matching Stylelint 18.

### 2. Move the configuration file

Oxstyle discovers only these names, walking up from each linted file:

1. `.oxstylerc.json`
2. `.oxstylerc.jsonc`
3. `oxstyle.config.ts`
4. `oxstyle.config.mts`

Run `npx oxstyle --migrate <stylelint-config> --migrate-output .oxstylerc.json` (or `.oxstylerc.jsonc`) to convert it, or rename `.stylelintrc.json`/`.stylelintrc.jsonc` to `.oxstylerc.json`/`.oxstylerc.jsonc` (JSONC comments and trailing commas are supported) and move a `stylelint.config.*` module to `oxstyle.config.ts` or `oxstyle.config.mts`. Stylelint config names, `package.json` `stylelint` fields and YAML configs are not discovered.

You can also keep the file where it is and pass it explicitly:

```sh
npx oxstyle "src/**/*.css" --config stylelint.config.mjs
```

`--config` accepts JSON, JSONC, JavaScript (`.js`, `.cjs`, `.mjs`) and TypeScript (`.ts`, `.cts`, `.mts`) files. JS and TS config files export the config object as their default export (ESM) or `module.exports` (CommonJS), and are evaluated through Node.js. TypeScript configs use Node.js native type stripping.

If your project has a preferred `stylelint` script, replace the command:

```json
{
  "scripts": {
    "lint:css": "oxstyle \"**/*.{css,scss,less}\"",
    "lint:css:fix": "oxstyle \"**/*.{css,scss,less}\" --fix"
  }
}
```

### 3. Update plugin entries

The rule packs teams normally install as Stylelint plugins are compiled into Oxstyle:

- `stylelint-scss` (`scss/` rules)
- `stylelint-less` (`less/` rules)
- `stylelint-order` (`order/` rules)
- `@stylistic/stylelint-plugin` (`@stylistic/` rules)

`plugins` entries for those packages are accepted. Existing Stylelint JavaScript plugins are not executed: other plugin entries produce a non-fatal warning naming the ignored entry and explaining that its rules are unavailable. If the config also enables rules from such a plugin, those rule names are reported as unknown rules with a hint that JavaScript plugin rules are not executed. Port the rules you still need to the [native JavaScript plugin API](/guide/javascript-plugins) and load them with oxstyle's separate `jsPlugins` key; otherwise remove those rule names or keep that part of the setup on Stylelint.

### 4. Move options that are not config properties

Stylelint allows some linter options in config files. In Oxstyle, these keys are accepted with a warning and ignored when written in a config file:

- `ignorePath`
- `disableDefaultIgnores`
- `globbyOptions`
- `processors`
- `codeFilename`
- `configBasedir`
- `pluginFunctions`

Use the equivalent CLI flag, Node API option or LSP setting where one exists. For example:

```sh
npx oxstyle "src/**/*.css" --custom-syntax scss --ignore-path .stylelintignore
```

There is no Oxstyle equivalent for `processors` or `pluginFunctions`; those keys are ignored with a warning when present in a config file. `codeFilename`, `globbyOptions` and `ignorePath` belong on the Node API or CLI instead.

`customSyntax` is supported in config files with the built-in syntax names listed under [Syntaxes](/guide/syntaxes). JavaScript custom syntax modules are not executed (D2).

`cacheLocation`, `cacheStrategy`, `color` and `quietDeprecationWarnings` are also accepted in config files for compatibility but only work as CLI/Node API/linter options. See the [Config file reference](/guide/config-reference#stylelint-keys) for the full list.

### 5. Update ignore files and comments (optional)

- Rename `.stylelintignore` to `.oxstyleignore` if you want the Oxstyle name; leaving `.stylelintignore` works as a fallback.
- Keep `stylelint-disable*` comments, or rename them to `oxstyle-disable*`. Both prefixes are accepted at the same time unless `configurationComment` is set.
- Oxstyle writes `.oxstylecache` by default. Pass `--cache-location .stylelintcache` if an existing workflow expects the Stylelint filename.

### 6. Compare output

Run both linters on a representative tree:

```sh
npx oxstyle "src/**/*.css" --formatter json --output-file oxstyle.json
```

Compare rule findings, positions and fixes. For supported rules, behavior follows the pinned Stylelint test suites used by Oxstyle's conformance suite. If a finding differs, check the rule page in the [rules reference](/rules/) for known differences.

### 7. Replace editor and CI integrations

- Point editor extensions at Oxstyle (`oxstyle --lsp`) instead of the Stylelint language server. See [Editor setup](/guide/editors).
- Update CI commands to `npx oxstyle ...` or the standalone binary.
- Update pre-commit/lint-staged commands to run `oxstyle --fix`.

## What is not supported

| Stylelint feature | In Oxstyle |
| --- | --- |
| Existing Stylelint JavaScript plugins | Not executed. Built-in plugin namespaces work; other `plugins` entries produce a non-fatal warning naming the entry and its unavailable rules. Port to `jsPlugins` native plugins for new rules. |
| Native oxstyle JS plugins | Supported through `jsPlugins` and `oxstyle/plugin`; synchronous, single-file rules over read-only model views. |
| JavaScript custom syntax modules | Not loaded. Built-in syntaxes are available through `--custom-syntax`, `customSyntax` and `lang`; `postcss-html` overrides are unnecessary because embedded styles are native. |
| Processors | Ignored with a config warning. |

## Node API differences

The `oxstyle` package exposes a Stylelint-compatible ESM API with `lint`, `resolveConfig`, `defineConfig` and `formatters` as named exports and a default export object. Import from `"oxstyle"` instead of `"stylelint"`:

```js
import oxstyle from "oxstyle";

const result = await oxstyle.lint({
  code: "a { color: #ffffff; }",
  config: { rules: { "color-hex-length": "short" } },
  fix: true,
});
```

The package includes TypeScript declarations and `configuration_schema.json` for JSON editor completion.

## Running both linters

If your setup depends on a JavaScript plugin or custom syntax module, run Oxstyle for the rest of the rules while keeping Stylelint for the unsupported cases. Disable overlapping rules in one of the configs (for example by setting them to `null` in the Oxstyle config) so the same problem is not reported twice, and narrow the file globs for each linter as needed. Once those files no longer depend on plugin-only behavior, switch them over.
