/**
 * Public types for `oxstyle/plugin/testing`.
 *
 * `testRule` runs a native oxstyle plugin rule through the production Node API,
 * Rust parser, plugin host and policy layer. Fixtures describe source code and
 * expected diagnostics; there is no PostCSS node mock or Stylelint rule shim.
 */

import type { Plugin, Span } from "./plugin.js";

/** Source syntax accepted by the plugin test harness. */
export type TestSyntax = "css" | "scss" | "sass" | "less";

/** Severity accepted by the plugin test harness. */
export type TestSeverity = "error" | "warning";

/** A string or regular expression used for message assertions. */
export type MessageMatcher = string | RegExp;

/** Expected fix behavior for a reject fixture. */
export interface FixExpectation {
  /**
   * `safe` fixes are applied by `--fix`; `suggestion` fixes are exposed only as
   * edit info and must leave the source unchanged.
   */
  kind: "safe" | "suggestion";
  /**
   * Expected fixed source for a safe fix, or the source produced by applying the
   * edit info of a suggestion fix.
   */
  output: string;
  /**
   * Set for a safe fix that the host rolls back because the fixed source would
   * not reparse. `output` must equal the original source.
   */
  rollback?: boolean;
}

/** One expected diagnostic inside a reject fixture or assertion helper call. */
export interface ExpectedWarning {
  /** Expected rule id. Defaults to the top-level `rule`. */
  rule?: string;
  /**
   * Expected message without the trailing ` (rule-name)` suffix. Strings must
   * match exactly; regular expressions test the message.
   */
  message?: MessageMatcher;
  /** Expected full warning text, including the ` (rule-name)` suffix if present. */
  text?: MessageMatcher;
  /** Expected 1-based start line. */
  line?: number;
  /** Expected 1-based start column, counted in UTF-16 code units. */
  column?: number;
  /** Expected 1-based exclusive end line. */
  endLine?: number;
  /** Expected 1-based exclusive end column, counted in UTF-16 code units. */
  endColumn?: number;
  /**
   * Expected UTF-16 code-unit span. Asserting a span converts the warning's
   * line/column position using the fixture's `code`.
   */
  span?: Span | readonly [start: number, end: number];
  /** Expected severity. */
  severity?: TestSeverity;
  /** Expected warning URL, when the rule or secondary option sets one. */
  url?: string;
}

/** Fields shared by accept and reject fixtures. */
export interface FixtureBase {
  /** Source text passed to the linter. */
  code: string;
  /** Virtual filename used for syntax detection and overrides. */
  filename?: string;
  /** Syntax for this fixture. Defaults to the top-level `syntax`. */
  syntax?: TestSyntax;
  /** Rule setting value for this fixture. Defaults to the top-level `config`. */
  config?: unknown;
  /** Override the `quiet` lint option for this fixture. */
  quiet?: boolean;
  /** Override the `ignoreDisables` lint option for this fixture. */
  ignoreDisables?: boolean;
}

/** A fixture expected to produce no warnings. */
export interface AcceptFixture extends FixtureBase {
  /** Assert that configuration ignore patterns skip this fixture. */
  ignored?: boolean;
}

/** A fixture expected to produce one or more warnings in a specific order. */
export interface RejectFixture extends FixtureBase, ExpectedWarning {
  /** Expected diagnostics, asserted as an ordered sequence. */
  warnings?: readonly ExpectedWarning[];
  /** Optional fix assertion run through the production fix pipeline. */
  fix?: FixExpectation;
}

/** A configuration validation error expected from a lint run. */
export interface ConfigErrorFixture {
  /** Rule setting value that should fail validation. Defaults to the top-level `config`. */
  config?: unknown;
  /** Rule id to configure. Defaults to the top-level `rule`. */
  rule?: string;
  /** Plugin module path or package specifier override for this case. */
  plugin?: string;
  /** Source text used for the validation run. Defaults to `"a {}"`. */
  code?: string;
  /** Virtual filename for the validation run. */
  filename?: string;
  /** Syntax for the validation run. */
  syntax?: TestSyntax;
  /** Expected configuration path portion of the error, such as `rules.acme/rule`. */
  path?: string;
  /** Expected message text or pattern. Strings match the full text or a substring. */
  message: MessageMatcher;
}

/** Options accepted by `testRule`. */
export interface TestRuleOptions {
  /**
   * Plugin object or module path. Objects created by `definePlugin` remember
   * their defining module so the real module is loaded through `jsPlugins`.
   * Inline plugin objects are serialized into a temporary module; keep inline
   * functions self-contained.
   */
  plugin: Plugin | string;
  /** Rule id configured and asserted by this test run. */
  rule: string;
  /** Syntax used by fixtures that do not override it. Defaults to `"css"`. */
  syntax?: TestSyntax;
  /** Rule setting value (`true`, an array `[primary, secondary]`, `null`, ...). */
  config?: unknown;
  /** Working directory for resolving relative plugin paths and fixture filenames. */
  cwd?: string;
  /** Quiet lint option applied to fixtures that do not override it. */
  quiet?: boolean;
  /** `ignoreDisables` lint option applied to fixtures that do not override it. */
  ignoreDisables?: boolean;
  /** Default severity configured for the loaded plugin rule. */
  defaultSeverity?: TestSeverity;
  /** Fixtures expected to report no diagnostics. */
  accept?: ReadonlyArray<string | AcceptFixture>;
  /** Fixtures expected to report diagnostics, optionally with fix assertions. */
  reject?: readonly RejectFixture[];
  /** Config validation errors expected while loading the plugin rule. */
  configErrors?: readonly ConfigErrorFixture[];
}

/** Counts of fixtures checked by `testRule`. */
export interface TestRuleSummary {
  accepted: number;
  rejected: number;
  configErrors: number;
}

/** Options shared by assertion helpers. */
export interface AssertOptions {
  /** Fixture source text, required when an expected warning asserts `span`. */
  code?: string;
  /** Default expected rule id for assertions that omit `rule`. */
  rule?: string;
  /** Label included in assertion failure messages. */
  label?: string;
}

/**
 * Defines a native plugin rule test through the production oxstyle host.
 *
 * Resolves after every fixture and configuration-error case matches.
 */
export declare function testRule(options: TestRuleOptions): Promise<TestRuleSummary>;

/**
 * Asserts that one warning matches an expected fixture.
 *
 * `message` compares the message without the trailing ` (rule-name)` suffix.
 * `span` uses UTF-16 code-unit offsets and requires `options.code`.
 */
export declare function assertWarning(
  warning: unknown,
  expected: ExpectedWarning | string,
  options?: AssertOptions,
): void;

/**
 * Asserts the exact warning sequence, including count, order, rule id, message,
 * UTF-16 span or line/column positions, severity and optional URL.
 */
export declare function assertWarnings(
  warnings: readonly unknown[],
  expected: ExpectedWarning | readonly ExpectedWarning[],
  options?: AssertOptions,
): void;

declare const api: {
  testRule: typeof testRule;
  assertWarning: typeof assertWarning;
  assertWarnings: typeof assertWarnings;
};

export default api;
