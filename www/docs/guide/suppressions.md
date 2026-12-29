---
title: Bulk suppressions
description: Record, apply and prune bulk suppressions with the Stylelint-compatible suppressions file
outline: deep
---

# Bulk suppressions

Bulk suppressions record existing error-severity problems in a JSON file so a project can adopt a rule without fixing every violation at once. They are a Stylelint-compatible experimental feature with an explicit `--prune-suppressions` maintenance operation.

## When to use which suppression

- **Inline disable comments** (`/* oxstyle-disable ... */`, `/* stylelint-disable ... */`) document a local exception in the stylesheet itself. Use them when a specific rule, line or section needs a reason in place, for example a placeholder rule until layout is final. See [Inline ignore comments](/guide/ignore-comments).
- **Bulk suppressions** record existing debt across files while keeping new violations visible. Use them when enabling a rule or migrating a codebase where a large number of existing problems should be fixed gradually.
- **Pruning** removes entries that no longer match any problem. Run it after fixing violations or deleting files, or when a normal lint run reports stale suppressions.

## Suppressions file

The default file is `oxstyle-suppressions.json` in the working directory. `--suppress-location` accepts either a file path or a directory; a directory uses `oxstyle-suppressions.json` inside it. The JSON shape is:

```json
{
  "src/a.css": {
    "block-no-empty": { "count": 2 }
  }
}
```

File keys are relative to the working directory with forward slashes. Each rule entry stores the number of error-severity problems that were recorded for that file and rule. Only error-severity problems are tracked; warnings are never recorded or suppressed and continue to be reported normally.

## Record and apply

Use `--suppress` to record all current error-severity problems, or `--suppress=<rule>` (repeatable) to record only the named rules:

```sh
npx oxstyle --suppress "src/**/*.css"
npx oxstyle --suppress=block-no-empty "src/**/*.css"
```

Recording replaces counts for the selected rules and files and prunes entries that changed during the recording run. Suppression flags cannot be combined with each other or used with stdin input.

On a normal lint run, an existing suppressions file applies its counts:

- A rule is hidden while its current error count is at most the saved count.
- New or increased violations are reported normally rather than silently swallowed.
- Warning-severity problems stay outside suppression tracking.

The suppressions feature is experimental, so runs that activate it print the experimental notice to stderr.

## Stale-entry diagnostic

When a suppressions file is active on a normal lint run and contains stale entries, Oxstyle reports a diagnostic in addition to the normal lint findings. A stale entry is a recorded file/rule whose current error count is zero, a file entry with no rules left, or an entry for a file that no longer exists on disk. Entries for existing files that were not linted in the current run are left alone.

The diagnostic uses rule name `suppressions`, severity `warning`, position `1:1`, and this wording:

```text
Stale suppressions in <N> file(s) (<rule names>). Run `oxstyle --prune-suppressions` to remove them. (suppressions)
```

The diagnostic does not replace or hide normal lint findings and does not modify the suppressions file. Because its severity is `warning`, it does not make the run exit with code `2` by itself; `--deny-warnings` and `--max-warnings` treat it like any other warning.

## Prune suppressions

Use `--prune-suppressions` to remove stale entries without recording new problems:

```sh
npx oxstyle --prune-suppressions "src/**/*.css"
npx oxstyle --prune-suppressions --suppress-location config/suppressions.json "src/**/*.css"
```

Pruning:

- Removes file/rule entries whose current error count is zero and entries for files that no longer exist.
- Removes empty rule maps and empty file entries.
- Leaves active counts unchanged, including counts higher than the current number of violations; it never records new or increased problems.
- Writes `{}` when no entries remain. Rerunning it is safe and leaves the file unchanged.
- Reports a usage error (`64`) when the suppressions file does not exist instead of creating an empty file, and reports a parse error when the file is malformed.

`--prune-suppressions` cannot be combined with `--suppress`/`--suppress=<rule>` or used with stdin input. The experimental notice is printed because the suppressions feature is active.

`--fix` never edits the suppressions file as a hidden side effect. Pruning stays explicit, so CI runs that fix code do not unexpectedly rewrite suppressions; a stale entry is reported as a diagnostic instead. To update the file after fixes, run `--prune-suppressions` explicitly.

## Node API

The same operations are exposed through `lint()` using the Stylelint-compatible suppression options:

```js
// Record current problems.
await lint({ cwd, files: ["src/**/*.css"], suppressRule: ["block-no-empty"] });

// Apply saved suppressions.
await lint({ cwd, files: ["src/**/*.css"], suppressLocation: "oxstyle-suppressions.json" });

// Remove stale entries without recording new problems.
await lint({
  cwd,
  files: ["src/**/*.css"],
  suppressLocation: "oxstyle-suppressions.json",
  pruneSuppressions: true,
});
```

`suppressAll`, `suppressRule`, `suppressLocation` and `pruneSuppressions` follow the same rules and errors as the CLI. Stale-entry diagnostics appear in the run's `results` (`warnings`) and in `LinterResult.report`, alongside normal lint findings.
