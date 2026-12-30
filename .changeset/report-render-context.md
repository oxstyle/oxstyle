---
"oxstyle": minor
---

Extract the shared `oxstyle_diagnostics` crate and make `oxstyle_report` a pure render library whose `Report::render` receives an explicit `RenderContext` instead of reading terminal or environment state.
