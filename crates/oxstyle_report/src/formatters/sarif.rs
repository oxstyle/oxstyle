use serde::Serialize;

use crate::format::Context;
use crate::result::{LintResult, Severity};

use super::path::display_source;
use super::{PreparedWarning, append_prepared_warnings, warning_without_rule_suffix};

const SARIF_VERSION: &str = "2.1.0";
const SARIF_SCHEMA: &str =
    "https://docs.oasis-open.org/sarif/sarif/v2.1.0/errata01/os/schemas/sarif-schema-2.1.0.json";

#[derive(Serialize)]
struct SarifLog {
    version: &'static str,
    #[serde(rename = "$schema")]
    schema: &'static str,
    runs: Vec<SarifRun>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifRun {
    tool: SarifTool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    artifacts: Vec<SarifArtifact>,
    results: Vec<SarifResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    column_kind: Option<&'static str>,
}

#[derive(Serialize)]
struct SarifTool {
    driver: SarifToolComponent,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifToolComponent {
    name: &'static str,
    version: &'static str,
    information_uri: &'static str,
    rules: Vec<SarifReportingDescriptor>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifReportingDescriptor {
    id: String,
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    short_description: Option<SarifMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    help_uri: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    properties: Option<SarifRuleProperties>,
}

#[derive(Serialize)]
struct SarifRuleProperties {
    category: &'static str,
    fix: &'static str,
}

#[derive(Serialize)]
struct SarifMessage {
    text: String,
}

#[derive(Serialize)]
struct SarifArtifact {
    location: SarifArtifactLocation,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifArtifactLocation {
    uri: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    index: Option<usize>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifResult {
    rule_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    rule_index: Option<usize>,
    level: &'static str,
    message: SarifMessage,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    locations: Vec<SarifLocation>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifLocation {
    physical_location: SarifPhysicalLocation,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifPhysicalLocation {
    artifact_location: SarifArtifactLocation,
    #[serde(skip_serializing_if = "Option::is_none")]
    region: Option<SarifRegion>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifRegion {
    start_line: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    start_column: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    end_line: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    end_column: Option<usize>,
}

#[derive(Default)]
struct SarifArtifacts {
    artifacts: Vec<SarifArtifact>,
    indices: rustc_hash::FxHashMap<String, usize>,
}

impl SarifArtifacts {
    fn get_or_insert(&mut self, uri: String) -> usize {
        if let Some(&index) = self.indices.get(&uri) {
            return index;
        }
        let index = self.artifacts.len();
        self.indices.insert(uri.clone(), index);
        self.artifacts.push(SarifArtifact {
            location: SarifArtifactLocation { uri, index: None },
        });
        index
    }
}

struct SarifBuilder {
    artifacts: SarifArtifacts,
    rule_indices: rustc_hash::FxHashMap<String, usize>,
    rules: Vec<SarifReportingDescriptor>,
    results: Vec<SarifResult>,
    has_columns: bool,
}

impl SarifBuilder {
    fn new() -> Self {
        Self {
            artifacts: SarifArtifacts::default(),
            rule_indices: rustc_hash::FxHashMap::default(),
            rules: Vec::new(),
            results: Vec::new(),
            has_columns: false,
        }
    }

    fn get_rule_index<'context>(&mut self, rule_id: &str, ctx: &Context<'context>) -> usize {
        if let Some(&index) = self.rule_indices.get(rule_id) {
            return index;
        }
        let rule_metadata = ctx.rule_metadata.get(rule_id);
        let rule_descriptor = rule_metadata.and_then(|metadata| metadata.descriptor);
        let descriptor = SarifReportingDescriptor {
            id: rule_id.to_owned(),
            name: rule_id.to_owned(),
            short_description: rule_descriptor
                .filter(|descriptor| !descriptor.description.is_empty())
                .map(|descriptor| SarifMessage {
                    text: descriptor.description.to_owned(),
                }),
            help_uri: rule_metadata.and_then(|metadata| metadata.url.clone()),
            properties: rule_descriptor.map(|descriptor| SarifRuleProperties {
                category: descriptor.category,
                fix: descriptor.fix,
            }),
        };
        let index = self.rules.len();
        self.rules.push(descriptor);
        self.rule_indices.insert(rule_id.to_owned(), index);
        index
    }

    fn location(&mut self, source: &str, warning: &PreparedWarning<'_>) -> Option<SarifLocation> {
        if source.is_empty() {
            return None;
        }
        let uri = source.replace('\\', "/");
        let index = self.artifacts.get_or_insert(uri.clone());
        if warning.column.is_some() {
            self.has_columns = true;
        }
        let region = warning
            .line
            .filter(|line| *line != 0)
            .map(|start_line| SarifRegion {
                start_line,
                start_column: warning.column.filter(|column| *column != 0),
                end_line: warning.end_line.filter(|line| *line != 0),
                end_column: warning.end_column.filter(|column| *column != 0),
            });
        Some(SarifLocation {
            physical_location: SarifPhysicalLocation {
                artifact_location: SarifArtifactLocation {
                    uri,
                    index: Some(index),
                },
                region,
            },
        })
    }

    fn add_warning<'context>(
        &mut self,
        warning: &PreparedWarning<'_>,
        source: &str,
        ctx: &Context<'context>,
    ) {
        let rule = warning
            .rule
            .filter(|rule| !rule.is_empty())
            .unwrap_or("oxstyle");
        let rule_index = self.get_rule_index(rule, ctx);
        let location = self.location(source, warning);
        self.results.push(SarifResult {
            rule_id: rule.to_owned(),
            rule_index: Some(rule_index),
            level: match warning.severity {
                Severity::Error => "error",
                Severity::Warning => "warning",
                Severity::Info | Severity::Success | Severity::Unknown(_) => "note",
            },
            message: SarifMessage {
                text: warning_without_rule_suffix(warning.rule, warning.text.as_ref()).to_owned(),
            },
            locations: location.into_iter().collect(),
        });
    }

    fn finish(self) -> SarifLog {
        SarifLog {
            version: SARIF_VERSION,
            schema: SARIF_SCHEMA,
            runs: vec![SarifRun {
                tool: SarifTool {
                    driver: SarifToolComponent {
                        name: "oxstyle",
                        version: env!("CARGO_PKG_VERSION"),
                        information_uri: "https://oxstyle.vercel.app/",
                        rules: self.rules,
                    },
                },
                artifacts: self.artifacts.artifacts,
                results: self.results,
                column_kind: self.has_columns.then_some("utf16CodeUnits"),
            }],
        }
    }
}

/// Outputs a SARIF 2.1.0 report.
pub(crate) fn sarif_report<'context>(entries: &[LintResult], ctx: &Context<'context>) -> String {
    let mut builder = SarifBuilder::new();
    let mut prepared_warnings = Vec::new();
    for entry in entries {
        let source = display_source(entry.source.as_deref(), ctx);
        prepared_warnings.clear();
        append_prepared_warnings(entry, &mut prepared_warnings);
        for warning in &prepared_warnings {
            builder.add_warning(warning, &source, ctx);
        }
    }
    serde_json::to_string_pretty(&builder.finish()).expect("a SARIF report is always serializable")
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::Path;

    use super::*;
    use crate::formatters::test_support::{context_at, entry, warning};
    use crate::result::{Fixable, RuleDescriptor, RuleMetadata, Severity};

    #[test]
    fn sarif_report_includes_tool_rules_artifacts_and_utf16_locations() {
        let mut metadata = BTreeMap::default();
        metadata.insert(
            "color-no-invalid-hex".to_owned(),
            RuleMetadata {
                url: None,
                deprecated: false,
                fixable: Fixable::No,
                descriptor: Some(RuleDescriptor {
                    description: "Disallow invalid hex colors.",
                    category: "correctness",
                    fix: "none",
                }),
            },
        );
        metadata.insert(
            "block-no-empty".to_owned(),
            RuleMetadata {
                url: None,
                deprecated: false,
                fixable: Fixable::No,
                descriptor: Some(RuleDescriptor {
                    description: "Disallow empty blocks.",
                    category: "suspicious",
                    fix: "none",
                }),
            },
        );
        let ctx = context_at(Path::new("/work"), Path::new("/"), &metadata);
        let mut error = warning(
            Some(1),
            Some(2),
            "color-no-invalid-hex",
            Severity::Error,
            "Unexpected invalid hex color",
        );
        error.end_line = Some(1);
        error.end_column = Some(5);
        let data = entry(
            "/work/a.css",
            vec![
                error,
                warning(
                    Some(2),
                    Some(3),
                    "block-no-empty",
                    Severity::Warning,
                    "Unexpected empty block",
                ),
            ],
        );
        let text = sarif_report(&[data], &ctx);
        let value: serde_json::Value = serde_json::from_str(&text).expect("valid SARIF JSON");
        assert_eq!(value["version"], "2.1.0");
        assert_eq!(
            value["$schema"],
            "https://docs.oasis-open.org/sarif/sarif/v2.1.0/errata01/os/schemas/sarif-schema-2.1.0.json"
        );
        let run = &value["runs"][0];
        assert_eq!(run["tool"]["driver"]["name"], "oxstyle");
        assert_eq!(run["tool"]["driver"]["rules"].as_array().unwrap().len(), 2);
        assert_eq!(run["artifacts"].as_array().unwrap().len(), 1);
        assert_eq!(run["columnKind"], "utf16CodeUnits");
        let results = run["results"].as_array().unwrap();
        assert_eq!(results.len(), 2);
        assert_eq!(results[0]["ruleId"], "color-no-invalid-hex");
        assert_eq!(results[0]["ruleIndex"], 0);
        assert_eq!(results[0]["level"], "error");
        assert_eq!(
            results[0]["message"]["text"],
            "Unexpected invalid hex color"
        );
        let location = &results[0]["locations"][0]["physicalLocation"];
        assert_eq!(location["artifactLocation"]["uri"], "a.css");
        assert_eq!(location["artifactLocation"]["index"], 0);
        assert_eq!(location["region"]["startLine"], 1);
        assert_eq!(location["region"]["startColumn"], 2);
        assert_eq!(location["region"]["endLine"], 1);
        assert_eq!(location["region"]["endColumn"], 5);
        assert_eq!(results[1]["ruleId"], "block-no-empty");
        assert_eq!(results[1]["level"], "warning");
        let rule = &run["tool"]["driver"]["rules"][0];
        assert_eq!(rule["id"], "color-no-invalid-hex");
        assert_eq!(
            rule["shortDescription"]["text"],
            "Disallow invalid hex colors."
        );
        assert_eq!(rule["properties"]["category"], "correctness");
        assert_eq!(rule["properties"]["fix"], "none");
        let empty: serde_json::Value =
            serde_json::from_str(&sarif_report(&[], &ctx)).expect("valid SARIF JSON");
        assert!(empty["runs"][0].get("columnKind").is_none());
        assert!(empty["runs"][0]["results"].as_array().unwrap().is_empty());
    }
}
