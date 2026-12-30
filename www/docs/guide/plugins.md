---
title: Built-in plugins
description: Stylelint rule packs compiled into Oxstyle
outline: deep
---

# Built-in plugins

Oxstyle includes the rule namespaces teams normally install as Stylelint plugins. They are compiled into the binary and need no JavaScript dependencies at lint time.

## Included rule packs

| Namespace | Rules | Source |
| --- | ---: | --- |
| Standard | 153 | Stylelint core rules |
| `scss/` | 71 | `stylelint-scss` |
| `@stylistic/` | 86 | `@stylistic/stylelint-plugin` |
| `less/` | 6 | `stylelint-less` |
| `order/` | 4 | `stylelint-order` |

Rule names match the upstream plugins. Browse the full list, grouped by namespace, in the [rules reference](/rules/).

## Configuring plugin rules

Use plugin rule names like standard rules:

```json
{
  "extends": ["stylelint-config-standard"],
  "rules": {
    "scss/dollar-variable-pattern": "^[a-z][a-zA-Z0-9]+$",
    "order/properties-order": ["position", "display", "margin", "padding"],
    "@stylistic/declaration-colon-space-after": "always"
  }
}
```

The `plugins` field accepts the built-in plugin names in all common path forms:

- `stylelint-order`
- `stylelint-scss`
- `stylelint-less`
- `@stylistic/stylelint-plugin`

Including `node_modules/...` path variants or `index.js` suffixes for those packages is also accepted. They are already compiled in, so these entries are accepted for compatibility and not loaded at runtime.

## What is not supported

Existing Stylelint JavaScript plugins are not executed. Any other entry in `plugins` produces a non-fatal warning that names the ignored plugin entry and explains that its rules are unavailable. If the config also enables rules from that plugin, those rules are reported as unknown rules with a hint that JavaScript plugin rules are not executed. The same applies to JavaScript custom syntax modules and Stylelint processors.

If your config depends on a third-party Stylelint JavaScript plugin, port its rules to the [native JavaScript plugin API](/guide/javascript-plugins), keep that rule in Stylelint while you migrate, or run both linters while you replace the plugin with built-in rules. Native oxstyle plugins are loaded through the separate `jsPlugins` key.

## Presets

Built-in presets include:

- `stylelint-config-recommended`
- `stylelint-config-standard`
- `stylelint-config-modern`
- `stylelint-config-recommended-scss` and `stylelint-config-standard-scss`
- `stylelint-config-recommended-less` and `stylelint-config-standard-less`
- `oxstyle:tailwind` (see [Tailwind CSS v4](/guide/tailwind))

See [Configuration](/guide/configuration) for `extends` behaviour and the [rules reference](/rules/) for every rule option.
