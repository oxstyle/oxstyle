---
title: Tailwind CSS v4
description: Lint Tailwind CSS v4 CSS without false positives from its directives and functions
outline: deep
---

# Tailwind CSS v4

Tailwind CSS v4 moved configuration into CSS and added directives and functions that standard CSS syntax does not define. The built-in `oxstyle:tailwind` preset teaches Oxstyle's syntax-aware rules about that Tailwind v4 syntax, so checks such as `at-rule-no-unknown`, `function-no-unknown`, `property-no-unknown` and `declaration-property-value-no-unknown` keep working without false positives.

The preset is embedded in the Oxstyle binary. JSON users can extend it without Node.js or installing a third-party package.

## JSON config

```json
{
  "extends": ["stylelint-config-standard", "oxstyle:tailwind"],
  "rules": {
    "color-no-hex": null
  }
}
```

The preset adds:

- The Tailwind v4 at-rules `@theme`, `@source`, `@utility`, `@variant`, `@custom-variant`, `@apply` and `@reference`.
- The Tailwind v4 functions `--alpha()` and `--spacing()`, plus the color and length syntax wrappers used by Tailwind's generated CSS.
- The Tailwind v4 compatibility forms `@config`, `@plugin` and `theme()`.
- The same rule settings as `@dreamsicle.io/stylelint-config-tailwindcss`: `import-notation: "string"`, `nesting-selector-no-missing-scoping-root` ignoring `custom-variant` and `utility`, and `no-invalid-position-declaration` ignoring `utility`.

It does not disable the syntax-sensitive rules globally. Unknown at-rules, unknown functions and invalid values outside those definitions still report, including misspellings such as `@them`, `@appply` or `--alph(...)`.

## Node config

A JavaScript config can still use Node.js evaluation and extend the external `@dreamsicle.io/stylelint-config-tailwindcss` package instead:

```js
/** @type {import("stylelint").Config} */
export default {
  extends: [
    "stylelint-config-standard",
    "@dreamsicle.io/stylelint-config-tailwindcss",
  ],
};
```

Install the package with `npm install --save-dev @dreamsicle.io/stylelint-config-tailwindcss`. Oxstyle loads the package through `node_modules` and merges its `languageOptions` and rules. If you also need the compatibility directives and `theme()`, add them through `languageOptions.syntax` additions on top of the preset or package config.

## Compatibility forms

Tailwind v4 keeps a narrow compatibility layer for Tailwind v3 JavaScript configuration:

```css
@config "../../tailwind.config.js";
@plugin "@tailwindcss/typography";

.button {
  color: theme(--color-brand);
  margin: theme(spacing.12);
}
```

The preset accepts `@config` and `@plugin` with string preludes and `theme()` as a deprecated value function. These forms are parsed as CSS syntax only. Oxstyle does not evaluate the JavaScript config, execute plugins, resolve theme values, scan source files or run the Tailwind compiler. Tailwind v4 does not support the `corePlugins`, `safelist` and `separator` options from a JavaScript config.

Tailwind v3-only syntax is not part of this preset: `@tailwind`, `screen()` and the old v3 `@layer utilities` custom-utility behavior remain outside the supported syntax and should be migrated before enabling the preset.

## Overrides and additions

`overrides` and user-supplied `languageOptions` additions merge with the preset. You can add project-specific types, properties, units, CSS-wide keywords and at-rules without repeating Tailwind's syntax:

```json
{
  "extends": "oxstyle:tailwind",
  "languageOptions": {
    "syntax": {
      "atRules": {
        "custom-at-rule": { "prelude": "<string>" }
      },
      "properties": {
        "custom-property": "<length>"
      },
      "types": {
        "custom-type()": "custom-type( <length> )"
      },
      "units": {
        "length": ["rpx"]
      }
    }
  },
  "overrides": [
    {
      "files": ["**/*.module.css"],
      "rules": {
        "color-no-hex": null
      }
    }
  ]
}
```

## Syntax coverage

The fixtures cover CSS, SCSS, indented Sass/SugarSS aliases, Less and embedded `<style>` blocks in Vue, Svelte, Astro and HTML, through the corresponding built-in `customSyntax` names. This is Oxstyle's syntax coverage: Tailwind CSS v4 itself is designed for CSS, not Sass or Less as preprocessors.

## Attribution

The Tailwind syntax definitions in the built-in preset include generated CSS syntax data from [`@dreamsicle.io/stylelint-config-tailwindcss`](https://github.com/dreamsicle-io/stylelint-config-tailwindcss) 1.3.2, used under the MIT License. See [`THIRD_PARTY_NOTICES.md`](https://github.com/outslept/oxstyle/blob/main/THIRD_PARTY_NOTICES.md).
