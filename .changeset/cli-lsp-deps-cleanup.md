---
"oxstyle": patch
---

Reduce CLI and language-server dependencies: the CLI and conformance runner use `bpaf` instead of `clap`, file URIs use `url-fluent-uri` without the `url`/ICU stack, and `textwrap` is pinned to 0.16.2. Clean up and document the diagnostics, report and language-server APIs, split report formatters into modules, and fix LSP settings, line-ending and local file-read handling.
