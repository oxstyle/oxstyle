---
title: Config file reference
description: Every supported configuration key, option shape and compatibility behavior
outline: deep
---

# Config file reference

Oxstyle accepts Stylelint-shaped configuration in JSON, JSONC, JavaScript and TypeScript files. This page lists the supported keys, value shapes, defaults and compatibility behavior.

For discovery rules and examples, see [Configuration](/guide/configuration) and [Nested configs](/guide/nested-configs).

## Config file formats

| Format | Discovered name | Loaded by |
| --- | --- | --- |
| JSON | `.oxstylerc.json` | Native parser |
| JSONC | `.oxstylerc.jsonc` | Native parser with comments and trailing commas |
| TypeScript | `oxstyle.config.ts`, `oxstyle.config.mts` | Node.js with native type stripping |
| JavaScript / TypeScript (`--config`) | `--config` accepts `.js`, `.cjs`, `.mjs`, `.ts`, `.cts`, `.mts` | Node.js |

Discovered names are checked in that order within each directory, walking up from the linted file. Empty and `null` JSON files are skipped; an invalid non-empty file stops discovery so the error is reported. Pass `--no-nested-config` to skip per-file nested discovery and use the working-directory config (or `--config`) for every input.

JavaScript and TypeScript configs must export the config object as their default export (ESM) or `module.exports` (CommonJS). They require a Node.js runtime and are evaluated by invoking `node` from `PATH`. If Node.js cannot be started, the configuration error says the file requires Node.js and suggests installing Node.js or using a `.oxstylerc.json`/`.oxstylerc.jsonc` config.

## Top-level keys

| Key | Type | Default | Description |
| --- | --- | --- | --- |
| `extends` | string, object, or array | none | Configurations to apply before this config. |
| `plugins` | string or string[] | none | Stylelint plugin entries. Built-in plugins are accepted; other entries warn and are ignored. |
| `jsPlugins` | string or string[] | none | Native oxstyle JavaScript plugin modules. Relative paths resolve against the config directory; arrays merge across `extends` and overrides replace the base list. |
| `ignoreFiles` | string or string[] | none | Glob patterns relative to the config directory; matched files are skipped. |
| `rules` | object | none | Rule settings keyed by rule name. |
| `defaultSeverity` | `"error"` or `"warning"` | `"error"` | Severity for rules without their own `severity`. |
| `overrides` | array | none | File-specific configuration overrides. |
| `customSyntax` | built-in syntax name | extension detection | Syntax used to parse every file: `css`, `postcss`, `postcss-safe-parser`, `scss`, `postcss-scss`, `sass`, `sugarss`, `postcss-sass`, `less` or `postcss-less`. CLI/API `customSyntax` takes precedence. |
| `languageOptions` | object | none | Custom syntax definitions and directionality. |
| `cssInJs` | `{ callees: string \| string[] }` | none | Opt-in CSS-in-JS extraction from `.js`, `.jsx`, `.ts` and `.tsx` tagged templates. |
| `referenceFiles` | string, string[], object, or array of those | none | Files whose declarations and values rules read as reference information, resolved relative to the config directory. |
| `projectAnalysis` | boolean | `false` | Opt-in Oxstyle extension: follow local `@use`, `@forward` and `@import` dependencies as reference information. |
| `$import` | string or string[] | none | Additional config files to merge before this config. |
| `$schema` | string | none | Editor schema URL; ignored at runtime. |
| `validate` | boolean | `true` | Validate rule names and rule options while resolving config. |

### Linter options in config

| Key | Type | Default | Description |
| --- | --- | --- | --- |
| `ignoreDisables` | boolean | `false` | Ignore disable comments and report suppressed problems. |
| `reportNeedlessDisables` | `DisableSettings` | off | Report disable comments that suppress nothing. |
| `reportInvalidScopeDisables` | `DisableSettings` | off | Report disable comments for rules not listed in the config. |
| `reportDescriptionlessDisables` | `DisableSettings` | off | Report disable comments without a `-- description`. |
| `reportUnscopedDisables` | `DisableSettings` | off | Report disable comments not scoped to a rule. |
| `configurationComment` | string | `oxstyle` and `stylelint` | Prefix for configuration comments. Custom values replace the built-in `oxstyle` and `stylelint` pair. |
| `quiet` | boolean | `false` | Report only problems with `error` severity. |
| `fix` | boolean | `false` | Apply safe fixes in strict mode. Suggestion fixes require CLI `--fix-suggestions` or Node API `fixSuggestions: true`. |
| `computeEditInfo` | boolean | `false` | Attach edit info to fixable warnings when not fixing. |
| `projectAnalysis` | boolean | `false` | Follow local stylesheet imports as reference sources for cross-file rules. Opt-in Oxstyle extension. |
| `formatter` | string | CLI: `"string"`; Node API: `"json"` | Built-in formatter name. |
| `maxWarnings` | non-negative integer | none | Warning limit recorded by the Node API and run result. The CLI's exit gate is controlled by `--max-warnings`. |
| `allowEmptyInput` | boolean | `false` | Succeed when the input matches no files. |
| `cache` | boolean | `false` | Reuse results from the cache file. |

Config `fix: true` only enables safe fixing, matching Stylelint. To opt into suggestion fixes, keep `fix: true` (or omit it) in the config and pass the CLI flag or Node API option explicitly:

```sh
# .oxstylerc.json: { "fix": true, "rules": { ... } }
npx oxstyle "src/**/*.css" --fix-suggestions
```

```js
await lint({ files: "src/**/*.css", configFile: ".oxstylerc.json", fixSuggestions: true });
```

Suggestion fixes apply only while fixing, may change behavior, and are rejected when combined with Node API `fix: false`. `--compute-edit-info` / `computeEditInfo` is ignored while fixing, as with `--fix`.

The `report*Disables` options accept these shapes:

```ts
type DisableSettings =
  | boolean
  | { except?: string | Array<string | RegExp>; severity?: "error" | "warning" }
  | [enabled: boolean]
  | [enabled: boolean, options: { except?: string | Array<string | RegExp>; severity?: "error" | "warning" }];
```

With reporting enabled, `except` excludes matching rules from the report. With the tuple form `[false, { except }]`, reporting is enabled only for the rules matched by `except`.

The report `severity` overrides `defaultSeverity` for that check; without it the config's `defaultSeverity` applies, then `error`. On the CLI, `--report-disable-severity error|warning` overrides the severity of every enabled report check for that run while keeping each configured `enabled` state and `except` list. It does not enable a check on its own, and a CLI `--report-*` flag still replaces that check's configured setting as a whole. See [Disable report severity](/guide/cli#disable-report-severity).

## Rule settings

Each entry in `rules` maps a rule name to its setting:

| Shape | Meaning |
| --- | --- |
| `null` (or `[null, ...]`) | Turn the rule off. The key stays configured for disable-comment scope checks. |
| `true` | Enable the rule with its default primary option. |
| primary value | Enable the rule with that primary option. |
| `[primary, secondary]` | Enable the rule with a primary option and a secondary options object. |

`false` is not a way to disable a rule; it is rejected with an error pointing to `null`.

Primary options are rule-specific and documented on every page in the [rules reference](/rules/). The secondary object accepts:

| Option | Type | Description |
| --- | --- | --- |
| `severity` | `"error"` or `"warning"` | Overrides `defaultSeverity` for this rule. |
| `message` | string or object | Custom diagnostic message, either one string or a map of message keys. |
| `url` | string | Documentation URL attached to warnings from this rule. |
| `reportDisables` | boolean | Report disable comments that suppress this rule. |
| `disableFix` | boolean | Report problems but skip fixes for this rule. |

Rule-specific secondary options are listed on the rule page and can be combined with the universal options above.

```json
{
  "rules": {
    "block-no-empty": true,
    "color-hex-length": ["short", { "severity": "warning", "message": "Use short hex colors" }],
    "color-named": null
  }
}
```

Rule names and options are validated by default. Set `validate: false` in the config to skip rule validation, or pass `--no-validate` on the CLI to print config issues and continue. Unknown config properties are still reported.

## `extends`

`extends` applies one or more configurations before the current config. Accepted entries:

- A built-in preset name.
- A relative path to a JSON, JSONC, JavaScript or TypeScript config file. Path-like values start with `./` or `../` (or are absolute), resolve against the config directory (or `--config-basedir`), and must include the filename and extension.
- A package name resolved from `node_modules` directories above the config file or the working directory.
- An inline config object.

The value can be a string, an object or an array of those. Entries merge in order; later entries and the containing config win, and rules merge per rule name.

Built-in presets:

| Preset | Shorthand aliases |
| --- | --- |
| `stylelint-config-recommended` | `oxstyle:recommended`, `stylelint:recommended` |
| `stylelint-config-standard` | `oxstyle:standard`, `stylelint:standard` |
| `stylelint-config-modern` | `oxstyle:modern`, `stylelint:modern` |
| `stylelint-config-recommended-scss` | none |
| `stylelint-config-standard-scss` | none |
| `stylelint-config-recommended-less` | none |
| `stylelint-config-standard-less` | none |
| `oxstyle:tailwind` | none |

Missing packages and circular `extends` chains are configuration errors.

## `overrides`

`overrides` applies extra settings to files matching a glob:

```json
{
  "overrides": [
    {
      "name": "scss variables",
      "files": ["**/*.scss"],
      "rules": {
        "scss/dollar-variable-pattern": "^[a-z][a-zA-Z0-9]+$"
      }
    }
  ]
}
```

| Property | Required | Description |
| --- | --- | --- |
| `files` | yes | Glob or array of globs relative to the config directory. At least one non-negated glob is required. Overrides inherited through `extends` are matched against the root config's directory. |
| `name` | no | Label for tooling; has no lint effect. |
| `rules` | no | Rules merged over the base config for matching files. |
| `extends` | no | Configurations applied before this override's own fields. |
| `customSyntax` | no | Replaces the syntax used to parse matching files. |
| `ignoreFiles` | no | Replaces the base `ignoreFiles` for matching files. |
| `languageOptions` | no | Merges syntax additions into the base `languageOptions` for matching files. |
| `cssInJs` | no | Replaces the base CSS-in-JS extraction settings for matching files. |
| `referenceFiles` | no | Replaces reference files for matching files. |
| `plugins` | no | Built-in plugin entries accepted as in the base config. |
| `jsPlugins` | no | Replaces the base native JavaScript plugin list for matching files. |
| `defaultSeverity` | no | Severity override for matching files. |
| linter options | no | Per-file options such as `quiet`, `fix`, `ignoreDisables` and `report*Disables`. |

An override requires at least one non-negated glob in `files`, and at most 64 overrides are supported per config. Report-level options such as `formatter`, `maxWarnings`, `allowEmptyInput` and `cache` are ignored inside overrides.

## `ignoreFiles`

A string or array of gitignore-style patterns. Relative patterns resolve against the config directory (or `--config-basedir`). Files matching the effective config's `ignoreFiles` are skipped. See [Ignore files](/guide/ignore-files).

## `jsPlugins`

`jsPlugins` loads native oxstyle JavaScript plugins. It is an oxstyle extension, separate from Stylelint's `plugins` key, and Node.js starts only when it is present.

```json
{
  "jsPlugins": ["./tools/acme-style.mjs"],
  "rules": {
    "acme-style/color-no-hex": [true, { "severity": "warning" }]
  }
}
```

The value is a non-empty string or an array of non-empty strings. Path-like entries (`./`, `../` or absolute) resolve against the configuration directory or `configBasedir`; bare package names resolve from `node_modules` above the configuration directory and working directory. `extends` concatenates lists and matching overrides replace the base list when they set `jsPlugins`. Plugin rule names participate in `rules` validation, option validation, disable comments, `quiet`, `disableFix`, `ignoreFiles`, fixes and cache keys. The cache key includes each plugin module's path and content fingerprint.

See [JavaScript plugins](/guide/javascript-plugins) for the author API, view projections and capability matrix. Existing Stylelint JS plugins, PostCSS custom syntax modules, processors, JS custom parsers, async rules and multi-file or type-aware plugins are not supported.

## `customSyntax`

A built-in syntax name used instead of extension detection for every linted file: `css`, `postcss`, `postcss-safe-parser`, `scss`, `postcss-scss`, `sass`, `sugarss`, `postcss-sass`, `less` or `postcss-less`. It can be set at the root, inside an override, or through the `customSyntax` linter option; the linter option wins over the config. JavaScript custom syntax modules are not supported (D2). An unsupported name reports the supported built-in names and a remediation; for `postcss-html`, remove the override and rely on native embedded-style support for HTML, Vue, Svelte and Astro files.

## `cssInJs`

Opt-in extraction of CSS from tagged template literals in `.js`, `.jsx`, `.ts` and `.tsx` files. The configuration key is an oxstyle extension and is absent by default, so script files are not treated as stylesheets unless enabled.

```json
{
  "cssInJs": {
    "callees": ["css", "keyframes", "createGlobalStyle", "styled", "styled.*"]
  },
  "rules": {
    "color-no-hex": true
  }
}
```

`callees` accepts a string or array of strings. Each pattern is a dot-separated chain matched statically against identifier and non-computed member-access tags: literal segments match exactly, and `*` as a whole segment matches exactly one segment (`styled.*` matches `styled.button`, not `styled` or `styled.div.attrs`). A call-wrapped tag such as `styled(Button)` matches the callee chain of the call (`styled`). Computed access, imports and runtime values are not resolved. Each matching template's raw quasi text is parsed as a CSS fragment using the Rust parser; `${...}` expressions become opaque placeholders whose spans are never edited, and diagnostics, fixes and edit info map to the original JS/TS file. See [Syntaxes & embedded styles](/guide/syntaxes#css-in-js-templates).

## `languageOptions`

```json
{
  "languageOptions": {
    "syntax": {
      "atRules": {
        "custom-at-rule": {
          "comment": "Custom at-rule",
          "prelude": "<custom-syntax>",
          "descriptors": {
            "name": "<custom-ident>"
          }
        }
      },
      "cssWideKeywords": ["custom-keyword"],
      "properties": {
        "custom-property": "<length>"
      },
      "types": {
        "custom-type": "<length>"
      },
      "units": {
        "length": ["rpx"]
      }
    },
    "directionality": {
      "block": "top-to-bottom",
      "inline": "left-to-right"
    }
  }
}
```

- `syntax.atRules` defines custom at-rules. Each entry accepts `comment` (documentation only), `prelude` grammar and a `descriptors` map of descriptor names to grammars. Keys are matched case-insensitively with a leading `@` stripped.
- `syntax.cssWideKeywords` adds CSS-wide keywords.
- `syntax.properties` defines property names and grammars. A grammar starting with `|` extends the default grammar.
- `syntax.types` accepts custom value type definitions.
- Value, property, prelude and descriptor grammars use CSS Value Definition Syntax; malformed definitions are configuration errors.
- `syntax.units` maps unit categories to one or more custom units.
- `directionality.block` accepts `"top-to-bottom"`, `"bottom-to-top"`, `"left-to-right"` or `"right-to-left"`.
- `directionality.inline` accepts `"left-to-right"` or `"right-to-left"`.

Keys of `atRules`, `cssWideKeywords`, `properties` and `units` are lower-cased on load; `types` are kept as written. Unknown keys and wrong value types are errors reported at their exact nested path (for example `languageOptions.syntax.atRules.theme.prelude` or `languageOptions.directionality`) with project-style messages instead of raw deserializer wording. Across `extends` and overrides, `languageOptions.syntax` additions merge over the base definitions, with later entries winning on the same key; `directionality` keeps its base fields unless overridden. This lets project-specific additions extend a preset such as `oxstyle:tailwind` without dropping its syntax.

Built-in rules consume custom at-rule names, CSS-wide keywords, custom property grammars, custom units, types, at-rule preludes, descriptors and directionality through `languageOptions`.

## `referenceFiles`

Reference files whose declarations and values rules read as reference information. The value can be a path, an array of paths, an object with a `files` property, or an array mixing paths and objects. Each object accepts `files`, an optional built-in `customSyntax` (including `postcss-html`), and an optional `loader` (`postcss-import`).

```json
{
  "referenceFiles": "tokens.scss"
}
```

```json
{
  "referenceFiles": {
    "files": ["tokens.scss", "theme.scss"],
    "customSyntax": "postcss-scss",
    "loader": "postcss-import"
  }
}
```

```json
{
  "referenceFiles": [
    "tokens.css",
    { "files": ["templates/**/*.html"], "customSyntax": "postcss-html" }
  ]
}
```

Relative paths resolve against the config directory (or `--config-basedir`). The rules `no-unknown-animations`, `no-unknown-custom-media`, `no-unknown-custom-properties`, `custom-property-no-missing-var-function`, `declaration-property-value-no-unknown` and `value-type-custom-property-required-list` read declarations from these files.

## `projectAnalysis`

An opt-in Oxstyle extension (not a Stylelint option). When `true`, local stylesheet dependencies reached through `@use`, `@forward` and `@import` are added to the same reference model as `referenceFiles` for each linted file. Off by default so default behaviour stays Stylelint-compatible.

```json
{
  "projectAnalysis": true,
  "rules": {
    "no-unknown-custom-properties": true
  }
}
```

Dependencies resolve relative to the importing file, with partial (`_partial.scss`) and directory index (`index.scss`) resolution. URL, package and built-in module imports are ignored; no network access is performed. Cycles, missing imports, recursion and total graph size are bounded and do not fail a run. See [Project analysis](/guide/project-analysis) for resolution rules, cache invalidation, supported rules and limitations.

## `$import`

`$import` loads additional config files before the containing file:

```json
{
  "$import": ["./base.json", "./rules.jsonc"],
  "rules": {
    "color-hex-length": "short"
  }
}
```

Paths resolve relative to the containing config file. Imported objects merge deeply, arrays concatenate, and the containing file is applied last. Imported files are evaluated with the same JSON/JSONC/JS/TS loaders and must be config objects; empty or `null` imported files are errors. Cycles are configuration errors.

## `plugins`

`plugins` accepts the built-in plugin package names in their common forms:

- `stylelint-order`
- `stylelint-scss`
- `stylelint-less`
- `@stylistic/stylelint-plugin`

Names with `node_modules/` path prefixes, Windows separators or an `index.js` suffix are also accepted. The plugin rules are already built into Oxstyle, so these entries only validate compatibility.

Any other entry in `plugins` produces a warning naming the ignored plugin entry and explaining that its rules are unavailable because JavaScript plugins are not executed. Rules from an ignored plugin are then reported as unknown rules, with a hint that JavaScript plugin rules are not executed. The warning is non-fatal. See [Built-in plugins](/guide/plugins).

## Stylelint keys

Some Stylelint configuration properties are accepted for compatibility but do not affect results in Oxstyle.

| Keys | Behavior |
| --- | --- |
| `$schema`, `cacheLocation`, `cacheStrategy`, `color`, `quietDeprecationWarnings` | Accepted silently. `$schema` is an editor hint; the others are linter options and are ignored in a config file. Use the CLI or Node API options for `cacheLocation` and `cacheStrategy`. |
| `codeFilename`, `configBasedir`, `disableDefaultIgnores`, `globbyOptions`, `ignorePath`, `pluginFunctions`, `processors` | Accepted with a config warning and ignored. Use the corresponding CLI flag, Node API option or editor setting where available. |
| Any other unknown key | Configuration error: `Unknown config property`. |

## Error reporting

Configuration files produce structured native diagnostics with a stable code, severity (`error`, `warning` or `note`), optional location (config file path and JSON path, without invented source positions), summary, optional detail and optional remediation (help text, runnable command or documentation link). Issues carry a path such as `rules.color-hex-length`, `languageOptions.syntax.atRules.theme.prelude` or `overrides[0].files`. With validation enabled, an error issue aborts the CLI run with exit code `78` and prints a message like:

```text
oxstyle: .oxstylerc.json: config error: rules.color-hex-length: ...
  help: ...
  docs: ...
```

Warnings do not stop the run. Pass `--no-validate` to print config issues to stderr and continue linting instead of aborting; configuration loading and parse failures still exit with code `78`. Setting `validate: false` in the config file skips rule-name and rule-option validation only; other config errors still abort with validation enabled. With `--formatter json`, warning-level config issues are carried in each result's `invalidOptionWarnings` instead of being printed as extra lines that would corrupt stderr JSON; `--silent` suppresses config warning and notice output while preserving exit codes. The Node API uses the same warning/error semantics: warning-only config issues populate `invalidOptionWarnings` (including the config file path when known) without setting `errored: true`.

## Schema

The npm package ships `configuration_schema.json`. Point JSON configs at it for editor completion and validation:

```json
{
  "$schema": "./node_modules/oxstyle/configuration_schema.json",
  "extends": ["stylelint-config-standard"],
  "rules": {
    "color-hex-length": "short"
  }
}
```

`defineConfig` from `oxstyle` preserves inferred types in TypeScript config files:

```ts
import { defineConfig } from "oxstyle";

export default defineConfig({
  extends: ["stylelint-config-standard"],
  rules: {
    "color-hex-length": "short",
  },
});
```
