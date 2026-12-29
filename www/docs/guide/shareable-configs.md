---
title: Shareable config compatibility
description: Tested outcomes for common Stylelint shareable config packages and built-in presets
outline: deep
---

# Shareable config compatibility

Sharing a config shape is not enough to claim a Stylelint package works: JSON and JavaScript packages resolve differently, and a config can load successfully while its custom syntax names or plugin rules fail at lint time.

This page records the audited boundary for the common config packages and the built-in presets. The audit was run on 2026-12-29 against Oxstyle 0.3.0 and Stylelint 18.3.0 with the package versions listed below. Each case has a pinned fixture under `crates/oxstyle_cli/tests/fixtures/config-compatibility/` that carries the package version, peer ranges and captured config entry, plus a lint input. The fixtures are copied into a temporary `node_modules` by the tests, so the checks run offline and add no runtime dependencies to Oxstyle.

```sh
# All matrix cases; Node is needed for the JavaScript package fixtures.
cargo test --locked -p oxstyle_cli --test config_compatibility

# One matrix row (replace with the test name from the table).
cargo test --locked -p oxstyle_cli --test config_compatibility <test-name>

# Built-in preset cases; the test removes Node from PATH.
cargo test --locked -p oxstyle_cli --test config_compatibility builtin_standard_scss_and_less_presets_work_without_node
```

## Outcomes

- **`works-without-node`** — a JSON config resolves and lints the fixture with no Node.js on `PATH`.
- **`works-with-node`** — the package entry is a JavaScript module, so loading it requires Node.js, and the lint result is verified.
- **`partial-custom-syntax`** — the config module resolves through Node.js, but validation rejects an unsupported `customSyntax` name or module.
- **`unsupported-postcss`** — the config depends on PostCSS custom syntax modules, processors, or JavaScript plugin rules that Oxstyle does not execute. This bucket also records the stale `stylelint-config-prettier` reference, whose failure is obsolete rules rather than PostCSS.

## Tested matrix

Fixture paths are relative to `crates/oxstyle_cli/tests/fixtures/config-compatibility/`. Test names refer to [`crates/oxstyle_cli/tests/config_compatibility.rs`](https://github.com/oxstyle/oxstyle/blob/main/crates/oxstyle_cli/tests/config_compatibility.rs).

| Package or preset | Version | Peer range | Outcome | Fixture and test | Observed result |
| --- | --- | --- | --- | --- | --- |
| Built-in `stylelint-config-standard` | Oxstyle built-in preset | n/a | `works-without-node` | `cases/builtin-standard` · `builtin_standard_scss_and_less_presets_work_without_node` | One `color-hex-length` warning; exits `2` with Node absent from `PATH`. |
| Built-in `stylelint-config-standard-scss` | Oxstyle built-in preset | n/a | `works-without-node` | `cases/builtin-standard-scss` · `builtin_standard_scss_and_less_presets_work_without_node` | `scss/dollar-variable-pattern` and `color-hex-length` warnings; exits `2` with Node absent. |
| Built-in `stylelint-config-standard-less` | Oxstyle built-in preset | n/a | `works-without-node` | `cases/builtin-standard-less` · `builtin_standard_scss_and_less_presets_work_without_node` | `less/no-duplicate-variables` and `color-hex-length` warnings; exits `2` with Node absent. |
| `@stylistic/stylelint-config` | `6.1.0` | `stylelint ^18.0.0` | `works-with-node` | `cases/stylistic-stylelint-config` · `stylistic_stylelint_config_works_through_node`, `stylistic_stylelint_config_scss_and_less_differ_from_stylelint` | CSS: six `@stylistic/*` warnings match Stylelint 18.3; without Node it fails with `Cannot start Node.js`. SCSS/Less have a documented duplicate-warning difference below. |
| `stylelint-prettier` | `5.1.0` | `prettier >=3.0.0`, `stylelint >=16.0.0` | `unsupported-postcss` | `cases/stylelint-prettier` · `stylelint_prettier_fails_on_unexecuted_plugin_rule` | Loads through Node, then exits `78`: `prettier/prettier` is an unknown rule and the `plugins` entry is ignored with a warning. See [plugins and processors](#unsupported-plugins-and-processors). |
| `stylelint-config-html` | `2.0.0` | `postcss-html ^2.0.0`, `stylelint >=16.0.0` | `partial-custom-syntax` | `cases/stylelint-config-html` · `stylelint_config_html_reports_unsupported_postcss_html_syntax` | Loads through Node, then fails validation with six `Unsupported customSyntax: postcss-html` errors (exit `78`). See [custom syntax packages](#partial-custom-syntax-packages). |
| `stylelint-config-recommended-vue` | `2.0.0` | `postcss-html ^2.0.0`, `stylelint >=16.0.0`, `stylelint-config-html >=2.0.0`, `stylelint-config-recommended >=14.0.0`, `stylelint-config-recommended-scss >=14.0.0` (optional) | `partial-custom-syntax` | `cases/stylelint-config-recommended-vue` · `stylelint_config_recommended_vue_reports_unsupported_postcss_html_syntax` | Loads through Node; extends `stylelint-config-html`, so validation fails with the same six `Unsupported customSyntax: postcss-html` errors (exit `78`). See [custom syntax packages](#partial-custom-syntax-packages). |
| `stylelint-config-prettier` (stale) | `9.0.5` | `stylelint >= 11.x < 15` | `unsupported-postcss` | `cases/stylelint-config-prettier` · `stale_stylelint_config_prettier_is_rejected_like_stylelint_18` | Stale reference. Loads through Node, then exits `78` with 73 `Unknown rule` errors for legacy rules removed from Stylelint 16+; Stylelint 18.3 rejects the same names. See [stale package](#stale-stylelint-config-prettier). |

## Built-in presets

`stylelint-config-standard`, `stylelint-config-standard-scss` and `stylelint-config-standard-less` are recognized as built-in presets before package resolution. Extending those names from `.oxstylerc.json` or `.oxstylerc.jsonc` needs no Node.js and does not read an installed copy from `node_modules`. The same applies to the other built-in preset names listed in the [config file reference](/guide/config-reference#extends).

## `@stylistic/stylelint-config`

The package entry is an ES module, so extending it requires Node.js. Its rules use the built-in `@stylistic/stylelint-plugin` rule namespace; CSS fixtures produce the same six warnings, positions and messages as Stylelint 18.3.

On `.scss` and `.less` files the package configures both the base `@stylistic/*` rules and its `@stylistic/scss/*` or `@stylistic/less/*` override rules. Oxstyle maps the scoped names to the built-in stylistic rules but currently runs both configured copies, producing 12 warnings where Stylelint reports the six scoped warnings. The difference is pinned by `stylistic_stylelint_config_scss_and_less_differ_from_stylelint`.

## Partial custom syntax packages

`stylelint-config-html` only sets `customSyntax: "postcss-html"` in six file overrides. `stylelint-config-recommended-vue` extends `stylelint-config-recommended` and `stylelint-config-html` and adds Vue-specific rule options. Both packages resolve through Node.js, but their configs fail validation because Oxstyle does not load PostCSS custom syntax modules and `postcss-html` is not one of the built-in custom syntax names.

Oxstyle already extracts and lints `<style>` blocks and inline `style` attributes in `.html`, `.htm`, `.xhtml`, `.vue`, `.svelte` and `.astro` files by extension. See [Syntaxes and embedded styles](/guide/syntaxes). If a migration uses `stylelint-config-html` or `stylelint-config-recommended-vue` only to enable `postcss-html`, remove that `extends` entry and rely on the native embedded-style support or copy the individual rule settings into your Oxstyle config. The package configs themselves cannot be extended as-is.

## Unsupported plugins and processors

`stylelint-prettier` runs Prettier through the JavaScript rule `prettier/prettier`. The config entry resolves through Node.js, but Oxstyle does not execute JavaScript plugin rules: the `plugins` field warns and is ignored, and the rule is rejected with `Unknown rule prettier/prettier`. Run Prettier as its own tool and use Oxstyle's built-in rules (including the `@stylistic/` rules) for CSS formatting checks. The same boundary applies to other JavaScript plugins, custom syntax modules and Stylelint processors as described in [Built-in plugins](/guide/plugins) and [From Stylelint](/guide/migration-from-stylelint).

## Stale `stylelint-config-prettier`

`stylelint-config-prettier@9.0.5` is a stale reference: its peer range stops at Stylelint 14 and its rules only set legacy core stylistic rule names to `null`. Those rule names were removed from Stylelint core; Stylelint 18.3 reports 73 unknown-rule errors and Oxstyle rejects the same config during validation. Do not use it with Stylelint 18 or Oxstyle. If you need to stop conflicting formatting rules, use the built-in presets and `@stylistic/` rules instead.
