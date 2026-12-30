/**
 * Public authoring types for native oxstyle JavaScript plugins.
 *
 * Native plugins are loaded through the `jsPlugins` configuration property
 * (separate from Stylelint's `plugins`). Rules declare static node and view
 * interests, visit read-only projections of the Rust model and report raw
 * findings plus text edits. The host owns severity, messages, disable comments,
 * quiet mode, `disableFix`, ignore rules, fix overlap, rollback, repeated fix
 * passes and cache keys.
 */

/** A UTF-16 code-unit range in the source text, half-open `[start, end)`. */
export interface Span {
  /** UTF-16 code-unit offset from the start of the file. */
  readonly start: number
  /** Exclusive UTF-16 code-unit offset from the start of the file. */
  readonly end: number
}

/** A single non-overlapping replacement edit in UTF-16 coordinates. */
export interface Edit {
  readonly span: Span
  readonly text: string
}

/** A fix attached to a report. `--fix` applies only `safe` fixes; `--fix-suggestions` or `fixSuggestions` opts into `suggestion` fixes. */
export interface Fix {
  readonly kind: "safe" | "suggestion"
  readonly edits: readonly Edit[]
}

/** A lexical token projected from a declaration value or prelude. */
export interface ValueToken {
  readonly type:
    | "ident"
    | "word"
    | "number"
    | "percentage"
    | "dimension"
    | "string"
    | "function"
    | "comma"
    | "slash"
    | "colon"
    | "close-paren"
    | "other"
  readonly text: string
  readonly span: Span
}

/** A lexed value, declaration value or at-rule prelude. */
export interface ValueView {
  readonly text: string
  readonly span: Span
  readonly tokens: readonly ValueToken[]
}

/** Fields shared by every projected node. */
export interface NodeBase {
  readonly kind: string
  readonly span: Span
  /** Original source text covered by `span`. */
  readonly text: string
}

/** A projected declaration. `value` is present only when the rule declares `"value"`. */
export interface DeclarationNode extends NodeBase {
  readonly kind: "Declaration"
  readonly prop: string
  readonly propSpan: Span
  readonly important: boolean
  readonly value?: ValueView
}

/** A projected at-rule. `prelude` is present only when the rule declares `"prelude"`. */
export interface AtRuleNode extends NodeBase {
  readonly kind: "AtRule"
  readonly name: string
  readonly nameSpan: Span
  readonly prelude?: ValueView
}

/** A projected qualified rule. `selector` is present only with the `"selector"` view. */
export interface QualifiedRuleNode extends NodeBase {
  readonly kind: "QualifiedRule"
  readonly selector?: ValueView
}

/** The whole document, visited through the special `"Document"` node kind. */
export interface DocumentNode extends NodeBase {
  readonly kind: "Document"
  readonly source: string
  readonly path: string | null
  readonly syntax: "css" | "scss" | "sass" | "less"
}

/** Any projected node passed to a visitor. */
export type NodeView =
  | DeclarationNode
  | AtRuleNode
  | QualifiedRuleNode
  | DocumentNode
  | (NodeBase & { readonly kind: string })

/** Node kinds a rule can subscribe to. */
export type NodeKind =
  | "Document"
  | "Stylesheet"
  | "QualifiedRule"
  | "Rule"
  | "UnknownQualifiedRule"
  | "AtRule"
  | "Declaration"
  | "SimpleBlock"
  | "KeyframeBlock"
  | "KeyframeSelector"
  | "ImportantAnnotation"
  | "ImportPrelude"
  | "LayerName"
  | "CustomMedia"
  | "CustomSelectorPrelude"
  | "ScopePrelude"
  | "UnknownAtRulePrelude"
  | "MediaQueryList"
  | "MediaQuery"
  | "MediaCondition"
  | "MediaFeature"
  | "ContainerPrelude"
  | "ContainerCondition"
  | "StyleQuery"
  | "SupportsCondition"
  | "SupportsDecl"
  | "SelectorList"
  | "ComplexSelector"
  | "RelativeSelector"
  | "CompoundSelector"
  | "Combinator"
  | "TypeSelector"
  | "TagNameSelector"
  | "UniversalSelector"
  | "IdSelector"
  | "ClassSelector"
  | "AttributeSelector"
  | "PseudoClassSelector"
  | "PseudoElementSelector"
  | "NestingSelector"
  | "Nth"
  | "AnPlusB"
  | "Function"
  | "Calc"
  | "CalcParenthesized"
  | "Url"
  | "Dimension"
  | "Percentage"
  | "Number"
  | "Ratio"
  | "HexColor"
  | "InterpolableStr"
  | "Str"
  | "InterpolableIdent"
  | "Ident"
  | "BracketBlock"
  | "UnicodeRange"
  | "Delimiter"
  | "SassVariableDeclaration"
  | "SassIfAtRule"
  | "SassNestingDeclaration"
  | "UnknownSassAtRule"
  | "LessVariableDeclaration"
  | "LessMixinDefinition"
  | "LessDetachedRuleset"
  | "Placeholder"

/** Optional views a rule can request from projected nodes. */
export type ViewKind = "value" | "selector" | "prelude"

/** Static node and view interests declared by a rule. */
export interface RuleInterests {
  /** Node kinds whose handlers the rule declares. */
  readonly nodes: readonly NodeKind[]
  /** Projected views the rule reads. Only these fields are exposed. */
  readonly views?: readonly ViewKind[]
}

/** A validation problem returned by `validateOptions`. */
export interface ValidationIssue {
  readonly message: string
  /** Optional option path relative to the rule setting, e.g. `"ignore"`. */
  readonly path?: string
}

/** Rule metadata shown by tooling and documentation. */
export interface RuleMeta {
  readonly description?: string
  readonly url?: string
  readonly fixable?: boolean | "safe" | "suggestion"
  readonly messages?: Readonly<Record<string, string>>
}

/** Read-only source text view passed to visitors. */
export interface SourceText {
  readonly text: string
  readonly length: number
}

/** Read-only document view passed to visitors. */
export interface ReadonlyDocument {
  readonly source: string
  readonly syntax: "css" | "scss" | "sass" | "less"
  readonly path: string | null
}

/** Input accepted by `context.report`. */
export interface ReportInput {
  /** Node, value token or explicit span the finding applies to. */
  readonly node: NodeView | ValueToken | Span
  /** Template key from `meta.messages`. */
  readonly messageId?: string
  /** Literal message text used when `messageId` is absent. */
  readonly message?: string
  /** Data interpolated into `{{name}}` placeholders in the template. */
  readonly data?: Readonly<Record<string, string | number | boolean>>
  /** Optional safe or suggestion fix made of non-overlapping text edits. */
  readonly fix?: Fix
}

/** Host services passed to every visitor. */
export interface RuleContext {
  /** Primary option value from the rule configuration. */
  readonly options: unknown
  /** Secondary option object from the rule configuration (including universal options). */
  readonly secondary: unknown
  readonly source: SourceText
  readonly document: ReadonlyDocument
  readonly edit: {
    replace(span: Span, text: string): Edit
    remove(span: Span): Edit
    insert(offset: number, text: string): Edit
  }
  report(input: ReportInput): void
}

/** A rule visitor invoked for one projected node. */
export type RuleVisitor = (node: any, context: RuleContext) => void

/** A native oxstyle rule definition. */
export interface Rule {
  readonly meta: RuleMeta
  readonly interests: RuleInterests
  /** Optional synchronous validator for the rule's primary option. */
  validateOptions?(value: unknown): readonly ValidationIssue[] | string[] | void | null | undefined
  /** Handlers keyed by node kind. */
  readonly visit: Partial<Record<NodeKind | string, RuleVisitor>>
}

/** A native oxstyle plugin module default export. */
export interface Plugin {
  readonly meta?: {
    readonly name?: string
    readonly version?: string
    readonly description?: string
  }
  readonly rules: Readonly<Record<string, Rule>>
}

/** Identity helper that preserves a rule's inferred type. */
export declare function defineRule<const T extends Rule>(rule: T): T

/** Identity helper that preserves a plugin's inferred type. */
export declare function definePlugin<const T extends Plugin>(plugin: T): T

declare const api: {
  definePlugin: typeof definePlugin
  defineRule: typeof defineRule
}

export default api
