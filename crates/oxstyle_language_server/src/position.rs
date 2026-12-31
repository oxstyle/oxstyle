//! Conversions between oxstyle coordinates, byte offsets and LSP UTF-16 positions.
//!
//! `oxstyle` warnings count columns in Unicode scalar values (1-based), while LSP
//! positions count UTF-16 code units (0-based). Edits and fixes use UTF-8 byte
//! offsets. Keeping the conversions in one place makes the difference explicit.

use std::{
    path::{Path, PathBuf},
    str::FromStr,
};

use memchr::memchr;
use oxstyle::diagnostic::LineIndex;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use tower_lsp_server::gen_lsp_types::{Position, Range, TextDocumentContentChangeEvent, Uri};

fn u32_to_usize(value: u32) -> usize {
    usize::try_from(value).expect("u32 fits in usize")
}

fn usize_to_u32(value: usize) -> u32 {
    u32::try_from(value).expect("position exceeds u32 range")
}

const PATH_ENCODE_SET: AsciiSet = NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~')
    .remove(b'/');

/// Converts a file URI to a local path.
pub(crate) fn uri_to_file_path(uri: &Uri) -> Option<PathBuf> {
    let path = uri.path().decode().to_string_lossy();
    if path.is_empty() {
        return None;
    }
    if cfg!(windows) {
        let auth_host = uri.authority().map_or_default(|authority| authority.host());
        if auth_host.is_empty() {
            let path = path.get(1..)?;
            return Some(PathBuf::from(path));
        }
        return Some(
            Path::new(&format!("{auth_host}:"))
                .components()
                .chain(Path::new(path.as_ref()).components())
                .collect(),
        );
    }
    Some(PathBuf::from(path.as_ref()))
}

/// Converts a local path to a file URI.
pub(crate) fn file_path_to_uri(path: &Path) -> Option<Uri> {
    if !path.is_absolute() {
        return None;
    }
    #[cfg(windows)]
    let raw = {
        let normalized = path.to_string_lossy().replace('\\', "/");
        let mut chars = normalized.chars();
        let drive = chars
            .next()
            .filter(|character| character.is_ascii_alphabetic())
            .map(|character| character.to_ascii_uppercase())
            .filter(|_| normalized.as_bytes().get(1) == Some(&b':'));
        let normalized = match drive {
            Some(drive) => format!("{drive}{}", &normalized[1..]),
            None => normalized,
        };
        format!(
            "file:///{}",
            utf8_percent_encode(&normalized, &PATH_ENCODE_SET)
        )
    };
    #[cfg(not(windows))]
    let raw = format!(
        "file://{}",
        utf8_percent_encode(&path.to_string_lossy(), &PATH_ENCODE_SET)
    );
    Uri::from_str(&raw).ok()
}

/// Byte offset where the 0-based LSP `line` starts in `source`.
///
/// Out-of-range lines clamp to the end of the source.
fn line_start(index: &LineIndex, source: &str, line: u32) -> usize {
    index
        .byte_offset(source, u32_to_usize(line) + 1, 1)
        .map_or(source.len(), u32_to_usize)
}

/// End of the text of the line that starts at `start`, excluding the line ending.
fn line_content_end(source: &str, start: usize) -> usize {
    let bytes = source.as_bytes();
    let end = memchr(b'\n', &bytes[start..]).map_or(bytes.len(), |offset| start + offset);
    if end > start && bytes[end - 1] == b'\r' {
        end - 1
    } else {
        end
    }
    .max(start)
}

/// Byte range of the text on 1-based `line`, excluding its line ending.
fn line_content_bounds(source: &str, index: &LineIndex, line: usize) -> (usize, usize) {
    let line_count = index.line_count().max(1);
    let line = line.clamp(1, line_count);
    let start = line_start(index, source, usize_to_u32(line - 1));
    // Next line start minus its newline terminator; CRLF drops both bytes.
    let mut end = if line < line_count {
        line_start(index, source, usize_to_u32(line)).saturating_sub(1)
    } else {
        source.len()
    };
    let bytes = source.as_bytes();
    if end > start && bytes[end - 1] == b'\r' {
        end -= 1;
    }
    (start, end.max(start))
}

// Convert a 1-based Unicode scalar column to a 0-based UTF-16 offset, clamping
// beyond the line end. ASCII takes the byte-length fast path.
fn character_from_scalar_column(index: &LineIndex, text: &str, column: usize) -> u32 {
    let scalar_offset = column.saturating_sub(1);
    let character = if index.is_ascii() || text.is_ascii() {
        scalar_offset.min(text.len())
    } else {
        let byte = text
            .char_indices()
            .nth(scalar_offset)
            .map_or(text.len(), |(offset, _)| offset);
        text[..byte].encode_utf16().count()
    };
    usize_to_u32(character)
}

/// LSP position of a 1-based `(line, column)` whose column counts Unicode scalars.
pub(crate) fn position_from_line_col(
    source: &str,
    index: &LineIndex,
    line: usize,
    column: usize,
) -> Position {
    let line_count = index.line_count().max(1);
    let line = line.clamp(1, line_count);
    let (start, end) = line_content_bounds(source, index, line);
    let character = character_from_scalar_column(index, &source[start..end], column);
    Position::new(usize_to_u32(line - 1), character)
}

/// LSP position of a UTF-8 byte offset in `source`.
pub(crate) fn position_of_byte(source: &str, index: &LineIndex, mut offset: usize) -> Position {
    offset = offset.min(source.len());
    while offset > 0 && !source.is_char_boundary(offset) {
        offset -= 1;
    }
    let line = index.line_of(usize_to_u32(offset));
    let start = line_start(index, source, usize_to_u32(line - 1));
    let character = if index.is_ascii() {
        offset - start
    } else {
        source[start..offset].encode_utf16().count()
    };
    Position::new(usize_to_u32(line - 1), usize_to_u32(character))
}

/// LSP position of a UTF-16 code unit offset in `source`.
pub(crate) fn position_from_utf16_offset(source: &str, index: &LineIndex, target: u32) -> Position {
    let mut units = 0u32;
    let mut byte = source.len();
    for (offset, ch) in source.char_indices() {
        if units >= target {
            byte = offset;
            break;
        }
        let next = units + usize_to_u32(ch.len_utf16());
        // A target inside a surrogate pair clamps to the start of that character.
        if next > target {
            byte = offset;
            break;
        }
        units = next;
    }
    position_of_byte(source, index, byte)
}

/// Converts 1-based warning coordinates to an LSP range, applying a BOM shift
/// and clamping reversed end positions to the start.
pub(crate) fn range_from_line_cols(
    source: &str,
    index: &LineIndex,
    line: usize,
    column: usize,
    end_line: usize,
    end_column: usize,
    bom_units: u32,
) -> Range {
    // Same-line ranges slice the line once; multi-line ranges resolve each
    // endpoint against its own line.
    let (mut start, mut end) = if line == end_line {
        let line_count = index.line_count().max(1);
        let clamped = line.clamp(1, line_count);
        let (text_start, text_end) = line_content_bounds(source, index, clamped);
        let text = &source[text_start..text_end];
        let start_character = character_from_scalar_column(index, text, column);
        let end_character = character_from_scalar_column(index, text, end_column);
        (
            Position::new(usize_to_u32(clamped - 1), start_character),
            Position::new(usize_to_u32(clamped - 1), end_character),
        )
    } else {
        (
            position_from_line_col(source, index, line, column),
            position_from_line_col(source, index, end_line, end_column),
        )
    };
    if bom_units != 0 {
        if start.line == 0 {
            start.character += bom_units;
        }
        if end.line == 0 {
            end.character += bom_units;
        }
    }
    if end < start {
        end = start;
    }
    Range::new(start, end)
}

/// UTF-8 byte offset of an LSP position in `source`.
pub(crate) fn byte_offset_of_position(
    source: &str,
    index: &LineIndex,
    position: Position,
) -> usize {
    let line = u32_to_usize(position.line) + 1;
    if line > index.line_count() {
        return source.len();
    }
    let start = line_start(index, source, position.line);
    let end = line_content_end(source, start);
    let text = &source[start..end];
    let target = u32_to_usize(position.character);
    // Columns beyond the line end clamp to the end of line content; a position
    // inside a surrogate pair clamps to that character's start.
    let mut units = 0usize;
    for (offset, ch) in text.char_indices() {
        if units >= target {
            return start + offset;
        }
        units += ch.len_utf16();
        if units > target {
            return start + offset;
        }
    }
    end
}

/// Applies LSP `textDocument/didChange` changes in order.
pub(crate) fn apply_content_changes(text: &mut String, changes: &[TextDocumentContentChangeEvent]) {
    for change in changes {
        match change {
            TextDocumentContentChangeEvent::TextDocumentContentChangeWholeDocument(whole) => {
                text.clear();
                text.push_str(&whole.text);
            }
            TextDocumentContentChangeEvent::TextDocumentContentChangePartial(partial) => {
                let index = LineIndex::new(text);
                let start = byte_offset_of_position(text, &index, partial.range.start);
                let end = byte_offset_of_position(text, &index, partial.range.end);
                // Normalize reversed ranges instead of panicking in `replace_range`.
                let (start, end) = if start <= end {
                    (start, end)
                } else {
                    (end, start)
                };
                text.replace_range(start..end, &partial.text);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxstyle::diagnostic::LineIndex;
    use tower_lsp_server::gen_lsp_types::{
        Position, Range, TextDocumentContentChangePartial, TextDocumentContentChangeWholeDocument,
    };

    #[allow(deprecated)]
    fn partial(range: Range, text: &str) -> TextDocumentContentChangeEvent {
        TextDocumentContentChangeEvent::TextDocumentContentChangePartial(
            TextDocumentContentChangePartial {
                range,
                range_length: None,
                text: text.to_owned(),
            },
        )
    }

    #[test]
    fn file_uris_round_trip_paths() {
        let path = std::env::temp_dir()
            .join("oxstyle uri test [[x]]")
            .join("a b.css");
        let uri = file_path_to_uri(&path).expect("file uri");
        assert_eq!(uri_to_file_path(&uri), Some(path));
        assert_eq!(
            uri_to_file_path(&"file://".parse::<Uri>().expect("uri")),
            None
        );
    }

    #[test]
    fn warning_columns_are_converted_from_scalars_to_utf16() {
        let source = "a { content: \"😀\" }";
        let index = LineIndex::new(source);
        let column = source.chars().position(|c| c == '😀').unwrap() + 1;
        assert_eq!(
            position_from_line_col(source, &index, 1, column),
            Position::new(
                0,
                usize_to_u32(source[..source.find('😀').unwrap()].encode_utf16().count())
            )
        );
        let bmp = "色";
        let line = format!("a {{ content: \"{bmp}\" }}");
        let index = LineIndex::new(&line);
        let col = line.chars().position(|c| c.to_string() == bmp).unwrap() + 1;
        assert_eq!(
            position_from_line_col(&line, &index, 1, col).character,
            usize_to_u32(col - 1)
        );
    }

    #[test]
    fn byte_offsets_round_trip_through_lsp_positions() {
        for source in [
            "a\nb",
            "a { color: \"😀\"; }\n.next {}\n",
            "a\r\nb\r\n",
            "色a\n",
        ] {
            let index = LineIndex::new(source);
            for (offset, _) in source
                .char_indices()
                .filter(|(offset, ch)| !matches!(ch, '\r' | '\n') || *offset == 0)
                .chain(std::iter::once((source.len(), '\0')))
            {
                let position = position_of_byte(source, &index, offset);
                assert_eq!(
                    byte_offset_of_position(source, &index, position),
                    offset,
                    "{source:?} at {offset}"
                );
            }
        }
    }

    #[test]
    fn apply_content_changes_handles_whole_and_partial_edits() {
        let mut text = "a { color: red; }\n".to_owned();
        apply_content_changes(
            &mut text,
            &[partial(
                Range::new(Position::new(0, 4), Position::new(0, 14)),
                "color: blue",
            )],
        );
        assert_eq!(text, "a { color: blue; }\n");

        apply_content_changes(
            &mut text,
            &[
                TextDocumentContentChangeEvent::TextDocumentContentChangeWholeDocument(
                    TextDocumentContentChangeWholeDocument {
                        text: "x {}".into(),
                    },
                ),
            ],
        );
        assert_eq!(text, "x {}");

        let mut unicode = "😀a".to_owned();
        apply_content_changes(
            &mut unicode,
            &[partial(
                Range::new(Position::new(0, 2), Position::new(0, 3)),
                "b",
            )],
        );
        assert_eq!(unicode, "😀b");

        let mut reversed = "abc".to_owned();
        apply_content_changes(
            &mut reversed,
            &[partial(
                Range::new(Position::new(0, 3), Position::new(0, 0)),
                "x",
            )],
        );
        assert_eq!(reversed, "x");
    }

    #[test]
    fn bom_shifts_first_line_warning_ranges_and_clamps_reversed_ends() {
        let source = "a {}\nb {}";
        let index = LineIndex::new(source);
        let range = range_from_line_cols(source, &index, 1, 1, 2, 2, 1);
        assert_eq!(range.start, Position::new(0, 1));
        assert_eq!(range.end, Position::new(1, 1));

        let source = "a {}";
        let index = LineIndex::new(source);
        let range = range_from_line_cols(source, &index, 1, 2, 1, 1, 1);
        assert_eq!(range.start, Position::new(0, 2));
        assert_eq!(range.end, range.start);
    }

    #[test]
    fn positions_clamp_out_of_range_lines_columns_and_utf16_offsets() {
        let source = "a\r\nb\n";
        let index = LineIndex::new(source);
        assert_eq!(
            position_from_line_col(source, &index, 99, 99),
            position_from_line_col(source, &index, index.line_count(), 99),
        );
        assert_eq!(
            position_from_line_col("a\nb", &LineIndex::new("a\nb"), 1, 99),
            Position::new(0, 1)
        );
        let index = LineIndex::new("a\nb");
        assert_eq!(
            byte_offset_of_position("a\nb", &index, Position::new(99, 0)),
            3
        );
        assert_eq!(
            byte_offset_of_position("a\nb", &index, Position::new(1, 99)),
            3
        );
        let emoji = LineIndex::new("\u{1F600}a");
        assert_eq!(
            byte_offset_of_position("\u{1F600}a", &emoji, Position::new(0, 1)),
            0,
            "a position inside a surrogate pair clamps to the character start"
        );
        assert_eq!(
            position_from_utf16_offset("\u{1F600}a", &LineIndex::new("\u{1F600}a"), 1),
            Position::new(0, 0)
        );
        assert_eq!(
            position_from_utf16_offset("\u{1F600}a", &LineIndex::new("\u{1F600}a"), 99),
            Position::new(0, 3)
        );
        assert_eq!(
            position_of_byte("\u{1F600}a", &LineIndex::new("\u{1F600}a"), 99),
            Position::new(0, 3)
        );
        let across_lines = "😀a\nb";
        let index = LineIndex::new(across_lines);
        assert_eq!(
            position_from_utf16_offset(across_lines, &index, 2),
            Position::new(0, 2)
        );
        assert_eq!(
            position_from_utf16_offset(across_lines, &index, 4),
            Position::new(1, 0)
        );
    }
}
