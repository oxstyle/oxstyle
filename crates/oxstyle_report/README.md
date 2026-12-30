<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://oxstyle.vercel.app/logo-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="https://oxstyle.vercel.app/logo-light.svg">
    <img src="https://oxstyle.vercel.app/logo-light.svg" alt="Oxstyle" width="360">
  </picture>
</p>

# Oxstyle report

Shared result model and report formatters for
[Oxstyle](https://github.com/oxstyle/oxstyle), a Stylelint-compatible CSS, SCSS, Sass and Less
linter.

- `Report` plus re-exported `Formatter`, `LintResult`, `Warning`, `Severity` and `RuleMetadata`
  model types from `oxstyle_diagnostics`, shared by the CLI and Node API.
- Formatters `agent`, `checkstyle`, `compact`, `github`, `gitlab`, `json`, `junit`, `sarif`,
  `string`, `tap`, `unix` and `verbose`.
- Stylelint-compatible output for the built-in formats, including terminal colors, wrapping and
  path handling.
- Machine-readable reports for coding agents, GitHub Actions annotations, GitLab Code Quality
  reports and CI dashboards.

The CLI and Node-API formatter API build a `Report` from engine results, resolve terminal and
color capabilities once at the frontend boundary, and call `Report::render` with an explicit
`RenderContext`. Rendering does not probe the environment, stdout or terminal size. The crate
depends only on `oxstyle_diagnostics`, not on the linter engine, parser or rule registry.

## Documentation

See [Output formats](https://oxstyle.vercel.app/guide/output-formats) for formatter output and
options, and [docs.rs/oxstyle_report](https://docs.rs/oxstyle_report) for the Rust API.

## Tests

```sh
cargo test --locked -p oxstyle_report
```

## License

MIT
