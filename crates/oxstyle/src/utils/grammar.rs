//! CSS Value Definition Syntax parser and matcher for custom `languageOptions.syntax`
//! grammars and rule-level `propertiesSyntax`/`typesSyntax` definitions.
//!
//! The parser ports css-tree's `definition-syntax` grammar, so definitions Stylelint
//! accepts parse here and malformed definitions produce a configuration error. The
//! matcher works over the shared value token stream and resolves custom type and
//! property aliases through a caller-supplied resolver.

use std::{
    cell::Cell,
    fmt::{self, Display, Formatter},
};

use rustc_hash::{FxHashMap, FxHashSet};

use crate::utils::{
    COLOR_FUNCTIONS, LENGTH_UNITS, NAMED_COLORS_KEYWORDS, RESOLUTION_UNITS, SYSTEM_COLORS_KEYWORDS,
    ValueToken, ValueTokenKind, in_set_ignore_case, is_css_wide_keyword, is_math_function,
    tokenize_value,
};
use oxc_css_parser::Span;

const MAX_GRAMMAR_DEPTH: usize = 32;

/// A malformed value definition syntax grammar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GrammarError {
    message: String,
    input: String,
    offset: usize,
}

impl GrammarError {
    fn new(message: impl Into<String>, input: &str, offset: usize) -> Self {
        Self {
            message: message.into(),
            input: input.to_owned(),
            offset,
        }
    }
}

impl Display for GrammarError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let caret_padding = "-".repeat(self.offset + 2);
        write!(f, "{}\n  {}\n{caret_padding}^", self.message, self.input)
    }
}

impl std::error::Error for GrammarError {}

/// A parsed CSS value definition syntax grammar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Grammar {
    root: Node,
}

/// Result of matching a grammar against a raw CSS value.
#[derive(Debug, Clone, Copy)]
pub(crate) struct GrammarEvaluation {
    /// Whether the whole value matched.
    pub(crate) matched: bool,
    /// The token span of the first unaccepted input when unmatched.
    pub(crate) mismatch: Option<Span>,
}

/// Maps custom type and property names to compiled grammars for matching.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct GrammarResolver<'a> {
    /// Primary custom type definitions.
    pub(crate) types: Option<&'a FxHashMap<String, Grammar>>,
    /// Fallback type definitions, e.g. `languageOptions.syntax.types` behind a rule option.
    pub(crate) fallback_types: Option<&'a FxHashMap<String, Grammar>>,
    /// Primary property definitions for `<'property'>` references.
    pub(crate) properties: Option<&'a FxHashMap<String, Grammar>>,
    /// Fallback property definitions.
    pub(crate) fallback_properties: Option<&'a FxHashMap<String, Grammar>>,
    /// Extra units accepted by `<length>` and similar dimension types.
    pub(crate) custom_units: Option<&'a FxHashSet<String>>,
}

impl<'a> GrammarResolver<'a> {
    /// A resolver with only custom type definitions.
    pub(crate) fn with_types(types: &'a FxHashMap<String, Grammar>) -> Self {
        Self {
            types: Some(types),
            ..Self::default()
        }
    }

    fn lookup_type(&self, name: &str) -> Option<&'a Grammar> {
        self.types
            .and_then(|map| map.get(name))
            .or_else(|| self.fallback_types.and_then(|map| map.get(name)))
    }

    fn lookup_property(&self, name: &str) -> Option<&'a Grammar> {
        self.properties
            .and_then(|map| map.get(name))
            .or_else(|| self.fallback_properties.and_then(|map| map.get(name)))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Group {
    terms: Vec<Node>,
    combinator: Combinator,
    disallow_empty: bool,
    explicit: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Combinator {
    Space,
    All,
    Any,
    Alternative,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TypeRange {
    min: Option<String>,
    max: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Node {
    Group(Group),
    Multiplier {
        comma: bool,
        min: u32,
        max: u32,
        term: Box<Node>,
    },
    Boolean(Box<Node>),
    Type {
        name: String,
        range: Option<TypeRange>,
    },
    Property(String),
    Keyword(String),
    AtKeyword(String),
    Function(String),
    String(String),
    Token(String),
    Comma,
    Wildcard,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum RawTerm {
    Node(Node),
    Combinator(Combinator),
}

impl Grammar {
    /// Parses a value definition syntax string.
    pub(crate) fn parse(source: &str) -> Result<Self, GrammarError> {
        if source.trim() == "*" {
            return Ok(Self {
                root: Node::Wildcard,
            });
        }
        let mut parser = Parser::new(source);
        let group = parser.read_implicit_group(None)?;
        if parser.scanner.pos != parser.scanner.chars.len() {
            return Err(parser.scanner.error("Unexpected input"));
        }
        Ok(Self {
            root: Node::Group(group),
        })
    }

    /// Parses and validates a property grammar. A leading `|` extends the default grammar.
    pub(crate) fn parse_property(source: &str) -> Result<(Self, bool), GrammarError> {
        let trimmed = source.trim_start();
        if let Some(rest) = trimmed.strip_prefix('|') {
            let rest = rest.trim_start();
            if rest.trim().is_empty() {
                return Err(GrammarError::new("Unexpected combinator", source, 0));
            }
            return Self::parse(rest).map(|grammar| (grammar, true));
        }
        Self::parse(source).map(|grammar| (grammar, false))
    }

    /// Returns `true` when `raw` matches this grammar completely.
    pub(crate) fn matches(&self, raw: &str, resolver: &GrammarResolver<'_>) -> bool {
        self.evaluate(raw, resolver).matched
    }

    /// Matches `raw` and reports the mismatch location when it fails.
    pub(crate) fn evaluate(&self, raw: &str, resolver: &GrammarResolver<'_>) -> GrammarEvaluation {
        let trimmed = raw.trim();
        let tokens = tokenize_value(
            trimmed,
            Span {
                start: 0,
                end: trimmed.len() as u32,
            },
        );
        let furthest = Cell::new(0usize);
        let mut accept_full = |end: usize| end == tokens.len();
        let matched = match_node(
            &self.root,
            &tokens,
            0,
            resolver,
            &furthest,
            0,
            &mut accept_full,
        );
        let mismatch = if matched {
            None
        } else {
            let index = furthest.get();
            if let Some(token) = tokens.get(index) {
                Some(token.span)
            } else {
                let end = trimmed.len() as u32;
                Some(Span { start: end, end })
            }
        };
        GrammarEvaluation { matched, mismatch }
    }
}

struct Parser<'a> {
    scanner: Scanner<'a>,
}

impl<'a> Parser<'a> {
    fn new(source: &'a str) -> Self {
        Self {
            scanner: Scanner::new(source),
        }
    }

    fn read_implicit_group(&mut self, stop: Option<char>) -> Result<Group, GrammarError> {
        let mut combinators = [false; 4];
        let mut terms: Vec<RawTerm> = Vec::new();
        let mut prev_exists = false;
        let mut prev_is_combinator = false;
        let mut prev_was_function = false;
        let mut prev_token_pos = 0usize;

        while self.scanner.char_code() != stop {
            let mut token = if prev_was_function {
                let group = self.read_implicit_group(Some(')'))?;
                Some(PeekToken::Node(Node::Group(group)))
            } else {
                self.scanner.peek()?
            };
            let Some(mut next_token) = token.take() else {
                break;
            };
            if matches!(next_token, PeekToken::Spaces) {
                continue;
            }

            if prev_was_function {
                prev_was_function = false;
                let PeekToken::Node(Node::Group(group)) = next_token else {
                    unreachable!("a function body is an implicit group");
                };
                let mut group = group;
                if group.terms.is_empty() {
                    continue;
                }
                if group.combinator == Combinator::Space {
                    while group.terms.len() > 1 {
                        combinators[combinator_index(Combinator::Space)] = true;
                        terms.push(RawTerm::Combinator(Combinator::Space));
                        let first = group.terms.remove(0);
                        terms.push(RawTerm::Node(first));
                    }
                    if let Some(last) = group.terms.pop() {
                        next_token = PeekToken::Node(last);
                    } else {
                        next_token = PeekToken::Node(Node::Group(group));
                    }
                } else {
                    next_token = PeekToken::Node(Node::Group(group));
                }
            }

            match next_token {
                PeekToken::Spaces => continue,
                PeekToken::Combinator(combinator) => {
                    if !prev_exists || prev_is_combinator {
                        return Err(self
                            .scanner
                            .error_at("Unexpected combinator", prev_token_pos));
                    }
                    combinators[combinator_index(combinator)] = true;
                    terms.push(RawTerm::Combinator(combinator));
                    prev_exists = true;
                    prev_is_combinator = true;
                    prev_was_function = false;
                }
                PeekToken::Node(node) => {
                    if prev_exists && !prev_is_combinator {
                        combinators[combinator_index(Combinator::Space)] = true;
                        terms.push(RawTerm::Combinator(Combinator::Space));
                    }
                    let is_function = matches!(node, Node::Function(_));
                    terms.push(RawTerm::Node(node));
                    prev_exists = true;
                    prev_is_combinator = false;
                    prev_was_function = is_function;
                }
            }
            prev_token_pos = self.scanner.pos;
        }

        if prev_exists && prev_is_combinator {
            return Err(self
                .scanner
                .error_at("Unexpected combinator", prev_token_pos));
        }
        let group = build_group(terms);
        Ok(group)
    }

    fn read_group(&mut self) -> Result<Node, GrammarError> {
        self.scanner.eat('[')?;
        let mut group = self.read_implicit_group(Some(']'))?;
        self.scanner.eat(']')?;
        group.explicit = true;
        if self.scanner.char_code() == Some('!') {
            self.scanner.pos += 1;
            group.disallow_empty = true;
        }
        Ok(Node::Group(group))
    }

    fn read_property(&mut self) -> Result<Node, GrammarError> {
        self.scanner.eat('<')?;
        self.scanner.eat('\'')?;
        let name = self.scanner.scan_word()?;
        self.scanner.eat('\'')?;
        self.scanner.eat('>')?;
        let node = Node::Property(name);
        self.maybe_multiplied(node)
    }

    fn read_type(&mut self) -> Result<Node, GrammarError> {
        self.scanner.eat('<')?;
        let mut name = self.scanner.scan_word()?;
        if name == "boolean-expr" {
            self.scanner.eat('[')?;
            let group = self.read_implicit_group(Some(']'))?;
            self.scanner.eat(']')?;
            self.scanner.eat('>')?;
            let term = if group.terms.len() == 1 {
                group
                    .terms
                    .into_iter()
                    .next()
                    .unwrap_or(Node::Keyword(String::new()))
            } else {
                Node::Group(group)
            };
            return self.maybe_multiplied(Node::Boolean(Box::new(term)));
        }
        if self.scanner.char_code() == Some('(') && self.scanner.next_char() == Some(')') {
            self.scanner.pos += 2;
            name.push_str("()");
        }
        let mut range = None;
        let ws_end = self.scanner.find_ws_end();
        if self.scanner.char_at(ws_end) == Some('[') {
            self.scanner.skip_ws();
            range = Some(self.read_type_range()?);
        }
        self.scanner.eat('>')?;
        self.maybe_multiplied(Node::Type { name, range })
    }

    fn read_type_range(&mut self) -> Result<TypeRange, GrammarError> {
        self.scanner.eat('[')?;
        let mut min = None;
        let mut negative = false;
        if self.scanner.char_code() == Some('-') {
            self.scanner.pos += 1;
            negative = true;
        }
        if negative && self.scanner.char_code() == Some('∞') {
            self.scanner.pos += 1;
        } else {
            let mut bound = self.scanner.scan_number()?;
            if self.scanner.is_name_char_code() {
                bound.push_str(&self.scanner.scan_word()?);
            }
            if negative {
                bound.insert(0, '-');
            }
            min = Some(bound);
        }
        self.scanner.skip_ws();
        self.scanner.eat(',')?;
        self.scanner.skip_ws();
        let max = if self.scanner.char_code() == Some('∞') {
            self.scanner.pos += 1;
            None
        } else {
            let mut negative = false;
            if self.scanner.char_code() == Some('-') {
                self.scanner.pos += 1;
                negative = true;
            }
            let mut bound = self.scanner.scan_number()?;
            if self.scanner.is_name_char_code() {
                bound.push_str(&self.scanner.scan_word()?);
            }
            if negative {
                bound.insert(0, '-');
            }
            Some(bound)
        };
        self.scanner.eat(']')?;
        Ok(TypeRange { min, max })
    }

    fn read_keyword_or_function(&mut self) -> Result<Node, GrammarError> {
        let name = self.scanner.scan_word()?;
        if self.scanner.char_code() == Some('(') {
            self.scanner.pos += 1;
            return Ok(Node::Function(name));
        }
        let node = Node::Keyword(name);
        self.maybe_multiplied(node)
    }

    fn maybe_multiplied(&mut self, node: Node) -> Result<Node, GrammarError> {
        let Some(mut multiplier) = self.read_multiplier()? else {
            return Ok(node);
        };
        let Node::Multiplier { term, .. } = &mut multiplier else {
            unreachable!("read_multiplier returns a multiplier");
        };
        **term = node;
        let previous = self.scanner.previous_char();
        if self.scanner.char_code() == Some('#') && previous == Some('+') {
            return self.maybe_multiplied(multiplier);
        }
        if self.scanner.char_code() == Some('?') && previous == Some('}') {
            return self.maybe_multiplied(multiplier);
        }
        Ok(multiplier)
    }

    fn read_multiplier(&mut self) -> Result<Option<Node>, GrammarError> {
        let (comma, min, max) = match self.scanner.char_code() {
            Some('*') => {
                self.scanner.pos += 1;
                (false, 0, 0)
            }
            Some('+') => {
                self.scanner.pos += 1;
                (false, 1, 0)
            }
            Some('?') => {
                self.scanner.pos += 1;
                (false, 0, 1)
            }
            Some('#') => {
                self.scanner.pos += 1;
                let (min, max) = if self.scanner.char_code() == Some('{') {
                    self.read_multiplier_range()?
                } else if self.scanner.char_code() == Some('?') {
                    self.scanner.pos += 1;
                    (0, 0)
                } else {
                    (1, 0)
                };
                (true, min, max)
            }
            Some('{') => {
                let (min, max) = self.read_multiplier_range()?;
                (false, min, max)
            }
            _ => return Ok(None),
        };
        Ok(Some(Node::Multiplier {
            comma,
            min,
            max,
            term: Box::new(Node::Token(String::new())),
        }))
    }

    fn read_multiplier_range(&mut self) -> Result<(u32, u32), GrammarError> {
        self.scanner.eat('{')?;
        self.scanner.skip_ws();
        let min = self.scanner.scan_number_u32()?;
        self.scanner.skip_ws();
        let max = if self.scanner.char_code() == Some(',') {
            self.scanner.pos += 1;
            self.scanner.skip_ws();
            if self.scanner.char_code() != Some('}') {
                let max = self.scanner.scan_number_u32()?;
                self.scanner.skip_ws();
                max
            } else {
                0
            }
        } else {
            min
        };
        self.scanner.eat('}')?;
        Ok((min, max))
    }
}

#[derive(Debug, Clone)]
enum PeekToken {
    Node(Node),
    Combinator(Combinator),
    Spaces,
}

struct Scanner<'a> {
    source: &'a str,
    chars: Vec<char>,
    pos: usize,
}

impl<'a> Scanner<'a> {
    fn new(source: &'a str) -> Self {
        Self {
            source,
            chars: source.chars().collect(),
            pos: 0,
        }
    }

    fn char_at(&self, index: usize) -> Option<char> {
        self.chars.get(index).copied()
    }

    fn char_code(&self) -> Option<char> {
        self.char_at(self.pos)
    }

    fn next_char(&self) -> Option<char> {
        self.char_at(self.pos + 1)
    }

    fn previous_char(&self) -> Option<char> {
        self.pos
            .checked_sub(1)
            .and_then(|index| self.char_at(index))
    }

    fn is_name_char_code(&self) -> bool {
        self.char_code().is_some_and(is_name_char)
    }

    fn error(&self, message: impl Into<String>) -> GrammarError {
        GrammarError::new(message, self.source, self.pos)
    }

    fn error_at(&self, message: impl Into<String>, offset: usize) -> GrammarError {
        GrammarError::new(message, self.source, offset)
    }

    fn eat(&mut self, expected: char) -> Result<(), GrammarError> {
        if self.char_code() != Some(expected) {
            return Err(self.error(format!("Expect `{expected}`")));
        }
        self.pos += 1;
        Ok(())
    }

    fn skip_ws(&mut self) {
        self.pos = self.find_ws_end();
    }

    fn find_ws_end(&self) -> usize {
        let mut pos = self.pos;
        while let Some(ch) = self.char_at(pos) {
            if !matches!(ch, '\r' | '\n' | '\u{000c}' | ' ' | '\t') {
                break;
            }
            pos += 1;
        }
        pos
    }

    fn scan_word(&mut self) -> Result<String, GrammarError> {
        let start = self.pos;
        let mut end = self.pos;
        while let Some(ch) = self.char_at(end) {
            if !is_name_char(ch) {
                break;
            }
            end += 1;
        }
        if start == end {
            return Err(self.error("Expect a keyword"));
        }
        self.pos = end;
        Ok(self.slice(start, end))
    }

    fn scan_number(&mut self) -> Result<String, GrammarError> {
        let start = self.pos;
        let mut end = self.pos;
        while self.char_at(end).is_some_and(|ch| ch.is_ascii_digit()) {
            end += 1;
        }
        if start == end {
            return Err(self.error("Expect a number"));
        }
        self.pos = end;
        Ok(self.slice(start, end))
    }

    fn scan_number_u32(&mut self) -> Result<u32, GrammarError> {
        let digits = self.scan_number()?;
        Ok(digits.parse::<u32>().unwrap_or(u32::MAX))
    }

    fn scan_string(&mut self) -> Result<String, GrammarError> {
        let start = self.pos;
        let Some(relative_end) = self.chars[self.pos + 1..].iter().position(|&ch| ch == '\'')
        else {
            self.pos = self.chars.len();
            return Err(self.error("Expect an apostrophe"));
        };
        let end = self.pos + 1 + relative_end + 1;
        self.pos = end;
        Ok(self.slice(start, end))
    }

    fn slice(&self, start: usize, end: usize) -> String {
        self.chars[start..end].iter().collect()
    }

    fn peek(&mut self) -> Result<Option<PeekToken>, GrammarError> {
        let Some(ch) = self.char_code() else {
            return Ok(None);
        };
        match ch {
            ']' => Ok(None),
            '[' => {
                let parser = Parser {
                    scanner: Scanner {
                        source: self.source,
                        chars: std::mem::take(&mut self.chars),
                        pos: self.pos,
                    },
                };
                let mut parser = parser;
                let node = parser.read_group()?;
                let node = parser.maybe_multiplied(node)?;
                *self = parser.scanner;
                Ok(Some(PeekToken::Node(node)))
            }
            '<' => {
                let mut parser = Parser {
                    scanner: Scanner {
                        source: self.source,
                        chars: std::mem::take(&mut self.chars),
                        pos: self.pos,
                    },
                };
                let node = if parser.scanner.next_char() == Some('\'') {
                    parser.read_property()?
                } else {
                    parser.read_type()?
                };
                *self = parser.scanner;
                Ok(Some(PeekToken::Node(node)))
            }
            '|' => {
                if self.next_char() == Some('|') {
                    self.pos += 2;
                    Ok(Some(PeekToken::Combinator(Combinator::Any)))
                } else {
                    self.pos += 1;
                    Ok(Some(PeekToken::Combinator(Combinator::Alternative)))
                }
            }
            '&' => {
                self.pos += 1;
                self.eat('&')?;
                Ok(Some(PeekToken::Combinator(Combinator::All)))
            }
            ',' => {
                self.pos += 1;
                Ok(Some(PeekToken::Node(Node::Comma)))
            }
            '\'' => {
                let value = self.scan_string()?;
                Ok(Some(PeekToken::Node(
                    self.maybe_multiplied_public(Node::String(value))?,
                )))
            }
            ' ' | '\t' | '\n' | '\r' | '\u{000c}' => {
                self.skip_ws();
                Ok(Some(PeekToken::Spaces))
            }
            '@' => {
                if self.next_char().is_some_and(is_name_char) {
                    self.pos += 1;
                    let name = self.scan_word()?;
                    Ok(Some(PeekToken::Node(Node::AtKeyword(name))))
                } else {
                    self.maybe_token()
                }
            }
            '*' | '+' | '?' | '#' | '!' => Ok(None),
            '{' => {
                if self.next_char().is_some_and(|next| next.is_ascii_digit()) {
                    Ok(None)
                } else {
                    self.maybe_token()
                }
            }
            _ => {
                if is_name_char(ch) {
                    let mut parser = Parser {
                        scanner: Scanner {
                            source: self.source,
                            chars: std::mem::take(&mut self.chars),
                            pos: self.pos,
                        },
                    };
                    let node = parser.read_keyword_or_function()?;
                    *self = parser.scanner;
                    Ok(Some(PeekToken::Node(node)))
                } else {
                    self.maybe_token()
                }
            }
        }
    }

    fn maybe_token(&mut self) -> Result<Option<PeekToken>, GrammarError> {
        let Some(ch) = self.char_at(self.pos) else {
            return Ok(None);
        };
        self.pos += 1;
        let node = Node::Token(ch.to_string());
        let mut parser = Parser {
            scanner: Scanner {
                source: self.source,
                chars: std::mem::take(&mut self.chars),
                pos: self.pos,
            },
        };
        let node = parser.maybe_multiplied(node)?;
        *self = parser.scanner;
        Ok(Some(PeekToken::Node(node)))
    }

    fn maybe_multiplied_public(&mut self, node: Node) -> Result<Node, GrammarError> {
        let mut parser = Parser {
            scanner: Scanner {
                source: self.source,
                chars: std::mem::take(&mut self.chars),
                pos: self.pos,
            },
        };
        let node = parser.maybe_multiplied(node)?;
        *self = parser.scanner;
        Ok(node)
    }
}

fn is_name_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '-'
}

const fn combinator_index(combinator: Combinator) -> usize {
    match combinator {
        Combinator::Space => 0,
        Combinator::All => 1,
        Combinator::Any => 2,
        Combinator::Alternative => 3,
    }
}

fn build_group(terms: Vec<RawTerm>) -> Group {
    let mut has_space = false;
    let mut has_all = false;
    let mut has_any = false;
    let mut has_alt = false;
    for term in &terms {
        if let RawTerm::Combinator(combinator) = term {
            match combinator {
                Combinator::Space => has_space = true,
                Combinator::All => has_all = true,
                Combinator::Any => has_any = true,
                Combinator::Alternative => has_alt = true,
            }
        }
    }
    let selected = if has_alt {
        Some(Combinator::Alternative)
    } else if has_any {
        Some(Combinator::Any)
    } else if has_all {
        Some(Combinator::All)
    } else if has_space {
        Some(Combinator::Space)
    } else {
        None
    };
    let Some(combinator) = selected else {
        let nodes = terms
            .into_iter()
            .filter_map(|term| match term {
                RawTerm::Node(node) => Some(node),
                RawTerm::Combinator(_) => None,
            })
            .collect();
        return Group {
            terms: nodes,
            combinator: Combinator::Space,
            disallow_empty: false,
            explicit: false,
        };
    };

    let mut groups: Vec<Vec<RawTerm>> = vec![Vec::new()];
    for term in terms {
        if matches!(term, RawTerm::Combinator(c) if c == combinator) {
            groups.push(Vec::new());
        } else if let Some(current) = groups.last_mut() {
            current.push(term);
        }
    }
    let nodes = groups
        .into_iter()
        .map(|group| {
            let built = build_group(group);
            if !built.explicit
                && built.combinator == Combinator::Space
                && built.terms.len() == 1
                && !built.disallow_empty
            {
                built.terms.into_iter().next().unwrap_or(Node::Comma)
            } else {
                Node::Group(built)
            }
        })
        .collect();
    Group {
        terms: nodes,
        combinator,
        disallow_empty: false,
        explicit: false,
    }
}

fn match_node(
    node: &Node,
    tokens: &[ValueToken<'_>],
    pos: usize,
    resolver: &GrammarResolver<'_>,
    furthest: &Cell<usize>,
    depth: usize,
    cont: &mut dyn FnMut(usize) -> bool,
) -> bool {
    if depth > MAX_GRAMMAR_DEPTH {
        return false;
    }
    match node {
        Node::Wildcard => accept(tokens.len(), furthest, cont),
        Node::Group(group) => match_group(group, tokens, pos, resolver, furthest, depth, cont),
        Node::Multiplier {
            comma,
            min,
            max,
            term,
        } => match_multiplier(
            *comma, *min, *max, term, 0, tokens, pos, resolver, furthest, depth, cont,
        ),
        Node::Boolean(term) => match_node(term, tokens, pos, resolver, furthest, depth, cont),
        Node::Type { name, range } => match_type(
            name,
            range.as_ref(),
            tokens,
            pos,
            resolver,
            furthest,
            depth,
            cont,
        ),
        Node::Property(name) => {
            let Some(grammar) = resolver.lookup_property(name) else {
                return false;
            };
            match_node(
                &grammar.root,
                tokens,
                pos,
                resolver,
                furthest,
                depth + 1,
                cont,
            )
        }
        Node::Keyword(name) => {
            if tokens
                .get(pos)
                .is_some_and(|token| token.raw.eq_ignore_ascii_case(name))
            {
                accept(pos + 1, furthest, cont)
            } else {
                false
            }
        }
        Node::AtKeyword(name) => {
            if tokens.get(pos).is_some_and(|token| {
                token
                    .raw
                    .strip_prefix('@')
                    .is_some_and(|rest| rest.eq_ignore_ascii_case(name))
            }) {
                accept(pos + 1, furthest, cont)
            } else {
                false
            }
        }
        Node::Function(name) => {
            if tokens.get(pos).is_some_and(|token| {
                token.kind == ValueTokenKind::Function
                    && token
                        .raw
                        .strip_suffix('(')
                        .is_some_and(|rest| rest.eq_ignore_ascii_case(name))
            }) {
                accept(pos + 1, furthest, cont)
            } else {
                false
            }
        }
        Node::String(raw) => match_string(raw, tokens, pos, furthest, cont),
        Node::Token(expected) => {
            if tokens.get(pos).is_some_and(|token| token.raw == *expected) {
                accept(pos + 1, furthest, cont)
            } else {
                false
            }
        }
        Node::Comma => {
            if tokens
                .get(pos)
                .is_some_and(|token| token.kind == ValueTokenKind::Comma)
            {
                accept(pos + 1, furthest, cont)
            } else {
                false
            }
        }
    }
}

fn match_group(
    group: &Group,
    tokens: &[ValueToken<'_>],
    pos: usize,
    resolver: &GrammarResolver<'_>,
    furthest: &Cell<usize>,
    depth: usize,
    cont: &mut dyn FnMut(usize) -> bool,
) -> bool {
    if group.disallow_empty {
        let mut guarded = |end: usize| end != pos && cont(end);
        match_group_inner(group, tokens, pos, resolver, furthest, depth, &mut guarded)
    } else {
        match_group_inner(group, tokens, pos, resolver, furthest, depth, cont)
    }
}

fn match_group_inner(
    group: &Group,
    tokens: &[ValueToken<'_>],
    pos: usize,
    resolver: &GrammarResolver<'_>,
    furthest: &Cell<usize>,
    depth: usize,
    cont: &mut dyn FnMut(usize) -> bool,
) -> bool {
    match group.combinator {
        Combinator::Space => match_sequence(
            &group.terms,
            0,
            tokens,
            pos,
            resolver,
            furthest,
            depth,
            cont,
        ),
        Combinator::Alternative => {
            for term in &group.terms {
                if match_node(term, tokens, pos, resolver, furthest, depth, cont) {
                    return true;
                }
            }
            false
        }
        Combinator::All => match_all(
            &group.terms,
            0,
            tokens,
            pos,
            resolver,
            furthest,
            depth,
            cont,
        ),
        Combinator::Any => match_any(
            &group.terms,
            0,
            false,
            tokens,
            pos,
            resolver,
            furthest,
            depth,
            cont,
        ),
    }
}

fn match_sequence(
    terms: &[Node],
    index: usize,
    tokens: &[ValueToken<'_>],
    pos: usize,
    resolver: &GrammarResolver<'_>,
    furthest: &Cell<usize>,
    depth: usize,
    cont: &mut dyn FnMut(usize) -> bool,
) -> bool {
    let Some(term) = terms.get(index) else {
        return cont(pos);
    };
    let mut next = |end: usize| {
        match_sequence(
            terms,
            index + 1,
            tokens,
            end,
            resolver,
            furthest,
            depth,
            &mut *cont,
        )
    };
    match_node(term, tokens, pos, resolver, furthest, depth, &mut next)
}

fn match_all(
    terms: &[Node],
    used: u64,
    tokens: &[ValueToken<'_>],
    pos: usize,
    resolver: &GrammarResolver<'_>,
    furthest: &Cell<usize>,
    depth: usize,
    cont: &mut dyn FnMut(usize) -> bool,
) -> bool {
    if terms.len() > 63 {
        return false;
    }
    let full = (1u64 << terms.len()) - 1;
    if used == full {
        return cont(pos);
    }
    for (index, term) in terms.iter().enumerate() {
        let bit = 1u64 << index;
        if used & bit != 0 {
            continue;
        }
        let mut next = |end: usize| {
            match_all(
                terms,
                used | bit,
                tokens,
                end,
                resolver,
                furthest,
                depth,
                &mut *cont,
            )
        };
        if match_node(term, tokens, pos, resolver, furthest, depth, &mut next) {
            return true;
        }
    }
    false
}

fn match_any(
    terms: &[Node],
    used: u64,
    matched_any: bool,
    tokens: &[ValueToken<'_>],
    pos: usize,
    resolver: &GrammarResolver<'_>,
    furthest: &Cell<usize>,
    depth: usize,
    cont: &mut dyn FnMut(usize) -> bool,
) -> bool {
    if terms.len() > 63 {
        return false;
    }
    if matched_any && cont(pos) {
        return true;
    }
    for (index, term) in terms.iter().enumerate() {
        let bit = 1u64 << index;
        if used & bit != 0 {
            continue;
        }
        let mut next = |end: usize| {
            match_any(
                terms,
                used | bit,
                true,
                tokens,
                end,
                resolver,
                furthest,
                depth,
                &mut *cont,
            )
        };
        if match_node(term, tokens, pos, resolver, furthest, depth, &mut next) {
            return true;
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn match_multiplier(
    comma: bool,
    min: u32,
    max: u32,
    term: &Node,
    count: u32,
    tokens: &[ValueToken<'_>],
    pos: usize,
    resolver: &GrammarResolver<'_>,
    furthest: &Cell<usize>,
    depth: usize,
    cont: &mut dyn FnMut(usize) -> bool,
) -> bool {
    if comma {
        return match_comma_list(
            min, max, term, count, tokens, pos, resolver, furthest, depth, cont,
        );
    }
    if count >= min && cont(pos) {
        return true;
    }
    if max == 0 || count < max {
        let mut next = |end: usize| {
            if end == pos {
                return false;
            }
            match_multiplier(
                comma,
                min,
                max,
                term,
                count + 1,
                tokens,
                end,
                resolver,
                furthest,
                depth,
                &mut *cont,
            )
        };
        if match_node(term, tokens, pos, resolver, furthest, depth, &mut next) {
            return true;
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn match_comma_list(
    min: u32,
    max: u32,
    term: &Node,
    count: u32,
    tokens: &[ValueToken<'_>],
    pos: usize,
    resolver: &GrammarResolver<'_>,
    furthest: &Cell<usize>,
    depth: usize,
    cont: &mut dyn FnMut(usize) -> bool,
) -> bool {
    if count >= min && cont(pos) {
        return true;
    }
    if max != 0 && count >= max {
        return false;
    }
    if count == 0 {
        let mut next = |end: usize| {
            if end == pos {
                return false;
            }
            match_comma_list(
                min, max, term, 1, tokens, end, resolver, furthest, depth, &mut *cont,
            )
        };
        return match_node(term, tokens, pos, resolver, furthest, depth, &mut next);
    }
    if !tokens
        .get(pos)
        .is_some_and(|token| token.kind == ValueTokenKind::Comma)
    {
        return false;
    }
    let after_comma = pos + 1;
    let mut next = |end: usize| {
        if end == after_comma {
            return false;
        }
        match_comma_list(
            min,
            max,
            term,
            count + 1,
            tokens,
            end,
            resolver,
            furthest,
            depth,
            &mut *cont,
        )
    };
    match_node(
        term,
        tokens,
        after_comma,
        resolver,
        furthest,
        depth,
        &mut next,
    )
}

fn accept(end: usize, furthest: &Cell<usize>, cont: &mut dyn FnMut(usize) -> bool) -> bool {
    if end > furthest.get() {
        furthest.set(end);
    }
    cont(end)
}

fn match_string(
    raw: &str,
    tokens: &[ValueToken<'_>],
    pos: usize,
    furthest: &Cell<usize>,
    cont: &mut dyn FnMut(usize) -> bool,
) -> bool {
    let inner = raw
        .strip_prefix('\'')
        .and_then(|rest| rest.strip_suffix('\''))
        .unwrap_or(raw);
    let mut chars = inner.chars();
    if let (Some(only), None) = (chars.next(), chars.next()) {
        let only = only.to_string();
        if tokens.get(pos).is_some_and(|token| token.raw == only) {
            return accept(pos + 1, furthest, cont);
        }
        return false;
    }
    let mut matched = String::new();
    let mut index = pos;
    while index < tokens.len() && matched.len() < inner.len() {
        matched.push_str(tokens[index].raw);
        index += 1;
    }
    if matched.eq_ignore_ascii_case(inner) {
        accept(index, furthest, cont)
    } else {
        false
    }
}

#[allow(clippy::too_many_arguments)]
fn match_type(
    name: &str,
    range: Option<&TypeRange>,
    tokens: &[ValueToken<'_>],
    pos: usize,
    resolver: &GrammarResolver<'_>,
    furthest: &Cell<usize>,
    depth: usize,
    cont: &mut dyn FnMut(usize) -> bool,
) -> bool {
    if let Some(grammar) = resolver.lookup_type(name) {
        return match_node(
            &grammar.root,
            tokens,
            pos,
            resolver,
            furthest,
            depth + 1,
            cont,
        );
    }
    let Some(end) = match_builtin_type(name, range, tokens, pos, resolver) else {
        return false;
    };
    accept(end, furthest, cont)
}

fn match_builtin_type(
    name: &str,
    range: Option<&TypeRange>,
    tokens: &[ValueToken<'_>],
    pos: usize,
    resolver: &GrammarResolver<'_>,
) -> Option<usize> {
    let token = tokens.get(pos)?;
    if let Some(end) = match_math_type(name, range, token, tokens, pos) {
        return Some(end);
    }
    match name {
        "any-value" => {
            let count = consume_any_value(tokens, pos, false);
            (count > 0).then_some(pos + count)
        }
        "declaration-value" => {
            let count = consume_any_value(tokens, pos, true);
            (count > 0).then_some(pos + count)
        }
        "string" | "string-token" => (token.kind == ValueTokenKind::String).then_some(pos + 1),
        "ident" | "ident-token" => is_ident_token(token).then_some(pos + 1),
        "function-token" => (token.kind == ValueTokenKind::Function).then_some(pos + 1),
        "at-keyword-token" => token.raw.starts_with('@').then_some(pos + 1),
        "hash-token" => token.raw.starts_with('#').then_some(pos + 1),
        "custom-ident" => (is_ident_token(token)
            && !is_css_wide_keyword(token.raw)
            && !token.raw.eq_ignore_ascii_case("default"))
        .then_some(pos + 1),
        "dashed-ident" => (is_ident_token(token) && token.raw.starts_with("--")).then_some(pos + 1),
        "custom-property-name" => {
            (is_ident_token(token) && token.raw.starts_with("--") && token.raw.len() > 2)
                .then_some(pos + 1)
        }
        "hex-color" => consume_hex_color(tokens, pos),
        "url" | "url-token" => consume_url(tokens, pos),
        "image" => consume_image(tokens, pos),
        "color" => consume_color(tokens, pos),
        "number" | "number-token" => match_number(token, range).then_some(pos + 1),
        "integer" => match_integer(token, range).then_some(pos + 1),
        "percentage" | "percentage-token" => (token.kind == ValueTokenKind::Percentage
            && number_in_range(range, token.raw.trim_end_matches('%')))
        .then_some(pos + 1),
        "dimension" | "dimension-token" => {
            matches!(token.kind, ValueTokenKind::Dimension { .. }).then_some(pos + 1)
        }
        "length" => match_length(token, range, resolver).then_some(pos + 1),
        "length-percentage" => (match_length(token, range, resolver)
            || (token.kind == ValueTokenKind::Percentage
                && number_in_range(range, token.raw.trim_end_matches('%'))))
        .then_some(pos + 1),
        "angle" => match_unit(token, range, &["deg", "grad", "rad", "turn"]).then_some(pos + 1),
        "time" => match_unit(token, range, &["s", "ms"]).then_some(pos + 1),
        "frequency" => match_unit(token, range, &["hz", "khz"]).then_some(pos + 1),
        "resolution" => match_unit(token, range, RESOLUTION_UNITS).then_some(pos + 1),
        "flex" => match_unit(token, range, &["fr"]).then_some(pos + 1),
        "zero" => match_number_value(token, 0.0).then_some(pos + 1),
        "alpha-value" => (match_number(token, range) || token.kind == ValueTokenKind::Percentage)
            .then_some(pos + 1),
        "transform-function" => consume_transform_function(tokens, pos),
        "transform-list" => consume_transform_list(tokens, pos),
        "ratio" => consume_ratio(tokens, pos),
        _ => fallback_component_end(tokens, pos),
    }
}

fn match_math_type(
    name: &str,
    range: Option<&TypeRange>,
    token: &ValueToken<'_>,
    tokens: &[ValueToken<'_>],
    pos: usize,
) -> Option<usize> {
    if token.kind != ValueTokenKind::Function {
        return None;
    }
    let function_name = token.raw.strip_suffix('(').unwrap_or(token.raw);
    if !is_math_function(function_name) || function_name.eq_ignore_ascii_case("calc-size") {
        return None;
    }
    let supported = match name {
        "number" | "number-token" | "integer" | "percentage" | "percentage-token" | "dimension"
        | "dimension-token" | "length" | "length-percentage" | "angle" | "time" | "frequency"
        | "resolution" | "flex" | "alpha-value" => number_in_range(range, "0"),
        _ => false,
    };
    supported.then(|| consume_balanced(tokens, pos)).flatten()
}

fn consume_balanced(tokens: &[ValueToken<'_>], start: usize) -> Option<usize> {
    let first = tokens.get(start)?;
    if first.kind != ValueTokenKind::Function && first.raw != "(" {
        return None;
    }
    let mut depth = 1usize;
    let mut index = start + 1;
    while let Some(token) = tokens.get(index) {
        match token.kind {
            ValueTokenKind::Function => depth += 1,
            ValueTokenKind::CloseParen => {
                depth -= 1;
                if depth == 0 {
                    return Some(index + 1);
                }
            }
            _ if token.raw == "(" => depth += 1,
            _ => {}
        }
        index += 1;
    }
    None
}

fn consume_any_value(tokens: &[ValueToken<'_>], start: usize, declaration: bool) -> usize {
    if start >= tokens.len() {
        return 0;
    }
    let mut stack: Vec<char> = Vec::new();
    let mut index = start;
    while let Some(token) = tokens.get(index) {
        match token.kind {
            ValueTokenKind::Function => stack.push(')'),
            ValueTokenKind::CloseParen => {
                if stack.last() == Some(&')') {
                    stack.pop();
                } else {
                    break;
                }
            }
            _ if token.raw == "(" => stack.push(')'),
            _ if token.raw == "[" => stack.push(']'),
            _ if token.raw == "{" => stack.push('}'),
            _ if token.raw == ")" || token.raw == "]" || token.raw == "}" => {
                let closing = token.raw.chars().next().unwrap_or_default();
                if stack.last() == Some(&closing) {
                    stack.pop();
                } else {
                    break;
                }
            }
            _ if declaration && stack.is_empty() && (token.raw == ";" || token.raw == "!") => {
                break;
            }
            _ => {}
        }
        index += 1;
    }
    index - start
}

fn is_ident_token(token: &ValueToken<'_>) -> bool {
    token.kind == ValueTokenKind::Ident && !token.raw.starts_with(['$', '@'])
}

fn consume_hex_color(tokens: &[ValueToken<'_>], start: usize) -> Option<usize> {
    let first = tokens.get(start)?;
    if first.raw != "#" {
        return None;
    }
    let mut index = start + 1;
    let mut end = first.span.end;
    let mut digits = 0usize;
    while let Some(token) = tokens.get(index) {
        if token.span.start != end {
            break;
        }
        if !token.raw.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        digits += token.raw.len();
        end = token.span.end;
        index += 1;
    }
    matches!(digits, 3 | 4 | 6 | 8).then_some(index)
}

fn consume_url(tokens: &[ValueToken<'_>], pos: usize) -> Option<usize> {
    let token = tokens.get(pos)?;
    if token.kind == ValueTokenKind::Function
        && token
            .raw
            .strip_suffix('(')
            .is_some_and(|name| name.eq_ignore_ascii_case("url"))
    {
        return consume_balanced(tokens, pos);
    }
    None
}

fn consume_image(tokens: &[ValueToken<'_>], pos: usize) -> Option<usize> {
    let token = tokens.get(pos)?;
    if token.kind != ValueTokenKind::Function {
        return None;
    }
    let name = token.raw.strip_suffix('(').unwrap_or(token.raw);
    let is_image = [
        "url",
        "image",
        "image-set",
        "cross-fade",
        "element",
        "linear-gradient",
        "radial-gradient",
        "conic-gradient",
        "repeating-linear-gradient",
        "repeating-radial-gradient",
        "repeating-conic-gradient",
    ]
    .iter()
    .any(|known| known.eq_ignore_ascii_case(name));
    is_image.then(|| consume_balanced(tokens, pos)).flatten()
}

fn consume_color(tokens: &[ValueToken<'_>], pos: usize) -> Option<usize> {
    let token = tokens.get(pos)?;
    if let Some(end) = consume_hex_color(tokens, pos) {
        return Some(end);
    }
    if token.kind == ValueTokenKind::Ident
        && (token.raw.eq_ignore_ascii_case("transparent")
            || token.raw.eq_ignore_ascii_case("currentcolor")
            || in_set_ignore_case(NAMED_COLORS_KEYWORDS, token.raw)
            || in_set_ignore_case(SYSTEM_COLORS_KEYWORDS, token.raw))
    {
        return Some(pos + 1);
    }
    if token.kind == ValueTokenKind::Function {
        let name = token.raw.strip_suffix('(').unwrap_or(token.raw);
        if in_set_ignore_case(COLOR_FUNCTIONS, name) {
            return consume_balanced(tokens, pos);
        }
    }
    None
}

fn match_number(token: &ValueToken<'_>, range: Option<&TypeRange>) -> bool {
    token.kind == ValueTokenKind::Number && number_in_range(range, token.raw)
}

fn match_number_value(token: &ValueToken<'_>, expected: f64) -> bool {
    token.kind == ValueTokenKind::Number
        && token
            .raw
            .parse::<f64>()
            .is_ok_and(|value| value == expected)
}

fn match_integer(token: &ValueToken<'_>, range: Option<&TypeRange>) -> bool {
    if token.kind != ValueTokenKind::Number || !number_in_range(range, token.raw) {
        return false;
    }
    let digits = token.raw.strip_prefix(['+', '-']).unwrap_or(token.raw);
    !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
}

fn match_length(
    token: &ValueToken<'_>,
    range: Option<&TypeRange>,
    resolver: &GrammarResolver<'_>,
) -> bool {
    match token.kind {
        ValueTokenKind::Number => match_number_value(token, 0.0),
        ValueTokenKind::Dimension { num_len } => {
            let number = &token.raw[..num_len];
            let unit = &token.raw[num_len..];
            number_in_range(range, number)
                && (in_set_ignore_case(LENGTH_UNITS, unit)
                    || resolver
                        .custom_units
                        .is_some_and(|units| units.contains(&unit.to_ascii_lowercase())))
        }
        _ => false,
    }
}

fn match_unit(token: &ValueToken<'_>, range: Option<&TypeRange>, units: &[&str]) -> bool {
    let ValueTokenKind::Dimension { num_len } = token.kind else {
        return false;
    };
    let number = &token.raw[..num_len];
    let unit = &token.raw[num_len..];
    number_in_range(range, number) && in_set_ignore_case(units, unit)
}

fn number_in_range(range: Option<&TypeRange>, raw: &str) -> bool {
    let Some(range) = range else {
        return true;
    };
    let Ok(number) = raw.parse::<f64>() else {
        return true;
    };
    if let Some(min) = range
        .min
        .as_deref()
        .and_then(|value| value.parse::<f64>().ok())
        && number < min
    {
        return false;
    }
    if let Some(max) = range
        .max
        .as_deref()
        .and_then(|value| value.parse::<f64>().ok())
        && number > max
    {
        return false;
    }
    true
}

fn consume_transform_function(tokens: &[ValueToken<'_>], pos: usize) -> Option<usize> {
    let token = tokens.get(pos)?;
    if token.kind != ValueTokenKind::Function {
        return None;
    }
    let name = token.raw.strip_suffix('(').unwrap_or(token.raw);
    let is_transform = [
        "matrix",
        "matrix3d",
        "perspective",
        "rotate",
        "rotate3d",
        "rotatex",
        "rotatey",
        "rotatez",
        "scale",
        "scale3d",
        "scalex",
        "scaley",
        "scalez",
        "skew",
        "skewx",
        "skewy",
        "translate",
        "translate3d",
        "translatex",
        "translatey",
        "translatez",
    ]
    .iter()
    .any(|known| known.eq_ignore_ascii_case(name));
    is_transform
        .then(|| consume_balanced(tokens, pos))
        .flatten()
}

fn consume_transform_list(tokens: &[ValueToken<'_>], pos: usize) -> Option<usize> {
    let mut end = consume_transform_function(tokens, pos)?;
    while let Some(next) = consume_transform_function(tokens, end) {
        end = next;
    }
    Some(end)
}

fn consume_ratio(tokens: &[ValueToken<'_>], pos: usize) -> Option<usize> {
    let first = tokens.get(pos)?;
    if first.kind != ValueTokenKind::Number {
        return None;
    }
    let mut end = pos + 1;
    if tokens
        .get(end)
        .is_some_and(|token| token.kind == ValueTokenKind::Slash)
        && tokens
            .get(end + 1)
            .is_some_and(|token| token.kind == ValueTokenKind::Number)
    {
        end += 2;
    }
    Some(end)
}

fn fallback_component_end(tokens: &[ValueToken<'_>], pos: usize) -> Option<usize> {
    let token = tokens.get(pos)?;
    if token.kind == ValueTokenKind::Function {
        Some(consume_balanced(tokens, pos).unwrap_or(pos + 1))
    } else {
        Some(pos + 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grammar(source: &str) -> Grammar {
        Grammar::parse(source).expect("valid grammar")
    }

    fn matches(source: &str, value: &str) -> bool {
        grammar(source).matches(value, &GrammarResolver::default())
    }

    #[test]
    fn parses_valid_stylelint_definition_syntax() {
        for source in [
            "<color>",
            "not? [ <string> | inline( <string> ) ]",
            "<any-value>+",
            "--alpha( <color> / <percentage> )",
            "<color> | <--alpha()>",
            "a b | c",
            "[ a | b ]!",
            "[ a | b ]?",
            "a#?",
            "a{1,2}",
            "a{1,3}",
            "a+#",
            "<length [0,10]>",
            "<boolean-expr[ <test> ]>",
            "'foo'",
        ] {
            assert!(Grammar::parse(source).is_ok(), "{source}");
        }
    }

    #[test]
    fn rejects_malformed_stylelint_definition_syntax() {
        for source in [
            "<color",
            "[ <string>",
            "red |",
            "| foo",
            "foo {1,2}",
            "'unterminated",
            "<>",
            "a &&",
        ] {
            assert!(Grammar::parse(source).is_err(), "{source}");
        }
    }

    #[test]
    fn matches_sequences_alternatives_groups_and_quantifiers() {
        assert!(matches("red | blue", "red"));
        assert!(matches("red | blue", "blue"));
        assert!(!matches("red | blue", "green"));
        assert!(matches("a b", "a b"));
        assert!(!matches("a b", "a"));
        assert!(!matches("a b", "a b c"));
        assert!(matches("not? <string>", "\"x\""));
        assert!(matches("not? <string>", "not \"x\""));
        assert!(matches("<string>+", "\"a\" \"b\""));
        assert!(matches("<string>*", ""));
        assert!(matches("<string>?", ""));
        assert!(matches("[ <string> | ot? her ]", "ot her"));
        assert!(!matches("[ <string> | ot? her ]", "other"));
        assert!(matches("not? [ <string> | inline( <string> ) ]", "\"x\""));
        assert!(matches(
            "not? [ <string> | inline( <string> ) ]",
            "inline(\"x\")"
        ));
        assert!(!matches(
            "not? [ <string> | inline( <string> ) ]",
            "inline()"
        ));
        assert!(matches("<any-value>+", "px-4 text-red"));
        assert!(matches("a#", "a, a"));
        assert!(matches("a, b", "a, b"));
    }

    #[test]
    fn matches_custom_types_and_function_definitions() {
        let mut types = FxHashMap::default();
        types.insert(
            "--alpha()".to_owned(),
            grammar("--alpha( <color> / <percentage> )"),
        );
        types.insert(
            "tailwindcss-color".to_owned(),
            grammar("<color> | <--alpha()>"),
        );
        let resolver = GrammarResolver::with_types(&types);
        let color = grammar("<tailwindcss-color>");
        assert!(color.matches("red", &resolver));
        assert!(color.matches("--alpha(red / 50%)", &resolver));
        assert!(!color.matches("--alpha(red)", &resolver));
        assert!(!color.matches("--beta(red)", &resolver));
        assert!(!color.matches("--alpha(red / 2px)", &resolver));
    }

    #[test]
    fn matches_builtin_css_types() {
        assert!(matches("<color>", "red"));
        assert!(matches("<color>", "#fff"));
        assert!(matches("<color>", "rgb(1 2 3)"));
        assert!(!matches("<color>", "10px"));
        assert!(matches("<length>", "0"));
        assert!(matches("<length>", "10px"));
        assert!(!matches("<length>", "10s"));
        assert!(matches("<length-percentage>", "50%"));
        assert!(matches("<number>", "1.5"));
        assert!(matches("<integer>", "1"));
        assert!(!matches("<integer>", "1.5"));
        assert!(matches("<string>", "\"x\""));
        assert!(matches("<custom-ident>", "custom"));
        assert!(!matches("<custom-ident>", "inherit"));
        assert!(matches("<dashed-ident>", "--x"));
        assert!(!matches("<dashed-ident>", "x"));
        assert!(matches("<any-value>", "1px solid red"));
        assert!(matches("inline( <string> )", "inline(\"x\")"));
        assert!(!matches("inline( <string> )", "inline(x)"));
        assert!(matches("<length>", "calc(1px + 2px)"));
        assert!(matches("<transform-list>", "scale(1) rotate(2deg)"));
    }

    #[test]
    fn parses_property_grammar_extensions() {
        let (_grammar, extends) = Grammar::parse_property("| <--foo()>").expect("valid");
        assert!(extends);
        let (_grammar_plain, extends_plain) = Grammar::parse_property("<--foo()>").expect("valid");
        assert!(!extends_plain);
        assert!(Grammar::parse_property("|").is_err());
    }
}
