---
title: Nested configs
description: How Oxstyle resolves different configuration files across a project tree
outline: deep
---

# Nested configs

Oxstyle resolves configuration per file. A monorepo can use a root config for most packages and a different config inside one package, and each linted file gets the config closest to it.

## How resolution works

For a file in `packages/ui/src/button.css`, Oxstyle:

1. Uses `--config` if one was passed.
2. Otherwise walks up from `packages/ui/src/` looking for `.oxstylerc.json`, `.oxstylerc.jsonc`, `oxstyle.config.ts` or `oxstyle.config.mts`.
3. Within a directory, checks those names in that order.
4. Uses the first config it finds. If none is found above the file, Oxstyle falls back to the config discovered from the working directory, then to the built-in recommended preset.

The nested file replaces the parent config for files below its directory. Use `extends` if a nested config should build on the root one.

Only discovered names are used. `.stylelintrc*`, `stylelint.config.*` and `package.json` fields are ignored. Passing an unsupported format such as YAML with `--config` fails with exit code `78`.

Pass `--no-nested-config` (alias `--disable-nested-config`) to skip per-file discovery and use one config for the whole run. See [Disabling nested configs](#disabling-nested-configs).

## Example

```text
repo/
├── .oxstylerc.json
└── packages/
    └── ui/
        └── .oxstylerc.json
```

Root config:

```json
{
  "extends": ["stylelint-config-standard"],
  "rules": {
    "color-hex-length": "short"
  }
}
```

`packages/ui/.oxstylerc.json` reuses the root config and changes one rule:

```json
{
  "extends": ["../../.oxstylerc.json"],
  "rules": {
    "color-hex-length": "long"
  }
}
```

Files under `packages/ui/` use the nested config. Other files in the repository use the root config. Relative paths in `extends`, `ignoreFiles` and `referenceFiles` resolve against the config that declares them, or against `--config-basedir` when supplied; `overrides[].files` resolves against that config's directory. In a single config file that directory is the file's own directory.

When configs are inherited with `extends`, relative `ignoreFiles` and `referenceFiles` paths are rebased so they still refer to the same files relative to the extending config. `overrides[].files` globs from an extended config are matched against the root config's directory, matching Stylelint.

## Disabling nested configs

Pass `--no-nested-config` (or its alias `--disable-nested-config`) to make a run use a single config:

1. `--config` when supplied.
2. Otherwise the config discovered by walking up from the working directory.
3. Otherwise the built-in default preset.

Nested configs inside subdirectories are ignored. This applies to file inputs, embedded `<style>` blocks in Vue, Svelte, Astro and HTML files, stdin with `--stdin-filename`, `--print-config`, and `--debug=files`. `extends`, `overrides`, `ignoreFiles` and extension-based syntax detection inside the chosen config still apply normally, including for files in nested directories. `--config-basedir` still changes the base directory used for relative paths inside the chosen config.

Keep the example above, where the root config sets `color-hex-length` to `"short"` and `packages/ui/.oxstylerc.json` sets it to `"long"`, with `packages/ui/src/button.css` containing:

```css
a { color: #fff; }
```

By default the file uses the nested config and reports `color-hex-length`:

```sh
npx oxstyle packages/ui/src/button.css
# packages/ui/src/button.css:1:12 error Expected "#fff" to be "#ffffff" (color-hex-length)
# exit code 2
```

With the flag, the file uses the root config and reports nothing:

```sh
npx oxstyle --no-nested-config packages/ui/src/button.css
# no problems, exit code 0
```

The same choice is visible in `--print-config`:

```sh
npx oxstyle --print-config packages/ui/src/button.css
# rules.color-hex-length is ["long"]

npx oxstyle --no-nested-config --print-config packages/ui/src/button.css
# rules.color-hex-length is ["short"]
```

`--config` already takes precedence over discovery and applies to every input. Combining `--config` with `--no-nested-config` is accepted as a no-op: the explicit config is still used. If the working directory has no config, the default preset applies even when nested configs exist below the working directory.

The Node API exposes the same behavior as `disableNestedConfig: true` on `lint` and `resolveConfig`:

```js
await lint({ files: "packages/ui/**/*.css", disableNestedConfig: true });
await resolveConfig("packages/ui/src/button.css", { disableNestedConfig: true });
```

For the language server, set `oxstyle.disableNestedConfig` to `true` or start it with `oxstyle --lsp --no-nested-config`. The default remains per-file nested resolution in the CLI, Node API and language server.

## Paths inside nested configs

- `ignoreFiles` and `overrides[].files` in a config file are relative to that config's directory.
- `extends` paths resolve relative to the config directory; package names resolve through ancestor `node_modules` directories of the config or working directory.
- A nested config that extends a root file can use relative paths from the nested file's location.
- `--config path/to/config.json` applies that file to every input and disables discovery.
- `--config-basedir <dir>` changes the base directory used for relative paths in the config.

## Inspecting what applies

Use `--print-config` with one file path to see the merged config for that file:

```sh
npx oxstyle --print-config packages/ui/src/button.css
```

## When to use overrides instead

If one config file is easier to maintain, use `overrides` inside it instead of creating nested files:

```json
{
  "extends": ["stylelint-config-standard"],
  "overrides": [
    {
      "files": ["packages/ui/**/*.css"],
      "rules": {
        "color-hex-length": "long"
      }
    }
  ]
}
```

`overrides` is per glob in the same config; nested configs are separate files in the tree with their own discovery, extends and ignore rules.
