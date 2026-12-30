//! Terminal and color detection for report callers.
//!
//! The CLI and Node API resolve the process environment and terminal size once
//! per run and pass the result to report rendering as an explicit [`RenderContext`].

use std::env;
use std::io::IsTerminal;
use std::path::Path;

use cow_utils::CowUtils;
use oxstyle_report::RenderContext;

/// The terminal facts the report formatters branch on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Terminal {
    /// Whether standard output is a terminal, which gates hyperlinks, message
    /// wrapping and colour auto-detection.
    pub stdout_is_tty: bool,
    /// Terminal width in columns. The string formatter clamps narrower widths
    /// to [`RenderContext::DEFAULT_COLUMNS`].
    pub columns: usize,
    /// Whether OSC 8 hyperlinks may be emitted.
    pub hyperlinks: bool,
    /// Whether the Unicode symbol set may be used.
    pub unicode: bool,
}

impl Default for Terminal {
    fn default() -> Self {
        Self {
            stdout_is_tty: false,
            columns: RenderContext::DEFAULT_COLUMNS,
            hyperlinks: false,
            unicode: true,
        }
    }
}

impl Terminal {
    /// Probes the real process: standard output, the terminal size and the
    /// environment variables the two support checks read.
    ///
    /// Callers should detect this once per run rather than per render.
    #[must_use]
    pub fn detect() -> Self {
        let stdout_is_tty = std::io::stdout().is_terminal();
        let reported_columns =
            terminal_size::terminal_size().map(|(width, _)| usize::from(width.0));
        Self::detect_with(stdout_is_tty, reported_columns, cfg!(windows), &process_env)
    }

    fn detect_with(
        stdout_is_tty: bool,
        reported_columns: Option<usize>,
        is_windows: bool,
        get: &dyn Fn(&str) -> Option<String>,
    ) -> Self {
        Self {
            stdout_is_tty,
            columns: reported_columns.unwrap_or(RenderContext::DEFAULT_COLUMNS),
            hyperlinks: hyperlink_supported_with(stdout_is_tty, is_windows, get),
            unicode: unicode_supported_with(is_windows, get),
        }
    }

    /// Builds the explicit render context for a report render.
    #[must_use]
    pub fn render_context<'path>(
        &self,
        report_cwd: Option<&'path Path>,
        process_cwd: &'path Path,
        color: bool,
    ) -> RenderContext<'path> {
        RenderContext {
            report_cwd,
            process_cwd,
            columns: self.columns,
            stdout_is_tty: self.stdout_is_tty,
            color,
            unicode: self.unicode,
            hyperlinks: self.hyperlinks,
        }
    }
}

/// Whether ANSI styling is forced on, forced off, or detected from the
/// environment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ColorChoice {
    /// Style when standard output is a terminal that supports colour, or
    /// when `FORCE_COLOR` is set.
    #[default]
    Auto,
    Always,
    Never,
}

impl From<bool> for ColorChoice {
    fn from(enabled: bool) -> Self {
        if enabled { Self::Always } else { Self::Never }
    }
}

/// Reads an environment variable with invalid UTF-8 replaced by `U+FFFD`;
/// `None` when the variable is absent.
fn process_env(key: &str) -> Option<String> {
    env::var_os(key).map(|value| value.to_string_lossy().into_owned())
}

/// Whether ANSI styling is emitted for a terminal.
///
/// An explicit choice always wins. Auto-detection honours `FORCE_COLOR`
/// even when standard output is not a terminal, and otherwise requires a
/// terminal with colour support.
#[must_use]
pub fn color_enabled(choice: ColorChoice, terminal: &Terminal) -> bool {
    use_color_with(choice, terminal.stdout_is_tty, cfg!(windows), &process_env)
}

/// [`color_enabled`] with injected platform and environment, for tests and
/// conformance.
#[must_use]
pub(super) fn use_color_with(
    choice: ColorChoice,
    stdout_is_tty: bool,
    is_windows: bool,
    get: &dyn Fn(&str) -> Option<String>,
) -> bool {
    match choice {
        ColorChoice::Always => true,
        ColorChoice::Never => false,
        ColorChoice::Auto => {
            (get("FORCE_COLOR").is_some() || stdout_is_tty) && supports_color_depth(is_windows, get)
        }
    }
}

/// Providers whose mere presence under `CI` selects 256 colours.
const CI_PROVIDERS: &[&str] = &[
    "APPVEYOR",
    "BUILDKITE",
    "CIRCLECI",
    "DRONE",
    "GITHUB_ACTIONS",
    "GITEA_ACTIONS",
    "GITLAB_CI",
    "TRAVIS",
];

/// Lower-cased `TERM` values that advertise more than two colours.
const TERM_ENVS: &[&str] = &[
    "eterm",
    "cons25",
    "console",
    "cygwin",
    "dtterm",
    "gnome",
    "hurd",
    "jfbterm",
    "konsole",
    "kterm",
    "mlterm",
    "mosh",
    "putty",
    "st",
    "rxvt-unicode-24bit",
    "terminator",
    "xterm-kitty",
];

/// Whether the environment advertises more than two colours.
///
/// The probes run in a fixed order and the first decisive one wins:
/// `FORCE_COLOR`, the no-colour switches, Windows, `TMUX`, Azure Pipelines
/// (`TF_BUILD` and `AGENT_NAME`), CI providers, `TEAMCITY_VERSION`, known
/// terminal programs, `COLORTERM` and finally `TERM`.
///
/// The environment is injected so the decision table can be tested without
/// mutating the process environment.
fn supports_color_depth(is_windows: bool, get: &dyn Fn(&str) -> Option<String>) -> bool {
    let truthy = |key: &str| get(key).is_some_and(|value| !value.is_empty());

    if let Some(force) = get("FORCE_COLOR") {
        return matches!(force.as_str(), "" | "1" | "true" | "2" | "3");
    }
    if truthy("NODE_DISABLE_COLORS") || truthy("NO_COLOR") || get("TERM").as_deref() == Some("dumb")
    {
        return false;
    }
    // Every supported Windows 10+ console reports more than 16 colours, so
    // the platform check is enough here.
    if is_windows {
        return true;
    }
    if truthy("TMUX") {
        return true;
    }
    // A present but empty variable still identifies the build environment.
    if get("TF_BUILD").is_some() && get("AGENT_NAME").is_some() {
        return true;
    }
    if get("CI").is_some() {
        return CI_PROVIDERS.iter().any(|sign| get(sign).is_some())
            || get("CI_NAME").as_deref() == Some("codeship");
    }
    if let Some(version) = get("TEAMCITY_VERSION") {
        return is_teamcity_version(&version);
    }
    if matches!(
        get("TERM_PROGRAM").as_deref(),
        Some("iTerm.app" | "HyperTerm" | "MacTerm" | "Apple_Terminal")
    ) {
        return true;
    }
    if matches!(get("COLORTERM").as_deref(), Some("truecolor" | "24bit")) {
        return true;
    }
    if let Some(term) = get("TERM").filter(|term| !term.is_empty()) {
        if term.contains("truecolor") || term.starts_with("xterm-256") {
            return true;
        }
        let lowered = term.cow_to_lowercase();
        if TERM_ENVS.contains(&lowered.as_ref()) || term_supports_color(&lowered) {
            return true;
        }
    }
    truthy("COLORTERM")
}

/// Whether a lower-cased `TERM` name matches a known colour-capable family.
fn term_supports_color(term: &str) -> bool {
    if term.contains("ansi")
        || term.contains("color")
        || term.contains("linux")
        || term.contains("direct")
    {
        return true;
    }
    if ["rxvt", "screen", "xterm", "vt100", "vt220"]
        .iter()
        .any(|prefix| term.starts_with(prefix))
    {
        return true;
    }
    let Some(rest) = term.strip_prefix("con") else {
        return false;
    };
    let bytes = rest.as_bytes();
    let digits = bytes
        .iter()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    bytes.get(digits) == Some(&b'x')
        && bytes
            .get(digits + 1)
            .is_some_and(|byte| byte.is_ascii_digit())
}

/// Whether a `TEAMCITY_VERSION` value is at least version 9.1 or a
/// two-digit major version.
fn is_teamcity_version(version: &str) -> bool {
    if let Some(rest) = version.strip_prefix("9.") {
        let bytes = rest.as_bytes();
        let zeros = bytes.iter().take_while(|byte| **byte == b'0').count();
        let rest = &bytes[zeros..];
        if matches!(rest.first(), Some(b'1'..=b'9')) {
            let mut index = 1;
            while rest.get(index).is_some_and(|byte| byte.is_ascii_digit()) {
                index += 1;
            }
            if rest.get(index) == Some(&b'.') {
                return true;
            }
        }
    }
    let digits = version
        .bytes()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    digits >= 2 && version.as_bytes().get(digits) == Some(&b'.')
}

/// Whether a hyperlink emits an OSC 8 sequence instead of the plain text.
///
/// Non-terminals and CI never support hyperlinks. On Windows support
/// requires Windows Terminal; elsewhere only a `dumb` terminal is refused.
/// An unset `TERM` counts as support.
///
/// The platform and environment are injected for tests and conformance.
pub(super) fn hyperlink_supported_with(
    stdout_is_tty: bool,
    is_windows: bool,
    get: &dyn Fn(&str) -> Option<String>,
) -> bool {
    if !stdout_is_tty || get("CI").is_some() {
        return false;
    }
    if is_windows {
        return get("WT_SESSION").is_some();
    }
    get("TERM").as_deref() != Some("dumb")
}

/// Whether the terminal can draw the Unicode symbols.
///
/// Outside Windows the answer is one negative probe: the Linux kernel
/// console cannot draw them, and every other terminal - including one with
/// `TERM` unset - is assumed to.
///
/// Windows checks nine probes in order. The first two require a non-empty
/// value; the others compare exact values, and the last is a prefix test.
/// The platform and environment are injected for tests and conformance.
pub(super) fn unicode_supported_with(
    is_windows: bool,
    get: &dyn Fn(&str) -> Option<String>,
) -> bool {
    let eq = |key: &str, expected: &str| get(key).as_deref() == Some(expected);
    let nonempty = |key: &str| get(key).is_some_and(|value| !value.is_empty());

    if !is_windows {
        // Linux console (kernel).
        return !eq("TERM", "linux");
    }
    nonempty("WT_SESSION") // Windows Terminal
        || nonempty("TERMINUS_SUBLIME") // Terminus (<0.2.27)
        || eq("ConEmuTask", "{cmd::Cmder}") // ConEmu and cmder
        || eq("TERM_PROGRAM", "Terminus-Sublime")
        || eq("TERM_PROGRAM", "vscode")
        || eq("TERM", "xterm-256color")
        || eq("TERM", "alacritty")
        || eq("TERMINAL_EMULATOR", "JetBrains-JediTerm")
        || get("TERM").is_some_and(|term| term.starts_with("rxvt-unicode")) // fork of rxvt
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_of<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |key| {
            pairs
                .iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| (*value).to_owned())
        }
    }

    #[test]
    fn terminal_detection_uses_reported_columns_and_tty_state() {
        let detected = Terminal::detect_with(true, Some(120), false, &env_of(&[]));
        assert!(detected.stdout_is_tty);
        assert_eq!(detected.columns, 120);
        assert!(
            detected.hyperlinks,
            "a terminal with an unset TERM supports hyperlinks"
        );
        assert!(detected.unicode);

        let unknown = Terminal::detect_with(true, None, false, &env_of(&[("TERM", "xterm")]));
        assert_eq!(unknown.columns, RenderContext::DEFAULT_COLUMNS);
        assert!(unknown.hyperlinks);

        let not_tty = Terminal::detect_with(false, Some(40), false, &env_of(&[("TERM", "xterm")]));
        assert!(!not_tty.stdout_is_tty);
        assert_eq!(not_tty.columns, 40);
        assert!(
            !not_tty.hyperlinks,
            "a non-terminal standard output disables hyperlinks"
        );
    }

    #[test]
    fn terminal_render_context_carries_resolved_capabilities() {
        let terminal = Terminal {
            stdout_is_tty: true,
            columns: 100,
            hyperlinks: true,
            unicode: false,
        };
        let cwd = Path::new("/work");
        let process_cwd = Path::new("/");
        let context = terminal.render_context(Some(cwd), process_cwd, true);
        assert_eq!(context.report_cwd, Some(cwd));
        assert_eq!(context.process_cwd, process_cwd);
        assert_eq!(context.columns, 100);
        assert!(context.stdout_is_tty);
        assert!(context.color);
        assert!(!context.unicode);
        assert!(context.hyperlinks);
    }

    #[test]
    fn use_color_honours_an_explicit_choice() {
        assert!(
            !color_enabled(
                ColorChoice::Never,
                &Terminal {
                    stdout_is_tty: true,
                    ..Terminal::default()
                }
            ),
            "an explicit off choice disables styling"
        );
        assert!(
            color_enabled(ColorChoice::Always, &Terminal::default()),
            "an explicit on choice forces styling"
        );
    }

    #[test]
    fn color_support_follows_environment_probes() {
        // FORCE_COLOR wins over everything else.
        for value in ["", "1", "true", "2", "3"] {
            assert!(supports_color_depth(
                false,
                &env_of(&[("FORCE_COLOR", value)])
            ));
        }
        for value in ["0", "false", "4"] {
            assert!(
                !supports_color_depth(false, &env_of(&[("FORCE_COLOR", value), ("TERM", "xterm")])),
                "FORCE_COLOR={value} turns colour off even for a capable TERM",
            );
        }
        // The 2-colour switches.
        assert!(!supports_color_depth(
            false,
            &env_of(&[("NO_COLOR", "1"), ("TERM", "xterm-256color"),])
        ));
        assert!(
            supports_color_depth(false, &env_of(&[("NO_COLOR", ""), ("TERM", "xterm")])),
            "an empty NO_COLOR is ignored",
        );
        assert!(!supports_color_depth(false, &env_of(&[("TERM", "dumb")])));
        // CI: presence of a provider, not its value; the CI key itself is
        // also checked for presence.
        assert!(!supports_color_depth(false, &env_of(&[("CI", "1")])));
        assert!(!supports_color_depth(false, &env_of(&[("CI", "")])));
        assert!(supports_color_depth(
            false,
            &env_of(&[("CI", ""), ("GITHUB_ACTIONS", "")])
        ));
        assert!(supports_color_depth(
            false,
            &env_of(&[("CI", ""), ("GITEA_ACTIONS", "")])
        ));
        assert!(supports_color_depth(
            false,
            &env_of(&[("TF_BUILD", ""), ("AGENT_NAME", "")])
        ));
        assert!(supports_color_depth(
            false,
            &env_of(&[("TERM", "xterm-truecolor")])
        ));
        assert!(supports_color_depth(false, &env_of(&[("TERM", "direct")])));
        // Terminal identification.
        assert!(supports_color_depth(
            false,
            &env_of(&[("COLORTERM", "truecolor")])
        ));
        assert!(supports_color_depth(
            false,
            &env_of(&[("TERM", "xterm-256color")])
        ));
        assert!(supports_color_depth(
            false,
            &env_of(&[("TERM_PROGRAM", "Apple_Terminal")])
        ));
        assert!(!supports_color_depth(false, &env_of(&[])));
        // Windows skips the terminal probes but still honours the explicit switches.
        assert!(supports_color_depth(true, &env_of(&[])));
        assert!(
            supports_color_depth(true, &env_of(&[("TERM", "linux")])),
            "non-empty TERM is ignored on Windows"
        );
        assert!(
            !supports_color_depth(true, &env_of(&[("TERM", "dumb")])),
            "a dumb TERM still disables colour before the platform check"
        );
        assert!(!supports_color_depth(true, &env_of(&[("NO_COLOR", "1")])));
        assert!(!supports_color_depth(
            true,
            &env_of(&[("NODE_DISABLE_COLORS", "1")])
        ));
    }

    #[test]
    fn platform_probes_for_hyperlinks_and_unicode_are_injected() {
        assert!(!unicode_supported_with(
            false,
            &env_of(&[("TERM", "linux")])
        ));
        assert!(unicode_supported_with(false, &env_of(&[("TERM", "xterm")])));
        assert!(unicode_supported_with(false, &env_of(&[])));
        assert!(unicode_supported_with(
            true,
            &env_of(&[("WT_SESSION", "1")])
        ));
        assert!(!unicode_supported_with(
            true,
            &env_of(&[("WT_SESSION", "")])
        ));
        assert!(unicode_supported_with(
            true,
            &env_of(&[("TERM", "rxvt-unicode-256color")])
        ));
        assert!(!unicode_supported_with(true, &env_of(&[("TERM", "linux")])));

        assert!(!hyperlink_supported_with(false, false, &env_of(&[])));
        assert!(!hyperlink_supported_with(
            true,
            false,
            &env_of(&[("CI", "")])
        ));
        assert!(hyperlink_supported_with(
            true,
            false,
            &env_of(&[("TERM", "xterm")])
        ));
        assert!(!hyperlink_supported_with(
            true,
            false,
            &env_of(&[("TERM", "dumb")])
        ));
        assert!(hyperlink_supported_with(
            true,
            true,
            &env_of(&[("WT_SESSION", "")])
        ));
        assert!(!hyperlink_supported_with(true, true, &env_of(&[])));
    }

    #[test]
    fn teamcity_and_terminal_family_probes_match_the_decision_tables() {
        for (version, expected) in [
            ("9.1.0", true),
            ("9.0.0", false),
            ("9.1", false),
            ("10.0", true),
            ("10", false),
            ("9.01.0", true),
            ("91.0", true),
        ] {
            assert_eq!(
                is_teamcity_version(version),
                expected,
                "TEAMCITY_VERSION={version}"
            );
        }
        for (term, expected) in [
            ("screen", true),
            ("vt100", true),
            ("vt220", true),
            ("con80x25", true),
            ("conx25", true),
            ("con80x", false),
            ("con", false),
            ("xterm-kitty", true),
            ("rxvt-unicode-24bit", true),
            ("unknown", false),
        ] {
            assert_eq!(
                term_supports_color(term),
                expected,
                "lower-cased TERM={term}"
            );
        }
        assert!(supports_color_depth(
            false,
            &env_of(&[("TEAMCITY_VERSION", "9.1.0")])
        ));
        assert!(!supports_color_depth(
            false,
            &env_of(&[("TEAMCITY_VERSION", "9.0.0")])
        ));
        assert!(supports_color_depth(
            false,
            &env_of(&[("FORCE_COLOR", "1"), ("TERM", "dumb")])
        ));
    }

    #[test]
    fn color_support_handles_ci_tmux_and_two_colour_switches() {
        for provider in CI_PROVIDERS.iter().copied() {
            assert!(
                supports_color_depth(false, &env_of(&[("CI", ""), (provider, "")])),
                "CI provider {provider}"
            );
        }
        assert!(
            !supports_color_depth(false, &env_of(&[("GITHUB_ACTIONS", "")])),
            "a provider without CI does not enable colour"
        );
        assert!(supports_color_depth(
            false,
            &env_of(&[("CI", ""), ("CI_NAME", "codeship")])
        ));
        assert!(!supports_color_depth(
            false,
            &env_of(&[("CI", ""), ("CI_NAME", "other")])
        ));
        assert!(supports_color_depth(false, &env_of(&[("TMUX", "1")])));
        assert!(
            !supports_color_depth(false, &env_of(&[("TMUX", "")])),
            "an empty TMUX is ignored"
        );
        assert!(supports_color_depth(
            false,
            &env_of(&[("TF_BUILD", ""), ("AGENT_NAME", "")])
        ));
        assert!(!supports_color_depth(false, &env_of(&[("TF_BUILD", "")])));
        assert!(!supports_color_depth(
            false,
            &env_of(&[("NODE_DISABLE_COLORS", "1")])
        ));
        for term in ["screen", "vt100", "vt220", "con80x25", "eterm"] {
            assert!(
                supports_color_depth(false, &env_of(&[("TERM", term)])),
                "TERM={term}"
            );
        }
        assert!(!supports_color_depth(
            false,
            &env_of(&[("TERM", "unknown"), ("COLORTERM", "")])
        ));
    }

    #[test]
    fn auto_color_uses_force_color_and_tty_state() {
        assert!(!use_color_with(
            ColorChoice::Auto,
            false,
            false,
            &env_of(&[])
        ));
        assert!(use_color_with(
            ColorChoice::Auto,
            false,
            false,
            &env_of(&[("FORCE_COLOR", "1")])
        ));
        assert!(use_color_with(ColorChoice::Auto, true, true, &env_of(&[])));
        assert!(!use_color_with(
            ColorChoice::Auto,
            true,
            false,
            &env_of(&[])
        ));
    }
}
