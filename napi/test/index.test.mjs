// End-to-end tests for the published JS wrapper and CLI. They require a built
// native binding (`pnpm --dir napi run build`).

import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs'
import { createRequire } from 'node:module'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import { test } from 'node:test'
import { pathToFileURL } from 'node:url'
import stylelint, { defineConfig, lint, resolveConfig } from 'oxstyle'

const config = { rules: { 'color-hex-length': 'short' } }
const code = 'a { color: #FFFFFF; }'

test('loads from ESM', async () => {
  assert.equal(stylelint.lint, lint)
  const config = { rules: { 'block-no-empty': true } }
  assert.equal(defineConfig(config), config)
  const result = await lint({ code: 'a {}', config })
  assert.equal(result.errored, true)
  assert.equal(result.results[0].warnings[0].rule, 'block-no-empty')
  assert.equal(
    result.ruleMetadata['block-no-empty'].url,
    'https://stylelint.io/user-guide/rules/block-no-empty/',
  )
})

test('reports diagnostics, edit info, and fixes CSS in memory', async () => {
  const linted = await lint({ code, config })
  assert.equal(linted.errored, true)
  assert.equal(linted.code, undefined)
  assert.deepEqual(linted.results, [{
    source: '<input css 1>',
    deprecations: [],
    invalidOptionWarnings: [],
    parseErrors: [],
    errored: true,
    warnings: [{
      line: 1,
      column: 12,
      endLine: 1,
      endColumn: 19,
      rule: 'color-hex-length',
      severity: 'error',
      text: 'Expected "#FFFFFF" to be "#FFF" (color-hex-length)',
    }],
  }])

  const withEditInfo = await lint({ code, config, computeEditInfo: true })
  assert.deepEqual(withEditInfo.results[0].warnings[0].fix, {
    range: [15, 18],
    text: '',
  })

  const fixed = await lint({ code, config, fix: true })
  assert.equal(fixed.errored, false)
  assert.equal(fixed.code, 'a { color: #FFF; }')
  assert.equal(fixed.results[0].autofixed, true)
  assert.deepEqual(fixed.results[0].warnings, [])
})

test('keeps the BOM and non-ASCII text when fixing', async () => {
  const source = '\uFEFF.≡ƒÿÇ { color: /* µùÑµ£¼Φ¬₧ */ #FFFFFF; }'
  const result = await lint({ code: source, config, fix: 'lax' })
  assert.equal(result.code, source.replace('#FFFFFF', '#FFF'))
})

test('uses codeFilename and customSyntax for syntax and rule overrides', async () => {
  const source = '// oxstyle-disable-next-line color-hex-length\n' + code
  const disabled = await lint({ code: source, codeFilename: 'src/style.scss', config })
  assert.deepEqual(disabled.results[0].warnings, [])

  const sass = await lint({
    code: 'a\n  color: #FFFFFF',
    customSyntax: 'postcss-sass',
    config,
  })
  assert.equal(sass.results[0].warnings[0].rule, 'color-hex-length')

  const configuredSyntax = await lint({
    code: '$x: 1; a {}',
    codeFilename: 'src/style.css',
    config: { customSyntax: 'scss', rules: { 'block-no-empty': true } },
  })
  assert.equal(configuredSyntax.results[0].warnings[0].rule, 'block-no-empty')

  const overridden = await lint({
    code,
    codeFilename: 'src/style.css',
    config: { ...config, overrides: [{ files: 'src/*.css', rules: { 'color-hex-length': null } }] },
  })
  assert.deepEqual(overridden.results[0].warnings, [])
})

test('extracts CSS-in-JS tagged templates through the Node API', async () => {
  const source = [
    'import styled from "styled-components"',
    '',
    'const Button = styled.button`',
    '  color: #fff;',
    '  padding: ${({ size }) => size ?? 8}px;',
    '`;',
  ].join('\n')
  const config = {
    cssInJs: { callees: ['styled', 'styled.*'] },
    rules: { 'color-no-hex': true },
  }
  const result = await lint({ code: source, codeFilename: 'Button.tsx', config })
  assert.equal(result.errored, true)
  assert.deepEqual(
    result.results[0].warnings.map((warning) => [
      warning.rule,
      warning.line,
      warning.column,
      warning.endLine,
      warning.endColumn,
    ]),
    [['color-no-hex', 4, 10, 4, 14]],
  )

  const sourceToFix = source.replace('color: #fff;', 'color: #ffffff;')
  const fixed = await lint({
    code: sourceToFix,
    codeFilename: 'Button.tsx',
    config: {
      cssInJs: { callees: ['styled.*'] },
      rules: { 'color-hex-length': 'short' },
    },
    fix: true,
  })
  assert.equal(fixed.results[0].autofixed, true)
  assert.ok(fixed.code.includes('color: #fff;'))
  assert.ok(fixed.code.includes('${({ size }) => size ?? 8}px'))

  const notOptedIn = await lint({
    code: source,
    codeFilename: 'Button.tsx',
    config: { rules: { 'color-no-hex': true } },
  })
  assert.deepEqual(notOptedIn.results[0].warnings, [])
})

test('reports syntax errors, invalidOptionWarnings, and rejects bad options', async () => {
  const syntaxErr = await lint({ code: 'a { color }', config })
  assert.equal(syntaxErr.errored, true)
  assert.equal(syntaxErr.results[0].warnings[0].rule, 'CssSyntaxError')
  assert.equal(syntaxErr.results[0].errored, true)

  const badRule = await lint({ code, config: { rules: { 'not-a-rule': true } } })
  assert.equal(badRule.errored, true)
  assert.equal(badRule.results[0].errored, true)
  assert.match(badRule.results[0].invalidOptionWarnings[0].text, /Unknown rule/)

  const unvalidated = await lint({
    code,
    validate: false,
    config: { rules: { 'not-a-rule': true } },
  })
  assert.deepEqual(unvalidated.results[0].invalidOptionWarnings, [])

  await assert.rejects(() => lint({ code, config: [] }), /config must be an object/)
  await assert.rejects(() => lint({ code, customSyntax: 'html' }), /Unsupported customSyntax/)
  await assert.rejects(() => lint({}), /files.*code/)
  await assert.rejects(() => lint({ code, files: '*.css' }), /Cannot use both/)
})

test('config capability warnings are non-fatal and keep the config path', async (t) => {
  const cwd = realpathSync(mkdtempSync(join(tmpdir(), 'oxstyle-config-warning-')))
  t.after(() => rmSync(cwd, { recursive: true, force: true }))
  writeFileSync(join(cwd, '.oxstylerc.json'), JSON.stringify({
    plugins: ['stylelint-prettier'],
    rules: {},
  }))
  writeFileSync(join(cwd, 'a.css'), 'a {}')

  const result = await lint({ cwd, files: 'a.css' })
  assert.equal(result.errored, false)
  assert.equal(result.results[0].errored, false)
  assert.equal(result.results[0].invalidOptionWarnings.length, 1)
  const warning = result.results[0].invalidOptionWarnings[0].text
  assert.match(warning, /\.oxstylerc\.json/)
  assert.match(warning, /stylelint-prettier/)
  assert.match(warning, /JavaScript plugins are not executed/)
  assert.equal(JSON.parse(result.report)[0].errored, false)

  const syntaxError = await lint({ code, customSyntax: 'postcss-html' }).then(
    () => null,
    (error) => error,
  )
  assert.equal(syntaxError.code, 'InvalidArg')
  assert.match(syntaxError.message, /Unsupported customSyntax: postcss-html/)
  assert.match(syntaxError.message, /Supported built-in syntaxes: css/)
  assert.match(syntaxError.message, /Remove the postcss-html override/)
})

test('invalid languageOptions report exact nested paths through the Node API', async () => {
  const result = await lint({
    code,
    config: {
      languageOptions: {
        syntax: { atRules: { theme: { prelude: 1 } } },
        directionality: { block: 'top-to-bottom', inline: 'bottom-to-top' },
      },
      rules: {},
    },
  })
  const text = result.results[0].invalidOptionWarnings.map((warning) => warning.text).join('\n')
  assert.match(text, /languageOptions\.syntax\.atRules\.theme\.prelude: must be a string/)
  assert.match(text, /languageOptions\.directionality: .*perpendicular axes/)
  assert.doesNotMatch(text, /languageOptions\.directionality\.block/)
  assert.doesNotMatch(text, /invalid type|unknown field/)
  assert.equal(result.errored, true)
  assert.equal(result.results[0].errored, true)
})

test('maps typed errors to node error codes', async (t) => {
  await assert.rejects(
    () => lint({ code, customSyntax: 'html' }),
    (error) => error.code === 'InvalidArg' && /Unsupported customSyntax/.test(error.message),
  )
  await assert.rejects(
    () => lint({ code, config: [] }),
    (error) => error.code === 'InvalidArg' && /config must be an object/.test(error.message),
  )
  const cwd = realpathSync(mkdtempSync(join(tmpdir(), 'oxstyle-errors-')))
  t.after(() => rmSync(cwd, { recursive: true, force: true }))
  await assert.rejects(
    () => lint({ cwd, files: 'missing/**/*.css' }),
    (error) => error.code === 'GenericFailure' && /No files matching/.test(error.message),
  )
})

test('lints and fixes with native jsPlugins through the Node API', async (t) => {
  const cwd = realpathSync(mkdtempSync(join(tmpdir(), 'oxstyle-js-plugin-')))
  t.after(() => rmSync(cwd, { recursive: true, force: true }))
  const pluginApi = new URL('../src-js/plugin.js', import.meta.url).href
  writeFileSync(
    join(cwd, 'plugin.mjs'),
    `import { definePlugin, defineRule } from ${JSON.stringify(pluginApi)};
export default definePlugin({
  meta: { name: 'acme-style', version: '1.0.0' },
  rules: {
    'acme-style/color-no-hex': defineRule({
      meta: {
        fixable: 'safe',
        messages: { unexpected: 'Unexpected hex color "{{color}}".' },
      },
      interests: { nodes: ['Declaration'], views: ['value'] },
      validateOptions(value) {
        return value === true ? [] : [{ message: 'Expected true.' }]
      },
      visit: {
        Declaration(decl, context) {
          if (decl.prop !== 'color') return
          for (const token of decl.value.tokens) {
            if (!/^#[0-9a-f]+$/i.test(token.text)) continue
            context.report({
              node: token,
              messageId: 'unexpected',
              data: { color: token.text },
              fix: { kind: 'safe', edits: [context.edit.replace(token.span, 'currentColor')] },
            })
          }
        },
      },
    }),
  },
});
`,
  )
  const config = {
    jsPlugins: ['./plugin.mjs'],
    rules: { 'acme-style/color-no-hex': [true, { severity: 'warning' }] },
  }
  const result = await lint({ cwd, code: 'a { color: #fff; }', config })
  assert.equal(result.errored, false)
  assert.equal(result.results[0].warnings[0].rule, 'acme-style/color-no-hex')
  assert.equal(result.results[0].warnings[0].severity, 'warning')
  assert.equal(
    result.results[0].warnings[0].text,
    'Unexpected hex color "#fff". (acme-style/color-no-hex)',
  )
  assert.equal(result.ruleMetadata['acme-style/color-no-hex'].fixable, true)

  const fixed = await lint({ cwd, code: 'a { color: #fff; }', config, fix: true })
  assert.equal(fixed.code, 'a { color: currentColor; }')

  const invalid = await lint({
    cwd,
    code: 'a { color: #fff; }',
    config: { ...config, rules: { 'acme-style/color-no-hex': 'bad' } },
  })
  assert.equal(invalid.errored, true)
  assert.match(invalid.results[0].invalidOptionWarnings[0].text, /Expected true/)
})

const cliPath = join(dirname(createRequire(import.meta.url).resolve('oxstyle')), 'cli.js')

function cliProject(t, files) {
  // Temp project per test; t.after removes it even when assertions fail.
  const cwd = realpathSync(mkdtempSync(join(tmpdir(), 'oxstyle-cli-')))
  // A CLI plugin host exits asynchronously after the parent process; retry cleanup
  // while it releases its working directory.
  t.after(() => rmSync(cwd, { recursive: true, force: true, maxRetries: 10, retryDelay: 50 }))
  for (const [name, contents] of Object.entries(files)) {
    const path = join(cwd, name)
    mkdirSync(dirname(path), { recursive: true })
    writeFileSync(path, contents)
  }
  return {
    cwd,
    read: (name) => readFileSync(join(cwd, name), 'utf8'),
    run(args = [], input) {
      const child = spawnSync(process.execPath, [cliPath, ...args], { cwd, input, encoding: 'utf8', timeout: 10_000 })
      assert.ifError(child.error)
      return child
    },
  }
}

test('fixSuggestions opts into suggestion fixes in the Node API and CLI', async (t) => {
  const pluginApi = new URL('../src-js/plugin.js', import.meta.url).href
  const plugin = `import { definePlugin, defineRule } from ${JSON.stringify(pluginApi)};
export default definePlugin({
  rules: {
    'suggest/color': defineRule({
      meta: { messages: { no: 'Use currentColor.' }, fixable: 'suggestion' },
      interests: { nodes: ['Declaration'], views: ['value'] },
      visit: {
        Declaration(decl, context) {
          if (decl.prop !== 'color') return
          const token = decl.value.tokens.find((item) => item.text === '#fff')
          if (!token) return
          context.report({
            node: token,
            messageId: 'no',
            fix: { kind: 'suggestion', edits: [context.edit.replace(token.span, 'currentColor')] },
          })
        },
      },
    }),
  },
});
`
  const config = { jsPlugins: ['./suggestion.mjs'], rules: { 'suggest/color': true } }
  const source = 'a { color: #fff; }'
  const project = cliProject(t, {
    '.oxstylerc.json': JSON.stringify(config),
    'suggestion.mjs': plugin,
    'style.css': source,
  })

  const safeOnly = await lint({ cwd: project.cwd, code: source, config, fix: true })
  assert.equal(safeOnly.code, source)
  assert.equal(safeOnly.results[0].warnings.length, 1)
  assert.equal(safeOnly.results[0].autofixed, undefined)

  const withSuggestions = await lint({
    cwd: project.cwd,
    code: source,
    config,
    fixSuggestions: true,
  })
  assert.equal(withSuggestions.code, 'a { color: currentColor; }')
  assert.equal(withSuggestions.results[0].autofixed, true)
  assert.deepEqual(withSuggestions.results[0].warnings, [])

  await assert.rejects(
    () => lint({ cwd: project.cwd, code: source, config, fix: false, fixSuggestions: true }),
    (error) => error.code === 'InvalidArg' && /fixSuggestions/.test(error.message),
  )

  const safeCli = project.run(['style.css', '--fix'])
  assert.equal(safeCli.status, 2, safeCli.stderr)
  assert.equal(project.read('style.css'), source)
  const suggestionsCli = project.run(['style.css', '--fix-suggestions'])
  assert.equal(suggestionsCli.status, 0, suggestionsCli.stderr)
  assert.equal(project.read('style.css'), 'a { color: currentColor; }')

  const stdin = project.run(
    ['--stdin-filename', 'style.css', '--fix-suggestions'],
    source,
  )
  assert.equal(stdin.status, 0, stdin.stderr)
  assert.equal(stdin.stdout, 'a { color: currentColor; }')
})

test('lints files on disk with globs, formatters, and maxWarnings', async (t) => {
  const project = cliProject(t, {
    '.oxstylerc.json': JSON.stringify({
      rules: { 'color-hex-length': ['short', { severity: 'warning' }] },
    }),
    'a.css': code,
    'b.css': 'a { color: #fff; }',
  })

  const res = await lint({
    cwd: project.cwd,
    files: '*.css',
    maxWarnings: 0,
    formatter: 'json',
  })
  // Like Stylelint, maxWarningsExceeded does not make the lint result errored.
  assert.equal(res.errored, false)
  assert.deepEqual(res.maxWarningsExceeded, { maxWarnings: 0, foundWarnings: 1 })
  assert.equal(JSON.parse(res.report).length, 2)

  const fixed = await lint({
    cwd: project.cwd,
    files: ['a.css'],
    fix: true,
  })
  assert.equal(fixed.results[0].autofixed, true)
  assert.equal(project.read('a.css'), 'a { color: #FFF; }')
})

test('globbyOptions control matching and reject unknown options', async (t) => {
  const cwd = realpathSync(mkdtempSync(join(tmpdir(), 'oxstyle-globby-')))
  t.after(() => rmSync(cwd, { recursive: true, force: true }))
  mkdirSync(join(cwd, '.dot'))
  writeFileSync(join(cwd, 'a.css'), 'a {}')
  writeFileSync(join(cwd, '.dot', 'b.css'), 'b {}')
  const config = { rules: { 'block-no-empty': true } }
  const sources = async (options) =>
    (await lint({ cwd, files: '**/*.css', config, ...options })).results.map((result) =>
      result.source.slice(cwd.length + 1).replaceAll('\\', '/'),
    )

  assert.deepEqual(await sources({}), ['a.css'])
  assert.deepEqual(await sources({ globbyOptions: { dot: true } }), ['.dot/b.css', 'a.css'])
  assert.deepEqual(await sources({ globbyOptions: { dot: true, ignore: ['a.css'] } }), ['.dot/b.css'])
  assert.deepEqual(await sources({ files: '*.{css,scss}' }), ['a.css'])
  assert.deepEqual(
    await sources({
      files: '*.{css,scss}',
      globbyOptions: { braceExpansion: false },
      allowEmptyInput: true,
    }),
    [],
  )
  await assert.rejects(
    () => lint({ cwd, files: '**/*.css', config, globbyOptions: { cwd } }),
    (error) =>
      error.name === 'ConfigurationError' &&
      error.code === 78 &&
      /Invalid globbyOptions configuration: unknown option "cwd"/.test(error.message),
  )
  await assert.rejects(
    () => lint({ cwd, files: '**/*.css', config, globbyOptions: 'bad' }),
    (error) =>
      error.name === 'ConfigurationError' &&
      /Invalid globbyOptions configuration: expected an object/.test(error.message),
  )
})

test('suppress options create and apply suppressions', async (t) => {
  const cwd = realpathSync(mkdtempSync(join(tmpdir(), 'oxstyle-suppress-')))
  t.after(() => rmSync(cwd, { recursive: true, force: true }))
  writeFileSync(join(cwd, 'a.css'), 'a {}')
  const location = join(cwd, 'suppressions.json')
  const config = { rules: { 'block-no-empty': true } }

  const created = await lint({
    cwd,
    files: ['a.css'],
    config,
    suppressRule: ['block-no-empty'],
    suppressLocation: location,
  })
  assert.deepEqual(created.results[0].warnings, [])
  const saved = JSON.parse(readFileSync(location, 'utf8'))
  assert.equal(Object.keys(saved).length, 1)
  assert.equal(Object.values(Object.values(saved)[0])[0].count, 1)

  const applied = await lint({ cwd, files: ['a.css'], config, suppressLocation: location })
  assert.deepEqual(applied.results[0].warnings, [])
  assert.equal(applied.errored, false)

  const missing = join(cwd, 'missing.json')
  await assert.rejects(
    () => lint({ cwd, files: ['a.css'], config, suppressLocation: missing }),
    /suppressions file does not exist/,
  )
  writeFileSync(location, 'not json')
  await assert.rejects(
    () => lint({ cwd, files: ['a.css'], config, suppressLocation: location }),
    /Failed to parse suppressions file at/,
  )
})

test('pruneSuppressions removes stale entries and reports stale diagnostics', async (t) => {
  const cwd = realpathSync(mkdtempSync(join(tmpdir(), 'oxstyle-prune-')))
  t.after(() => rmSync(cwd, { recursive: true, force: true }))
  writeFileSync(join(cwd, 'a.css'), 'a {}')
  writeFileSync(join(cwd, 'clean.css'), 'a { color: red; }')
  const location = join(cwd, 'suppressions.json')
  const config = { rules: { 'block-no-empty': true, 'color-no-invalid-hex': true } }
  const original = JSON.stringify(
    {
      'a.css': {
        'block-no-empty': { count: 2 },
        'color-no-invalid-hex': { count: 1 },
      },
    },
    null,
    2,
  )
  writeFileSync(location, original)

  const stale = await lint({ cwd, files: ['a.css'], config, suppressLocation: location })
  assert.equal(stale.errored, false)
  assert.equal(stale.results[0].warnings.length, 1)
  const diagnostic = stale.results[0].warnings[0]
  assert.equal(diagnostic.rule, 'suppressions')
  assert.equal(diagnostic.severity, 'warning')
  assert.equal(diagnostic.url, undefined)
  assert.equal(stale.ruleMetadata.suppressions, undefined)
  assert.doesNotMatch(stale.report, /stylelint\.io\/user-guide\/rules\/suppressions/)
  assert.match(diagnostic.text, /Stale suppressions in 1 file/)
  assert.match(diagnostic.text, /color-no-invalid-hex/)
  assert.match(diagnostic.text, /--prune-suppressions/)
  assert.match(diagnostic.text, /a\.css \(color-no-invalid-hex\)/)
  assert.match(stale.report, /--prune-suppressions/)
  assert.equal(JSON.parse(stale.report)[0].warnings[0].rule, 'suppressions')
  assert.equal(readFileSync(location, 'utf8'), original)

  const quiet = await lint({
    cwd,
    files: ['a.css'],
    config,
    suppressLocation: location,
    quiet: true,
  })
  assert.deepEqual(quiet.results.flatMap((result) => result.warnings), [])

  const pruned = await lint({
    cwd,
    files: ['a.css', 'clean.css'],
    config,
    suppressLocation: location,
    pruneSuppressions: true,
  })
  assert.equal(pruned.errored, false)
  assert.deepEqual(pruned.results.flatMap((result) => result.warnings), [])
  assert.deepEqual(JSON.parse(readFileSync(location, 'utf8')), {
    'a.css': { 'block-no-empty': { count: 2 } },
  })
  const afterPrune = readFileSync(location, 'utf8')
  await lint({
    cwd,
    files: ['a.css', 'clean.css'],
    config,
    suppressLocation: location,
    pruneSuppressions: true,
  })
  assert.equal(readFileSync(location, 'utf8'), afterPrune)

  const missing = join(cwd, 'missing.json')
  await assert.rejects(
    () => lint({ cwd, files: ['a.css'], config, suppressLocation: missing, pruneSuppressions: true }),
    /suppressions file does not exist/,
  )
  assert.equal(existsSync(missing), false)

  writeFileSync(location, 'not json')
  await assert.rejects(
    () => lint({ cwd, files: ['a.css'], config, suppressLocation: location, pruneSuppressions: true }),
    /Failed to parse suppressions file at/,
  )
  assert.equal(readFileSync(location, 'utf8'), 'not json')
})

test('deleted stale suppressions are diagnosed on the suppressions file, not an unrelated CSS result', async (t) => {
  const cwd = realpathSync(mkdtempSync(join(tmpdir(), 'oxstyle-stale-deleted-')))
  t.after(() => rmSync(cwd, { recursive: true, force: true }))
  writeFileSync(join(cwd, 'clean.css'), 'a { color: red; }')
  const location = join(cwd, 'suppressions.json')
  writeFileSync(location, JSON.stringify({ 'gone.css': { 'block-no-empty': { count: 1 } } }))

  const result = await lint({
    cwd,
    files: ['clean.css'],
    config: { rules: { 'block-no-empty': true } },
    suppressLocation: location,
  })
  assert.equal(result.errored, false)
  const bySource = new Map(result.results.map((entry) => [entry.source, entry]))
  assert.deepEqual(bySource.get(join(cwd, 'clean.css')).warnings, [])
  const maintenance = bySource.get(location)
  assert.ok(maintenance, result.report)
  assert.equal(maintenance.warnings.length, 1)
  assert.equal(maintenance.warnings[0].rule, 'suppressions')
  assert.match(maintenance.warnings[0].text, /gone\.css \(block-no-empty\)/)
  assert.match(maintenance.warnings[0].text, /--prune-suppressions/)
  assert.match(maintenance.warnings[0].text, /clean\.css/)
})

test('CLI and Node pruneSuppressions produce the same suppressions file', async (t) => {
  const project = cliProject(t, {
    '.oxstylerc.json': JSON.stringify({
      rules: { 'block-no-empty': true, 'color-no-invalid-hex': true },
    }),
    'a.css': 'a {}',
    'clean.css': 'a { color: red; }',
  })
  const location = join(project.cwd, 'suppressions.json')
  const initial = JSON.stringify({
    'a.css': {
      'block-no-empty': { count: 2 },
      'color-no-invalid-hex': { count: 1 },
    },
    'clean.css': {},
    'gone.css': { 'block-no-empty': { count: 1 } },
  })

  writeFileSync(location, initial)
  await lint({
    cwd: project.cwd,
    files: ['a.css', 'clean.css'],
    config: { rules: { 'block-no-empty': true, 'color-no-invalid-hex': true } },
    suppressLocation: location,
    pruneSuppressions: true,
  })
  const fromNode = readFileSync(location, 'utf8')

  writeFileSync(location, initial)
  const result = project.run([
    '--prune-suppressions',
    `--suppress-location=${location}`,
    'a.css',
    'clean.css',
  ])
  assert.equal(result.status, 0, result.stderr)
  assert.equal(readFileSync(location, 'utf8'), fromNode)
})

test('languageOptions and referenceFiles reach rules through the Node API', async (t) => {
  const cwd = realpathSync(mkdtempSync(join(tmpdir(), 'oxstyle-refs-')))
  t.after(() => rmSync(cwd, { recursive: true, force: true }))
  writeFileSync(join(cwd, 'tokens.scss'), '.#{$foo} {}\n@keyframes foo {}\n')
  const result = await lint({
    code: '@example custom-ident { foo: 10; bar: red; }\na { animation-name: foo; color: my-global-value; }',
    cwd,
    config: {
      languageOptions: {
        syntax: {
          atRules: {
            example: {
              prelude: '<custom-ident>',
              descriptors: { foo: '<number>', bar: '<color>' },
            },
          },
          cssWideKeywords: ['my-global-value'],
        },
      },
      referenceFiles: [{ files: ['tokens.scss'], customSyntax: 'postcss-scss' }],
      rules: {
        'at-rule-descriptor-no-unknown': true,
        'at-rule-descriptor-value-no-unknown': true,
        'at-rule-prelude-no-invalid': true,
        'declaration-property-value-no-unknown': true,
        'no-unknown-animations': true,
      },
    },
  })
  assert.deepEqual(result.results[0].warnings, [])
  assert.equal(result.errored, false)
})

test('projectAnalysis follows local imports through config and CLI opt-in', async (t) => {
  const project = cliProject(t, {
    '.oxstylerc.json': JSON.stringify({
      projectAnalysis: true,
      rules: { 'no-unknown-custom-properties': true },
    }),
    'tokens.css': ':root { --brand: red; }',
    'entry.css': '@import "./tokens.css";\na { color: var(--brand); }',
  })
  const viaConfig = await lint({ cwd: project.cwd, files: 'entry.css', formatter: 'json' })
  assert.equal(viaConfig.errored, false)
  const viaCli = project.run(['entry.css', '-f', 'json'])
  assert.equal(viaCli.status, 0, viaCli.stderr)
  assert.deepEqual(JSON.parse(viaCli.stderr)[0].warnings, [])

  const off = await lint({
    cwd: project.cwd,
    files: 'entry.css',
    config: { rules: { 'no-unknown-custom-properties': true } },
    formatter: 'json',
  })
  assert.equal(off.errored, true)

  writeFileSync(
    join(project.cwd, '.oxstylerc.json'),
    JSON.stringify({ rules: { 'no-unknown-custom-properties': true } }),
  )
  const flagOff = project.run(['entry.css', '-f', 'json'])
  assert.equal(flagOff.status, 2, flagOff.stderr)
  const flagOn = project.run(['entry.css', '--project-analysis', '-f', 'json'])
  assert.equal(flagOn.status, 0, flagOn.stderr)
  assert.deepEqual(JSON.parse(flagOn.stderr)[0].warnings, [])

  const inline = await lint({
    cwd: project.cwd,
    files: 'entry.css',
    config: { projectAnalysis: true, rules: { 'no-unknown-custom-properties': true } },
    formatter: 'json',
  })
  assert.equal(inline.errored, false)
})

test('CLI expands quoted globs, subtracts exclusions, and finds the nearest JSON config', (t) => {
  const project = cliProject(t, {
    '.oxstylerc.json': JSON.stringify(config),
    '.oxstyleignore': 'vendor/\n',
    '.hidden/style.css': code,
    'node_modules/dep/style.css': code,
    'docker/style.css': code,
    'vendor/style.css': code,
    'top.css': code,
    'src/.oxstylerc.json': JSON.stringify({ rules: { 'color-hex-length': 'long' } }),
    'src/style.scss': code,
    'src/style.sass': 'a\n  color: #FFFFFF\n',
  })
  const result = project.run(['top.css', '**/*.{css,scss,sass}', '!**/docker/**', 'docker/style.css', '-f', 'json'])
  assert.equal(result.status, 2, result.stderr)
  // Formatter output goes to stderr; stdout stays reserved for fixed CSS.
  assert.equal(result.stdout, '')
  const reports = JSON.parse(result.stderr)
  assert.deepEqual(reports.map(({ source }) => source), ['src/style.sass', 'src/style.scss', 'top.css'].map((name) => join(project.cwd, name)))
  assert.deepEqual(reports.map(({ errored }) => errored), [false, false, true])
  const top = project.run(['*.css', '--formatter=json'])
  assert.deepEqual(JSON.parse(top.stderr).map(({ source }) => source), [join(project.cwd, 'top.css')])
})

test('CLI loads JSONC and TypeScript configs including defineConfig', (t) => {
  const jsoncProject = cliProject(t, {
    '.oxstylerc.jsonc': `{
      // line comment
      "rules": { "color-hex-length": "short", },
    }`,
    'style.css': code,
  })
  const jsoncResult = jsoncProject.run(['style.css', '-f', 'json'])
  assert.equal(jsoncResult.status, 2, jsoncResult.stderr)
  assert.equal(JSON.parse(jsoncResult.stderr)[0].warnings[0].rule, 'color-hex-length')

  const defineConfigUrl = pathToFileURL(createRequire(import.meta.url).resolve('oxstyle')).href
  for (const name of ['oxstyle.config.ts', 'oxstyle.config.mts']) {
    const project = cliProject(t, {
      [name]: `import { defineConfig } from ${JSON.stringify(defineConfigUrl)};
export default defineConfig({ rules: { 'color-hex-length': 'short' } });`,
      'style.css': code,
    })
    const result = project.run(['style.css', '-f', 'json'])
    assert.equal(result.status, 2, `${name}: ${result.stderr}`)
    assert.equal(JSON.parse(result.stderr)[0].warnings[0].rule, 'color-hex-length')
  }
})

test('config discovery ignores Stylelint config names and package.json fields', (t) => {
  const project = cliProject(t, {
    '.stylelintrc.json': JSON.stringify({ rules: { 'block-no-empty': null } }),
    'package.json': JSON.stringify({
      name: 'x',
      stylelint: { rules: { 'block-no-empty': null } },
    }),
    'style.css': 'a {}',
  })
  const result = project.run(['style.css', '-f', 'json'])
  assert.equal(result.status, 2, result.stderr)
  const warnings = JSON.parse(result.stderr)[0].warnings
  assert.ok(warnings.some((warning) => warning.rule === 'block-no-empty'))
  assert.doesNotMatch(result.stderr, /No configuration provided/)
})

test('disableNestedConfig uses the root config for nested files', async (t) => {
  const project = cliProject(t, {
    '.oxstylerc.json': JSON.stringify({ rules: { 'color-hex-length': 'short' } }),
    'packages/ui/.oxstylerc.json': JSON.stringify({ rules: { 'color-hex-length': 'long' } }),
    'packages/ui/button.css': 'a { color: #fff; }',
  })

  const nested = await lint({ cwd: project.cwd, files: 'packages/ui/button.css', formatter: 'json' })
  const nestedWarnings = JSON.parse(nested.report)[0].warnings
  assert.equal(nestedWarnings.length, 1)
  assert.match(nestedWarnings[0].text, /"#ffffff"/)

  const root = await lint({
    cwd: project.cwd,
    files: 'packages/ui/button.css',
    formatter: 'json',
    disableNestedConfig: true,
  })
  assert.deepEqual(JSON.parse(root.report)[0].warnings, [])

  const resolvedNested = await resolveConfig('packages/ui/button.css', { cwd: project.cwd })
  assert.deepEqual(resolvedNested.rules['color-hex-length'], ['long'])
  const resolvedRoot = await resolveConfig('packages/ui/button.css', {
    cwd: project.cwd,
    disableNestedConfig: true,
  })
  assert.deepEqual(resolvedRoot.rules['color-hex-length'], ['short'])
})

test('CLI lints without a config using the default recommended preset', (t) => {
  const project = cliProject(t, {
    'style.css': 'a {}',
  })
  const result = project.run(['style.css', '-f', 'json'])
  assert.equal(result.status, 2, result.stderr)
  const rules = JSON.parse(result.stderr)[0].warnings.map((warning) => warning.rule)
  assert.ok(rules.includes('block-no-empty'), `${rules}`)
  assert.ok(!rules.includes('color-no-hex'), `${rules}`)
  assert.ok(!rules.includes('selector-class-pattern'), `${rules}`)
})

test('CLI fixes files in place and can save the stderr report', (t) => {
  const project = cliProject(t, {
    'explicit.json': JSON.stringify({ ...config, ignoreFiles: ['ignored.css'] }),
    '.oxstylerc.json': JSON.stringify({ rules: {} }),
    'style.css': code,
    'ignored.css': code,
  })
  const result = project.run(['*.css', '--config', 'explicit.json', '--fix', '-f', 'json', '--output-file', 'report.json'])
  assert.equal(result.status, 0, result.stderr)
  assert.equal(result.stdout, '')
  assert.equal(project.read('style.css'), 'a { color: #FFF; }')
  assert.equal(project.read('ignored.css'), code)
  assert.equal(project.read('report.json'), result.stderr)
  const [ignored, fixed] = JSON.parse(result.stderr)
  assert.equal(ignored.ignored, true)
  assert.equal(fixed.autofixed, true)
})

test('CLI reads piped CSS and keeps fixed code separate from reports', (t) => {
  const project = cliProject(t, {
    'src/.oxstylerc.json': JSON.stringify(config),
  })
  const args = ['--stdin-filename', 'src/virtual.scss', '--fix', '-f', 'json']
  const result = project.run(args, `// comment\n${code}`)
  assert.equal(result.status, 0, result.stderr)
  assert.equal(result.stdout, '// comment\na { color: #FFF; }')
  const [report] = JSON.parse(result.stderr)
  assert.equal(report.source, join(project.cwd, 'src/virtual.scss'))
  assert.deepEqual(report.warnings, [])
  const empty = project.run([...args, '--stdin'], '')
  assert.equal(empty.status, 0, empty.stderr)
  assert.equal(empty.stdout, '')
  const invalid = project.run(args, 'a { color }')
  assert.equal(invalid.status, 2, invalid.stderr)
  assert.equal(invalid.stdout, 'a { color }')
  assert.equal(JSON.parse(invalid.stderr)[0].warnings[0].rule, 'CssSyntaxError')
})

test('CLI distinguishes usage, config, and lint failures', (t) => {
  const project = cliProject(t, {
    'style.css': code,
    'invalid.json': '{',
    'config.yaml': 'rules: {}\n',
    '.oxstylerc.json': JSON.stringify({ ...config, defaultSeverity: 'warning' }),
  })
  assert.equal(project.run(['absent/**/*.css']).status, 1)
  const empty = project.run(['absent/**/*.css', '--allow-empty-input', '-f', 'json'])
  assert.equal(empty.status, 0, empty.stderr)
  assert.deepEqual(JSON.parse(empty.stderr), [])
  assert.equal(project.run(['--wrong-option']).status, 64)
  assert.equal(project.run(['style.css', '--config', 'invalid.json']).status, 78)
  const unsupported = project.run(['style.css', '--config', 'config.yaml'])
  assert.equal(unsupported.status, 78)
  assert.match(unsupported.stderr, /use JSON/)
  const budget = project.run(['style.css', '--max-warnings', '0'])
  assert.equal(budget.status, 2)
  assert.match(budget.stderr, /Max warnings exceeded/)
  const quiet = project.run(['style.css', '--quiet'])
  assert.equal(quiet.status, 0, quiet.stderr)
  assert.equal(quiet.stderr, '')
})
