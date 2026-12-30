//! Built-in report formatter identifiers shared by the engine and frontends.

/// The message reported when `--formatter` names nothing known.
pub const INVALID_FORMATTER_OPTION_MESSAGE: &str = "You must use a valid formatter option: \"agent\", \"checkstyle\", \"compact\", \"github\", \"gitlab\", \"json\", \"junit\", \"sarif\", \"string\", \"tap\", \"unix\", \"verbose\" or a function";

/// The built-in report formatter selected by a run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Formatter {
    Agent,
    Checkstyle,
    Compact,
    Github,
    Gitlab,
    Json,
    Junit,
    Sarif,
    String,
    Tap,
    Unix,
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
