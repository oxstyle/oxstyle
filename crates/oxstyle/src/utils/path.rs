//! Lexical path helpers.
//!
//! Every helper here works on path components only. They never touch the filesystem,
//! canonicalize, or resolve symlinks.

use std::{
    borrow::Cow,
    path::{Component, Path, PathBuf},
};

/// Resolves `.` and `..` segments in `path` lexically, without accessing the filesystem
/// or resolving symlinks.
///
/// `..` removes the previous normal segment. Above a root or Windows prefix it is dropped;
/// in a relative path it is kept. Repeated separators and interior `.` segments are
/// removed. An empty result becomes `.`.
#[must_use]
pub fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                let after_name = matches!(out.components().next_back(), Some(Component::Normal(_)));
                let at_root = matches!(
                    out.components().next_back(),
                    Some(Component::RootDir | Component::Prefix(_))
                );
                if after_name {
                    out.pop();
                } else if !at_root {
                    out.push(Component::ParentDir);
                }
            }
            other => out.push(other),
        }
    }
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    out
}

/// Like [`normalize_lexical`], but borrows `path` back when it is already in normal form.
///
/// An empty path is returned unchanged and still borrowed. Any other path that normalizes
/// to nothing becomes `.`.
#[must_use]
pub fn normalize_lexical_cow(path: &Path) -> Cow<'_, Path> {
    if path.as_os_str().is_empty() {
        return Cow::Borrowed(path);
    }
    let normalized = normalize_lexical(path);
    // `Path::components` hides interior `.` segments and repeated/trailing separators,
    // so the borrowing decision has to compare against the original spelling.
    if normalized.as_os_str() == path.as_os_str() {
        Cow::Borrowed(path)
    } else {
        Cow::Owned(normalized)
    }
}

/// Joins `path` to `base` and resolves `..` segments lexically.
///
/// A `..` component pops the preceding component from the accumulated path. When `base` is
/// relative, `..` components that would escape it are dropped rather than kept; callers
/// needing [`normalize_lexical`]'s leading `..` behavior must use that helper instead.
#[must_use]
pub fn absolute_from(base: &Path, path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for component in base.join(path).components() {
        if component == Component::ParentDir {
            result.pop();
        } else {
            result.push(component.as_os_str());
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_lexical_resolves_dot_segments() {
        assert_eq!(normalize_lexical(Path::new("./a/b")), Path::new("a/b"));
        assert_eq!(normalize_lexical(Path::new("a/./b")), Path::new("a/b"));
        assert_eq!(normalize_lexical(Path::new("a/b/..")), Path::new("a"));
        assert_eq!(normalize_lexical(Path::new("a/..")), Path::new("."));
        assert_eq!(normalize_lexical(Path::new("a/../../b")), Path::new("../b"));
        assert_eq!(normalize_lexical(Path::new("../..")), Path::new("../.."));
    }

    #[test]
    fn normalize_lexical_keeps_relative_parent_segments_above_the_start() {
        assert_eq!(normalize_lexical(Path::new("../a/..")), Path::new(".."));
        assert_eq!(
            normalize_lexical(Path::new("../../a/b/../..")),
            Path::new("../..")
        );
    }

    #[cfg(unix)]
    #[test]
    fn normalize_lexical_drops_parent_segments_above_the_root() {
        assert_eq!(normalize_lexical(Path::new("/a/../../b")), Path::new("/b"));
        assert_eq!(normalize_lexical(Path::new("/..")), Path::new("/"));
        assert_eq!(normalize_lexical(Path::new("/")), Path::new("/"));
        assert_eq!(
            normalize_lexical(Path::new("///a//b/../c")),
            Path::new("/a/c")
        );
    }

    #[cfg(windows)]
    #[test]
    fn normalize_lexical_drops_parent_segments_above_the_prefix_root() {
        assert_eq!(
            normalize_lexical(Path::new(r"C:\a\..\..\b")),
            Path::new(r"C:\b")
        );
        assert_eq!(normalize_lexical(Path::new(r"C:\..")), Path::new(r"C:\"));
        assert_eq!(
            normalize_lexical(Path::new(r"C:\a\\b\.\..\c")),
            Path::new(r"C:\a\c")
        );
    }

    #[test]
    fn normalize_lexical_collapses_repeated_separators_and_empty_paths() {
        assert_eq!(normalize_lexical(Path::new("a//b/")), Path::new("a/b"));
        assert_eq!(normalize_lexical(Path::new("./")), Path::new("."));
        assert_eq!(normalize_lexical(Path::new(".")), Path::new("."));
        assert_eq!(normalize_lexical(Path::new("")), Path::new("."));
    }

    #[test]
    fn normalize_lexical_cow_borrows_unchanged_and_empty_paths() {
        let empty = Path::new("");
        let borrowed = normalize_lexical_cow(empty);
        assert!(matches!(borrowed, Cow::Borrowed(_)));
        assert_eq!(borrowed.as_os_str(), "");

        let already_normal = Path::new("a").join("b");
        assert!(matches!(
            normalize_lexical_cow(&already_normal),
            Cow::Borrowed(path) if path == already_normal
        ));

        let dot = Path::new(".");
        assert!(matches!(
            normalize_lexical_cow(dot),
            Cow::Borrowed(path) if path == dot
        ));

        let parents = Path::new("..").join("..");
        assert!(matches!(
            normalize_lexical_cow(&parents),
            Cow::Borrowed(path) if path == parents
        ));
    }

    #[test]
    fn normalize_lexical_cow_allocates_when_spelling_changes() {
        assert_eq!(normalize_lexical_cow(Path::new("./")), Path::new("."));
        assert_eq!(normalize_lexical_cow(Path::new("a/../b")), Path::new("b"));
        assert_eq!(normalize_lexical_cow(Path::new("a/..")), Path::new("."));
        assert!(matches!(
            normalize_lexical_cow(Path::new("a/../b")),
            Cow::Owned(_)
        ));
    }

    #[test]
    fn absolute_from_joins_against_the_explicit_base_and_resolves_parent_components() {
        assert_eq!(
            absolute_from(Path::new("p/q"), Path::new("../r/a.css")),
            Path::new("p/r/a.css")
        );
        let joined = absolute_from(Path::new("/p/q"), Path::new("../r/a.css"));
        assert!(joined.ends_with(Path::new("p").join("r").join("a.css")));
        let root = std::env::temp_dir();
        let base = root.join("base");
        let target = root.join("x").join("..").join("y");
        assert_eq!(
            absolute_from(&base, &target),
            normalize_lexical(&root).join("y")
        );
        assert_eq!(
            absolute_from(Path::new("p/q"), Path::new("r/./s//t")),
            Path::new("p/q/r/s/t")
        );
    }

    #[test]
    fn absolute_from_drops_parent_components_above_a_relative_base() {
        assert_eq!(
            absolute_from(Path::new("p"), Path::new("../../q")),
            Path::new("q")
        );
        assert_eq!(
            normalize_lexical(&Path::new("p").join("../../q")),
            Path::new("../q")
        );
    }
}
