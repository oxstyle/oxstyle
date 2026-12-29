use std::{
    ffi::OsStr,
    fs,
    io::{ErrorKind, Read as _},
    path::{Path, PathBuf},
    sync::LazyLock,
};

pub use criterion::{BenchmarkId, Criterion, black_box, criterion_group, criterion_main};
use oxstyle::{LintPatch, LoadedConfig, Syntax};
use serde::Deserialize;

#[derive(Debug)]
pub struct BenchmarkFile {
    /// Display name of the cached input.
    pub name: String,
    /// Stylesheet source text.
    pub source: String,
    /// Syntax matching the source file extension.
    pub syntax: Syntax,
}

const INPUTS_DIR_ENV: &str = "OXSTYLE_BENCHMARK_INPUT_DIR";

#[derive(Debug, Deserialize)]
struct PinnedInput {
    name: String,
    url: String,
    syntax: InputSyntax,
    sha256: String,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum InputSyntax {
    Css,
    Scss,
    Less,
    Sass,
}

impl From<InputSyntax> for Syntax {
    fn from(syntax: InputSyntax) -> Self {
        match syntax {
            InputSyntax::Css => Self::Css,
            InputSyntax::Scss => Self::Scss,
            InputSyntax::Less => Self::Less,
            InputSyntax::Sass => Self::Sass,
        }
    }
}

fn pinned_inputs() -> &'static [PinnedInput] {
    static PINNED: LazyLock<Vec<PinnedInput>> = LazyLock::new(|| {
        serde_json::from_str(include_str!("../inputs.json"))
            .expect("tasks/benchmark/inputs.json must contain valid pinned inputs")
    });
    &PINNED
}

/// The standard preset matching a file's syntax, including plugin rules.
///
/// # Panics
///
/// Panics if the built-in standard preset fails to load.
#[must_use]
pub fn config_for(syntax: Syntax) -> LoadedConfig {
    let preset = match syntax {
        Syntax::Css => "stylelint-config-standard",
        Syntax::Scss | Syntax::Sass => "stylelint-config-standard-scss",
        Syntax::Less => "stylelint-config-standard-less",
    };
    let value = serde_json::json!({ "extends": preset });
    LoadedConfig::from_json(
        value,
        Path::new(env!("CARGO_MANIFEST_DIR")),
        LintPatch::default(),
    )
    .expect("standard preset config is valid")
}

fn resolve_data_dir(override_dir: Option<&OsStr>, manifest_dir: &Path) -> PathBuf {
    match override_dir {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => manifest_dir.join("../../target/benchmark-inputs"),
    }
}

fn data_dir() -> PathBuf {
    resolve_data_dir(
        std::env::var_os(INPUTS_DIR_ENV).as_deref(),
        Path::new(env!("CARGO_MANIFEST_DIR")),
    )
}

const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

fn fnv1a_64(text: &str) -> u64 {
    text.bytes().fold(FNV_OFFSET_BASIS, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(FNV_PRIME)
    })
}

fn cache_path(cache_dir: &Path, name: &str, url: &str) -> PathBuf {
    let parsed = Path::new(name);
    let stem = parsed
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or(name);
    let extension = parsed
        .extension()
        .and_then(|value| value.to_str())
        .map_or_else(String::new, |value| format!(".{value}"));
    cache_dir.join(format!("{stem}-{:016x}{extension}", fnv1a_64(url)))
}

fn sha256_hex(input: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = sha256(input);
    let mut output = String::with_capacity(64);
    for byte in digest {
        output.push(char::from(HEX[usize::from(byte >> 4)]));
        output.push(char::from(HEX[usize::from(byte & 0x0f)]));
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

fn decode_verified(input: &PinnedInput, origin: &str, bytes: Vec<u8>) -> Result<String, String> {
    let actual = sha256_hex(&bytes);
    if actual != input.sha256 {
        return Err(format!(
            "benchmark input {} ({origin}) failed SHA-256 verification: expected {}, got {actual}",
            input.name, input.sha256
        ));
    }
    String::from_utf8(bytes).map_err(|error| {
        format!(
            "benchmark input {} ({origin}) is not valid UTF-8: {error}",
            input.name
        )
    })
}

fn download(url: &str) -> Result<Vec<u8>, String> {
    let mut response = ureq::get(url)
        .call()
        .map_err(|error| format!("failed to download {url}: {error}"))?;
    let mut bytes = Vec::new();
    response
        .body_mut()
        .as_reader()
        .read_to_end(&mut bytes)
        .map_err(|error| format!("failed to read response body for {url}: {error}"))?;
    Ok(bytes)
}

fn load_pinned(
    input: &PinnedInput,
    cache_dir: &Path,
    fetch: &dyn Fn(&str) -> Result<Vec<u8>, String>,
) -> Result<String, String> {
    let path = cache_path(cache_dir, &input.name, &input.url);
    match fs::read(&path) {
        Ok(bytes) => decode_verified(input, &format!("cached at {}", path.display()), bytes)
            .map_err(|error| format!("{error}; remove the cached file to download it again")),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            let bytes = fetch(&input.url)?;
            let source = decode_verified(input, &format!("downloaded from {}", input.url), bytes)?;
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).map_err(|error| {
                    format!(
                        "failed to create benchmark input directory {}: {error}",
                        parent.display()
                    )
                })?;
            }
            fs::write(&path, source.as_bytes()).map_err(|error| {
                format!(
                    "failed to cache benchmark input {}: {error}",
                    path.display()
                )
            })?;
            Ok(source)
        }
        Err(error) => Err(format!(
            "failed to read cached benchmark input {}: {error}",
            path.display()
        )),
    }
}

fn load(input: &PinnedInput, cache_dir: &Path) -> String {
    load_pinned(input, cache_dir, &download).unwrap_or_else(|error| panic!("{error}"))
}

/// Loads every pinned input through the on-disk cache.
///
/// The returned order matches `inputs.json`, so benchmark IDs and reports stay stable.
/// Downloaded and cached bytes must match the pinned SHA-256 digest.
#[must_use]
pub fn inputs() -> Vec<BenchmarkFile> {
    let cache_dir = data_dir();
    pinned_inputs()
        .iter()
        .map(|input| BenchmarkFile {
            name: input.name.clone(),
            source: load(input, &cache_dir),
            syntax: input.syntax.into(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_SOURCE: &str = "a { color: red; }\n";

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir()
                .join(format!("oxstyle-benchmark-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create benchmark input test directory");
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn sample_input() -> PinnedInput {
        PinnedInput {
            name: "sample.css".to_string(),
            url: "https://example.invalid/sample.css".to_string(),
            syntax: InputSyntax::Css,
            sha256: sha256_hex(SAMPLE_SOURCE.as_bytes()),
        }
    }

    fn fetch_should_not_run(url: &str) -> Result<Vec<u8>, String> {
        panic!("unexpected network download for {url}")
    }

    #[test]
    fn sha256_matches_known_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn prepopulated_cache_runs_without_network() {
        let cache_dir = TempDir::new("cache-hit");
        let input = sample_input();
        let path = cache_path(&cache_dir.0, &input.name, &input.url);
        fs::write(&path, SAMPLE_SOURCE).expect("write cached input");

        let loaded = load_pinned(&input, &cache_dir.0, &fetch_should_not_run)
            .expect("cached input should verify without downloading");

        assert_eq!(loaded, SAMPLE_SOURCE);
    }

    #[test]
    fn mismatched_cached_hash_is_rejected() {
        let cache_dir = TempDir::new("cache-hit-mismatch");
        let input = sample_input();
        let path = cache_path(&cache_dir.0, &input.name, &input.url);
        fs::write(&path, "tampered { color: blue; }\n").expect("write corrupted input");

        let error = load_pinned(&input, &cache_dir.0, &fetch_should_not_run)
            .expect_err("mismatched cached bytes must be rejected");

        assert!(error.contains("failed SHA-256 verification"), "{error}");
        assert!(error.contains(&input.sha256), "{error}");
        assert!(error.contains("cached at"), "{error}");
    }

    #[test]
    fn mismatched_download_hash_is_rejected_without_caching() {
        let cache_dir = TempDir::new("download-mismatch");
        let input = sample_input();
        let path = cache_path(&cache_dir.0, &input.name, &input.url);

        let error = load_pinned(&input, &cache_dir.0, &|_| Ok(b"truncated".to_vec()))
            .expect_err("mismatched downloaded bytes must be rejected");

        assert!(error.contains("failed SHA-256 verification"), "{error}");
        assert!(error.contains("downloaded from"), "{error}");
        assert!(!path.exists(), "mismatched bytes must not be cached");
    }

    #[test]
    fn verified_download_is_cached_and_reused() {
        let cache_dir = TempDir::new("download-hit");
        let input = sample_input();
        let path = cache_path(&cache_dir.0, &input.name, &input.url);
        let downloads = std::cell::Cell::new(0);

        let downloaded = load_pinned(&input, &cache_dir.0, &|_| {
            downloads.set(downloads.get() + 1);
            Ok(SAMPLE_SOURCE.as_bytes().to_vec())
        })
        .expect("verified download should succeed");
        let cached = load_pinned(&input, &cache_dir.0, &fetch_should_not_run)
            .expect("verified download should be reused from cache");

        assert_eq!(downloads.get(), 1);
        assert_eq!(downloaded, SAMPLE_SOURCE);
        assert_eq!(cached, SAMPLE_SOURCE);
        assert!(path.exists());
    }

    #[test]
    fn pinned_inputs_are_complete_and_unique() {
        let inputs = pinned_inputs();
        assert!(!inputs.is_empty());
        let mut names = std::collections::BTreeSet::new();
        let mut urls = std::collections::BTreeSet::new();
        for input in inputs {
            assert!(!input.name.is_empty());
            assert!(input.url.starts_with("https://"));
            assert!(
                input.sha256.len() == 64
                    && input
                        .sha256
                        .bytes()
                        .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')),
                "invalid SHA-256 for {}",
                input.name
            );
            assert!(
                names.insert(input.name.as_str()),
                "duplicate {}",
                input.name
            );
            assert!(urls.insert(input.url.as_str()), "duplicate {}", input.url);
        }
    }

    #[test]
    fn input_directory_can_be_overridden_for_shared_caches() {
        let manifest_dir = Path::new("repo").join("tasks").join("benchmark");
        let shared = Path::new("shared").join("benchmark-inputs");

        assert_eq!(
            resolve_data_dir(Some(shared.as_os_str()), &manifest_dir),
            shared
        );
        assert_eq!(
            resolve_data_dir(None, &manifest_dir),
            manifest_dir.join("../../target/benchmark-inputs")
        );
    }
}
