//! One stylesheet pass: parses the text, runs the configured rules and applies disable
//! comments. Fix passes reuse these entry points in `project::fix`.

mod fatal;
mod lax;
mod sanitize;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;

use oxc_css_parser::{
    Allocator, ParserBuilder, ParserOptions, Span, Syntax, TemplatePlaceholder,
    ast::Stylesheet,
    error::{Error as ParseError, ErrorKind},
    token::Comment,
};

use self::{
    fatal::{
        RewriteContext, patch_bad_property, patch_interpolated_at_rule_call, patch_media_prelude,
        patch_parse_error,
    },
    lax::lax_mask_parse_error,
    sanitize::{
        blank_charset_rules, is_top_level_colon_declaration, replace_unicode_whitespace,
        sanitize_inline_template, sanitize_parser_rejects,
    },
};
use super::execute::execute_rules;
use crate::{
    diagnostic::{Diagnostic, Fix, FixKind, RuleTiming, Severity, StylelintWarning},
    lint::{
        DisableScope, LintOptions, context::LintContext, diagnostic::LineIndex,
        disable::DisableDirectives, semantic::CssSemantic,
    },
    rules::RuleSet,
};

/// Result of one lint pass over one file.
#[derive(Default)]
pub(crate) struct LintPass {
    pub warnings: Vec<StylelintWarning>,
    pub fixes: Vec<Fix>,
    /// Fixable diagnostics per rule and fix kind in this pass, in report order.
    pub fixers: Vec<(&'static str, FixKind, usize)>,
    /// Fixes applied across all passes of a fix run, per rule, in first-application
    /// order. Empty unless the pass came from `fix_with`.
    pub applied_fixers: Vec<(String, usize)>,
    /// Fatal syntax error. When set, the rules ran over an empty tree (D10).
    pub parse_error: Option<StylelintWarning>,
    /// Number of recoverable syntax errors.
    pub syntax_errors: usize,
    /// Number of fatal parse errors masked in lax fix mode.
    pub masked_parse_errors: usize,
    /// A recoverable parser error that PostCSS treats as fatal in strict mode.
    pub strict_syntax_error: Option<StylelintWarning>,
    /// Per-rule execution timings, empty unless timings were requested.
    pub rule_timings: Vec<RuleTiming>,
}

impl LintPass {
    /// Warnings plus the fatal syntax error, ordered by position and then by rule name.
    pub fn into_warnings(self) -> Vec<StylelintWarning> {
        let mut warnings = self.warnings;
        warnings.extend(self.parse_error);
        warnings
    }
}

/// A warning for the byte range `start..end` of `source`.
fn warning_at(
    source: &str,
    index: &LineIndex,
    (start, end): (u32, u32),
    rule: &'static str,
    severity: &'static str,
    text: String,
) -> StylelintWarning {
    let (line, column) = index.line_col(source, start);
    let (end_line, end_column) = index.line_col(source, end);
    StylelintWarning {
        line,
        column,
        end_line,
        end_column,
        rule,
        severity,
        text,
        fix: None,
    }
}

/// Turns a disable-comment report (`reportDisables` and the `--report-*` rules) into a
/// public warning.
///
/// Unlike rule reports these carry no ` (rule)` suffix: Stylelint's
/// `reportCommentProblem` passes the message to `postcssResult.warn` as is. The warning
/// ends on the last character of the comment, inclusive, as PostCSS reports `source.end`.
fn disable_warning(d: Diagnostic, source: &str, index: &LineIndex) -> StylelintWarning {
    let last = source
        .get(..d.span.end as usize)
        .and_then(|text| text.char_indices().next_back())
        .map_or(d.span.start, |(at, _)| (at as u32).max(d.span.start));
    warning_at(
        source,
        index,
        (d.span.start, last),
        d.rule,
        d.severity.as_str(),
        d.message,
    )
}

/// The `CssSyntaxError` warning for a fatal parser error.
fn syntax_error_warning(input: &str, err: &ParseError) -> StylelintWarning {
    let source = input.strip_prefix('\u{feff}').unwrap_or(input);
    let index = LineIndex::new(source);
    warning_at(
        source,
        &index,
        (err.span.start, err.span.end),
        "CssSyntaxError",
        "error",
        format!("{} (CssSyntaxError)", err.kind),
    )
}

#[derive(Debug, Clone)]
enum ParseFailure {
    Parser(ParseError),
    Panicked,
}

impl ParseFailure {
    fn error(&self) -> Option<&ParseError> {
        match self {
            Self::Parser(error) => Some(error),
            Self::Panicked => None,
        }
    }

    fn warning(&self, input: &str) -> StylelintWarning {
        match self {
            Self::Parser(error) => syntax_error_warning(input, error),
            Self::Panicked => {
                let source = input.strip_prefix('\u{feff}').unwrap_or(input);
                let index = LineIndex::new(source);
                warning_at(
                    source,
                    &index,
                    (0, 0),
                    "CssSyntaxError",
                    "error",
                    "syntax error (CssSyntaxError)".to_owned(),
                )
            }
        }
    }
}

fn parser_attempt<T>(parse: impl FnOnce() -> Result<T, ParseError>) -> Result<T, ParseFailure> {
    match catch_unwind(AssertUnwindSafe(parse)) {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => Err(ParseFailure::Parser(error)),
        Err(_) => Err(ParseFailure::Panicked),
    }
}

/// Recoverable parser errors that PostCSS reports as fatal.
fn recoverable_syntax_error(
    source: &str,
    index: &LineIndex,
    errors: &[ParseError],
) -> Option<StylelintWarning> {
    let error = errors.iter().find(|error| {
        matches!(
            error.kind,
            ErrorKind::EofInBlock
                | ErrorKind::UnterminatedString
                | ErrorKind::BadString
                | ErrorKind::UnclosedParen
        )
    })?;
    let message = match error.kind {
        ErrorKind::EofInBlock => "Unclosed block",
        ErrorKind::UnterminatedString | ErrorKind::BadString => "Unclosed string",
        ErrorKind::UnclosedParen => "Unclosed bracket",
        _ => return None,
    };
    Some(warning_at(
        source,
        index,
        (error.span.start, error.span.end),
        "CssSyntaxError",
        "error",
        format!("{message} (CssSyntaxError)"),
    ))
}

/// Everything one lint run needs besides the text.
struct Run<'r> {
    /// Syntax exposed to rules (`ctx.syntax`).
    syntax: Syntax,
    /// Syntax used by the CSS parser. Usually the same as `syntax`; CSS-in-JS fragments
    /// parse with SCSS so template placeholders tokenize while rules stay in CSS mode.
    parse_syntax: Syntax,
    /// Enable template placeholder tokens and block-contents parsing.
    css_in_js: bool,
    rules: &'r RuleSet,
    quiet: bool,
    options: &'r LintOptions,
    scope: &'r DisableScope,
    collect_fixes: bool,
}

impl Run<'_> {
    /// Parses `parse_source` and lints the result against `input`.
    ///
    /// `parse_source` is `input` itself, or a same-length sanitized copy of it.
    fn parse_and_lint<'a>(
        &self,
        input: &'a str,
        parse_source: &str,
        path: Option<&'a Path>,
    ) -> Result<LintPass, ParseFailure> {
        let allocator = Allocator::default();
        let options = if self.css_in_js {
            ParserOptions {
                template_placeholder: Some(TemplatePlaceholder { prefix: "oxstyle_" }),
                block_contents: true,
            }
        } else {
            ParserOptions::default()
        };
        let mut parser = ParserBuilder::new(&allocator, parse_source)
            .syntax(self.parse_syntax)
            .options(options)
            .comments()
            .build();
        let stylesheet = parser_attempt(|| parser.parse::<Stylesheet>())?;
        Ok(self.lint(
            input,
            &stylesheet,
            parser.comments(),
            parser.recoverable_errors(),
            path,
        ))
    }

    fn lint<'a>(
        &self,
        input: &'a str,
        stylesheet: &'a Stylesheet<'a>,
        comments: &'a [Comment<'a>],
        recoverable_errors: &'a [ParseError],
        path: Option<&'a Path>,
    ) -> LintPass {
        let source = input.strip_prefix('\u{feff}').unwrap_or(input);
        let bom_len = (input.len() - source.len()) as u32;

        let semantic = CssSemantic::build(source, stylesheet);
        let line_index = semantic.line_index();
        let strict_syntax_error = recoverable_syntax_error(source, line_index, recoverable_errors);
        let disables =
            match DisableDirectives::try_parse(comments, source, line_index, self.options) {
                Ok(disables) => disables,
                Err(error) => {
                    let offset = error.offset();
                    return LintPass {
                        parse_error: Some(warning_at(
                            source,
                            line_index,
                            (offset, offset),
                            "CssSyntaxError",
                            "error",
                            format!("{error} (CssSyntaxError)"),
                        )),
                        ..LintPass::default()
                    };
                }
            };
        let mut ctx = LintContext::new(
            source,
            stylesheet,
            comments,
            line_index,
            &disables,
            bom_len != 0,
            self.syntax,
        )
        .with_quiet(self.quiet)
        .with_compute_edit_info(self.options.compute_edit_info)
        .with_language(&self.options.language)
        .with_reference_roots(self.options.reference_roots.as_deref())
        .with_embedded(self.options.embedded.as_ref())
        .with_css_in_js_root(self.css_in_js)
        .with_path(path)
        .with_configured_rules(std::sync::Arc::clone(self.rules.configured_rules()))
        .with_nodes(semantic.nodes())
        .with_timings(self.options.collect_timings);
        execute_rules(&self.rules.active, &semantic, &mut ctx);
        if !self.options.js_plugins.is_empty() {
            match super::plugin::collect_diagnostics(
                self.options,
                source,
                self.syntax,
                &semantic,
                path,
            ) {
                Ok(reports) => {
                    for report in reports {
                        let Some(setting) = self
                            .options
                            .js_rules
                            .iter()
                            .find(|setting| setting.name == report.rule)
                        else {
                            continue;
                        };
                        ctx.set_rule_meta(setting.severity, None);
                        ctx.set_rule_name(report.rule_static);
                        ctx.set_fix_disabled(setting.fix_disabled);
                        ctx.report_with_fix(
                            report.rule_static,
                            report.span,
                            report.message,
                            report.fix,
                        );
                    }
                }
                Err(message) => {
                    const PLUGIN_ERROR_RULE: &str = "oxstyle-plugin-error";
                    ctx.set_rule_meta(Severity::Error, None);
                    ctx.set_rule_name(PLUGIN_ERROR_RULE);
                    ctx.set_fix_disabled(false);
                    ctx.report(
                        PLUGIN_ERROR_RULE,
                        Span { start: 0, end: 0 },
                        format!("Plugin error: {message}"),
                    );
                }
            }
        }
        let rule_timings = ctx.take_rule_timings();

        let (fixes, fixers) = if self.collect_fixes {
            (ctx.fixes(), ctx.fixer_counts_by_kind())
        } else {
            (Vec::new(), Vec::new())
        };
        let mut warnings = ctx.into_warnings(self.quiet);
        // `ctx` is gone, so every `is_suppressed` call has already recorded its
        // `(rule, line)` pair.
        if disables.has_directives() {
            for diagnostic in disables.collect_disable_diagnostics(self.options, self.scope) {
                if self.quiet && diagnostic.severity.as_str() == "warning" {
                    continue;
                }
                warnings.push(disable_warning(diagnostic, source, line_index));
            }
        }

        let mut pass = LintPass {
            warnings,
            fixes,
            fixers,
            applied_fixers: Vec::new(),
            parse_error: None,
            syntax_errors: recoverable_errors.len(),
            masked_parse_errors: 0,
            strict_syntax_error,
            rule_timings,
        };

        // Rules saw offsets into the BOM-less text; fix consumers apply them to `input`.
        // A zero-width deletion at offset 0 asks to remove the leading BOM itself
        // (`@stylistic/unicode-bom`): it must cover the stripped prefix rather than
        // shift past it.
        if bom_len != 0 {
            for fix in pass
                .fixes
                .iter_mut()
                .chain(pass.warnings.iter_mut().filter_map(|w| w.fix.as_mut()))
            {
                for edit in &mut fix.edits {
                    if edit.span.start == 0 && edit.span.end == 0 && edit.replacement.is_empty() {
                        edit.span.start = 0;
                        edit.span.end = bom_len;
                    } else {
                        edit.span.start += bom_len;
                        edit.span.end += bom_len;
                    }
                }
            }
        }
        pass
    }
}

/// Lints with default run options: no `ignoreDisables`, no `report*Disables`.
#[cfg(test)]
pub(crate) fn lint_once(input: &str, syntax: Syntax, rules: &RuleSet, quiet: bool) -> LintPass {
    lint_once_with(
        input,
        syntax,
        rules,
        quiet,
        &LintOptions::default(),
        &DisableScope::default(),
    )
}

/// Lints with resolved run options (`ignoreDisables`, `configurationComment`,
/// `report*Disables`, `languageOptions`).
///
/// A fatal syntax error yields a pass with `parse_error` set. Before giving up, the text is
/// retried with constructs `oxc_css_parser` rejects but PostCSS accepts neutralized (exotic
/// Unicode whitespace, `@charset` rules); the rules still read the original text.
///
/// If every retry fails, the rules run over an empty tree and the full text, so rules that
/// scan the raw text still report next to the `CssSyntaxError` (deviation D10).
#[cfg(test)]
pub(crate) fn lint_once_with(
    input: &str,
    syntax: Syntax,
    rules: &RuleSet,
    quiet: bool,
    options: &LintOptions,
    scope: &DisableScope,
) -> LintPass {
    lint_once_with_path(input, syntax, rules, quiet, options, scope, None, true)
}

pub(crate) fn lint_once_with_path<'a>(
    input: &'a str,
    syntax: Syntax,
    rules: &RuleSet,
    quiet: bool,
    options: &LintOptions,
    scope: &DisableScope,
    path: Option<&'a Path>,
    collect_fixes: bool,
) -> LintPass {
    lint_once_with_path_mode(
        input,
        syntax,
        rules,
        quiet,
        options,
        scope,
        path,
        collect_fixes,
        false,
    )
}

/// Lax fix passes also mask remaining fatal parse errors so Stylelint's
/// `postcss-safe-parser` behavior can continue instead of reporting a parse error.
pub(crate) fn lint_once_with_path_lax<'a>(
    input: &'a str,
    syntax: Syntax,
    rules: &RuleSet,
    quiet: bool,
    options: &LintOptions,
    scope: &DisableScope,
    path: Option<&'a Path>,
    collect_fixes: bool,
) -> LintPass {
    lint_once_with_path_mode(
        input,
        syntax,
        rules,
        quiet,
        options,
        scope,
        path,
        collect_fixes,
        true,
    )
}

fn lint_once_with_path_mode<'a>(
    input: &'a str,
    syntax: Syntax,
    rules: &RuleSet,
    quiet: bool,
    options: &LintOptions,
    scope: &DisableScope,
    path: Option<&'a Path>,
    collect_fixes: bool,
    allow_lax_fallback: bool,
) -> LintPass {
    lint_once_with_parser_mode(
        input,
        syntax,
        syntax,
        false,
        rules,
        quiet,
        options,
        scope,
        path,
        collect_fixes,
        allow_lax_fallback,
    )
}

/// Lints one extracted CSS-in-JS template. Rules see CSS syntax; the parser runs in
/// SCSS mode with template placeholders and block-content roots enabled.
pub(crate) fn lint_css_in_js_fragment<'a>(
    input: &'a str,
    rules: &RuleSet,
    quiet: bool,
    options: &LintOptions,
    scope: &DisableScope,
    path: Option<&'a Path>,
    collect_fixes: bool,
    allow_lax_fallback: bool,
) -> LintPass {
    lint_once_with_parser_mode(
        input,
        Syntax::Css,
        Syntax::Scss,
        true,
        rules,
        quiet,
        options,
        scope,
        path,
        collect_fixes,
        allow_lax_fallback,
    )
}

#[allow(clippy::too_many_arguments)]
fn lint_once_with_parser_mode<'a>(
    input: &'a str,
    syntax: Syntax,
    parse_syntax: Syntax,
    css_in_js: bool,
    rules: &RuleSet,
    quiet: bool,
    options: &LintOptions,
    scope: &DisableScope,
    path: Option<&'a Path>,
    collect_fixes: bool,
    allow_lax_fallback: bool,
) -> LintPass {
    let run = Run {
        syntax,
        parse_syntax,
        css_in_js,
        rules,
        quiet,
        options,
        scope,
        collect_fixes,
    };
    let template_source = if options.embedded.as_ref().is_some_and(|info| info.inline) {
        sanitize_inline_template(input)
    } else {
        None
    };
    let err = match run.parse_and_lint(input, template_source.as_deref().unwrap_or(input), path) {
        Ok(pass) => return pass,
        Err(err) => err,
    };
    // Repair SCSS interpolation calls in at-rule preludes on the original text
    // so `//` comments and disable directives remain visible to the parser.
    let mut raw_candidate = input.to_owned();
    let mut raw_error = err.clone();
    for _ in 0..32 {
        let patched = {
            let Some(error) = raw_error.error() else {
                break;
            };
            let context = RewriteContext::from_error(&raw_candidate, error);
            patch_interpolated_at_rule_call(&context)
        };
        let Some(patched) = patched else {
            break;
        };
        match run.parse_and_lint(input, &patched, path) {
            Ok(pass) => return pass,
            Err(error) => {
                raw_candidate = patched;
                raw_error = error;
            }
        }
    }
    // Retry direct repairs for malformed at-rule preludes and declaration
    // properties before the broader sanitizer renames known at-rules.
    let direct_patch = err.error().and_then(|error| {
        let context = RewriteContext::from_error(input, error);
        patch_media_prelude(&context).or_else(|| patch_bad_property(&context))
    });
    if let Some(patched) = direct_patch
        && let Ok(pass) = run.parse_and_lint(input, &patched, path)
    {
        return pass;
    }
    // Retry top-level `:...` input as the empty stylesheet PostCSS's empty-name
    // declaration represents; rules scanning raw text still read `input`.
    if is_top_level_colon_declaration(input) {
        let blanked = " ".repeat(input.len());
        if let Ok(pass) = run.parse_and_lint(input, &blanked, path) {
            return pass;
        }
    }
    // Retry with exotic Unicode whitespace replaced by ASCII spaces of the same byte length.
    let sanitized = replace_unicode_whitespace(input);
    if let Some(sanitized) = &sanitized
        && let Ok(pass) = run.parse_and_lint(input, sanitized, path)
    {
        return pass;
    }
    // Retry with `@charset` rules blanked out: the parser is stricter than PostCSS about them.
    let base = sanitized.as_deref().unwrap_or(input);
    if let Some(blanked) = blank_charset_rules(base)
        && let Ok(pass) = run.parse_and_lint(input, &blanked, path)
    {
        return pass;
    }
    // Retry with constructs PostCSS accepts but the parser rejects neutralized in place.
    let (mut candidate, mut current_error) = match sanitize_parser_rejects(base, parse_syntax) {
        Some(sanitized) => match run.parse_and_lint(input, &sanitized, path) {
            Ok(pass) => return pass,
            Err(error) => (sanitized, error),
        },
        None => (base.to_owned(), err.clone()),
    };
    // Keep patching the next fatal error (such as a missing semicolon before the
    // statement the parser stopped at) until the file parses or no patch applies.
    for _ in 0..32 {
        let Some(error) = current_error.error() else {
            break;
        };
        let Some(patched) = patch_parse_error(&candidate, error) else {
            break;
        };
        match run.parse_and_lint(input, &patched, path) {
            Ok(pass) => return pass,
            Err(error) => {
                candidate = patched;
                current_error = error;
            }
        }
    }
    if allow_lax_fallback {
        let mut masked = candidate;
        let mut fallback_error = current_error;
        let max_attempts = input.len().saturating_add(1).min(4096);
        for attempt in 1..=max_attempts {
            let Some(error) = fallback_error.error() else {
                break;
            };
            let Some(next) = lax_mask_parse_error(&masked, error) else {
                break;
            };
            match run.parse_and_lint(input, &next, path) {
                Ok(mut pass) => {
                    pass.masked_parse_errors = attempt;
                    return pass;
                }
                Err(error) => {
                    masked = next;
                    fallback_error = error;
                }
            }
        }
    }
    // No retry helped: run the rules over an empty tree and the full text, so that rules
    // scanning the raw text still report, then attach the syntax error (D10).
    let mut pass = run.parse_and_lint(input, "", path).unwrap_or_default();
    pass.parse_error = Some(err.warning(input));
    pass
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::{fatal::FATAL_PARSE_REWRITES, lax::LAX_MASK_CASES};
    use crate::config::{Config, ConfigStore};
    use crate::lint::LintPatch;

    const BOM: char = '\u{feff}';
    const RULES: &str = r#""rules":{"block-no-empty":true}"#;

    /// One lint pass for `source` under the given JSON config.
    fn lint_with(source: &str, config: &str, quiet: bool) -> LintPass {
        let store = ConfigStore::new(Config::from_json_str(config).unwrap(), LintPatch::default());
        let resolved = store.resolve(None);
        lint_once_with(
            source,
            Syntax::Css,
            resolved.rule_set(),
            quiet,
            &resolved.options,
            &resolved.disable_scope,
        )
    }

    fn lint(source: &str, config: &str) -> LintPass {
        lint_with(source, config, false)
    }

    /// Warnings for `source` under the given JSON config.
    fn warnings(source: &str, config: &str) -> Vec<StylelintWarning> {
        lint(source, config).into_warnings()
    }

    /// Names of the rules that fired for `source` under the given JSON config.
    fn fired(source: &str, config: &str) -> Vec<&'static str> {
        warnings(source, config)
            .into_iter()
            .map(|w| w.rule)
            .collect()
    }

    fn positions(warnings: &[StylelintWarning]) -> Vec<(usize, usize, usize, usize, &'static str)> {
        warnings
            .iter()
            .map(|w| (w.line, w.column, w.end_line, w.end_column, w.rule))
            .collect()
    }

    #[test]
    fn parser_panics_are_explicit_failures_with_the_stable_syntax_warning() {
        let failure = parser_attempt::<()>(|| panic!("parser debug assertion")).unwrap_err();
        assert!(matches!(failure, ParseFailure::Panicked));
        assert!(failure.error().is_none());
        let warning = failure.warning("a {}");
        assert_eq!(warning.rule, "CssSyntaxError");
        assert_eq!(warning.text, "syntax error (CssSyntaxError)");
        assert_eq!(
            (
                warning.line,
                warning.column,
                warning.end_line,
                warning.end_column
            ),
            (1, 1, 1, 1)
        );
    }

    // ---- disable comments ------------------------------------------------------------

    #[test]
    fn an_out_of_order_disable_comment_is_a_syntax_error() {
        let config = format!("{{{RULES}}}");
        let pass = lint("/* stylelint-enable */\na {}\n", &config);
        let error = pass.parse_error.expect("syntax error");
        assert_eq!(error.rule, "CssSyntaxError");
        assert_eq!(error.text, "No rules have been disabled (CssSyntaxError)");
        assert_eq!((error.line, error.column), (1, 1));
    }

    #[test]
    fn disable_next_line_suppresses_and_counts_as_used() {
        let config = format!(r#"{{{RULES},"reportNeedlessDisables":true}}"#);
        let rules = fired(
            "/* stylelint-disable-next-line block-no-empty */\na {}\n",
            &config,
        );
        assert!(!rules.contains(&"block-no-empty"));
        assert!(!rules.contains(&"--report-needless-disables"));
    }

    #[test]
    fn needless_disable_is_reported() {
        let config = format!(r#"{{{RULES},"reportNeedlessDisables":true}}"#);
        let rules = fired(
            "/* stylelint-disable block-no-empty */\na { color: red; }\n",
            &config,
        );
        assert!(rules.contains(&"--report-needless-disables"));
    }

    #[test]
    fn needless_disable_warning_points_at_the_directive() {
        let config = format!(r#"{{{RULES},"reportNeedlessDisables":true}}"#);
        let found = warnings(
            "/* stylelint-disable block-no-empty */\na { color: red; }\n",
            &config,
        );
        let needless = found
            .iter()
            .find(|w| w.rule == "--report-needless-disables")
            .expect("the needless disable must be reported");
        assert_eq!(needless.line, 1);
        assert_eq!(needless.text, "Needless disable for \"block-no-empty\"");
    }

    #[test]
    fn reports_are_off_by_default() {
        let config = format!("{{{RULES}}}");
        let rules = fired(
            "/* stylelint-disable block-no-empty */\na { color: red; }\n",
            &config,
        );
        assert!(rules.iter().all(|rule| !rule.starts_with("--")));
    }

    #[test]
    fn ignore_disables_still_counts_the_directive_as_used() {
        let config = format!(r#"{{{RULES},"ignoreDisables":true,"reportNeedlessDisables":true}}"#);
        let rules = fired(
            "/* stylelint-disable-next-line block-no-empty */\na {}\n",
            &config,
        );
        assert!(rules.contains(&"block-no-empty"));
        assert!(!rules.contains(&"--report-needless-disables"));
    }

    #[test]
    fn a_quiet_warning_does_not_make_a_directive_useful() {
        let config = r#"{"rules":{"block-no-empty":[true,{"severity":"warning"}]},"reportNeedlessDisables":true}"#;
        let source = "/* stylelint-disable-next-line block-no-empty */\na {}\n";
        let rules: Vec<_> = lint_with(source, config, true)
            .into_warnings()
            .into_iter()
            .map(|w| w.rule)
            .collect();
        assert_eq!(rules, ["--report-needless-disables"]);
    }

    #[test]
    fn ignore_disables_keeps_suppressed_warnings() {
        let config = format!(r#"{{{RULES},"ignoreDisables":true}}"#);
        let rules = fired(
            "/* stylelint-disable-next-line block-no-empty */\na {}\n",
            &config,
        );
        assert!(rules.contains(&"block-no-empty"));
    }

    #[test]
    fn invalid_scope_disable_is_reported() {
        let config = format!(r#"{{{RULES},"reportInvalidScopeDisables":true}}"#);
        let rules = fired(
            "/* stylelint-disable foo-bar */\na { color: red; }\n",
            &config,
        );
        assert!(rules.contains(&"--report-invalid-scope-disables"));
    }

    #[test]
    fn descriptionless_and_unscoped_disables_are_reported() {
        let config = format!(
            r#"{{{RULES},"reportDescriptionlessDisables":true,"reportUnscopedDisables":true}}"#
        );
        let rules = fired("/* stylelint-disable */\na {}\n", &config);
        assert!(rules.contains(&"--report-descriptionless-disables"));
        assert!(rules.contains(&"--report-unscoped-disables"));

        let rules = fired("/* stylelint-disable -- why */\na {}\n", &config);
        assert!(!rules.contains(&"--report-descriptionless-disables"));
    }

    #[test]
    fn per_rule_report_disables_flags_the_directive() {
        let config = r#"{"rules":{"block-no-empty":[true,{"reportDisables":true}]}}"#;
        let rules = fired(
            "/* stylelint-disable-next-line block-no-empty */\na {}\n",
            config,
        );
        assert!(rules.contains(&"reportDisables"));
    }

    #[test]
    fn a_file_without_rules_still_reports_needless_disables() {
        let config = r#"{"rules":{},"reportNeedlessDisables":true}"#;
        let rules = fired("/* stylelint-disable */\na { color: red; }\n", config);
        assert!(rules.contains(&"--report-needless-disables"));
    }

    // ---- rule engines ----------------------------------------------------------------

    #[test]
    fn rule_runs_through_the_engine() {
        let rules = fired(
            "/**/\na { color: red; }\n",
            r#"{"rules":{"comment-no-empty":true}}"#,
        );
        assert_eq!(rules, ["comment-no-empty"]);
    }

    #[test]
    fn disabled_rule_does_not_run() {
        let rules = fired("/**/\n", r#"{"rules":{"comment-no-empty":null}}"#);
        assert!(rules.is_empty());
    }

    #[test]
    fn rule_respects_disable_directives() {
        let rules = fired(
            "/* stylelint-disable-next-line comment-no-empty */\n/**/\n",
            r#"{"rules":{"comment-no-empty":true}}"#,
        );
        assert!(rules.is_empty());
    }

    #[test]
    fn multiple_rules_run_together() {
        let rules = fired(
            "/**/\na {}\n",
            r#"{"rules":{"comment-no-empty":true,"block-no-empty":true}}"#,
        );
        assert_eq!(rules, ["comment-no-empty", "block-no-empty"]);
    }

    /// Severity and custom message must reach every rule.
    #[test]
    fn severity_and_custom_message_apply_to_rules() {
        for rule in ["comment-no-empty", "block-no-empty"] {
            let config = format!(
                r#"{{"rules":{{"{rule}":[true,{{"severity":"warning","message":"custom"}}]}}}}"#
            );
            let found = warnings("/**/\na {}\n", &config);
            assert_eq!(found.len(), 1, "{rule}");
            assert_eq!(found[0].severity, "warning", "{rule}");
            assert_eq!(found[0].text, format!("custom ({rule})"), "{rule}");
        }
    }

    #[test]
    fn quiet_mode_drops_warnings_but_keeps_errors() {
        let config =
            r#"{"rules":{"block-no-empty":[true,{"severity":"warning"}],"comment-no-empty":true}}"#;
        let source = "/**/\na {}\n";
        let loud: Vec<_> = lint_with(source, config, false)
            .into_warnings()
            .into_iter()
            .map(|w| w.rule)
            .collect();
        assert!(loud.contains(&"block-no-empty"));
        assert!(loud.contains(&"comment-no-empty"));

        let quiet: Vec<_> = lint_with(source, config, true)
            .into_warnings()
            .into_iter()
            .map(|w| w.rule)
            .collect();
        assert_eq!(quiet, ["comment-no-empty"]);
    }

    // ---- syntax errors ---------------------------------------------------------------

    /// Inputs that are likely to be fatal for the parser.
    /// If the test below reports that none is fatal, copy an input from the runner tests.
    const BROKEN: [&str; 6] = ["a { color: red", "}", "@media", "a {", "{", "a { b: ( }"];

    #[test]
    fn a_fatal_syntax_error_leaves_tree_based_rules_silent() {
        let configs = [
            r#"{"rules":{"block-no-empty":true,"comment-no-empty":true}}"#,
            r#"{"rules":{}}"#,
        ];
        let mut fatal = 0;
        for config in configs {
            for source in BROKEN {
                let pass = lint(source, config);
                let Some(error) = &pass.parse_error else {
                    continue;
                };
                fatal += 1;
                assert_eq!(error.rule, "CssSyntaxError", "{source:?}");
                assert!(error.text.ends_with("(CssSyntaxError)"), "{source:?}");
                assert!(pass.warnings.is_empty(), "{source:?}");
                assert!(pass.fixes.is_empty(), "{source:?}");
                let all = pass.into_warnings();
                assert_eq!(all.len(), 1, "{source:?}");
                assert_eq!(all[0].rule, "CssSyntaxError", "{source:?}");
            }
        }
        assert!(
            fatal > 0,
            "none of the samples is a fatal syntax error; use an input from the runner tests"
        );
    }

    #[test]
    fn unmatched_closing_parentheses_in_values_do_not_make_the_file_fatal() {
        let config = r#"{"rules":{"length-zero-no-unit":true}}"#;
        let source = "a { right: clamp(50rem, 50vw, 0rem))); }\nb { color: ); }\n";
        let pass = lint(source, config);
        assert!(pass.parse_error.is_none(), "{:?}", pass.parse_error);
        assert!(
            pass.warnings.iter().all(|w| w.rule != "CssSyntaxError"),
            "{:?}",
            pass.warnings
        );
    }

    #[test]
    fn a_trailing_comma_in_a_selector_list_is_tolerated_like_postcss() {
        let config = r#"{"rules":{"no-descending-specificity":true}}"#;
        let source = "b a, { color: red; } a, { color: red; }";
        let pass = lint(source, config);
        assert!(pass.parse_error.is_none(), "{:?}", pass.parse_error);
        assert_eq!(pass.warnings.len(), 1, "{:?}", pass.warnings);
        assert_eq!(pass.warnings[0].line, 1);
        assert_eq!(pass.warnings[0].column, 22);
    }

    #[test]
    fn a_top_level_colon_declaration_is_not_a_fatal_error() {
        let config =
            r#"{"rules":{"selector-no-qualifying-type":true,"no-irregular-whitespace":true}}"#;
        for source in [":lang(a.bar)", ":lang(\"en\u{a0}us \")"] {
            let pass = lint(source, config);
            assert!(
                pass.parse_error.is_none(),
                "{source:?}: {:?}",
                pass.parse_error
            );
            assert!(pass.warnings.is_empty(), "{source:?}: {:?}", pass.warnings);
        }
    }

    // ---- BOM -------------------------------------------------------------------------

    const BOM_CONFIG: &str = r#"{"rules":{"block-no-empty":true,"length-zero-no-unit":true}}"#;
    const BOM_SOURCE: &str = "a {}\nb { margin: 0px; }\n";

    #[test]
    fn a_bom_does_not_shift_reported_positions() {
        let plain = lint(BOM_SOURCE, BOM_CONFIG);
        let with_bom = lint(&format!("{BOM}{BOM_SOURCE}"), BOM_CONFIG);
        assert!(!plain.warnings.is_empty());
        assert_eq!(positions(&plain.warnings), positions(&with_bom.warnings));
    }

    #[test]
    fn fix_spans_account_for_a_leading_bom() {
        let plain = lint(BOM_SOURCE, BOM_CONFIG);
        let with_bom = lint(&format!("{BOM}{BOM_SOURCE}"), BOM_CONFIG);
        let spans = |pass: &LintPass| -> Vec<(u32, u32)> {
            pass.fixes
                .iter()
                .flat_map(|fix| &fix.edits)
                .map(|edit| (edit.span.start, edit.span.end))
                .collect()
        };
        assert!(
            !plain.fixes.is_empty(),
            "length-zero-no-unit should offer a fix; pick another fixable rule"
        );
        let shift = BOM.len_utf8() as u32;
        let expected: Vec<_> = spans(&plain)
            .into_iter()
            .map(|(start, end)| (start + shift, end + shift))
            .collect();
        assert_eq!(spans(&with_bom), expected);
    }

    // ---- LintPass --------------------------------------------------------------------

    #[test]
    fn into_warnings_keeps_report_order_and_appends_the_parse_error() {
        let at = |line, column, rule| StylelintWarning {
            line,
            column,
            end_line: line,
            end_column: column,
            rule,
            severity: "error",
            text: String::new(),
            fix: None,
        };
        let pass = LintPass {
            warnings: vec![at(2, 1, "b"), at(1, 5, "z"), at(1, 5, "a"), at(1, 1, "m")],
            parse_error: Some(at(1, 3, "CssSyntaxError")),
            ..LintPass::default()
        };
        let order: Vec<&str> = pass.into_warnings().iter().map(|w| w.rule).collect();
        assert_eq!(order, ["b", "z", "a", "m", "CssSyntaxError"]);
    }

    // ---- @charset retry --------------------------------------------------------------

    #[test]
    fn a_charset_prelude_the_parser_rejects_does_not_hide_the_rest_of_the_file() {
        let config = r#"{"rules":{"at-charset-rule-no-invalid":true,"block-no-empty":true}}"#;
        let pass = lint("@charset utf-8;\na {}\n", config);
        assert!(pass.parse_error.is_none(), "{:?}", pass.parse_error);
        assert_eq!(
            fired("@charset utf-8;\na {}\n", config),
            ["at-charset-rule-no-invalid", "block-no-empty"]
        );
    }

    #[test]
    fn a_broken_file_stays_fatal_when_it_also_has_a_charset_rule() {
        let config = r#"{"rules":{"at-charset-rule-no-invalid":true}}"#;
        let mut checked = 0;
        for source in BROKEN {
            if lint(source, config).parse_error.is_none() {
                continue;
            }
            checked += 1;
            let pass = lint(&format!("@charset utf-8;\n{source}"), config);
            assert!(pass.parse_error.is_some(), "{source:?}");
        }
        assert!(checked > 0, "none of the samples is a fatal syntax error");
    }

    #[test]
    fn a_fatal_syntax_error_still_runs_text_scanning_rules_differs_from_stylelint() {
        // Stylelint reports only the `CssSyntaxError` here (D10); the fallback also
        // runs raw-text rules over the original source.
        let config = r#"{"rules":{"string-no-newline":true}}"#;
        let pass = lint("}\na { content: 'one\ntwo'; }", config);
        assert!(pass.parse_error.is_some());
        assert_eq!(pass.warnings.len(), 1, "{:?}", pass.warnings);
        assert_eq!(pass.warnings[0].rule, "string-no-newline");
    }

    #[test]
    fn a_string_with_a_raw_newline_reports_without_a_fatal_error() {
        // PostCSS accepts a newline inside a string; the rule reports it and no
        // `CssSyntaxError` is produced.
        let config = r#"{"rules":{"string-no-newline":true}}"#;
        let pass = lint("a[href^='one\ntwo'] { display: block; }", config);
        assert!(pass.parse_error.is_none(), "{:?}", pass.parse_error);
        assert_eq!(pass.warnings.len(), 1, "{:?}", pass.warnings);
        assert_eq!(pass.warnings[0].rule, "string-no-newline");
    }

    // ---- exotic whitespace -----------------------------------------------------------

    #[test]
    fn exotic_whitespace_never_causes_a_fatal_error() {
        for ch in ['\u{a0}', '\u{2003}', '\u{3000}'] {
            let source = format!("a {{{ch}color: red;{ch}}}\n");
            let pass = lint(&source, r#"{"rules":{"block-no-empty":true}}"#);
            assert!(pass.parse_error.is_none(), "{ch:?}: {:?}", pass.parse_error);
        }
    }

    #[test]
    fn fatal_and_lax_pipelines_have_named_rewrite_tables() {
        let fatal: Vec<_> = FATAL_PARSE_REWRITES
            .iter()
            .map(|rewrite| rewrite.name)
            .collect();
        assert_eq!(
            fatal,
            [
                "media-prelude",
                "bad-property",
                "missing-semicolon",
                "trailing-comma-selector",
                "important-annotation",
                "keyframe-block",
                "braced-rule-block",
                "one-of-variable",
                "whitespace-before-property",
                "interpolated-at-rule-call",
                "selector-placeholder",
            ]
        );
        let lax: Vec<_> = LAX_MASK_CASES.iter().map(|case| case.name).collect();
        assert_eq!(
            lax,
            ["trailing-char", "slash-comment", "at-rule", "word-or-char"]
        );
    }
}
