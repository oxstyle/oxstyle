---
title: Project analysis
description: Opt-in multi-file stylesheet analysis for cross-file custom properties, keyframes, custom media and declared values
outline: deep
---

# Project analysis

Oxstyle's default behaviour matches Stylelint: each stylesheet is linted on its own (plus any configured `referenceFiles`). Project analysis is an explicit, opt-in Oxstyle extension that follows local stylesheet dependencies and feeds their declarations to the same rules that already read `referenceFiles`.

It is **off by default**. Without `projectAnalysis: true` (or `--project-analysis`), results and diagnostics are unchanged.

## Enable project analysis

In a config file:

```json
{
  "projectAnalysis": true,
  "rules": {
    "no-unknown-custom-properties": true,
    "no-unknown-animations": true,
    "no-unknown-custom-media": true
  }
}
```

On the command line:

```sh
npx oxstyle "src/**/*.{css,scss,less}" --project-analysis
```

Use `--no-project-analysis` to disable project analysis for a run even when the config enables it. The CLI flag overrides the config value; `projectAnalysis` can also be set in an `overrides[]` entry for matching files.

The Node API and language server use the same project pipeline. With a config containing `"projectAnalysis": true`, `lint()` in Node and LSP diagnostics follow local imports without an extra option. In-memory `code` input needs a filename (or `codeFilename`) to resolve relative imports.

## Example

```css
/* src/styles.css */
@import "./tokens.css";
.card {
  color: var(--brand);
  animation: fade-in 200ms ease;
}
```

```css
/* src/tokens.css */
:root {
  --brand: #0b5fff;
}
@keyframes fade-in {
  from { opacity: 0; }
  to { opacity: 1; }
}
```

Linting `src/styles.css` with project analysis reports no `no-unknown-custom-properties` or `no-unknown-animations` warnings. Without it, `styles.css` is checked alone and both names are unknown unless listed in `referenceFiles`.

## Which rules read the graph

The following rules read imported dependency declarations through the existing reference model:

- `no-unknown-custom-properties`
- `custom-property-no-missing-var-function`
- `no-unknown-animations`
- `no-unknown-custom-media`
- `declaration-property-value-no-unknown`
- `scss/declaration-property-value-no-unknown`
- `less/declaration-property-value-no-unknown`
- `value-type-custom-property-required-list`

The linted file's own definitions, configured `referenceFiles` and the resolved dependency graph are combined. Rule messages, positions and fixes are unchanged.

## Dependency discovery

Project analysis scans the linted stylesheet and imported local stylesheets for:

- `@use "…"` and `@forward "…"` (SCSS and Sass; indented Sass statements end at a newline)
- `@import "…"`, `@import url(…)` and Sass comma-separated imports

Dependencies are resolved relative to the importing file. For a specifier without a recognized stylesheet extension, Oxstyle tries the importing syntax's extensions first, then the remaining supported stylesheet extensions (`.css`, `.scss`, `.sass`, `.less` and their built-in aliases). At each step it accepts:

1. The exact file, or a partial with a leading underscore (`_partial.scss`).
2. A directory index file (`index.scss` or `_index.scss`).

For example, `@use "./themes"` may resolve to `themes.scss`, `_themes.scss`, `themes/index.scss` or `themes/_index.scss`.

Local dependencies may be relative (`./`, `../`) or absolute paths. `http://`, `https://`, protocol-relative `//`, `data:`, `sass:`, `pkg:` and other URL/module schemes, `~package` prefixes and `@scope/package` imports are ignored. Bare package names are never resolved through `node_modules`, and Oxstyle never accesses the network. If a local path does not resolve to an existing stylesheet file, the import is ignored.

Embedded `<style>` sections in Vue, Svelte, Astro and HTML are scanned with their section syntax. Inline `style` attributes are scanned too when they are part of the file's styles.

## Graph limits and errors

The graph is bounded and failure-tolerant:

- At most 256 dependency files, nesting depth 32, and 8 MiB of imported text are included per linted file.
- Cycles and repeated imports are visited once.
- Missing, unreadable, non-UTF-8 or self-referencing imports are ignored. A broken import does not fail a project-analysis run.
- Imports inside comments, strings and preprocessor interpolation are ignored.
- Only the current file's own source is used for its top-level imports; imported files are read from disk. Unsaved editor buffers are followed from the active document's text, while transitive imports use saved files.

These limits are per-file and applied independently to each linted file, so importing a large design system still only includes the bounded reachable slice.

## Caching

When caching is enabled, project-analysis cache entries include the signatures of the linted file's configured reference files and resolved local dependencies. With `--cache-strategy metadata`, changes to a dependency's modification time or size invalidate the cached result; with `content`, content changes invalidate it. Missing imports that later appear also change the dependency signature. Cache entries are never shared between files: each file resolves its own reference roots.

## Limitations

- This is an Oxstyle extension, not a Stylelint option. Configs that contain `projectAnalysis` are not portable to Stylelint unchanged.
- Resolution follows static local paths; Sass load paths, `pkg:`/`sass:` resolvers, bundler aliases, `node_modules`, CSS `@import` media/layer filtering, and Less import options are not interpreted as a compiler would. Less local paths are followed regardless of `(reference)`/`(inline)`/`(css)` options.
- SCSS/Less variables, mixins and functions are not evaluated or resolved across files; only declarations that the reference rules read are collected.
- Symlinks are followed only for the files named by imports; directory walks are not performed.
- Embedded markup files import from their own directory; imported stylesheet paths are not resolved through a bundler's asset root.
