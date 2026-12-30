# Stylelint migration fixtures

`cases/` holds minimal Stylelint configurations covering JSON, JSONC, JavaScript and
TypeScript inputs. `packages/` holds pinned, hand-written stand-ins for the external
packages referenced by the `extends` cases (`stylelint-config-html@2.0.0` and
`stylelint-prettier@5.1.0`; `@stylistic/stylelint-config@6.1.0` keeps only its plugin entry
and a few rules). The integration tests in `crates/oxstyle_cli/tests/migrate.rs` copy these
fixtures into temporary directories, including `node_modules/`, so the JavaScript cases run
offline without downloading packages.
