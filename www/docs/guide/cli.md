---
title: CLI reference
description: Command-line flags, input modes, output behavior and exit codes for Oxstyle
outline: deep
---

# CLI reference

```sh
oxstyle [OPTIONS] [PATH_OR_GLOB]...
```

`oxstyle` accepts files, directories and quoted globs. Prefix a glob with `!` to exclude it. With no paths and no piped input, Oxstyle prints help and exits `0`.

```sh
oxstyle "src/**/*.{css,scss,less}"
oxstyle src/styles --fix
oxstyle --stdin --stdin-filename styles.scss
oxstyle --lsp
```

## Options

### Input and configuration

| Option | Description |
| --- | --- |
| `-c, --config <PATH>` | Use this config file instead of config discovery. Accepts JSON, JSONC, JavaScript and TypeScript files. |
| `--config-basedir <DIR>` | Base directory for relative paths in the config. |
| `--no-nested-config` | Use one config discovered from the working directory (or `--config`) for every input instead of nested per-directory configs. Alias: `--disable-nested-config`. |
| `--stdin` | Read stylesheet content from stdin. |
| `--stdin-filename <PATH>` | Virtual filename for stdin, used for syntax detection, config lookup and ignore checks. |
| `--custom-syntax <NAME>` | Parse stylesheets with a built-in syntax: `css`, `postcss`, `postcss-safe-parser`, `scss`, `postcss-scss`, `sass`, `sugarss`, `postcss-sass`, `less` or `postcss-less`. Overrides config `customSyntax`. |
| `--globby-options=<JSON>` | JSON object controlling input glob matching: `braceExpansion`, `caseSensitiveMatch`, `dot`, `extglob`, `followSymbolicLinks` and `ignore`. Invalid JSON exits `64`; unknown options exit `78`. |
| `--validate` | Report rule validation errors as config errors and fail the run (default). |
| `--no-validate` | Print config validation issues and continue instead of failing. Config loading and parse errors still fail. |
| `--project-analysis` | Opt-in Oxstyle extension: follow local stylesheet imports as reference sources. |
| `--no-project-analysis` | Disable project analysis for this run even when the config enables it. |
| `--print-config` | Print the effective configuration for one non-glob file path to stdout without reporting validation issues. |
| `--init` | Create a starter `.oxstylerc.json` in the working directory and exit. |
| `--migrate <PATH>` | Convert a Stylelint JSON, JSONC, JS or TS config to an Oxstyle config. Prints to stdout by default. Conflicts with lint paths and `--init`, `--rules`, `--print-config` and `--lsp`. |
| `--migrate-output <PATH>` | Write the migrated config to this file instead of stdout. Refuses to overwrite an existing file unless `--force` is passed. |
| `--force` | Allow `--migrate-output` to overwrite an existing file. |
| `--rules` | List all built-in rules with category, fixability, recommended status and documentation URL, then exit. |

When stdin is piped and no paths are passed, Oxstyle reads stdin automatically; passing paths lints those paths instead. With no piped input and no paths, Oxstyle prints help and exits `0`, and `--stdin` fails with `No piped input for --stdin`. Use `--stdin-filename` to set the virtual path used for syntax detection, configuration lookup and overrides.

With `--stdin --fix`, the fixed stylesheet is written to stdout while the report stays on stderr:

```sh
npx oxstyle --stdin --stdin-filename styles.css --fix < styles.css > styles.fixed.css
```

#### Nested configs

By default every linted file uses the nearest config above it. Pass `--no-nested-config` (or its alias `--disable-nested-config`) to use one config for the whole run: `--config` when supplied, otherwise the config discovered from the working directory, otherwise the built-in default preset. The flag covers file inputs, embedded `<style>` blocks and stdin with `--stdin-filename`, and also applies to `--print-config` and `--debug=files`.

`--config` takes precedence and already disables nested discovery, so combining it with `--no-nested-config` is an accepted no-op. `extends`, `overrides`, `ignoreFiles` and extension-based syntax detection inside the chosen config still apply per file; `--config-basedir` still sets its relative path base. See [Nested configs](/guide/nested-configs#disabling-nested-configs) for examples.

### Fixing and output

| Option | Description |
| --- | --- |
| `--fix[=strict\|lax]` | Apply safe fixes in place, or write fixed stdin to stdout. Defaults to strict. Use `--fix=lax` for lax mode. Never applies suggestion fixes. |
| `--fix-suggestions` | Also apply suggestion fixes. Implies `--fix` (strict unless `--fix=strict\|lax` is also given); may change behavior, so review the result. |
| `--compute-edit-info` | Attach fix range and replacement text to fixable JSON warnings. Ignored with `--fix` or `--fix-suggestions`. |
| `-f, --formatter <NAME>` | Report format: `agent`, `checkstyle`, `compact`, `github`, `gitlab`, `json`, `junit`, `sarif`, `string`, `tap`, `unix` or `verbose`. Defaults to `string`. `--format <NAME>` is an alias. |
| `--color`, `--no-color` | Force or disable colored output. |
| `-o, --output-file <PATH>` | Also write the uncolored report to a file. Parent directories are created. |
| `-q, --quiet` | Report only problems with `error` severity. |
| `--max-warnings <N>` | Exit with code `2` when the total number of warnings exceeds `N`. |
| `--deny-warnings` | Exit with code `2` when any warning-severity problem is reported. |
| `--silent` | Suppress diagnostic output while preserving the exit code. Fixed stdout content still prints. |
| `--allow-empty-input` | Succeed with exit code `0` when no files matched. |
| `--quiet-deprecation-warnings` | Accepted for Stylelint CLI compatibility. |
| `--suppress[=<rule>]` | Suppress all problems or only those for the named rule (repeatable), and record them in the suppressions file. Requires file paths or globs; not allowed with stdin input. |
| `--suppress-location <PATH>` | Suppressions file or directory (default `oxstyle-suppressions.json`). A missing explicit file exits `64` with the resolved path; a directory uses `oxstyle-suppressions.json` inside it. |
| `--prune-suppressions` | Remove stale entries from the suppressions file without recording new problems. Requires file paths or globs; cannot be combined with `--suppress` or stdin. Removes empty rule maps and file entries, preserves active counts, and honors `--suppress-location`. |

Reports are written to stderr. `--fix` does not suppress the report for remaining problems; if error-severity problems remain, the run still exits with code `2`. Warning-severity problems alone exit `0` unless `--max-warnings` is set. With `--formatter json`, warning-level config issues are included in each result's `invalidOptionWarnings` rather than printed as extra lines, so stderr stays valid JSON; other machine formatters omit those extra warning lines too. See [Automatic fixes](/guide/automatic-fixes) and [Output formats](/guide/output-formats).

Suppressions are experimental: runs that activate `--suppress`, `--suppress-location` or `--prune-suppressions` print the experimental notice to stderr with the human-readable `string`, `verbose`, `compact` and `unix` formatters. The notice is omitted with `--silent` and with machine-readable formatters (`json`, `sarif`, `gitlab`, `checkstyle`, `junit`, `tap`, `github`, `agent`) so machine output stays parseable. `--suppress`, `--suppress=<rule>` and `--prune-suppressions` require file paths or globs; combining `--suppress` with `--suppress=<rule>`, or using either suppression mode with piped stdin, exits `64`. When a suppressions file exists, its counts are applied on every run and unused entries are pruned when recording new suppressions. `--prune-suppressions` removes stale entries explicitly without recording new problems and exits `64` with the resolved path when the suppressions file does not exist; it cannot be combined with `--suppress`. `--fix` never edits the suppressions file automatically. On a normal run with an active suppressions file, stale entries produce a `warning`-severity diagnostic with rule `suppressions` naming the stale files/rules and a runnable `oxstyle --prune-suppressions` command with the current paths and `--suppress-location` when used; normal lint findings are still reported. `--quiet` and config `quiet` suppress these maintenance diagnostics, `--silent` suppresses the report and notice, and `--deny-warnings`/`--max-warnings` ignore the stale diagnostic. See [Bulk suppressions](/guide/suppressions).

`--fix=lax` recovers files with syntax errors and applies fixes, while strict mode does not fix files with any syntax error.

`--fix` and `--fix-suggestions` share the same strict/lax modes, rollback rules, fixpoint passes, stdin output and cache invalidation. The difference is the fix kinds applied: `--fix` applies safe fixes only, while `--fix-suggestions` also applies suggestion fixes (including `suggestion` fixes from native JS plugins). `--fix-suggestions` without `--fix` implies strict fixing; combining flags such as `--fix=lax --fix-suggestions` selects lax mode with suggestions.

```sh
npx oxstyle "src/**/*.css" --fix                  # safe fixes only
npx oxstyle "src/**/*.css" --fix-suggestions      # safe + suggestion fixes
npx oxstyle "src/**/*.css" --fix=lax --fix-suggestions
```

Suggestion fixes may change behavior; review the diff. The Node API equivalent is `fixSuggestions: true` (which conflicts with `fix: false`).

### Ignore and disable options

| Option | Description |
| --- | --- |
| `-i, --ignore-path <PATH>` | Read ignore patterns from this file instead of `.oxstyleignore`/`.stylelintignore`. Repeatable. |
| `--ignore-pattern <GLOB>` | Add a gitignore-style pattern. Repeatable. |
| `--disable-default-ignores` | Do not skip `node_modules` automatically. `.git` is still skipped. |
| `--no-ignore[=KINDS]` | Disable all ignore sources (`all`, default), command-line ignore files and patterns (`cli`), or config `ignoreFiles` (`config`). `vcs` is accepted for compatibility; Oxstyle does not read VCS ignore files. |
| `--ignore-disables` | Ignore disable comments and report the problems they would suppress. |
| `--report-needless-disables` | Report disable comments that suppress nothing. |
| `--report-invalid-scope-disables` | Report disable comments for rules not listed in the config. |
| `--report-descriptionless-disables` | Report disable comments without a `-- description`. |
| `--report-unscoped-disables` | Report disable comments not scoped to at least one rule. |
| `--report-disable-severity <SEVERITY>` | Severity (`error` or `warning`) for every enabled disable report. Overrides configured report severities without enabling a report that is off. |

### Disable report severity

By default a `report*Disables` check uses its configured `severity`, then the config's `defaultSeverity`, then `error`. Use `--report-disable-severity` to override that severity for every enabled check in one CLI run:

```sh
npx oxstyle --report-needless-disables --report-disable-severity warning "src/**/*.css"
npx oxstyle --report-disable-severity error "src/**/*.css"
```

The value must be `error` or `warning`; any other value or a missing value exits `64`. The option uses this precedence: CLI `--report-disable-severity` > config setting `severity` > config `defaultSeverity` > `error`.

The severity flag never enables a check by itself. When the check is enabled in config, the flag changes only its severity and keeps the configured `except` and enabled state. A CLI report flag (for example `--report-needless-disables`) still replaces that check's configured setting as a whole, then uses the CLI severity when one is given:

```json
{
  "reportNeedlessDisables": [true, { "severity": "warning", "except": ["color-no-hex"] }]
}
```

With that config, `--report-disable-severity error` reports needless disables as errors except for `color-no-hex`. Adding `--report-needless-disables` replaces the setting, so `color-no-hex` is reported too.

Warning-severity disable reports are formatted as warnings, exit `0` unless `--deny-warnings` or `--max-warnings` is exceeded, and are hidden by `--quiet`. Error-severity disable reports exit `2`. This flag is CLI-only; the Node API and LSP settings have no separate severity field. Configure `severity` on the report setting in the config file for those integrations.

### Cache options

| Option | Description |
| --- | --- |
| `--cache` | Store clean lint results in the cache file and reuse them on later runs. |
| `--no-cache` | Disable the cache and remove the cache file. |
| `--cache-location <PATH>` | Cache file or directory. Defaults to `./.oxstylecache`. |
| `--cache-strategy <STRATEGY>` | `metadata` (default, uses mtime and size) or `content` (hashes file contents). |

See [Caching](/guide/caching).

### Language server and meta

| Option | Description |
| --- | --- |
| `--debug=files` | Print the files that would be linted after glob, ignore and config `ignoreFiles` filtering, then exit with code `0`. |
| `--debug=timings` | Append per-rule execution timings to stderr after the report. |
| `--threads <INT>` | Number of worker threads for file linting. `0` or omitting the flag uses the default. |
| `-A, --allow <NAME>` | Disable a rule, a category (`correctness`, `suspicious`, `style`, `restriction`) or `all`. Repeatable. |
| `-W, --warn <NAME>` | Enable a rule, category or `all` with `warning` severity. Repeatable. |
| `-D, --deny <NAME>` | Enable a rule, category or `all` with `error` severity. Repeatable. |
| `--lsp` | Start the language server over stdio. Conflicts with path arguments. |
| `-h, --help` | Print help and exit `0`. |
| `-v, --version` | Print the version and exit `0`. |

Rule filters (`-A`, `-W`, `-D`) are applied after the configuration and in command-line order, so later filters win. For example, `-A all -D block-no-empty` disables every configured rule and then enables `block-no-empty` as an error, while `-D block-no-empty -A block-no-empty` leaves it disabled. Filters override rule severity and enable unconfigured rules that accept the default `true` option; rules that require an explicit primary option should be configured in the config file.

## Exit codes

| Code | Meaning |
| ---: | --- |
| `0` | Success: no error-severity lint problems (warning-only runs exit `0` unless `--max-warnings` or `--deny-warnings` is set), help/version printed, empty input allowed, or `--migrate` completed with at most automatic `adapted` diagnostics. |
| `1` | Runtime failure: I/O error, nothing matched without `--allow-empty-input`, `--stdin` with no piped input, invalid formatter or cache strategy, `--print-config` misuse, or `--migrate-output` targeting an existing file without `--force`. |
| `2` | Error-severity lint problems were reported, `--deny-warnings` saw a warning, `--max-warnings` was exceeded, or `--migrate` produced a config while removing unsupported entries or keeping entries that need review. |
| `64` | Invalid command-line usage, such as an unknown flag, bad argument value, invalid `--globby-options` JSON, unsupported built-in custom syntax name, suppression flag conflicts, missing suppressions file, or invalid `--migrate`/`--migrate-output`/`--force` combinations. |
| `78` | Configuration error: discovery, loading or validation failed, including a Stylelint config or external `extends` target that `--migrate` cannot read or parse. |

## `--max-warnings`

`--max-warnings <N>` compares the number of reported warning entries across all files against `N`. When the count exceeds the limit, Oxstyle prints:

```text
Max warnings exceeded: <found> found. <max> allowed
```

and exits with code `2`. Problems of `error` severity already exit with code `2` on their own; warning-severity problems alone exit with code `0` without this option. Use `--quiet` first if warning-severity problems should not count at all.

## `--print-config`

`--print-config` prints the effective Stylelint-shaped JSON configuration for one file path. It resolves the nearest config, applies matching `overrides`, merges `extends` and removes the `extends` and `overrides` fields from the printed result. Relative `ignoreFiles` and `referenceFiles` paths are printed as absolute paths.

```sh
npx oxstyle --print-config src/styles.scss
```

It requires exactly one path and rejects glob characters. Output goes to stdout. The command prints the resolved configuration but does not report validation issues; lint a file to validate the configuration.

## `--init`

`--init` writes a starter `.oxstylerc.json` in the working directory with the recommended preset enabled:

```json
{
  "$schema": "./node_modules/oxstyle/configuration_schema.json",
  "extends": ["oxstyle:recommended"],
  "rules": {}
}
```

It prints `Configuration file created` and exits `0`. If any discovered config name already exists in the working directory (`.oxstylerc.json`, `.oxstylerc.jsonc`, `oxstyle.config.ts` or `oxstyle.config.mts`, including a directory or symlink), it leaves it untouched and exits `1`. Configs in parent directories do not block creating a config in the current directory.

## `--migrate`

`--migrate <PATH>` converts a Stylelint configuration file into an Oxstyle configuration and exits. It accepts JSON, JSONC, JavaScript (`.js`, `.cjs`, `.mjs`) and TypeScript (`.ts`, `.cts`, `.mts`) configs. JSON and JSONC migration and built-in presets need no Node.js; JS, TS and external JavaScript config packages are evaluated through Node.

```sh
# Dry run: print the migrated config to stdout; diagnostics go to stderr.
npx oxstyle --migrate .stylelintrc.json

# Write a new config without risking an existing file.
npx oxstyle --migrate stylelint.config.mjs --migrate-output .oxstylerc.json

# Overwrite an existing destination explicitly.
npx oxstyle --migrate .stylelintrc.jsonc --migrate-output .oxstylerc.jsonc --force
```

The default destination is stdout and no file is modified. `--migrate-output` creates parent directories and refuses to replace an existing path (including a dangling symlink) unless `--force` is passed. The output format follows the destination extension, or the source extension when writing to stdout: `.jsonc` keeps JSONC (comments outside changed entries are preserved), `.js`/`.mjs`/`.ts`/`.mts` emit `export default ...;`, `.cjs`/`.cts` emit `module.exports = ...;`, and `.json` emits strict JSON.

Diagnostics on stderr use the format `oxstyle: migrate: <path>: <kind>: <message>`:

- `adapted`: a safe automatic change, such as stripping a built-in plugin entry or updating a Stylelint `$schema`.
- `warning`: an item kept in the output that oxstyle still reports or that needs review.
- `unsupported`: an item removed because oxstyle cannot apply it, with remediation. Built-in plugin packages (`stylelint-scss`, `stylelint-less`, `stylelint-order`, `@stylistic/stylelint-plugin`) are stripped as `adapted`; other plugins, unsupported rules or options, `processors`, unsupported `customSyntax` values and unsupported Stylelint-only config keys are removed as `unsupported`. External `extends` packages are migrated when possible; a package that needs changes is inlined after migration (or removed when nothing supported remains).

`--migrate` exits `0` when only `adapted` diagnostics were produced, `2` when unsupported entries were removed or warnings remain, `1` on runtime failures such as refusing to overwrite, `64` on usage errors, and `78` when the source config or an external `extends` target cannot be loaded. See [From Stylelint](/guide/migration-from-stylelint#automated-migration-with-migrate) for the policy and examples.

## `--rules`

`--rules` lists every built-in rule with its category, fixability, recommended status and documentation URL, then exits `0`. By default it prints a Markdown table grouped by category (correctness, suspicious, style and restriction):

```sh
npx oxstyle --rules
```

Pass `--formatter json` (or the `--format` alias) for a sorted JSON array with the fields `name`, `category`, `fix` (`none`, `fixable` or `conditional`), `recommended`, `description` and `docs_url`:

```sh
npx oxstyle --rules --format json
```

## `--no-ignore`

`--no-ignore` disables all ignore sources. It can also select specific kinds with `=`:

- `--no-ignore=cli`: disable run-wide ignore files (`.oxstyleignore`/`.stylelintignore`), `--ignore-path` and `--ignore-pattern`.
- `--no-ignore=config`: ignore config `ignoreFiles`.
- `--no-ignore=vcs`: accepted for compatibility; Oxstyle does not read VCS ignore files.
- `--no-ignore=all` or bare `--no-ignore`: disable all of the above.

Kinds can be comma-separated, for example `--no-ignore=cli,config`. Default `node_modules` skipping is controlled separately by `--disable-default-ignores`, and `.git` is always skipped during directory walks.

```sh
npx oxstyle "src/**/*.css" --no-ignore=config
```

## `--silent` and `--deny-warnings`

`--silent` suppresses the report, config warning/notice lines and max-warnings notice on stderr while preserving the exit code; fixed stdin output still goes to stdout. `--deny-warnings` makes any warning-severity problem exit with code `2` even when no error-severity problem is present.

## `--debug=files`

`--debug=files` prints the resolved files that would be linted, one path per line, relative to the working directory with forward slashes, then exits `0`. It applies command-line globs and `!` excludes, `.oxstyleignore`/`.stylelintignore`, `--ignore-path`, `--ignore-pattern`, default `node_modules` skipping and config `ignoreFiles` (unless disabled by `--no-ignore`), and exits successfully with no output when nothing matches.

```sh
npx oxstyle "src/**/*.{css,scss}" --debug=files
```

## `--debug=timings`

`--debug=timings` collects execution time per rule and appends a table to stderr after the report:

```text
Rule timings:
Rule             Time (ms)  Relative  Calls
---------------  ---------  --------  -----
block-no-empty      <time>   <rel>%   <n>
```

Rules are sorted by descending duration. Cached files do not contribute timing records.

## `--lsp`

`--lsp` starts the language server over stdin/stdout. The config, nested-config, ignore, rule-filter, quiet, validate, project-analysis and custom-syntax CLI flags are passed to the server. See [LSP config reference](/guide/lsp-config).
