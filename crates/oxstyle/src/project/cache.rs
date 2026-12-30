//! Persistent file cache keys and storage for `lint_files_cached`.

use std::{
    fs,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use super::error::CacheError;
use crate::utils::path::normalize_lexical;

/// The subset of `FileCache` state persisted between runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CacheStrategy {
    Metadata,
    Content,
}

/// Oxstyle's `.oxstylecache` file store: absolute path -> 10-character base64url
/// SHA-256 hash of the config hash plus file metadata or content.
#[derive(Debug)]
pub struct FileCache {
    cache_file: PathBuf,
    strategy: CacheStrategy,
    hashes: Vec<(String, String)>,
    loaded: bool,
    pub(super) hash_of_config: Option<String>,
}

impl FileCache {
    /// Creates a cache for `cwd`; `cache_location` is a file or directory path relative
    /// to `cwd` (or absolute). Validates `cache_strategy` like Stylelint's `FileCache`.
    ///
    /// # Errors
    ///
    /// A [`CacheError`] when `cache_strategy` is neither `"metadata"` nor `"content"`.
    pub fn new(
        cache_location: Option<&str>,
        cache_strategy: &str,
        cwd: &Path,
    ) -> Result<Self, CacheError> {
        let strategy = match cache_strategy {
            "metadata" => CacheStrategy::Metadata,
            "content" => CacheStrategy::Content,
            other => {
                return Err(CacheError::UnsupportedStrategy(other.to_owned()));
            }
        };
        let location = cache_location.unwrap_or("./.oxstylecache");
        let looks_like_dir = location.ends_with(std::path::MAIN_SEPARATOR);
        let raw_path = Path::new(location);
        let resolved = if raw_path.is_absolute() {
            normalize_lexical(raw_path)
        } else {
            normalize_lexical(&cwd.join(raw_path))
        };
        let cache_file = if looks_like_dir || resolved.is_dir() {
            let default_name = format!(".oxstylecache_{}", short_hash(&cwd.to_string_lossy()));
            resolved.join(default_name)
        } else {
            resolved
        };
        Ok(Self {
            cache_file,
            strategy,
            hashes: Vec::new(),
            loaded: false,
            hash_of_config: None,
        })
    }

    /// Loads the cache file on first use; corrupt, missing or old-format files are empty.
    fn load(&mut self) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        let Ok(text) = fs::read_to_string(&self.cache_file) else {
            return;
        };
        let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(&text)
        else {
            return;
        };
        for (key, value) in map {
            let Some(value) = value.as_str() else {
                self.hashes.clear();
                return;
            };
            self.hashes.push((key, value.to_owned()));
        }
    }

    /// Returns whether `path` changed since the previous run, updating its entry.
    pub fn has_file_changed(&mut self, path: &Path, config_key: &str) -> bool {
        self.has_file_changed_with_dependencies(path, config_key, &[])
    }

    /// Like [`Self::has_file_changed`], but also invalidates when any dependency file
    /// changed under the active cache strategy (project analysis mode).
    pub fn has_file_changed_with_dependencies(
        &mut self,
        path: &Path,
        config_key: &str,
        dependencies: &[PathBuf],
    ) -> bool {
        self.load();
        let config_hash = self
            .hash_of_config
            .get_or_insert_with(|| {
                short_hash(&format!("{}_{}", env!("CARGO_PKG_VERSION"), config_key))
            })
            .clone();
        let content = self.content_signature(path);
        let mut extra = String::new();
        for dependency in dependencies {
            extra.push('\0');
            extra.push_str(&dependency.to_string_lossy());
            extra.push('\0');
            extra.push_str(&self.content_signature(dependency));
        }
        let hash = short_hash(&format!("{config_hash}_{content}{extra}"));
        let key = path.to_string_lossy().into_owned();
        let changed = self
            .hashes
            .iter()
            .find(|(cached, _)| *cached == key)
            .is_none_or(|(_, cached)| *cached != hash);
        if let Some((_, entry)) = self.hashes.iter_mut().find(|(cached, _)| *cached == key) {
            *entry = hash;
        } else {
            self.hashes.push((key, hash));
        }
        changed
    }

    fn content_signature(&self, path: &Path) -> String {
        match self.strategy {
            CacheStrategy::Content => fs::read(path)
                .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
                .unwrap_or_default(),
            CacheStrategy::Metadata => fs::metadata(path).map_or_else(
                |_| String::new(),
                |metadata| {
                    let mtime = metadata
                        .modified()
                        .ok()
                        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                        .map_or(0.0, |duration| duration.as_secs_f64() * 1000.0);
                    format!("{mtime}:{}", metadata.len())
                },
            ),
        }
    }

    /// Drops the entry for `path`.
    pub fn remove_entry(&mut self, path: &Path) {
        self.load();
        let key = path.to_string_lossy();
        self.hashes
            .retain(|(cached, _)| cached.as_str() != key.as_ref());
    }

    /// Removes entries for deleted files and writes the cache file.
    pub fn reconcile(&mut self) {
        self.load();
        self.hashes.retain(|(path, _)| Path::new(path).exists());
        if let Some(parent) = self.cache_file.parent()
            && !parent.as_os_str().is_empty()
        {
            let _ = fs::create_dir_all(parent);
        }
        let mut map = serde_json::Map::new();
        for (path, hash) in &self.hashes {
            map.insert(path.clone(), serde_json::Value::String(hash.clone()));
        }
        if let Ok(text) = serde_json::to_string(&serde_json::Value::Object(map)) {
            let _ = fs::write(&self.cache_file, text);
        }
    }

    /// Forgets all hashes and deletes the cache file.
    pub fn destroy(&mut self) {
        self.hashes.clear();
        self.loaded = true;
        let _ = fs::remove_file(&self.cache_file);
    }
}

/// SHA-256 of `input` encoded as unpadded base64url and truncated to 10 characters.
fn short_hash(input: &str) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let digest = sha256(input.as_bytes());
    let mut output = String::with_capacity(10);
    let mut index = 0;
    while output.len() < 10 && index < digest.len() {
        let b0 = digest[index];
        let b1 = digest.get(index + 1).copied().unwrap_or(0);
        let b2 = digest.get(index + 2).copied().unwrap_or(0);
        output.push(ALPHABET[(b0 >> 2) as usize] as char);
        if output.len() < 10 {
            output.push(ALPHABET[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        }
        if output.len() < 10 && index + 1 < digest.len() {
            output.push(ALPHABET[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char);
        }
        if output.len() < 10 && index + 2 < digest.len() {
            output.push(ALPHABET[(b2 & 0x3f) as usize] as char);
        }
        index += 3;
    }
    output
}

fn sha256(input: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut state: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut data = input.to_vec();
    let bit_len = (input.len() as u64).wrapping_mul(8);
    data.push(0x80);
    while data.len() % 64 != 56 {
        data.push(0);
    }
    data.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in data.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, word) in w.iter_mut().take(16).enumerate() {
            *word = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        for (slot, value) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *slot = slot.wrapping_add(value);
        }
    }
    let mut output = [0u8; 32];
    for (index, word) in state.iter().enumerate() {
        output[index * 4..index * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    use crate::config::{Config, LoadedConfig};
    use crate::lint::LintPatch;
    use crate::project::{LintSettings, lint_files_cached};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("oxstyle-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn write(&self, name: &str, bytes: &[u8]) -> PathBuf {
            let path = self.0.join(name);
            fs::write(&path, bytes).unwrap();
            path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn loaded(config: Value) -> LoadedConfig {
        LoadedConfig::from_config(
            Config::from_json_for_tests(config).0,
            None,
            Vec::new(),
            LintPatch::default(),
        )
        .unwrap()
    }

    #[test]
    fn short_hash_matches_stylelint() {
        // Expected cache-key hashes.
        assert_eq!(super::short_hash("abc"), "ungWv48Bz-");
        assert_eq!(super::short_hash(""), "47DEQpj8HB");
        assert_eq!(super::short_hash("hello"), "LPJNul-wow");
    }

    #[test]
    fn invalid_cache_strategy_is_rejected_like_stylelint() {
        let dir = TempDir::new("cache-strategy");
        let error = super::FileCache::new(None, "foo", &dir.0).unwrap_err();
        assert_eq!(
            error.to_string(),
            "\"foo\" cache strategy is unsupported. Specify either \"metadata\" or \"content\""
        );
    }

    #[test]
    fn cache_reuses_clean_files_and_drops_files_with_warnings() {
        let dir = TempDir::new("cache-basic");
        let clean = dir.write("clean.css", b"a { color: red; }");
        let bad = dir.write("bad.css", b"a {}");
        let config = loaded(json!({"rules": {"block-no-empty": true}}));
        let inputs = vec![(clean, 0), (bad, 0)];
        let settings = LintSettings::default();
        let mut cache = super::FileCache::new(None, "metadata", &dir.0).unwrap();
        let first = lint_files_cached(&inputs, &[config], settings, &mut cache, true).unwrap();
        assert_eq!(first.len(), 2);
        assert!(!first[0].as_ref().unwrap().cached);
        assert!(!first[1].as_ref().unwrap().cached);
        assert!(!first[1].as_ref().unwrap().warnings.is_empty());
        let cache_text = std::fs::read_to_string(dir.0.join(".oxstylecache")).unwrap();
        assert!(cache_text.contains("clean.css"), "{cache_text}");
        assert!(!cache_text.contains("bad.css"), "{cache_text}");

        let config = loaded(json!({"rules": {"block-no-empty": true}}));
        let mut cache = super::FileCache::new(None, "metadata", &dir.0).unwrap();
        let second = lint_files_cached(&inputs, &[config], settings, &mut cache, true).unwrap();
        assert!(second[0].as_ref().unwrap().cached);
        assert!(!second[1].as_ref().unwrap().cached);
    }

    #[test]
    fn cache_directory_location_uses_the_cwd_hash() {
        let dir = TempDir::new("cache-dir");
        let cache_dir = dir.0.join("cache");
        fs::create_dir_all(&cache_dir).unwrap();
        let cache = super::FileCache::new(
            Some(cache_dir.to_string_lossy().as_ref()),
            "metadata",
            &dir.0,
        )
        .unwrap();
        let expected = cache_dir.join(format!(
            ".oxstylecache_{}",
            super::short_hash(&dir.0.to_string_lossy())
        ));
        assert_eq!(cache.cache_file, expected);

        let trailing = format!(
            "{}{}",
            dir.0.join("other").display(),
            std::path::MAIN_SEPARATOR
        );
        let cache = super::FileCache::new(Some(&trailing), "metadata", &dir.0).unwrap();
        assert_eq!(
            cache.cache_file,
            dir.0.join("other").join(format!(
                ".oxstylecache_{}",
                super::short_hash(&dir.0.to_string_lossy())
            ))
        );
    }

    #[test]
    fn content_strategy_rehashes_only_changed_content() {
        let dir = TempDir::new("cache-content");
        let file = dir.write("a.css", b"a { color: red; }");
        let mut cache = super::FileCache::new(None, "content", &dir.0).unwrap();
        assert!(cache.has_file_changed(&file, "config"));
        cache.reconcile();
        let mut cache = super::FileCache::new(None, "content", &dir.0).unwrap();
        assert!(!cache.has_file_changed(&file, "config"));
        fs::write(&file, b"a { color: blue; }").unwrap();
        let mut cache = super::FileCache::new(None, "content", &dir.0).unwrap();
        assert!(cache.has_file_changed(&file, "config"));
    }

    #[test]
    fn config_changes_invalidate_cached_files() {
        let dir = TempDir::new("cache-config");
        let file = dir.write("a.css", b"a { color: red; }");
        let inputs = vec![(file, 0)];
        let config = loaded(json!({"rules": {"block-no-empty": true}}));
        let mut cache = super::FileCache::new(None, "metadata", &dir.0).unwrap();
        let first = lint_files_cached(
            &inputs,
            &[config],
            LintSettings::default(),
            &mut cache,
            true,
        )
        .unwrap();
        assert!(!first[0].as_ref().unwrap().cached);

        let changed = loaded(json!({"rules": {"block-no-empty": false}}));
        let mut cache = super::FileCache::new(None, "metadata", &dir.0).unwrap();
        let second = lint_files_cached(
            &inputs,
            &[changed],
            LintSettings::default(),
            &mut cache,
            true,
        )
        .unwrap();
        assert!(!second[0].as_ref().unwrap().cached);
    }

    #[test]
    fn disabling_cache_removes_the_cache_file() {
        let dir = TempDir::new("cache-disable");
        let clean = dir.write("clean.css", b"a { color: red; }");
        let config = loaded(json!({"rules": {"block-no-empty": true}}));
        let inputs = vec![(clean, 0)];
        let mut cache = super::FileCache::new(None, "metadata", &dir.0).unwrap();
        let _ = lint_files_cached(
            &inputs,
            &[config],
            LintSettings::default(),
            &mut cache,
            true,
        )
        .unwrap();
        assert!(dir.0.join(".oxstylecache").exists());
        let config = loaded(json!({"rules": {"block-no-empty": true}}));
        let mut cache = super::FileCache::new(None, "metadata", &dir.0).unwrap();
        let _ = lint_files_cached(
            &inputs,
            &[config],
            LintSettings::default(),
            &mut cache,
            false,
        )
        .unwrap();
        assert!(!dir.0.join(".oxstylecache").exists());
    }
}
