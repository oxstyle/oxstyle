use std::path::{Path, PathBuf};

use crate::utils::path::normalize_lexical;

#[derive(Debug, Clone, Default)]
pub struct ReferenceRoots {
    sources: Vec<String>,
    files: Vec<PathBuf>,
}

impl ReferenceRoots {
    pub(crate) fn new(sources: Vec<String>, files: Vec<PathBuf>) -> Self {
        Self {
            sources,
            files: files
                .into_iter()
                .map(|file| normalize_lexical(&file))
                .collect(),
        }
    }

    pub fn sources(&self) -> impl Iterator<Item = &str> {
        self.sources.iter().map(String::as_str)
    }

    pub(crate) fn source_slices(&self) -> &[String] {
        &self.sources
    }

    pub(crate) fn file_paths(&self) -> &[PathBuf] {
        &self.files
    }

    pub(crate) fn contains_file(&self, path: &Path) -> bool {
        let normalized = normalize_lexical(path);
        self.files.contains(&normalized)
    }
}
