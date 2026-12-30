use serde::Serialize;

use crate::result::{Deprecation, InvalidOptionWarning, LintResult, ParseError, Warning};

/// Renders lint results as JSON with the shape Stylelint produces.
///
/// Warnings are *not* preprocessed: parse errors are not folded into
/// `warnings`, severities are not defaulted, and nothing is sorted.
///
/// # Panics
///
/// Panics if `serde_json` cannot serialise a report. That cannot happen for
/// this type: it holds no maps with non-string keys and no floats.
#[must_use]
pub(crate) fn json_report(entries: &[LintResult]) -> String {
    // `jsonFormatter` passes `omitPrivateProperties` as the `JSON.stringify`
    // replacer: `key.startsWith('_') ? undefined : value`. It runs on every key
    // at every depth, and `undefined` deletes the key from an object; inside an
    // array it would become `null`, but array keys are indices and never match.
    //
    // The only key this exists for is `_postcssResult`, the PostCSS AST carrier
    // that no formatter reads. It is not modelled here at all, and no
    // serialised name of any report type is underscore-prefixed, so the
    // replacer is the identity on this shape and omitting it is byte-equal.
    //
    // The object keys are serialized in exactly this order. `ignored` and
    // `autofixed` are only ever assigned `true` (or left `undefined`), so
    // omitting them when false matches `JSON.stringify`.
    let mut output = Vec::new();
    serde_json::to_writer(&mut output, &JsonResults(entries))
        .expect("a lint report is always serialisable");
    String::from_utf8(output).expect("a lint report is always valid UTF-8")
}

/// Serializes the results in Stylelint's JSON shape without allocating a
/// `Vec<JsonResult>`.
struct JsonResults<'results>(&'results [LintResult]);

impl<'results> Serialize for JsonResults<'results> {
    fn serialize<Serializer>(
        &self,
        serializer: Serializer,
    ) -> Result<Serializer::Ok, Serializer::Error>
    where
        Serializer: serde::Serializer,
    {
        serializer.collect_seq(self.0.iter().map(|entry| JsonResult {
            source: entry.source.as_deref(),
            deprecations: &entry.deprecations,
            invalid_option_warnings: &entry.invalid_option_warnings,
            parse_errors: &entry.parse_errors,
            errored: entry.errored,
            warnings: &entry.warnings,
            ignored: entry.ignored,
            autofixed: entry.autofixed,
        }))
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct JsonResult<'entry> {
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<&'entry str>,
    deprecations: &'entry [Deprecation],
    invalid_option_warnings: &'entry [InvalidOptionWarning],
    parse_errors: &'entry [ParseError],
    errored: bool,
    warnings: &'entry [Warning],
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    ignored: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    autofixed: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::result::{
        Deprecation, InvalidOptionWarning, LintResult, ParseError, Severity, Warning, WarningFix,
    };

    #[test]
    fn json_report_serialises_every_optional_field_and_omits_false_flags() {
        let entry = LintResult {
            source: None,
            errored: true,
            warnings: vec![Warning {
                line: Some(1),
                column: Some(2),
                end_line: Some(1),
                end_column: Some(5),
                fix: Some(WarningFix {
                    range: [0, 3],
                    text: "x".to_owned(),
                }),
                rule: Some("r".to_owned()),
                severity: Some(Severity::Warning),
                text: "t".to_owned(),
                url: Some("u".to_owned()),
            }],
            parse_errors: vec![ParseError {
                line: None,
                column: Some(1),
                stylelint_type: "CssSyntaxError".to_owned(),
                text: "bad".to_owned(),
            }],
            deprecations: vec![Deprecation {
                text: "d".to_owned(),
                reference: Some("ref".to_owned()),
            }],
            invalid_option_warnings: vec![InvalidOptionWarning {
                text: "oops".to_owned(),
            }],
            ignored: true,
            autofixed: false,
            ..LintResult::default()
        };
        assert_eq!(
            json_report(&[entry]),
            concat!(
                r#"[{"deprecations":[{"text":"d","reference":"ref"}],"#,
                r#""invalidOptionWarnings":[{"text":"oops"}],"#,
                r#""parseErrors":[{"column":1,"stylelintType":"CssSyntaxError","text":"bad"}],"#,
                r#""errored":true,"warnings":[{"line":1,"column":2,"endLine":1,"endColumn":5,"#,
                r#""fix":{"range":[0,3],"text":"x"},"rule":"r","severity":"warning","#,
                r#""text":"t","url":"u"}],"ignored":true}]"#,
            ),
        );
    }
}
