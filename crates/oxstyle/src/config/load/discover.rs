//! Config file discovery by walking up from a starting path.

use std::{
    fs,
    path::{Path, PathBuf},
};

use super::jsonc::{decode_text, parse_json};
use super::path::absolute;
use super::{Format, format_of};
use crate::config::{CONFIG_FILE_NAMES as SEARCH_PLACES, Config};

/// True when the search should stop at `path`: it holds a non-empty config. Empty and
/// `null` JSON configs are skipped.
fn stops_search(path: &Path) -> bool {
    let Ok(bytes) = fs::read(path) else {
        return false;
    };
    let Ok(text) = decode_text(path, bytes) else {
        return false;
    };
    if text.trim().is_empty() {
        return false;
    }
    match format_of(path) {
        Format::Unsupported => true,
        Format::Json => match parse_json(&text) {
            Ok(value) => !value.is_null(),
            // Invalid but non-empty: return it so `from_file` reports the error.
            Err(_) => true,
        },
        Format::Module => true,
    }
}

impl Config {
    /// Finds the nearest config file, walking up from `start`. Within a directory it
    /// checks `.oxstylerc.json`, `.oxstylerc.jsonc`, `oxstyle.config.ts` and
    /// `oxstyle.config.mts` in that order.
    ///
    /// Empty and `null` JSON config files are skipped. Invalid non-empty JSON files are
    /// returned so `from_file` reports the parse error.
    ///
    /// `start` is made absolute and its `.`/`..` segments are resolved first, so the
    /// walk goes through the directories the path actually denotes.
    #[must_use]
    pub fn find(start: &Path) -> Option<PathBuf> {
        let start = absolute(start);
        for dir in start.ancestors() {
            for name in SEARCH_PLACES {
                let candidate = dir.join(name);
                if stops_search(&candidate) {
                    return Some(candidate);
                }
            }
        }
        None
    }
}

/// The search itself, over an explicit list of directories (nearest first). Split out
/// so that tests can bound the walk instead of depending on what lies above `%TEMP%`.
#[cfg(test)]
fn find_in<'a>(dirs: impl IntoIterator<Item = &'a Path>) -> Option<PathBuf> {
    for dir in dirs {
        for name in SEARCH_PLACES {
            let candidate = dir.join(name);
            if stops_search(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use std::{fs, iter::once};

    use cow_utils::CowUtils;

    use super::super::test_support::{RULES, TempDir, load_error};
    use super::*;
    use crate::config::ConfigError;

    #[test]
    fn yaml_and_extensionless_configs_are_unsupported_and_not_discovered() {
        let dir = TempDir::new("unsupported-discovery");
        for name in [
            ".oxstylerc.yaml",
            ".stylelintrc.yml",
            ".oxstylerc",
            "config.yaml",
        ] {
            let path = dir.write(name, "rules:\n  length-zero-no-unit: true\n");
            let error = load_error(&path);
            assert!(matches!(error, ConfigError::Unsupported { .. }), "{name}");
            assert!(error.to_string().contains("use JSON"), "{name}");
        }
        assert_eq!(find_in(once(dir.0.as_path())), None);
    }

    #[test]
    fn find_walks_up_and_returns_the_nearest_config() {
        let dir = TempDir::new("find");
        dir.write(".oxstylerc.json", RULES);
        let nested = dir.dir("a/b");
        let found = Config::find(&nested).expect("found");
        let (config, _) = Config::from_file(&found).expect("loads");
        assert!(config.rules.contains_key("length-zero-no-unit"));
        assert_eq!(config.base_dir(), dir.0);
    }

    #[test]
    fn find_prefers_the_nearest_directory() {
        let dir = TempDir::new("find-nearest");
        dir.write(".oxstylerc.json", RULES);
        let inner = dir.write("a/.oxstylerc.json", RULES);
        let nested = dir.dir("a/b");
        assert_eq!(Config::find(&nested), Some(inner));
    }

    #[test]
    fn find_resolves_parent_segments_in_the_start_path() {
        let dir = TempDir::new("find-dotdot");
        let root_config = dir.write(".oxstylerc.json", RULES);
        dir.write("x/.oxstylerc.json", RULES);
        let y = dir.dir("x/y");
        // `x/y/../..` denotes the root; walking its lexical ancestors would hit `x` first.
        let start = y.join("..").join("..");
        assert_eq!(Config::find(&start), Some(root_config));
    }

    #[test]
    fn find_accepts_a_file_as_the_starting_point() {
        let dir = TempDir::new("find-from-file");
        let config = dir.write(".oxstylerc.json", RULES);
        let file = dir.write("src/a.css", "");
        assert_eq!(Config::find(&file), Some(config));
    }

    #[test]
    fn find_in_returns_none_when_nothing_is_there() {
        let dir = TempDir::new("find-none");
        let nested = dir.dir("a/b");
        // Bounded to the three directories we created: what lies above is irrelevant.
        assert_eq!(find_in(nested.ancestors().take(3)), None);
    }

    #[test]
    fn find_recognises_every_listed_config_name() {
        for name in SEARCH_PLACES {
            let safe = name
                .cow_replace('.', "-")
                .cow_replace('/', "-")
                .into_owned();
            let dir = TempDir::new(&format!("name-{safe}"));
            let content = if name.ends_with(".ts") || name.ends_with(".mts") {
                "export default {};"
            } else {
                "{}"
            };
            let expected = dir.write(name, content);
            assert_eq!(find_in(once(dir.0.as_path())), Some(expected), "{name}");
        }
    }

    #[test]
    fn dedicated_config_files_are_ordered_by_priority() {
        let dir = TempDir::new("priority");
        dir.write("oxstyle.config.mts", "export default {};");
        dir.write("oxstyle.config.ts", "export default {};");
        let jsonc = dir.write(".oxstylerc.jsonc", "{}");
        let first = dir.write(".oxstylerc.json", "{}");
        assert_eq!(find_in(once(dir.0.as_path())), Some(first.clone()));
        fs::remove_file(&first).expect("remove json");
        assert_eq!(find_in(once(dir.0.as_path())), Some(jsonc.clone()));
        fs::remove_file(&jsonc).expect("remove jsonc");
        let ts = dir.write("oxstyle.config.ts", "export default {};");
        assert_eq!(find_in(once(dir.0.as_path())), Some(ts));
    }

    #[test]
    fn stylelint_and_legacy_config_names_are_not_discovered() {
        let dir = TempDir::new("ignored-names");
        for name in [
            ".stylelintrc",
            ".stylelintrc.json",
            "stylelint.config.js",
            "oxstyle.config.json",
            "oxstyle.config.js",
            ".oxstylerc",
            ".oxstylerc.js",
            ".config/oxstylerc.json",
            "package.json",
        ] {
            dir.write(name, RULES);
        }
        assert_eq!(find_in(once(dir.0.as_path())), None);
    }

    #[test]
    fn empty_and_null_json_configs_are_skipped() {
        let dir = TempDir::new("find-skip-empty");
        let root = dir.write(".oxstylerc.json", RULES);
        let inner = dir.dir("inner");
        dir.write("inner/.oxstylerc.json", "  \n");
        assert_eq!(Config::find(&inner), Some(root));

        let null_dir = TempDir::new("find-skip-null");
        let root = null_dir.write(".oxstylerc.json", RULES);
        let inner = null_dir.dir("inner");
        null_dir.write("inner/.oxstylerc.jsonc", "/* empty */ null");
        assert_eq!(Config::find(&inner), Some(root));
    }

    #[test]
    fn invalid_jsonc_configs_stop_search_so_load_can_report_the_error() {
        let dir = TempDir::new("find-invalid-jsonc");
        let config = dir.write(".oxstylerc.jsonc", "{ nope");
        assert_eq!(Config::find(&dir.0), Some(config));
    }
}
