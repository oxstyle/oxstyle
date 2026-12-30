//! JSONC decoding and parsing.

use std::path::Path;

use serde_json::Value;

use super::io_error;
use crate::config::model::ConfigError;

fn decode_utf16(bytes: &[u8], big_endian: bool) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            if big_endian {
                u16::from_be_bytes([pair[0], pair[1]])
            } else {
                u16::from_le_bytes([pair[0], pair[1]])
            }
        })
        .collect();
    String::from_utf16_lossy(&units)
}

/// UTF-16LE/BE with a BOM, as written by PowerShell redirection on Windows, and UTF-8
/// with an optional BOM. A UTF-8 BOM is removed here so every parser sees clean text.
pub(super) fn decode_text(path: &Path, bytes: Vec<u8>) -> Result<String, ConfigError> {
    let mut text = if bytes.starts_with(&[0xff, 0xfe]) {
        decode_utf16(&bytes[2..], false)
    } else if bytes.starts_with(&[0xfe, 0xff]) {
        decode_utf16(&bytes[2..], true)
    } else {
        String::from_utf8(bytes).map_err(|error| {
            io_error(
                path,
                std::io::Error::new(std::io::ErrorKind::InvalidData, error),
            )
        })?
    };
    if let Some(rest) = text.strip_prefix('\u{feff}') {
        text = rest.to_owned();
    }
    Ok(text)
}

pub(super) fn parse_json(text: &str) -> Result<Value, String> {
    let stripped = strip_jsonc(text)?;
    serde_json::from_str::<Value>(&stripped).map_err(|error| error.to_string())
}

/// Removes `//` and `/* */` comments and trailing commas outside JSON strings while
/// preserving line breaks and byte positions for serde error messages.
pub(crate) fn strip_jsonc(text: &str) -> Result<String, String> {
    let bytes = text.as_bytes();
    let mut out = bytes.to_vec();
    let mut index = 0;
    let mut in_string = false;
    let mut escaped = false;
    while index < bytes.len() {
        let byte = bytes[index];
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            index += 1;
            continue;
        }
        match byte {
            b'"' => {
                in_string = true;
                index += 1;
            }
            b'/' if index + 1 < bytes.len() && bytes[index + 1] == b'/' => {
                out[index] = b' ';
                out[index + 1] = b' ';
                index += 2;
                while index < bytes.len() && bytes[index] != b'\n' && bytes[index] != b'\r' {
                    out[index] = b' ';
                    index += 1;
                }
            }
            b'/' if index + 1 < bytes.len() && bytes[index + 1] == b'*' => {
                out[index] = b' ';
                out[index + 1] = b' ';
                index += 2;
                let mut closed = false;
                while index < bytes.len() {
                    if bytes[index] == b'*' && index + 1 < bytes.len() && bytes[index + 1] == b'/' {
                        out[index] = b' ';
                        out[index + 1] = b' ';
                        index += 2;
                        closed = true;
                        break;
                    }
                    if bytes[index] != b'\n' && bytes[index] != b'\r' {
                        out[index] = b' ';
                    }
                    index += 1;
                }
                if !closed {
                    return Err("unterminated block comment".to_owned());
                }
            }
            _ => index += 1,
        }
    }

    index = 0;
    in_string = false;
    escaped = false;
    while index < out.len() {
        let byte = out[index];
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            index += 1;
            continue;
        }
        if byte == b'"' {
            in_string = true;
        } else if byte == b',' {
            let mut lookahead = index + 1;
            while lookahead < out.len() && matches!(out[lookahead], b' ' | b'\t' | b'\n' | b'\r') {
                lookahead += 1;
            }
            if lookahead < out.len() && matches!(out[lookahead], b'}' | b']') {
                out[index] = b' ';
            }
        }
        index += 1;
    }
    String::from_utf8(out).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{TempDir, load_error};
    use super::*;
    use crate::config::Config;

    const RULES: &str = r#"{ "rules": { "length-zero-no-unit": true } }"#;

    #[test]
    fn utf8_bom_is_accepted() {
        let dir = TempDir::new("bom");
        let path = dir.write(".oxstylerc.json", &format!("\u{feff}{RULES}"));
        assert!(Config::from_file(&path).is_ok());
    }

    #[test]
    fn utf16_boms_are_accepted() {
        let dir = TempDir::new("utf16");
        let mut little_endian = vec![0xff, 0xfe];
        for unit in RULES.encode_utf16() {
            little_endian.extend(unit.to_le_bytes());
        }
        let path = dir.write_bytes("le.json", &little_endian);
        assert!(Config::from_file(&path).is_ok());

        let mut big_endian = vec![0xfe, 0xff];
        for unit in RULES.encode_utf16() {
            big_endian.extend(unit.to_be_bytes());
        }
        let path = dir.write_bytes("be.json", &big_endian);
        assert!(Config::from_file(&path).is_ok());
    }

    #[test]
    fn jsonc_configs_allow_comments_and_trailing_commas() {
        let dir = TempDir::new("jsonc");
        for name in [".oxstylerc.json", ".oxstylerc.jsonc"] {
            let path = dir.write(
                name,
                r#"{
                    // line comment
                    "rules": {
                        /* block comment */
                        "length-zero-no-unit": true, // "block-no-empty": true
                    },
                    "ignoreFiles": ["https://example.com/*"],
                }"#,
            );
            let (config, issues) = Config::from_file(&path).expect("loads JSONC");
            assert!(issues.is_empty(), "{name}: {issues:?}");
            assert!(config.rules.contains_key("length-zero-no-unit"), "{name}");
            assert_eq!(config.ignore_files, ["https://example.com/*"]);
        }
    }

    #[test]
    fn invalid_jsonc_is_a_parse_error_and_unterminated_comments_fail() {
        let dir = TempDir::new("bad-jsonc");
        let path = dir.write(".oxstylerc.jsonc", "{ nope");
        assert!(matches!(load_error(&path), ConfigError::Parse { .. }));
        let path = dir.write("comment.jsonc", "{ /* never closed\n\"rules\": {} }");
        let error = load_error(&path);
        assert!(matches!(error, ConfigError::Parse { .. }));
        assert!(
            error.to_string().contains("unterminated block comment"),
            "{error}"
        );
    }

    #[test]
    fn broken_and_non_object_json_are_errors() {
        let dir = TempDir::new("broken");
        let broken = dir.write("a.json", "{ nope");
        let error = load_error(&broken);
        assert!(matches!(error, ConfigError::Parse { .. }));
        assert!(error.to_string().contains("a.json"));
        let array = dir.write("b.json", "[]");
        assert!(matches!(
            load_error(&array),
            ConfigError::NotAnObject { .. }
        ));
        let missing = dir.0.join("missing.json");
        assert!(matches!(load_error(&missing), ConfigError::Io { .. }));
    }
}
