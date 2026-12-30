<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://oxstyle.vercel.app/logo-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="https://oxstyle.vercel.app/logo-light.svg">
    <img src="https://oxstyle.vercel.app/logo-light.svg" alt="Oxstyle" width="360">
  </picture>
</p>

# Oxstyle report

Report assembly and output formatters for [Oxstyle](https://github.com/oxstyle/oxstyle).

`oxstyle_report` builds a `Report` from engine results or formatter JSON and renders it with the selected built-in formatter. Text output supports terminal colors, wrapping, hyperlinks and shortened paths; machine-readable output covers JSON, GitHub Actions, GitLab Code Quality, SARIF, JUnit, Checkstyle, TAP and coding agents.

## Documentation

See [Output formats](https://oxstyle.vercel.app/guide/output-formats) for formatter output and
options, and [docs.rs/oxstyle_report](https://docs.rs/oxstyle_report) for the Rust API.

## Tests

```sh
cargo test --locked -p oxstyle_report
```

## License

MIT
