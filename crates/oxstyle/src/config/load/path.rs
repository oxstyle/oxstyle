//! Config-path helpers built on [`crate::utils::path`].

use std::{
    borrow::Cow,
    env,
    path::{Path, PathBuf},
};

use crate::utils::path::normalize_lexical_cow;

/// The working directory, or `.` if it cannot be determined.
pub(in crate::config) fn current_dir() -> PathBuf {
    env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

/// Makes `path` absolute (against the working directory) and resolves `.`/`..` segments.
pub(super) fn absolute(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    normalize(&absolute).into_owned()
}

/// Resolves `.` and `..` segments lexically, like Node's `path.resolve`: symlinks are not
/// followed. Borrows `path` back when it is already in normal form.
///
/// `..` above the root of an absolute path is dropped; in a relative path it is kept.
pub(in crate::config) fn normalize(path: &Path) -> Cow<'_, Path> {
    normalize_lexical_cow(path)
}

pub(in crate::config) fn parent_of(path: &Path) -> PathBuf {
    path.parent().map_or_else(current_dir, Path::to_path_buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_resolves_dot_segments_lexically() {
        let root = env::temp_dir();
        let dotted = root.join("a").join("..").join("b");
        assert_eq!(normalize(&dotted), root.join("b"));
        assert_eq!(normalize(Path::new("./a/b")), Path::new("a/b"));
        assert_eq!(normalize(Path::new("a/../../b")), Path::new("../b"));
        assert_eq!(normalize(Path::new("a/..")), Path::new("."));
        assert_eq!(normalize(Path::new("../..")), Path::new("../.."));
    }

    #[test]
    fn normalize_resolves_interior_dot_segments_and_redundant_separators() {
        assert_eq!(normalize(Path::new("a/./b")), Path::new("a/b"));
        assert_eq!(normalize(Path::new("a//b/")), Path::new("a/b"));
        assert_eq!(normalize(Path::new("./")), Path::new("."));
        let path = env::temp_dir().join("a").join("b");
        assert!(matches!(normalize(&path), Cow::Borrowed(_)));
    }

    #[cfg(unix)]
    #[test]
    fn normalize_does_not_go_above_the_root() {
        assert_eq!(normalize(Path::new("/a/../../b")), Path::new("/b"));
        assert_eq!(normalize(Path::new("/..")), Path::new("/"));
    }
}
