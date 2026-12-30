<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://oxstyle.vercel.app/logo-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="https://oxstyle.vercel.app/logo-light.svg">
    <img src="https://oxstyle.vercel.app/logo-light.svg" alt="Oxstyle" width="360">
  </picture>
</p>

# Oxstyle diagnostics

Shared diagnostic, result and rule-metadata model for
[Oxstyle](https://github.com/oxstyle/oxstyle), a Stylelint-compatible CSS, SCSS, Sass and Less
linter.

- Engine result records (`Linted`, `RunFile`, `RunRule`, `RuleTiming`, `EditInfo` and
  `StylelintWarning`) shared with the report and language-server frontends.
- Canonical result types (`LintResult`, `Warning`, `ParseError`, `Deprecation`,
  `InvalidOptionWarning` and `FixedRule`).
- Rule metadata and severity vocabulary (`RuleMetadata`, `RuleDescriptor`, `Fixable`,
  `RuleSeverity`, `Severity`, `WarningFix`).
- Shared formatter identifiers (`Formatter`, `UnknownFormatter`) and terminal-control
  stripping (`strip_terminal_sequences`).

The crate has no dependency on the linter engine, CSS parser or reporting formatters.

## Documentation

See [docs.rs/oxstyle_diagnostics](https://docs.rs/oxstyle_diagnostics) for the Rust API.

## License

MIT
