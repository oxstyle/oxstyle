// Checks that the CLI discovers oxstyle.config.ts and evaluates it through
// Node's native TypeScript stripping, including defineConfig and type-only
// syntax. Requires a built Node-API binding.

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const scriptDir = dirname(fileURLToPath(import.meta.url));
const repoRoot = resolve(scriptDir, "../..");
const cliPath = resolve(repoRoot, "napi/src-js/cli.js");
const moduleUrl = pathToFileURL(resolve(repoRoot, "napi/src-js/index.js")).href;

const workdir = mkdtempSync(join(tmpdir(), "oxstyle-ts-config-"));

try {
  writeFileSync(
    join(workdir, "oxstyle.config.ts"),
    `import { defineConfig, type StylelintConfig } from ${JSON.stringify(moduleUrl)};

const rules: StylelintConfig["rules"] = { "color-hex-length": "short" };

export default defineConfig({ rules });
`,
  );
  writeFileSync(join(workdir, "sample.css"), "a { color: #FFFFFF; }\n");

  const result = spawnSync(
    process.execPath,
    [cliPath, "sample.css", "--formatter", "json"],
    { cwd: workdir, encoding: "utf8", timeout: 30_000 },
  );
  assert.ifError(result.error);
  assert.equal(result.status, 2, result.stderr);
  const [report] = JSON.parse(result.stderr);
  assert.equal(report.warnings[0].rule, "color-hex-length");
  console.log(`Loaded oxstyle.config.ts with Node.js ${process.version}`);
} finally {
  rmSync(workdir, { recursive: true, force: true });
}
