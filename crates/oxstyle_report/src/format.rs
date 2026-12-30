//! Formatter selection and the context passed to formatter implementations.

use std::collections::BTreeMap;

use crate::Formatter;
use crate::formatters::{
    agent_report, checkstyle_report, compact_report, github_report, gitlab_report, json_report,
    junit_report, sarif_report, string_report, tap_report, unix_report, verbose_report,
};
use crate::render::RenderContext;
use crate::result::{LintResult, RuleMetadata};
use crate::style::Painter;

/// The resolved render context plus the rule metadata the formatters need.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Context<'context> {
    pub(crate) render: RenderContext<'context>,
    pub(crate) rule_metadata: &'context BTreeMap<String, RuleMetadata>,
}

impl<'context> Context<'context> {
    pub(crate) fn new(
        render: &RenderContext<'context>,
        rule_metadata: &'context BTreeMap<String, RuleMetadata>,
    ) -> Self {
        Self {
            render: *render,
            rule_metadata,
        }
    }

    pub(crate) fn painter(&self) -> Painter {
        Painter {
            color: self.render.color,
            hyperlinks: self.render.hyperlinks,
        }
    }
}

/// Renders lint results with the selected formatter.
///
/// # Panics
///
/// Panics for a [`Severity`](crate::Severity) other than `error` or `warning`
/// in the `string` and `verbose` formatters, as Stylelint throws for it.
#[must_use]
pub(crate) fn render<'context>(
    formatter: Formatter,
    entries: &[LintResult],
    ctx: &Context<'context>,
) -> String {
    match formatter {
        Formatter::Agent => agent_report(entries, ctx),
        Formatter::Checkstyle => checkstyle_report(entries, ctx),
        Formatter::Compact => compact_report(entries),
        Formatter::Github => github_report(entries, ctx),
        Formatter::Gitlab => gitlab_report(entries, ctx),
        Formatter::Json => json_report(entries),
        Formatter::Junit => junit_report(entries, ctx),
        Formatter::Sarif => sarif_report(entries, ctx),
        Formatter::String => string_report(entries, ctx),
        Formatter::Tap => tap_report(entries),
        Formatter::Unix => unix_report(entries),
        Formatter::Verbose => verbose_report(entries, ctx),
    }
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, path::Path};

    use super::*;
    use crate::render::RenderContext;
    use crate::result::{LintResult, Severity, Warning};

    #[test]
    fn render_dispatches_each_formatter_to_its_implementation() {
        let metadata = BTreeMap::new();
        let render_context = RenderContext::new(Some(Path::new(".")), Path::new("."));
        let context = Context::new(&render_context, &metadata);
        let entries = [LintResult {
            source: Some("a.css".into()),
            errored: true,
            warnings: vec![Warning {
                line: Some(1),
                column: Some(1),
                end_line: Some(1),
                end_column: Some(2),
                rule: Some("r".into()),
                severity: Some(Severity::Error),
                text: "Oops".into(),
                ..Warning::default()
            }],
            ..LintResult::default()
        }];

        let cases = [
            (Formatter::Agent, agent_report(&entries, &context)),
            (Formatter::Checkstyle, checkstyle_report(&entries, &context)),
            (Formatter::Compact, compact_report(&entries)),
            (Formatter::Github, github_report(&entries, &context)),
            (Formatter::Gitlab, gitlab_report(&entries, &context)),
            (Formatter::Json, json_report(&entries)),
            (Formatter::Junit, junit_report(&entries, &context)),
            (Formatter::Sarif, sarif_report(&entries, &context)),
            (Formatter::String, string_report(&entries, &context)),
            (Formatter::Tap, tap_report(&entries)),
            (Formatter::Unix, unix_report(&entries)),
            (Formatter::Verbose, verbose_report(&entries, &context)),
        ];
        for (formatter, expected) in cases {
            assert_eq!(
                render(formatter, &entries, &context),
                expected,
                "{formatter:?}"
            );
        }
    }
}
