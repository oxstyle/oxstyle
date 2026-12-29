# Shareable config compatibility fixtures

Each `packages/<name>` directory pins the package metadata (`name`, `version`, `peerDependencies` and entry fields) and the config object exported by the package entry point on the audit date (2026-12-29). The entry files are captured evaluated configs from the pinned npm releases; they omit package implementation and dependencies that are not needed to resolve the config.

`cases/<name>` holds the `.oxstylerc.json` and stylesheet for one package or built-in preset. The integration tests in `crates/oxstyle_cli/tests/config_compatibility.rs` copy the packages into a temporary `node_modules` and run the built binary against each case.
