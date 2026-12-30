//! Diagnostics, fixes, severities and configuration issues.
//!
//! Configuration validation produces [`Issue`]s without I/O; lint rules produce
//! [`Diagnostic`]s that the engine turns into [`StylelintWarning`]s.

use std::{
    fmt::{self, Write as _},
    path::{Path, PathBuf},
    time::Duration,
};

use memchr::memchr_iter;
use oxc_css_parser::Span;
use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    #[default]
    Error,
    Warning,
}

impl Severity {
    #[inline]
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
        }
    }
}

/// Accumulated execution time for one rule across the linted files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuleTiming {
    pub rule: String,
    pub duration: Duration,
    pub calls: usize,
}

/// `EditInfo` attached to a warning when `computeEditInfo` is enabled.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditInfo {
    /// Half-open UTF-16 code unit range `[start, end]`.
    pub range: [u32; 2],
    /// Replacement text for the range.
    pub text: String,
}

/// Kind of a fix. `--fix` applies only `Safe` fixes; `Suggestion` fixes are
/// visible only through edit info.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum FixKind {
    #[default]
    Safe,
    Suggestion,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    pub span: Span,
    pub replacement: String,
}

impl Edit {
    /// Creates a new replacement edit covering `span`.
    #[inline]
    #[must_use]
    pub fn new(span: Span, replacement: impl Into<String>) -> Self {
        Self {
            span,
            replacement: replacement.into(),
        }
    }

    /// Creates a deletion edit covering `span`.
    #[inline]
    #[must_use]
    pub fn delete(span: Span) -> Self {
        Self {
            span,
            replacement: String::new(),
        }
    }

    /// Returns `true` if this edit is a zero-length insertion (`span.start == span.end`).
    #[inline]
    #[must_use]
    pub const fn is_insertion(&self) -> bool {
        self.span.start == self.span.end
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Fix {
    pub edits: Vec<Edit>,
    pub kind: FixKind,
    /// The range the fix is about when it is wider than its edits (Stylelint's `fix.node`).
    /// It only decides whether edit info is skipped because of an overlap with an earlier
    /// fix; it does not change what is applied.
    pub node: Option<Span>,
    /// The extracted `<style>`/`style=` source range for `postcss-html` edit info.
    pub(crate) html_section: Option<Span>,
}

impl Fix {
    /// Creates an empty no-op fix.
    #[inline]
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            edits: Vec::new(),
            kind: FixKind::Safe,
            node: None,
            html_section: None,
        }
    }

    /// Creates a fix with a single replacement edit.
    #[inline]
    #[must_use]
    pub fn single(span: Span, replacement: impl Into<String>) -> Self {
        Self {
            edits: vec![Edit::new(span, replacement)],
            kind: FixKind::Safe,
            node: None,
            html_section: None,
        }
    }

    /// Creates a fix that deletes `span`.
    #[inline]
    #[must_use]
    pub fn delete(span: Span) -> Self {
        Self::single(span, String::new())
    }

    /// Creates a fix that inserts `text` immediately before `span`.
    #[inline]
    #[must_use]
    pub fn insert_before(span: Span, text: impl Into<String>) -> Self {
        Self::single(
            Span {
                start: span.start,
                end: span.start,
            },
            text,
        )
    }

    /// Creates a fix that inserts `text` immediately after `span`.
    #[inline]
    #[must_use]
    pub fn insert_after(span: Span, text: impl Into<String>) -> Self {
        Self::single(
            Span {
                start: span.end,
                end: span.end,
            },
            text,
        )
    }

    /// Creates a composite fix from multiple edits.
    #[inline]
    #[must_use]
    pub fn from_edits(edits: Vec<Edit>) -> Self {
        Self {
            edits,
            kind: FixKind::Safe,
            node: None,
            html_section: None,
        }
    }

    /// Marks the fix as a suggestion: `--fix` does not apply it.
    #[inline]
    #[must_use]
    pub fn suggestion(mut self) -> Self {
        self.kind = FixKind::Suggestion;
        self
    }

    /// Names the range the fix is about, as Stylelint's `fix.node` does. Edit info is skipped
    /// when this range overlaps the range of an earlier fix.
    #[inline]
    #[must_use]
    pub fn with_node(mut self, node: Span) -> Self {
        self.node = Some(node);
        self
    }

    /// Returns `true` if the fix contains no edits.
    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.edits.is_empty()
    }

    /// Merges all edits of this fix into a single contiguous [`Edit`] over `source`.
    ///
    /// Modeled after `CompositeFix::normalize_to_single_edit` in `oxc_linter`:
    /// ensures multi-part fixes emitted by a single rule diagnostic are applied
    /// atomically and never interleave with edits from other rules.
    ///
    /// Returns `None` if the fix is empty, any edit has out-of-bounds/invalid UTF-8
    /// boundaries, or edits within the same fix overlap one another.
    #[must_use]
    pub fn normalize_to_single_edit(&self, source: &str) -> Option<Edit> {
        match self.edits.as_slice() {
            [] => None,
            [only] => {
                if !is_valid_span(source, only.span) {
                    return None;
                }
                Some(only.clone())
            }
            many => {
                let mut sorted: Vec<&Edit> = many.iter().collect();
                sorted.sort_by_key(|e| (e.span.start, e.span.end));

                let mut prev_end = 0u32;
                let mut has_prev = false;
                for edit in &sorted {
                    if !is_valid_span(source, edit.span) {
                        return None;
                    }
                    if has_prev && edit.span.start < prev_end {
                        return None;
                    }
                    prev_end = edit.span.end;
                    has_prev = true;
                }

                let min_start = sorted.first()?.span.start;
                let max_end = sorted.last()?.span.end;
                let mut replacement =
                    String::with_capacity((max_end.saturating_sub(min_start)) as usize + 16);
                let mut cursor = min_start as usize;
                for edit in sorted {
                    let start = edit.span.start as usize;
                    let end = edit.span.end as usize;
                    replacement.push_str(&source[cursor..start]);
                    replacement.push_str(&edit.replacement);
                    cursor = end;
                }
                Some(Edit {
                    span: Span {
                        start: min_start,
                        end: max_end,
                    },
                    replacement,
                })
            }
        }
    }
}

#[inline]
fn is_valid_span(source: &str, span: Span) -> bool {
    let start = span.start as usize;
    let end = span.end as usize;
    start <= end
        && end <= source.len()
        && source.is_char_boundary(start)
        && source.is_char_boundary(end)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub rule: &'static str,
    pub severity: Severity,
    pub span: Span,
    pub message: String,
    pub fix: Option<Fix>,
    /// Explicit 1-based coordinates for the rare Stylelint warnings whose end
    /// column lies past the end of the line (indented Sass blocks).
    pub(crate) position: Option<(usize, usize, usize, usize)>,
}

/// A rule that ran on a text, as Stylelint lists it in `ruleMetadata`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunRule {
    /// The rule name.
    pub name: String,
    /// Whether Stylelint declares the rule `fixable`.
    pub fixable: bool,
    /// The `url` secondary option of the rule, which Stylelint puts on the warnings of that rule.
    pub url: Option<std::sync::Arc<str>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StylelintWarning {
    pub line: usize,
    pub column: usize,
    #[serde(rename = "endLine")]
    pub end_line: usize,
    #[serde(rename = "endColumn")]
    pub end_column: usize,
    pub rule: &'static str,
    pub severity: &'static str,
    pub text: String,
    #[serde(skip)]
    pub fix: Option<Fix>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StylelintResult<'a> {
    pub source: &'a str,
    pub errored: bool,
    pub warnings: Vec<StylelintWarning>,
}

/// Severity of a native (non-rule) diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Level {
    Error,
    Warning,
    Note,
}

impl Level {
    /// Stable lower-case name used by native diagnostic output.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
            Self::Note => "note",
        }
    }

    /// Whether this level fails configuration validation.
    #[must_use]
    pub const fn is_error(self) -> bool {
        matches!(self, Self::Error)
    }
}

/// Stable identifier for a native (non-rule) diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DiagnosticCode {
    ConfigInvalid,
    ConfigWarning,
    ConfigUnsupportedCustomSyntax,
    ConfigIgnoredPlugin,
    ConfigLanguageOptions,
    ConfigUnknownRule,
    ConfigInvalidRuleOption,
    ConfigMissingNode,
    ConfigFileError,
    UsageInvalid,
    UsageUnsupportedCustomSyntax,
    IoError,
    LintError,
}

impl DiagnosticCode {
    /// Stable kebab-case code, suitable for machine output and tests.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ConfigInvalid => "config-invalid",
            Self::ConfigWarning => "config-warning",
            Self::ConfigUnsupportedCustomSyntax => "config-unsupported-custom-syntax",
            Self::ConfigIgnoredPlugin => "config-ignored-plugin",
            Self::ConfigLanguageOptions => "config-invalid-language-options",
            Self::ConfigUnknownRule => "config-unknown-rule",
            Self::ConfigInvalidRuleOption => "config-invalid-rule-option",
            Self::ConfigMissingNode => "config-missing-node",
            Self::ConfigFileError => "config-file-error",
            Self::UsageInvalid => "usage-invalid",
            Self::UsageUnsupportedCustomSyntax => "usage-unsupported-custom-syntax",
            Self::IoError => "io-error",
            Self::LintError => "lint-error",
        }
    }
}

impl fmt::Display for DiagnosticCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 1-based source range, used only when a real range exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceRange {
    pub line: usize,
    pub column: usize,
    pub end_line: Option<usize>,
    pub end_column: Option<usize>,
}

impl SourceRange {
    #[must_use]
    pub const fn point(line: usize, column: usize) -> Self {
        Self {
            line,
            column,
            end_line: None,
            end_column: None,
        }
    }

    #[must_use]
    pub const fn span(line: usize, column: usize, end_line: usize, end_column: usize) -> Self {
        Self {
            line,
            column,
            end_line: Some(end_line),
            end_column: Some(end_column),
        }
    }
}

/// Where a native diagnostic came from. Missing fields stay absent instead of
/// inventing positions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiagnosticLocation {
    /// Config or source path, when known.
    pub path: Option<PathBuf>,
    /// JSON path inside a config file, e.g. `rules.color-hex-length`.
    pub json_path: Option<String>,
    /// Real source range when available; omitted for config diagnostics.
    pub range: Option<SourceRange>,
}

impl DiagnosticLocation {
    #[must_use]
    pub fn config(path: Option<&Path>, json_path: Option<String>) -> Self {
        Self {
            path: path.map(Path::to_path_buf),
            json_path,
            range: None,
        }
    }

    #[must_use]
    pub fn source(path: Option<&Path>, range: SourceRange) -> Self {
        Self {
            path: path.map(Path::to_path_buf),
            json_path: None,
            range: Some(range),
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.path.is_none() && self.json_path.is_none() && self.range.is_none()
    }
}

/// Suggested action for a native diagnostic.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Remediation {
    /// Human-readable guidance.
    pub text: Option<String>,
    /// Runnable command that resolves the problem.
    pub command: Option<String>,
    /// Documentation link for more detail.
    pub docs: Option<String>,
}

impl Remediation {
    #[must_use]
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: Some(text.into()),
            ..Self::default()
        }
    }

    #[must_use]
    pub fn command(command: impl Into<String>) -> Self {
        Self {
            command: Some(command.into()),
            ..Self::default()
        }
    }

    #[must_use]
    pub fn docs(docs: impl Into<String>) -> Self {
        Self {
            docs: Some(docs.into()),
            ..Self::default()
        }
    }

    #[must_use]
    pub fn with_text(mut self, text: impl Into<String>) -> Self {
        self.text = Some(text.into());
        self
    }

    #[must_use]
    pub fn with_command(mut self, command: impl Into<String>) -> Self {
        self.command = Some(command.into());
        self
    }

    #[must_use]
    pub fn with_docs(mut self, docs: impl Into<String>) -> Self {
        self.docs = Some(docs.into());
        self
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.text.is_none() && self.command.is_none() && self.docs.is_none()
    }
}

/// Structured diagnostic for configuration, CLI and frontend failures.
///
/// Rule findings keep Stylelint's warning shape; this model is only for native
/// diagnostics around them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeDiagnostic {
    pub code: DiagnosticCode,
    pub severity: Level,
    pub location: Option<DiagnosticLocation>,
    /// What happened, without a location prefix.
    pub summary: String,
    /// Optional cause or additional context.
    pub detail: Option<String>,
    /// Optional actionable guidance.
    pub remediation: Option<Remediation>,
}

impl NativeDiagnostic {
    #[must_use]
    pub fn new(code: DiagnosticCode, severity: Level, summary: impl Into<String>) -> Self {
        Self {
            code,
            severity,
            location: None,
            summary: summary.into(),
            detail: None,
            remediation: None,
        }
    }

    #[must_use]
    pub fn error(code: DiagnosticCode, summary: impl Into<String>) -> Self {
        Self::new(code, Level::Error, summary)
    }

    #[must_use]
    pub fn warning(code: DiagnosticCode, summary: impl Into<String>) -> Self {
        Self::new(code, Level::Warning, summary)
    }

    #[must_use]
    pub fn note(code: DiagnosticCode, summary: impl Into<String>) -> Self {
        Self::new(code, Level::Note, summary)
    }

    #[must_use]
    pub fn with_location(mut self, location: DiagnosticLocation) -> Self {
        self.location = (!location.is_empty()).then_some(location);
        self
    }

    #[must_use]
    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    #[must_use]
    pub fn with_remediation(mut self, remediation: Remediation) -> Self {
        self.remediation = (!remediation.is_empty()).then_some(remediation);
        self
    }

    /// Renders the location, summary, detail and remediation lines.
    #[must_use]
    pub fn render(&self) -> String {
        let mut out = String::new();
        if let Some(location) = &self.location {
            if let Some(path) = &location.path {
                out.push_str(&path.display().to_string());
            }
            if let Some(json_path) = &location.json_path
                && !json_path.is_empty()
            {
                if !out.is_empty() {
                    out.push_str(": ");
                }
                out.push_str(json_path);
            }
            if let Some(range) = &location.range {
                if !out.is_empty() {
                    out.push_str(": ");
                }
                let _ = write!(out, "{}:{}", range.line, range.column);
                if let (Some(end_line), Some(end_column)) = (range.end_line, range.end_column) {
                    let _ = write!(out, "-{end_line}:{end_column}");
                }
            }
            if !out.is_empty() {
                out.push_str(": ");
            }
        }
        out.push_str(&self.summary);
        if let Some(detail) = &self.detail {
            out.push('\n');
            out.push_str("  ");
            out.push_str(detail);
        }
        if let Some(remediation) = &self.remediation {
            if let Some(text) = &remediation.text {
                out.push('\n');
                out.push_str("  help: ");
                out.push_str(text);
            }
            if let Some(command) = &remediation.command {
                out.push('\n');
                out.push_str("  run: ");
                out.push_str(command);
            }
            if let Some(docs) = &remediation.docs {
                out.push('\n');
                out.push_str("  docs: ");
                out.push_str(docs);
            }
        }
        out
    }
}

impl fmt::Display for NativeDiagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.render())
    }
}

/// A problem found while loading or validating configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    pub level: Level,
    /// Location in the config, e.g. `rules.color-hex-length` or `overrides[0].files`.
    /// Empty when the problem concerns the whole file.
    pub path: String,
    pub message: String,
    code: DiagnosticCode,
    detail: Option<String>,
    remediation: Option<Remediation>,
}

impl Issue {
    pub fn error(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            level: Level::Error,
            path: path.into(),
            message: message.into(),
            code: DiagnosticCode::ConfigInvalid,
            detail: None,
            remediation: None,
        }
    }

    pub fn warning(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            level: Level::Warning,
            path: path.into(),
            message: message.into(),
            code: DiagnosticCode::ConfigWarning,
            detail: None,
            remediation: None,
        }
    }

    pub fn note(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            level: Level::Note,
            path: path.into(),
            message: message.into(),
            code: DiagnosticCode::ConfigWarning,
            detail: None,
            remediation: None,
        }
    }

    #[must_use]
    pub fn with_code(mut self, code: DiagnosticCode) -> Self {
        self.code = code;
        self
    }

    #[must_use]
    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    #[must_use]
    pub fn with_remediation(mut self, remediation: Remediation) -> Self {
        self.remediation = (!remediation.is_empty()).then_some(remediation);
        self
    }

    #[must_use]
    pub fn code(&self) -> DiagnosticCode {
        self.code
    }

    #[must_use]
    pub fn detail(&self) -> Option<&str> {
        self.detail.as_deref()
    }

    #[must_use]
    pub fn remediation(&self) -> Option<&Remediation> {
        self.remediation.as_ref()
    }

    #[must_use]
    pub fn is_error(&self) -> bool {
        self.level.is_error()
    }

    /// Builds the shared native-diagnostic model, attaching the config file
    /// path when one is known.
    #[must_use]
    pub fn to_native(&self, config_path: Option<&Path>) -> NativeDiagnostic {
        let mut diagnostic = NativeDiagnostic::new(self.code, self.level, self.message.clone());
        let location = DiagnosticLocation::config(
            config_path,
            (!self.path.is_empty()).then(|| self.path.clone()),
        );
        diagnostic = diagnostic.with_location(location);
        if let Some(detail) = &self.detail {
            diagnostic = diagnostic.with_detail(detail.clone());
        }
        if let Some(remediation) = &self.remediation {
            diagnostic = diagnostic.with_remediation(remediation.clone());
        }
        diagnostic
    }

    /// Replaces the JSON path.
    pub(crate) fn at_path(mut self, path: String) -> Self {
        self.path = path;
        self
    }

    /// Prepends `prefix` to the path (`rules.x` becomes `overrides[0].rules.x`).
    pub(crate) fn within(mut self, prefix: &str) -> Self {
        self.path = if self.path.is_empty() {
            prefix.to_owned()
        } else {
            format!("{prefix}.{}", self.path)
        };
        self
    }
}

impl fmt::Display for Issue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_native(None).render())
    }
}

/// Rule IDs Stylelint-compatible reporting uses for non-rule diagnostics.
/// They have no rule documentation and must not become rule metadata.
#[must_use]
pub fn is_synthetic_rule_id(rule: &str) -> bool {
    matches!(
        rule,
        "configuration"
            | "suppressions"
            | "CssSyntaxError"
            | "reportDisables"
            | "--report-needless-disables"
            | "--report-invalid-scope-disables"
            | "--report-descriptionless-disables"
            | "--report-unscoped-disables"
    )
}

/// Line start offsets of one source text. Columns count UTF-16 code units, as in
/// JavaScript/PostCSS and therefore Stylelint.
#[derive(Debug)]
pub struct LineIndex {
    line_starts: Vec<u32>,
    coarse_line_starts: Vec<u32>,
    is_ascii: bool,
}

impl LineIndex {
    const LINE_COARSE_SHIFT: usize = 6;
    const LINE_COARSE_STEP: usize = 1 << Self::LINE_COARSE_SHIFT;

    #[must_use]
    pub fn new(source: &str) -> Self {
        let bytes = source.as_bytes();
        let is_ascii = source.is_ascii();
        let mut line_starts = Vec::with_capacity(bytes.len() / 32 + 1);
        line_starts.push(0);
        for pos in memchr_iter(b'\n', bytes) {
            line_starts.push((pos + 1) as u32);
        }
        let mut coarse_line_starts = Vec::with_capacity(line_starts.len().div_ceil(64));
        for index in (0..line_starts.len()).step_by(Self::LINE_COARSE_STEP) {
            coarse_line_starts.push(line_starts[index]);
        }
        Self {
            line_starts,
            coarse_line_starts,
            is_ascii,
        }
    }

    #[inline]
    #[must_use]
    pub fn line_count(&self) -> usize {
        self.line_starts.len()
    }

    /// Whether the indexed source consists only of ASCII bytes.
    #[inline]
    #[must_use]
    pub const fn is_ascii(&self) -> bool {
        self.is_ascii
    }

    /// 1-based line of `byte_offset`; offsets past the end map to the last line.
    ///
    /// Cheaper than [`LineIndex::line_col`]: no column, no character counting.
    #[inline]
    #[must_use]
    pub fn line_of(&self, byte_offset: u32) -> usize {
        // `coarse_line_starts[0] == 0`, so the partition point is always at least 1.
        let chunk = self
            .coarse_line_starts
            .partition_point(|&start| start <= byte_offset)
            - 1;
        let chunk_start = chunk << Self::LINE_COARSE_SHIFT;
        let chunk_end = (chunk_start + Self::LINE_COARSE_STEP).min(self.line_starts.len());
        let within = self.line_starts[chunk_start + 1..chunk_end]
            .partition_point(|&start| start <= byte_offset);
        chunk_start + 1 + within
    }

    /// 1-based `(line, column)`. An offset inside a character maps to that character.
    #[inline]
    pub fn line_col(&self, source: &str, byte_offset: u32) -> (usize, usize) {
        let (line, units_before, _) = self.line_col_parts(source, byte_offset);
        (line, units_before + 1)
    }

    #[inline]
    fn line_col_parts(&self, source: &str, byte_offset: u32) -> (usize, usize, usize) {
        let offset = (byte_offset as usize).min(source.len());
        let line = self.line_of(offset as u32);
        let line_start = self.line_starts[line - 1] as usize;
        let units_before = if self.is_ascii {
            offset - line_start
        } else {
            let mut end = offset;
            // `line_start` follows a `\n` (or is 0), so this loop stops at or after it.
            while !source.is_char_boundary(end) {
                end -= 1;
            }
            source[line_start..end]
                .chars()
                .map(char::len_utf16)
                .sum::<usize>()
        };
        (line, units_before, line_start)
    }

    /// Converts a byte [`Span`] into 1-based `(line, column, end_line, end_column)`
    /// matching Stylelint warning coordinates.
    ///
    /// A zero-width span is widened to the character that starts at its offset
    /// (or by one column at the end of the file).
    #[inline]
    #[must_use]
    pub fn span_line_col(&self, source: &str, span: Span) -> (usize, usize, usize, usize) {
        let (line, units_before, line_start) = self.line_col_parts(source, span.start);
        let column = units_before + 1;
        if span.end > span.start {
            // A range one past the end (Stylelint's whole-root report) ends one
            // column past the source's last position.
            if span.end as usize == source.len() + 1 {
                let (end_line, end_column) = self.line_col(source, source.len() as u32);
                return (line, column, end_line, end_column + 1);
            }
            let end_offset = (span.end as usize).min(source.len());
            let next_line_start = self
                .line_starts
                .get(line)
                .map_or(usize::MAX, |&start| start as usize);
            if end_offset < next_line_start {
                let end_units_before = if self.is_ascii {
                    end_offset - line_start
                } else {
                    let mut end = end_offset;
                    while !source.is_char_boundary(end) {
                        end -= 1;
                    }
                    source[line_start..end]
                        .chars()
                        .map(char::len_utf16)
                        .sum::<usize>()
                };
                return (line, column, line, end_units_before + 1);
            }
            let (end_line, end_column) = self.line_col(source, span.end);
            return (line, column, end_line, end_column);
        }
        // A zero-width span widens to the character at its offset. PostCSS reports
        // its end one column per UTF-16 unit later on the same line, even when the
        // character is a line break or the offset is at the end of the file.
        let start = span.start as usize;
        let mut at = start.min(source.len());
        while at > 0 && !source.is_char_boundary(at) {
            at -= 1;
        }
        let width = source
            .get(at..)
            .and_then(|rest| rest.chars().next())
            .map_or(1, |ch| ch.len_utf16().max(1));
        (line, column, line, column + width)
    }

    /// Converts 1-based `(line, column)` (where `column` counts UTF-16 code units)
    /// back into a UTF-8 byte offset, or `None` if `line` is out of bounds.
    #[must_use]
    pub fn byte_offset(&self, source: &str, line: usize, column: usize) -> Option<u32> {
        let line_idx = line.checked_sub(1)?;
        let line_start = *self.line_starts.get(line_idx)? as usize;
        let line_end = self
            .line_starts
            .get(line_idx + 1)
            .map_or(source.len(), |&next| next as usize);
        let col_offset = column.saturating_sub(1);
        if self.is_ascii {
            Some((line_start + col_offset).min(line_end) as u32)
        } else {
            let slice = source.get(line_start..line_end)?;
            let mut units = 0usize;
            for (idx, ch) in slice.char_indices() {
                if units >= col_offset {
                    return Some((line_start + idx) as u32);
                }
                units += ch.len_utf16();
            }
            Some((line_start + slice.len()) as u32)
        }
    }
}

#[cfg(test)]
mod issue_tests {
    use super::*;

    #[test]
    fn display_and_prefix() {
        let issue = Issue::error("rules.a", "bad");
        assert_eq!(issue.to_string(), "rules.a: bad");
        assert_eq!(issue.within("overrides[1]").path, "overrides[1].rules.a");
        assert_eq!(Issue::warning("", "w").to_string(), "w");
        assert_eq!(Issue::warning("", "w").within("x").path, "x");
        assert_eq!(Issue::note("", "n").level, Level::Note);
        assert!(!Issue::note("", "n").is_error());
        assert_eq!(Level::Error.as_str(), "error");
        assert_eq!(Level::Warning.as_str(), "warning");
        assert_eq!(Level::Note.as_str(), "note");
    }

    #[test]
    fn native_diagnostic_renders_location_detail_and_remediation() {
        let diagnostic = NativeDiagnostic::error(
            DiagnosticCode::ConfigUnsupportedCustomSyntax,
            "Unsupported customSyntax: postcss-html",
        )
        .with_location(DiagnosticLocation::config(
            Some(Path::new(".oxstylerc.json")),
            Some("customSyntax".into()),
        ))
        .with_detail("Supported built-in syntaxes: css, scss.")
        .with_remediation(
            Remediation::text("Remove the postcss-html override.")
                .with_command("oxstyle --fix")
                .with_docs("https://oxstyle.vercel.app/guide/syntaxes"),
        );
        assert_eq!(diagnostic.code.as_str(), "config-unsupported-custom-syntax");
        assert_eq!(diagnostic.severity, Level::Error);
        assert_eq!(
            diagnostic.code.to_string(),
            "config-unsupported-custom-syntax"
        );
        let rendered = diagnostic.render();
        assert!(
            rendered.starts_with(
                ".oxstylerc.json: customSyntax: Unsupported customSyntax: postcss-html\n"
            ),
            "{rendered}"
        );
        assert!(
            rendered.contains("  Supported built-in syntaxes"),
            "{rendered}"
        );
        assert!(
            rendered.contains("  help: Remove the postcss-html override."),
            "{rendered}"
        );
        assert!(rendered.contains("  run: oxstyle --fix"), "{rendered}");
        assert!(
            rendered.contains("  docs: https://oxstyle.vercel.app/guide/syntaxes"),
            "{rendered}"
        );
    }

    #[test]
    fn native_diagnostic_omits_missing_location_fields_and_positions() {
        let diagnostic =
            NativeDiagnostic::warning(DiagnosticCode::ConfigIgnoredPlugin, "Plugin is ignored");
        assert_eq!(diagnostic.render(), "Plugin is ignored");
        assert!(diagnostic.location.is_none());

        let source =
            NativeDiagnostic::note(DiagnosticCode::ConfigWarning, "See docs").with_location(
                DiagnosticLocation::source(Some(Path::new("a.css")), SourceRange::point(2, 3)),
            );
        let rendered = source.render();
        assert_eq!(rendered, "a.css: 2:3: See docs");
        assert!(!rendered.contains("endLine") && !rendered.contains("-"));

        let range = SourceRange::span(2, 3, 2, 5);
        assert_eq!(range.end_line, Some(2));
        assert_eq!(range.end_column, Some(5));
        assert_eq!(DiagnosticLocation::default().range, None);
    }

    #[test]
    fn issue_to_native_attaches_config_path_and_extras() {
        let issue = Issue::error("rules.x", "Unknown rule x")
            .with_code(DiagnosticCode::ConfigUnknownRule)
            .with_detail("Rules from JavaScript plugins are not executed.")
            .with_remediation(Remediation::text("Remove the rule."));
        assert_eq!(issue.code(), DiagnosticCode::ConfigUnknownRule);
        assert_eq!(
            issue.detail(),
            Some("Rules from JavaScript plugins are not executed.")
        );
        assert!(issue.remediation().is_some());
        assert!(
            issue
                .to_string()
                .contains("rules.x: Unknown rule x\n  Rules")
        );
        assert!(issue.to_string().contains("  help: Remove the rule."));

        let native = issue.to_native(Some(Path::new("config.json")));
        assert_eq!(native.code, DiagnosticCode::ConfigUnknownRule);
        let location = native.location.as_ref().expect("location");
        assert_eq!(location.path.as_deref(), Some(Path::new("config.json")));
        assert_eq!(location.json_path.as_deref(), Some("rules.x"));
        assert!(location.range.is_none());

        let empty = Issue::error("", "whole file");
        assert_eq!(empty.to_string(), "whole file");
        let location = empty.to_native(None).location;
        assert!(location.is_none());
    }

    #[test]
    fn synthetic_rule_ids_are_recognized() {
        for rule in [
            "configuration",
            "suppressions",
            "CssSyntaxError",
            "reportDisables",
            "--report-needless-disables",
            "--report-invalid-scope-disables",
            "--report-descriptionless-disables",
            "--report-unscoped-disables",
        ] {
            assert!(is_synthetic_rule_id(rule), "{rule}");
        }
        for rule in ["block-no-empty", "scss/at-rule-no-unknown", ""] {
            assert!(!is_synthetic_rule_id(rule), "{rule}");
        }
        assert!(Remediation::default().is_empty());
    }
}

#[cfg(test)]
mod line_index_tests {
    use super::LineIndex;
    use oxc_css_parser::Span;

    const SAMPLES: &[&str] = &[
        "",
        "a",
        "a\n",
        "\n\n",
        "a\r\n\nb\n",
        "line one\nline two",
        "é😀x\r\nz\n界",
        "\u{feff}a {}",
    ];

    /// Reference implementation: walks the text one character at a time.
    fn naive_line_col(source: &str, offset: usize) -> (usize, usize) {
        let (mut line, mut column) = (1, 1);
        for (index, ch) in source.char_indices() {
            // Stop at the character that contains `offset`.
            if index + ch.len_utf8() > offset {
                break;
            }
            if ch == '\n' {
                line += 1;
                column = 1;
            } else {
                column += ch.len_utf16();
            }
        }
        (line, column)
    }

    fn span(start: u32, end: u32) -> Span {
        Span { start, end }
    }

    #[test]
    fn handles_mixed_line_endings_and_clamps_past_eof() {
        let source = "a\r\n\nb\n";
        let index = LineIndex::new(source);
        assert_eq!(index.line_count(), 4);
        for (offset, expected) in [
            (0, (1, 1)),
            (3, (2, 1)),
            (4, (3, 1)),
            (5, (3, 2)),
            (6, (4, 1)),
            (u32::MAX, (4, 1)),
        ] {
            assert_eq!(index.line_col(source, offset), expected, "offset {offset}");
            assert_eq!(index.line_of(offset), expected.0, "offset {offset}");
        }
        assert_eq!(LineIndex::new("").line_col("", 0), (1, 1));
        assert_eq!(index.span_line_col(source, span(6, 6)), (4, 1, 4, 2));
    }

    #[test]
    fn counts_utf16_code_units_instead_of_utf8_bytes() {
        let source = "é😀x\r\n界z";
        let index = LineIndex::new(source);
        for (offset, (line, col)) in [
            (0, (1, 1)),
            (2, (1, 2)),
            (6, (1, 4)),
            (9, (2, 1)),
            (12, (2, 2)),
            (13, (2, 3)),
        ] {
            assert_eq!(
                index.line_col(source, offset),
                (line, col),
                "offset {offset}"
            );
            assert_eq!(
                index.byte_offset(source, line, col),
                Some(offset),
                "line {line}, col {col}"
            );
        }
        assert_eq!(index.byte_offset(source, 0, 1), None);
        assert_eq!(index.byte_offset(source, 3, 1), None);
    }

    #[test]
    fn offsets_inside_a_character_map_to_that_character() {
        let source = "éa";
        let index = LineIndex::new(source);
        // Byte 1 is the second byte of `é`.
        assert_eq!(index.line_col(source, 1), (1, 1));
        // A zero-width span widens to the whole character, not to a half of it.
        assert_eq!(index.span_line_col(source, span(0, 0)), (1, 1, 1, 2));
    }

    #[test]
    fn line_col_agrees_with_a_character_walk_at_every_offset() {
        for source in SAMPLES {
            let index = LineIndex::new(source);
            // Two offsets past the end check the clamping as well.
            for offset in 0..=source.len() + 2 {
                let expected = naive_line_col(source, offset.min(source.len()));
                assert_eq!(
                    index.line_col(source, offset as u32),
                    expected,
                    "{source:?} at {offset}"
                );
                assert_eq!(index.line_of(offset as u32), expected.0);
            }
        }
    }

    #[test]
    fn byte_offset_inverts_line_col_on_char_boundaries() {
        for source in SAMPLES {
            let index = LineIndex::new(source);
            for offset in (0..=source.len()).filter(|&o| source.is_char_boundary(o)) {
                let (line, column) = index.line_col(source, offset as u32);
                assert_eq!(
                    index.byte_offset(source, line, column),
                    Some(offset as u32),
                    "{source:?} at {offset}"
                );
            }
        }
    }

    #[test]
    fn byte_offset_clamps_a_column_past_the_end_of_the_line() {
        for source in ["ab\ncd", "é\ncd"] {
            let index = LineIndex::new(source);
            let line_two_start = source.find('\n').unwrap() as u32 + 1;
            assert_eq!(index.byte_offset(source, 1, 99), Some(line_two_start));
            assert_eq!(index.byte_offset(source, 2, 99), Some(source.len() as u32));
        }
    }

    #[test]
    fn a_line_start_belongs_to_the_new_line() {
        let index = LineIndex::new("ab\ncd\n");
        assert_eq!(index.line_of(2), 1, "the `\\n` itself is on line 1");
        assert_eq!(index.line_of(3), 2);
        assert_eq!(index.line_of(6), 3, "the empty last line");
    }

    #[test]
    fn spans_across_lines_report_both_ends() {
        let source = "ab\ncd";
        let index = LineIndex::new(source);
        assert_eq!(index.span_line_col(source, span(1, 4)), (1, 2, 2, 2));
        // A span that ends exactly at the end of the file.
        assert_eq!(index.span_line_col(source, span(3, 5)), (2, 1, 2, 3));
    }

    #[test]
    fn a_zero_width_span_is_widened_to_the_character_at_its_offset() {
        let source = "a😀b";
        let index = LineIndex::new(source);
        // Offset 1 is the start of the emoji: two UTF-16 columns wide, not four.
        assert_eq!(index.span_line_col(source, span(1, 1)), (1, 2, 1, 4));
        // At the end of the file there is no character: widened by one column.
        assert_eq!(index.span_line_col(source, span(6, 6)), (1, 5, 1, 6));
    }

    #[test]
    fn a_zero_width_span_at_a_line_end_stays_on_that_line() {
        // PostCSS ends a one-past range on the line of the index it starts at.
        let source = "a\nb";
        let index = LineIndex::new(source);
        assert_eq!(index.span_line_col(source, span(1, 1)), (1, 2, 1, 3));
    }
}
