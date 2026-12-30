//! Built-in report formatter identifiers shared by the engine and report crate.

/// The message reported when `--formatter` names nothing known.
pub const INVALID_FORMATTER_OPTION_MESSAGE: &str = "You must use a valid formatter option: \"agent\", \"checkstyle\", \"compact\", \"github\", \"gitlab\", \"json\", \"junit\", \"sarif\", \"string\", \"tap\", \"unix\", \"verbose\" or a function";

/// The built-in report formatter selected by a run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Formatter {
    /// One compact line per problem for AI agents and similar tools.
    Agent,
    /// Checkstyle XML.
    Checkstyle,
    /// One line per problem.
    Compact,
    /// GitHub Actions annotations and a summary.
    Github,
    /// GitLab Code Quality JSON.
    Gitlab,
    /// Stylelint JSON.
    Json,
    /// JUnit XML.
    Junit,
    /// SARIF 2.1.0 JSON.
    Sarif,
    /// Human-readable Stylelint report.
    String,
    /// TAP 14 output.
    Tap,
    /// Unix-style one-line diagnostics and a summary.
    Unix,
    /// Human-readable report followed by per-source summaries.
    Verbose,
}

impl Formatter {
    /// Resolves a `--formatter` value.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "agent" => Some(Self::Agent),
            "checkstyle" => Some(Self::Checkstyle),
            "compact" => Some(Self::Compact),
            "github" => Some(Self::Github),
            "gitlab" => Some(Self::Gitlab),
            "json" => Some(Self::Json),
            "junit" => Some(Self::Junit),
            "sarif" => Some(Self::Sarif),
            "string" => Some(Self::String),
            "tap" => Some(Self::Tap),
            "unix" => Some(Self::Unix),
            "verbose" => Some(Self::Verbose),
            _ => None,
        }
    }

    /// The message reported when `--formatter` names nothing known. The CLI prints it
    /// without Node's stack trace (D21).
    #[must_use]
    pub fn invalid_option_message() -> &'static str {
        INVALID_FORMATTER_OPTION_MESSAGE
    }
}

impl std::str::FromStr for Formatter {
    type Err = UnknownFormatter;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        Self::from_name(name).ok_or(UnknownFormatter)
    }
}

/// The error returned when a formatter name is not one of the built-ins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnknownFormatter;

impl std::fmt::Display for UnknownFormatter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(Formatter::invalid_option_message())
    }
}

impl std::error::Error for UnknownFormatter {}

#[cfg(test)]
mod tests {
    use super::Formatter;

    #[test]
    fn built_in_formatter_names_are_accepted() {
        for (name, formatter) in [
            ("agent", Formatter::Agent),
            ("checkstyle", Formatter::Checkstyle),
            ("compact", Formatter::Compact),
            ("github", Formatter::Github),
            ("gitlab", Formatter::Gitlab),
            ("json", Formatter::Json),
            ("junit", Formatter::Junit),
            ("sarif", Formatter::Sarif),
            ("string", Formatter::String),
            ("tap", Formatter::Tap),
            ("unix", Formatter::Unix),
            ("verbose", Formatter::Verbose),
        ] {
            assert_eq!(Formatter::from_name(name), Some(formatter), "{name}");
            assert_eq!(name.parse::<Formatter>(), Ok(formatter), "{name}");
        }
        assert_eq!(Formatter::from_name("nope"), None);
        assert_eq!(
            Formatter::invalid_option_message(),
            "You must use a valid formatter option: \"agent\", \"checkstyle\", \"compact\", \"github\", \"gitlab\", \"json\", \"junit\", \"sarif\", \"string\", \"tap\", \"unix\", \"verbose\" or a function"
        );
    }
}
