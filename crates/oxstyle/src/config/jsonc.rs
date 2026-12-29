//! Minimal JSONC span parser used to rewrite migrated configs without discarding
//! comments and formatting outside the changed entries.

use serde_json::Value;

use super::load::strip_jsonc;

#[derive(Debug)]
struct Node {
    kind: NodeKind,
    start: usize,
    end: usize,
}

#[derive(Debug)]
enum NodeKind {
    Object(Vec<Member>),
    Array(Vec<Element>),
    Scalar,
}

#[derive(Debug)]
struct Member {
    key: String,
    key_start: usize,
    value: Node,
    comma_end: Option<usize>,
}

#[derive(Debug)]
struct Element {
    value: Node,
}

struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            bytes: text.as_bytes(),
            pos: 0,
        }
    }

    fn parse(mut self) -> Option<Node> {
        self.skip_ws();
        let node = self.parse_value()?;
        self.skip_ws();
        (self.pos == self.bytes.len()).then_some(node)
    }

    fn skip_ws(&mut self) {
        while self
            .bytes
            .get(self.pos)
            .is_some_and(|byte| byte.is_ascii_whitespace())
        {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse_value(&mut self) -> Option<Node> {
        self.skip_ws();
        let start = self.pos;
        let kind = match self.peek()? {
            b'{' => self.parse_object()?,
            b'[' => self.parse_array()?,
            b'"' => {
                self.pos = self.parse_string_end()?;
                NodeKind::Scalar
            }
            _ => {
                self.pos = self.parse_scalar_end()?;
                NodeKind::Scalar
            }
        };
        Some(Node {
            kind,
            start,
            end: self.pos,
        })
    }

    fn parse_object(&mut self) -> Option<NodeKind> {
        self.pos += 1;
        let mut members = Vec::new();
        loop {
            self.skip_ws();
            match self.peek()? {
                b'}' => {
                    self.pos += 1;
                    return Some(NodeKind::Object(members));
                }
                b'"' => {}
                _ => return None,
            }
            let key_start = self.pos;
            let key_end = self.parse_string_end()?;
            let key = serde_json::from_str(self.text(key_start, key_end)?).ok()?;
            self.skip_ws();
            if self.peek()? != b':' {
                return None;
            }
            self.pos += 1;
            let value = self.parse_value()?;
            self.skip_ws();
            let comma_end = if self.peek() == Some(b',') {
                self.pos += 1;
                Some(self.pos)
            } else {
                None
            };
            members.push(Member {
                key,
                key_start,
                value,
                comma_end,
            });
        }
    }

    fn parse_array(&mut self) -> Option<NodeKind> {
        self.pos += 1;
        let mut elements = Vec::new();
        loop {
            self.skip_ws();
            if self.peek()? == b']' {
                self.pos += 1;
                return Some(NodeKind::Array(elements));
            }
            let value = self.parse_value()?;
            elements.push(Element { value });
            self.skip_ws();
            if self.peek() == Some(b',') {
                self.pos += 1;
            }
        }
    }

    fn parse_string_end(&mut self) -> Option<usize> {
        if self.peek()? != b'"' {
            return None;
        }
        self.pos += 1;
        let mut escaped = false;
        while let Some(byte) = self.peek() {
            self.pos += 1;
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                return Some(self.pos);
            }
        }
        None
    }

    fn parse_scalar_end(&mut self) -> Option<usize> {
        let start = self.pos;
        while let Some(byte) = self.peek() {
            if byte.is_ascii_whitespace() || matches!(byte, b',' | b'}' | b']') {
                break;
            }
            self.pos += 1;
        }
        (self.pos > start).then_some(self.pos)
    }

    fn text(&self, start: usize, end: usize) -> Option<&'a str> {
        std::str::from_utf8(self.bytes.get(start..end)?).ok()
    }
}

#[derive(Debug)]
struct Edit {
    start: usize,
    end: usize,
    replacement: String,
}

/// Rewrites `source` so it represents `migrated`, keeping comments and formatting in
/// untouched subtrees. Returns `None` when the source cannot be mapped and the caller
/// should serialize `migrated` normally.
pub(super) fn rewrite_jsonc(source: &str, original: &Value, migrated: &Value) -> Option<String> {
    let clean = strip_jsonc(source).ok()?;
    let root = Parser::new(&clean).parse()?;
    let mut edits = Vec::new();
    diff_node(&root, original, migrated, source, &mut edits)?;
    if edits.is_empty() {
        return Some(source.to_owned());
    }
    edits.sort_by_key(|edit| (edit.start, edit.end));
    if edits
        .windows(2)
        .any(|pair| pair[0].end > pair[1].start || pair[0].start > pair[1].end)
    {
        return None;
    }
    let mut output = source.to_owned();
    for edit in edits.iter().rev() {
        if edit.start > edit.end
            || edit.end > output.len()
            || !output.is_char_boundary(edit.start)
            || !output.is_char_boundary(edit.end)
        {
            return None;
        }
        output.replace_range(edit.start..edit.end, &edit.replacement);
    }
    Some(output)
}

fn diff_node(
    node: &Node,
    original: &Value,
    migrated: &Value,
    source: &str,
    edits: &mut Vec<Edit>,
) -> Option<()> {
    if original == migrated {
        return Some(());
    }
    match (&node.kind, original, migrated) {
        (NodeKind::Object(members), Value::Object(old_map), Value::Object(new_map)) => {
            if new_map.keys().any(|key| !old_map.contains_key(key)) {
                replace_node(node, migrated, source, edits);
                return Some(());
            }
            let mut seen = std::collections::BTreeSet::new();
            for member in members {
                if !seen.insert(member.key.as_str()) {
                    return None;
                }
                let Some(old_value) = old_map.get(&member.key) else {
                    return None;
                };
                if let Some(new_value) = new_map.get(&member.key) {
                    if old_value != new_value {
                        diff_node(&member.value, old_value, new_value, source, edits)?;
                    }
                } else {
                    let (start, end) = deletion_span(source, member);
                    edits.push(Edit {
                        start,
                        end,
                        replacement: String::new(),
                    });
                }
            }
            Some(())
        }
        (NodeKind::Array(elements), Value::Array(old_items), Value::Array(new_items))
            if elements.len() == old_items.len() && old_items.len() == new_items.len() =>
        {
            for ((element, old_item), new_item) in elements.iter().zip(old_items).zip(new_items) {
                diff_node(&element.value, old_item, new_item, source, edits)?;
            }
            Some(())
        }
        _ => {
            replace_node(node, migrated, source, edits);
            Some(())
        }
    }
}

fn replace_node(node: &Node, value: &Value, source: &str, edits: &mut Vec<Edit>) {
    let indent = line_indent(source, node.start);
    let pretty = serde_json::to_string_pretty(value).unwrap_or_else(|_| "null".to_owned());
    let replacement = indent_continuation(&pretty, &indent);
    edits.push(Edit {
        start: node.start,
        end: node.end,
        replacement,
    });
}

fn line_indent(source: &str, position: usize) -> String {
    let bytes = source.as_bytes();
    let line_start = bytes[..position]
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |index| index + 1);
    let line = &bytes[line_start..position];
    let spaces: String = line
        .iter()
        .take_while(|byte| matches!(**byte, b' ' | b'\t'))
        .map(|byte| char::from(*byte))
        .collect();
    if spaces.len() == line.len() {
        spaces
    } else {
        String::new()
    }
}

fn indent_continuation(text: &str, indent: &str) -> String {
    if indent.is_empty() || !text.contains('\n') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len() + indent.len() * 4);
    for (index, line) in text.split('\n').enumerate() {
        if index > 0 {
            out.push('\n');
            out.push_str(indent);
        }
        out.push_str(line);
    }
    out
}

fn deletion_span(source: &str, member: &Member) -> (usize, usize) {
    let bytes = source.as_bytes();
    let mut end = member.comma_end.unwrap_or(member.value.end);
    // `strip_jsonc` blanks trailing commas before `}`/`]`, so the original comma can
    // sit at `value.end` even when the cleaned parse saw no comma token.
    if member.comma_end.is_none() && bytes.get(end) == Some(&b',') {
        end += 1;
    }
    let mut cursor = end;
    while bytes
        .get(cursor)
        .is_some_and(|byte| matches!(*byte, b' ' | b'\t'))
    {
        cursor += 1;
    }
    let line_end = bytes[cursor..]
        .iter()
        .position(|byte| *byte == b'\n')
        .map_or(bytes.len(), |offset| cursor + offset);
    if bytes.get(cursor) == Some(&b'/')
        && matches!(bytes.get(cursor + 1), Some(b'/' | b'*'))
        && cursor < line_end
    {
        // Keep a trailing comment and the entry's indentation: delete only the
        // entry and the whitespace between it and the comment.
        return (member.key_start, cursor);
    }
    let line_has_content = bytes[cursor..line_end]
        .iter()
        .any(|byte| !matches!(*byte, b' ' | b'\t' | b'\r'));
    if !line_has_content {
        let line_start = bytes[..member.key_start]
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map_or(0, |index| index + 1);
        let indented = bytes[line_start..member.key_start]
            .iter()
            .all(|byte| matches!(*byte, b' ' | b'\t'));
        let output_start = if indented {
            line_start
        } else {
            member.key_start
        };
        let output_end = if line_end < bytes.len() {
            line_end + 1
        } else {
            line_end
        };
        return (output_start, output_end);
    }
    (member.key_start, end)
}
