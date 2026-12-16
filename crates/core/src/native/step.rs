//! Pure-Rust ISO 10303-21 (STEP Part 21) lexer and parser.
//!
//! The lexer pulls bytes through a fixed-size buffer, so a single huge data
//! line does not need a second copy in memory. The parser reads HEADER records
//! and DATA instances into an instance table carrying byte spans and 1-based
//! line/column positions.
//!
//! Supported constructs:
//!
//! - simple and complex (multi-type) entity instances, including forward
//!   references;
//! - typed parameters, lists, enumerations, numbers, strings, `$` and `*`;
//! - string escapes `\\`, `\S\c`, `\X\hh`, `\X2\...\X0\` (UTF-16, including
//!   surrogate pairs) and `\X4\...\X0\`.
//!
//! Errors are [`ParseError`] values with `code`, `line`, `column` and a
//! human-readable message. Syntax errors use `STEP_SYNTAX`. Reference
//! validation reports `STEP_DANGLING_REFERENCE`, `STEP_REFERENCE_CYCLE` and
//! `STEP_REFERENCE_DEPTH`. The configured input caps fail with
//! `STEP_FILE_TOO_LARGE` and `STEP_TOO_MANY_INSTANCES`.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::io::Read;

/// Input exceeds [`Limits::max_file_bytes`].
pub const STEP_FILE_TOO_LARGE: &str = "STEP_FILE_TOO_LARGE";
/// A DATA section contains more instances than [`Limits::max_instances`].
pub const STEP_TOO_MANY_INSTANCES: &str = "STEP_TOO_MANY_INSTANCES";
/// Reference chains are longer than [`Limits::max_reference_depth`].
pub const STEP_REFERENCE_DEPTH: &str = "STEP_REFERENCE_DEPTH";
/// An instance references an instance name that is not defined.
pub const STEP_DANGLING_REFERENCE: &str = "STEP_DANGLING_REFERENCE";
/// References form a cycle, including a self-reference.
pub const STEP_REFERENCE_CYCLE: &str = "STEP_REFERENCE_CYCLE";
/// The input is not well-formed Part 21.
pub const STEP_SYNTAX: &str = "STEP_SYNTAX";
/// The underlying reader failed.
pub const STEP_IO: &str = "STEP_IO";

/// Default maximum input size (256 MiB). A 100 MB single line fits.
pub const MAX_FILE_BYTES: usize = 256 * 1024 * 1024;
/// Default maximum number of DATA instances.
pub const MAX_INSTANCES: usize = 1_000_000;
/// Default maximum reference chain length in edges.
pub const MAX_REFERENCE_DEPTH: usize = 256;
/// Maximum nesting of parameter lists and typed parameters inside a record.
const MAX_NESTING_DEPTH: usize = 128;
/// Fixed read-buffer size for the streaming lexer.
const READ_CHUNK: usize = 64 * 1024;

/// Input caps. `max_reference_depth` counts reference edges: an instance with
/// no references has depth 0, and a direct reference has depth 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub max_file_bytes: usize,
    pub max_instances: usize,
    pub max_reference_depth: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_file_bytes: MAX_FILE_BYTES,
            max_instances: MAX_INSTANCES,
            max_reference_depth: MAX_REFERENCE_DEPTH,
        }
    }
}

/// Parser failure with a stable code and 1-based source position.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseError {
    pub code: &'static str,
    pub line: u32,
    pub column: u32,
    pub message: String,
}

impl ParseError {
    fn new(code: &'static str, line: u32, column: u32, message: impl Into<String>) -> Self {
        Self {
            code,
            line,
            column,
            message: message.into(),
        }
    }

    fn at(code: &'static str, pos: Pos, message: impl Into<String>) -> Self {
        Self::new(code, pos.line, pos.column, message)
    }
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} at line {}, column {}: {}",
            self.code, self.line, self.column, self.message
        )
    }
}

impl std::error::Error for ParseError {}

/// A byte range in the input together with the 1-based position of its start.
/// `end` is exclusive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub line: u32,
    pub column: u32,
}

#[derive(Clone, Copy, Debug)]
struct Pos {
    offset: usize,
    line: u32,
    column: u32,
}

/// A Part 21 parameter value.
#[derive(Clone, Debug, PartialEq)]
pub enum Parameter {
    /// `$`
    Omitted,
    /// `*`
    Derived,
    Number(f64),
    String(String),
    /// `.NAME.` with the name normalized to ASCII uppercase.
    Enumeration(String),
    /// `#id`
    Reference(u64),
    List(Vec<Parameter>),
    /// `TYPE_NAME(parameters...)`; the name is ASCII uppercase.
    Typed {
        name: String,
        parameters: Vec<Parameter>,
    },
}

/// One entity record: for example `CARTESIAN_POINT('',(0.,0.,0.))`.
/// The name is ASCII uppercase.
#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    pub name: String,
    pub parameters: Vec<Parameter>,
}

/// The right-hand side of a DATA instance.
#[derive(Clone, Debug, PartialEq)]
pub enum Entity {
    Simple(Record),
    /// Complex (multi-type) instance; records appear in source order.
    Complex(Vec<Record>),
}

/// One `#id = entity;` entry in the DATA section. `span` covers the whole
/// record including the `#id` and the terminating semicolon.
#[derive(Clone, Debug, PartialEq)]
pub struct Instance {
    pub id: u64,
    pub entity: Entity,
    pub span: Span,
}

/// One entity record in the HEADER section, including its semicolon.
#[derive(Clone, Debug, PartialEq)]
pub struct HeaderEntity {
    pub name: String,
    pub parameters: Vec<Parameter>,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Header {
    pub entities: Vec<HeaderEntity>,
}

impl Header {
    /// First header record with this name (case-insensitive).
    pub fn entity(&self, name: &str) -> Option<&HeaderEntity> {
        self.entities
            .iter()
            .find(|entity| entity.name.eq_ignore_ascii_case(name))
    }
}

/// Parsed HEADER and DATA sections.
#[derive(Clone, Debug)]
pub struct StepFile {
    pub header: Header,
    pub instances: Vec<Instance>,
    index: HashMap<u64, usize>,
}

impl StepFile {
    pub fn instance(&self, id: u64) -> Option<&Instance> {
        self.index.get(&id).map(|&index| &self.instances[index])
    }

    pub fn contains(&self, id: u64) -> bool {
        self.index.contains_key(&id)
    }

    pub fn len(&self) -> usize {
        self.instances.len()
    }

    pub fn is_empty(&self) -> bool {
        self.instances.is_empty()
    }
}

/// Parse a full exchange structure from bytes using the default limits.
pub fn parse(input: &[u8]) -> Result<StepFile, ParseError> {
    parse_with_limits(input, Limits::default())
}

/// Parse a full exchange structure from bytes with explicit limits.
pub fn parse_with_limits(input: &[u8], limits: Limits) -> Result<StepFile, ParseError> {
    if input.len() > limits.max_file_bytes {
        return Err(ParseError::new(
            STEP_FILE_TOO_LARGE,
            1,
            1,
            format!(
                "input is {} bytes, limit is {} bytes",
                input.len(),
                limits.max_file_bytes
            ),
        ));
    }
    parse_impl(input, limits)
}

/// Parse a full exchange structure from a reader without buffering the whole
/// input. The byte cap is enforced while reading.
pub fn parse_reader<R: Read>(reader: R) -> Result<StepFile, ParseError> {
    parse_reader_with_limits(reader, Limits::default())
}

/// Parse from a reader with explicit limits.
pub fn parse_reader_with_limits<R: Read>(
    reader: R,
    limits: Limits,
) -> Result<StepFile, ParseError> {
    parse_impl(reader, limits)
}

fn parse_impl<R: Read>(reader: R, limits: Limits) -> Result<StepFile, ParseError> {
    let mut parser = Parser::new(reader, limits)?;
    parser.parse_file()
}

struct Stream<R: Read> {
    reader: R,
    buffer: Vec<u8>,
    pos: usize,
    len: usize,
    eof: bool,
    offset: usize,
    line: u32,
    column: u32,
    limit: usize,
}

impl<R: Read> Stream<R> {
    fn new(reader: R, limit: usize) -> Self {
        Self {
            reader,
            buffer: vec![0; READ_CHUNK],
            pos: 0,
            len: 0,
            eof: false,
            offset: 0,
            line: 1,
            column: 1,
            limit,
        }
    }

    fn position(&self) -> Pos {
        Pos {
            offset: self.offset,
            line: self.line,
            column: self.column,
        }
    }

    fn refill(&mut self) -> Result<bool, ParseError> {
        if self.pos < self.len {
            return Ok(true);
        }
        if self.eof {
            return Ok(false);
        }
        self.pos = 0;
        self.len = 0;
        // When the buffer is empty, offset equals the number of bytes read so
        // far. Read at most one byte past the cap to detect over-limit input.
        let remaining = self.limit.saturating_sub(self.offset);
        let want = remaining.saturating_add(1).min(self.buffer.len());
        loop {
            match self.reader.read(&mut self.buffer[..want]) {
                Ok(0) => {
                    self.eof = true;
                    return Ok(false);
                }
                Ok(n) => {
                    self.len = n;
                    return Ok(true);
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) => {
                    return Err(ParseError::new(
                        STEP_IO,
                        self.line,
                        self.column,
                        format!("read failed: {error}"),
                    ));
                }
            }
        }
    }

    fn peek(&mut self) -> Result<Option<u8>, ParseError> {
        if self.pos >= self.len && !self.refill()? {
            return Ok(None);
        }
        if self.offset >= self.limit {
            return Err(ParseError::new(
                STEP_FILE_TOO_LARGE,
                self.line,
                self.column,
                format!("input exceeds {} bytes", self.limit),
            ));
        }
        Ok(Some(self.buffer[self.pos]))
    }

    fn next(&mut self) -> Result<Option<u8>, ParseError> {
        let Some(byte) = self.peek()? else {
            return Ok(None);
        };
        self.pos += 1;
        self.offset += 1;
        if byte == b'\n' {
            self.line = self.line.saturating_add(1);
            self.column = 1;
        } else {
            self.column = self.column.saturating_add(1);
        }
        Ok(Some(byte))
    }
}

#[derive(Clone, Debug, PartialEq)]
enum TokenKind {
    Ident(String),
    Entity(u64),
    Number(f64),
    Str(String),
    Enum(String),
    LParen,
    RParen,
    Comma,
    Semicolon,
    Equals,
    Dollar,
    Star,
    Eof,
}

#[derive(Clone, Debug)]
struct Token {
    kind: TokenKind,
    start: Pos,
    end: usize,
}

fn describe_token(kind: &TokenKind) -> String {
    match kind {
        TokenKind::Ident(name) => format!("keyword '{name}'"),
        TokenKind::Entity(id) => format!("#{id}"),
        TokenKind::Number(value) => format!("number {value}"),
        TokenKind::Str(_) => "string literal".into(),
        TokenKind::Enum(name) => format!(".{name}."),
        TokenKind::LParen => "'('".into(),
        TokenKind::RParen => "')'".into(),
        TokenKind::Comma => "','".into(),
        TokenKind::Semicolon => "';'".into(),
        TokenKind::Equals => "'='".into(),
        TokenKind::Dollar => "'$'".into(),
        TokenKind::Star => "'*'".into(),
        TokenKind::Eof => "end of file".into(),
    }
}

fn is_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_'
}

fn is_ident_continue(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-'
}

fn is_enum_continue(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

struct Lexer<R: Read> {
    stream: Stream<R>,
    scratch: String,
}

impl<R: Read> Lexer<R> {
    fn new(reader: R, limit: usize) -> Self {
        Self {
            stream: Stream::new(reader, limit),
            scratch: String::new(),
        }
    }

    fn skip_trivia(&mut self) -> Result<(), ParseError> {
        loop {
            match self.stream.peek()? {
                Some(b' ') | Some(b'\t') | Some(b'\r') | Some(b'\n') | Some(0x0c) => {
                    self.stream.next()?;
                }
                Some(b'/') => {
                    let start = self.stream.position();
                    self.stream.next()?;
                    match self.stream.peek()? {
                        Some(b'*') => {
                            self.stream.next()?;
                            loop {
                                let Some(byte) = self.stream.next()? else {
                                    return Err(ParseError::at(
                                        STEP_SYNTAX,
                                        start,
                                        "unterminated comment",
                                    ));
                                };
                                if byte == b'*' && self.stream.peek()? == Some(b'/') {
                                    self.stream.next()?;
                                    break;
                                }
                            }
                            continue;
                        }
                        _ => {
                            return Err(ParseError::at(
                                STEP_SYNTAX,
                                start,
                                "unexpected '/' outside a comment",
                            ));
                        }
                    }
                }
                _ => return Ok(()),
            }
        }
    }

    fn next_token(&mut self) -> Result<Token, ParseError> {
        self.skip_trivia()?;
        let start = self.stream.position();
        let Some(byte) = self.stream.peek()? else {
            return Ok(Token {
                kind: TokenKind::Eof,
                start,
                end: start.offset,
            });
        };
        let kind = match byte {
            b'(' => {
                self.stream.next()?;
                TokenKind::LParen
            }
            b')' => {
                self.stream.next()?;
                TokenKind::RParen
            }
            b',' => {
                self.stream.next()?;
                TokenKind::Comma
            }
            b';' => {
                self.stream.next()?;
                TokenKind::Semicolon
            }
            b'=' => {
                self.stream.next()?;
                TokenKind::Equals
            }
            b'$' => {
                self.stream.next()?;
                TokenKind::Dollar
            }
            b'*' => {
                self.stream.next()?;
                TokenKind::Star
            }
            b'\'' => {
                self.stream.next()?;
                let text = self.lex_string_body(start)?;
                TokenKind::Str(text)
            }
            b'#' => TokenKind::Entity(self.lex_entity(start)?),
            b'+' | b'-' => {
                self.stream.next()?;
                TokenKind::Number(self.lex_number(start, Some(byte), false)?)
            }
            b'0'..=b'9' => TokenKind::Number(self.lex_number(start, None, false)?),
            b'.' => {
                self.stream.next()?;
                match self.stream.peek()? {
                    Some(next) if next.is_ascii_digit() => {
                        TokenKind::Number(self.lex_number(start, None, true)?)
                    }
                    Some(next) if is_ident_start(next) => {
                        TokenKind::Enum(self.lex_enumeration_body(start)?)
                    }
                    Some(_) => {
                        return Err(ParseError::at(STEP_SYNTAX, start, "invalid '.' token"));
                    }
                    None => {
                        return Err(ParseError::at(
                            STEP_SYNTAX,
                            start,
                            "unexpected end of file after '.'",
                        ));
                    }
                }
            }
            byte if is_ident_start(byte) => TokenKind::Ident(self.lex_ident(start)?),
            other => {
                return Err(ParseError::at(
                    STEP_SYNTAX,
                    start,
                    format!("unexpected character 0x{other:02X}"),
                ));
            }
        };
        let end = self.stream.offset;
        Ok(Token { kind, start, end })
    }

    fn lex_ident(&mut self, start: Pos) -> Result<String, ParseError> {
        let mut bytes = Vec::new();
        while let Some(byte) = self.stream.peek()? {
            if is_ident_continue(byte) {
                self.stream.next()?;
                bytes.push(byte);
            } else {
                break;
            }
        }
        let text = std::str::from_utf8(&bytes).map_err(|_| {
            ParseError::at(STEP_SYNTAX, start, "invalid UTF-8 in identifier")
        })?;
        Ok(text.to_ascii_uppercase())
    }

    fn lex_enumeration_body(&mut self, start: Pos) -> Result<String, ParseError> {
        // The opening '.' has been consumed.
        let mut bytes = Vec::new();
        while let Some(byte) = self.stream.peek()? {
            if is_enum_continue(byte) {
                self.stream.next()?;
                bytes.push(byte);
            } else {
                break;
            }
        }
        if bytes.is_empty() {
            return Err(ParseError::at(STEP_SYNTAX, start, "empty enumeration"));
        }
        match self.stream.next()? {
            Some(b'.') => {}
            _ => {
                return Err(ParseError::at(
                    STEP_SYNTAX,
                    start,
                    "unterminated enumeration",
                ));
            }
        }
        let text = std::str::from_utf8(&bytes).map_err(|_| {
            ParseError::at(STEP_SYNTAX, start, "invalid UTF-8 in enumeration")
        })?;
        Ok(text.to_ascii_uppercase())
    }

    fn lex_entity(&mut self, start: Pos) -> Result<u64, ParseError> {
        // '#' has not been consumed yet.
        self.stream.next()?;
        let mut value: u64 = 0;
        let mut digits = 0usize;
        while let Some(byte) = self.stream.peek()? {
            if byte.is_ascii_digit() {
                self.stream.next()?;
                digits += 1;
                value = value
                    .checked_mul(10)
                    .and_then(|value| value.checked_add((byte - b'0') as u64))
                    .ok_or_else(|| {
                        ParseError::at(STEP_SYNTAX, start, "instance id is too large")
                    })?;
            } else {
                break;
            }
        }
        if digits == 0 {
            return Err(ParseError::at(
                STEP_SYNTAX,
                start,
                "expected digits after '#'",
            ));
        }
        Ok(value)
    }

    fn consume_digits(&mut self) -> Result<usize, ParseError> {
        let mut count = 0;
        while let Some(byte) = self.stream.peek()? {
            if byte.is_ascii_digit() {
                self.stream.next()?;
                self.scratch.push(byte as char);
                count += 1;
            } else {
                break;
            }
        }
        Ok(count)
    }

    fn lex_number(
        &mut self,
        start: Pos,
        sign: Option<u8>,
        dot_consumed: bool,
    ) -> Result<f64, ParseError> {
        self.scratch.clear();
        if let Some(sign) = sign {
            self.scratch.push(sign as char);
        }
        if dot_consumed {
            self.scratch.push_str("0.");
            let fraction = self.consume_digits()?;
            if fraction == 0 {
                return Err(ParseError::at(STEP_SYNTAX, start, "invalid number"));
            }
        } else {
            let integer = self.consume_digits()?;
            if integer == 0 {
                if self.stream.peek()? == Some(b'.') {
                    self.stream.next()?;
                    self.scratch.push_str("0.");
                    let fraction = self.consume_digits()?;
                    if fraction == 0 {
                        return Err(ParseError::at(STEP_SYNTAX, start, "invalid number"));
                    }
                } else {
                    return Err(ParseError::at(STEP_SYNTAX, start, "invalid number"));
                }
            } else if self.stream.peek()? == Some(b'.') {
                self.stream.next()?;
                self.scratch.push('.');
                let fraction = self.consume_digits()?;
                if fraction == 0 {
                    self.scratch.push('0');
                }
            }
        }
        if matches!(self.stream.peek()?, Some(b'e') | Some(b'E')) {
            self.stream.next()?;
            self.scratch.push('E');
            if let Some(byte) = self.stream.peek()? {
                if byte == b'+' || byte == b'-' {
                    self.stream.next()?;
                    self.scratch.push(byte as char);
                }
            }
            let exponent = self.consume_digits()?;
            if exponent == 0 {
                return Err(ParseError::at(
                    STEP_SYNTAX,
                    start,
                    "invalid number exponent",
                ));
            }
        }
        let value: f64 = self
            .scratch
            .parse()
            .map_err(|_| ParseError::at(STEP_SYNTAX, start, "invalid number"))?;
        if !value.is_finite() {
            return Err(ParseError::at(
                STEP_SYNTAX,
                start,
                "number out of range",
            ));
        }
        Ok(value)
    }

    fn flush_raw(out: &mut String, raw: &mut Vec<u8>) {
        if raw.is_empty() {
            return;
        }
        match std::str::from_utf8(&raw[..]) {
            Ok(text) => out.push_str(text),
            Err(_) => {
                // Tolerate raw ISO 8859-1 bytes in strings.
                for &byte in raw.iter() {
                    out.push(byte as char);
                }
            }
        }
        raw.clear();
    }

    fn required(&mut self, pos: Pos, message: &str) -> Result<u8, ParseError> {
        match self.stream.next()? {
            Some(byte) => Ok(byte),
            None => Err(ParseError::at(STEP_SYNTAX, pos, message)),
        }
    }

    fn read_hex(&mut self, count: usize, pos: Pos) -> Result<u32, ParseError> {
        let mut value = 0u32;
        for _ in 0..count {
            let byte = self.required(pos, "unterminated string escape")?;
            let digit = match byte {
                b'0'..=b'9' => (byte - b'0') as u32,
                b'a'..=b'f' => (byte - b'a' + 10) as u32,
                b'A'..=b'F' => (byte - b'A' + 10) as u32,
                _ => {
                    return Err(ParseError::at(
                        STEP_SYNTAX,
                        pos,
                        "invalid hex digit in string escape",
                    ));
                }
            };
            value = (value << 4) | digit;
        }
        Ok(value)
    }

    fn expect_terminator(&mut self, pos: Pos) -> Result<(), ParseError> {
        let x = self.required(pos, "unterminated string escape")?;
        if x != b'X' && x != b'x' {
            return Err(ParseError::at(
                STEP_SYNTAX,
                pos,
                "expected \\X0\\ string escape terminator",
            ));
        }
        let zero = self.required(pos, "unterminated string escape")?;
        if zero != b'0' {
            return Err(ParseError::at(
                STEP_SYNTAX,
                pos,
                "expected \\X0\\ string escape terminator",
            ));
        }
        let slash = self.required(pos, "unterminated string escape")?;
        if slash != b'\\' {
            return Err(ParseError::at(
                STEP_SYNTAX,
                pos,
                "expected \\X0\\ string escape terminator",
            ));
        }
        Ok(())
    }

    fn decode_escape(&mut self, out: &mut String, pos: Pos) -> Result<(), ParseError> {
        let first = self.required(pos, "unterminated string escape")?;
        match first {
            b'\\' => {
                out.push('\\');
                Ok(())
            }
            b'X' | b'x' => {
                let second = self.required(pos, "unterminated string escape")?;
                match second {
                    b'\\' => {
                        let value = self.read_hex(2, pos)?;
                        out.push(value as u8 as char);
                        Ok(())
                    }
                    b'2' => {
                        self.required(pos, "expected '\\' after \\X2\\")?;
                        let mut units: Vec<u16> = Vec::new();
                        loop {
                            match self.stream.peek()? {
                                None => {
                                    return Err(ParseError::at(
                                        STEP_SYNTAX,
                                        pos,
                                        "unterminated \\X2\\ string escape",
                                    ));
                                }
                                Some(b'\\') => {
                                    self.stream.next()?;
                                    self.expect_terminator(pos)?;
                                    break;
                                }
                                Some(_) => {
                                    let value = self.read_hex(4, pos)?;
                                    units.push(value as u16);
                                }
                            }
                        }
                        for decoded in char::decode_utf16(units) {
                            match decoded {
                                Ok(character) => out.push(character),
                                Err(_) => {
                                    return Err(ParseError::at(
                                        STEP_SYNTAX,
                                        pos,
                                        "invalid UTF-16 surrogate pair in string escape",
                                    ));
                                }
                            }
                        }
                        Ok(())
                    }
                    b'4' => {
                        self.required(pos, "expected '\\' after \\X4\\")?;
                        loop {
                            match self.stream.peek()? {
                                None => {
                                    return Err(ParseError::at(
                                        STEP_SYNTAX,
                                        pos,
                                        "unterminated \\X4\\ string escape",
                                    ));
                                }
                                Some(b'\\') => {
                                    self.stream.next()?;
                                    self.expect_terminator(pos)?;
                                    break;
                                }
                                Some(_) => {
                                    let value = self.read_hex(8, pos)?;
                                    let character = char::from_u32(value).ok_or_else(|| {
                                        ParseError::at(
                                            STEP_SYNTAX,
                                            pos,
                                            "invalid Unicode code point in string escape",
                                        )
                                    })?;
                                    out.push(character);
                                }
                            }
                        }
                        Ok(())
                    }
                    _ => Err(ParseError::at(
                        STEP_SYNTAX,
                        pos,
                        "invalid \\X string escape",
                    )),
                }
            }
            b'S' | b's' => {
                let slash = self.required(pos, "unterminated string escape")?;
                if slash != b'\\' {
                    return Err(ParseError::at(
                        STEP_SYNTAX,
                        pos,
                        "expected '\\' after \\S\\",
                    ));
                }
                let byte = self.required(pos, "unterminated string escape")?;
                if byte > 0x7f {
                    return Err(ParseError::at(
                        STEP_SYNTAX,
                        pos,
                        "invalid \\S\\ string escape",
                    ));
                }
                out.push((byte + 0x80) as char);
                Ok(())
            }
            other => Err(ParseError::at(
                STEP_SYNTAX,
                pos,
                format!("unknown string escape \\{}", other as char),
            )),
        }
    }

    fn lex_string_body(&mut self, start: Pos) -> Result<String, ParseError> {
        // Opening quote has been consumed.
        let mut out = String::new();
        let mut raw: Vec<u8> = Vec::new();
        loop {
            let Some(byte) = self.stream.next()? else {
                return Err(ParseError::at(
                    STEP_SYNTAX,
                    start,
                    "unterminated string",
                ));
            };
            match byte {
                b'\'' => {
                    if self.stream.peek()? == Some(b'\'') {
                        self.stream.next()?;
                        Self::flush_raw(&mut out, &mut raw);
                        out.push('\'');
                    } else {
                        Self::flush_raw(&mut out, &mut raw);
                        return Ok(out);
                    }
                }
                b'\\' => {
                    Self::flush_raw(&mut out, &mut raw);
                    let escape_pos = self.stream.position();
                    self.decode_escape(&mut out, escape_pos)?;
                }
                byte if byte < 0x80 => {
                    Self::flush_raw(&mut out, &mut raw);
                    out.push(byte as char);
                }
                byte => raw.push(byte),
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct RefSite {
    source: usize,
    target: u64,
    line: u32,
    column: u32,
}

struct Parser<R: Read> {
    lexer: Lexer<R>,
    current: Token,
    limits: Limits,
    refs: Vec<RefSite>,
    source_index: Option<usize>,
}

impl<R: Read> Parser<R> {
    fn new(reader: R, limits: Limits) -> Result<Self, ParseError> {
        let mut lexer = Lexer::new(reader, limits.max_file_bytes);
        let current = lexer.next_token()?;
        Ok(Self {
            lexer,
            current,
            limits,
            refs: Vec::new(),
            source_index: None,
        })
    }

    fn bump(&mut self) -> Result<(), ParseError> {
        self.current = self.lexer.next_token()?;
        Ok(())
    }

    fn error_current(&self, message: impl Into<String>) -> ParseError {
        self.error_current_code(STEP_SYNTAX, message)
    }

    fn error_current_code(
        &self,
        code: &'static str,
        message: impl Into<String>,
    ) -> ParseError {
        ParseError::at(code, self.current.start, message)
    }

    fn at_keyword(&self, word: &str) -> bool {
        matches!(&self.current.kind, TokenKind::Ident(name) if name == word)
    }

    fn expect(&mut self, want: TokenKind, expected: &str) -> Result<usize, ParseError> {
        if self.current.kind == want {
            let end = self.current.end;
            self.bump()?;
            Ok(end)
        } else {
            Err(self.error_current(format!(
                "expected {expected}, found {}",
                describe_token(&self.current.kind)
            )))
        }
    }

    fn expect_keyword(&mut self, word: &str) -> Result<(), ParseError> {
        if self.at_keyword(word) {
            self.bump()
        } else {
            Err(self.error_current(format!(
                "expected keyword {word}, found {}",
                describe_token(&self.current.kind)
            )))
        }
    }

    fn parse_file(&mut self) -> Result<StepFile, ParseError> {
        self.expect_keyword("ISO-10303-21")?;
        self.expect(TokenKind::Semicolon, "';'")?;
        self.expect_keyword("HEADER")?;
        self.expect(TokenKind::Semicolon, "';'")?;

        let mut header_entities = Vec::new();
        loop {
            if self.at_keyword("ENDSEC") {
                break;
            }
            if matches!(self.current.kind, TokenKind::Eof) {
                return Err(self.error_current("unexpected end of file in HEADER section"));
            }
            header_entities.push(self.parse_header_entity()?);
        }
        self.expect_keyword("ENDSEC")?;
        self.expect(TokenKind::Semicolon, "';'")?;

        self.expect_keyword("DATA")?;
        self.expect(TokenKind::Semicolon, "';'")?;

        let mut instances = Vec::new();
        loop {
            if self.at_keyword("ENDSEC") {
                break;
            }
            if matches!(self.current.kind, TokenKind::Eof) {
                return Err(self.error_current("unexpected end of file in DATA section"));
            }
            if instances.len() >= self.limits.max_instances {
                return Err(self.error_current_code(
                    STEP_TOO_MANY_INSTANCES,
                    format!(
                        "instance count exceeds limit of {}",
                        self.limits.max_instances
                    ),
                ));
            }
            let index = instances.len();
            instances.push(self.parse_instance(index)?);
        }
        self.expect_keyword("ENDSEC")?;
        self.expect(TokenKind::Semicolon, "';'")?;
        self.expect_keyword("END-ISO-10303-21")?;
        self.expect(TokenKind::Semicolon, "';'")?;
        if !matches!(self.current.kind, TokenKind::Eof) {
            return Err(self.error_current(format!(
                "unexpected content after END-ISO-10303-21: {}",
                describe_token(&self.current.kind)
            )));
        }
        self.validate(header_entities, instances)
    }

    fn parse_header_entity(&mut self) -> Result<HeaderEntity, ParseError> {
        let start = self.current.start;
        if !matches!(&self.current.kind, TokenKind::Ident(_)) {
            return Err(self.error_current("expected header entity name"));
        }
        let record = self.parse_record()?;
        let end = self.expect(TokenKind::Semicolon, "';'")?;
        Ok(HeaderEntity {
            name: record.name,
            parameters: record.parameters,
            span: Span {
                start: start.offset,
                end,
                line: start.line,
                column: start.column,
            },
        })
    }

    fn parse_instance(&mut self, index: usize) -> Result<Instance, ParseError> {
        let (id, start) = match &self.current.kind {
            TokenKind::Entity(id) => (*id, self.current.start),
            _ => {
                return Err(self.error_current(format!(
                    "expected instance id '#<number>', found {}",
                    describe_token(&self.current.kind)
                )));
            }
        };
        self.bump()?;
        self.expect(TokenKind::Equals, "'='")?;
        let entity = self.parse_instance_entity(index)?;
        let end = self.expect(TokenKind::Semicolon, "';'")?;
        Ok(Instance {
            id,
            entity,
            span: Span {
                start: start.offset,
                end,
                line: start.line,
                column: start.column,
            },
        })
    }

    fn parse_instance_entity(&mut self, index: usize) -> Result<Entity, ParseError> {
        self.source_index = Some(index);
        let result = self.parse_entity_after_equals();
        self.source_index = None;
        result
    }

    fn parse_entity_after_equals(&mut self) -> Result<Entity, ParseError> {
        match &self.current.kind {
            TokenKind::LParen => {
                let start = self.current.start;
                self.bump()?;
                let mut records = Vec::new();
                while !matches!(&self.current.kind, TokenKind::RParen) {
                    if matches!(self.current.kind, TokenKind::Eof) {
                        return Err(self
                            .error_current("unexpected end of file in complex entity instance"));
                    }
                    if !matches!(&self.current.kind, TokenKind::Ident(_)) {
                        return Err(self.error_current(format!(
                            "expected entity type name in complex instance, found {}",
                            describe_token(&self.current.kind)
                        )));
                    }
                    records.push(self.parse_record()?);
                }
                if records.is_empty() {
                    return Err(ParseError::at(
                        STEP_SYNTAX,
                        start,
                        "complex entity instance has no entity records",
                    ));
                }
                self.bump()?; // consume ')'
                Ok(Entity::Complex(records))
            }
            TokenKind::Ident(_) => Ok(Entity::Simple(self.parse_record()?)),
            _ => Err(self.error_current(format!(
                "expected entity type or '(' for complex instance, found {}",
                describe_token(&self.current.kind)
            ))),
        }
    }

    fn parse_record(&mut self) -> Result<Record, ParseError> {
        let name = match &self.current.kind {
            TokenKind::Ident(name) => name.clone(),
            _ => {
                return Err(self.error_current(format!(
                    "expected entity type name, found {}",
                    describe_token(&self.current.kind)
                )));
            }
        };
        self.bump()?;
        self.expect(TokenKind::LParen, "'('")?;
        let parameters = self.parse_parameter_list_body(1)?;
        Ok(Record { name, parameters })
    }

    fn parse_parameter_list_body(&mut self, depth: usize) -> Result<Vec<Parameter>, ParseError> {
        if depth > MAX_NESTING_DEPTH {
            return Err(self.error_current(format!(
                "parameter nesting exceeds limit of {MAX_NESTING_DEPTH}"
            )));
        }
        let mut parameters = Vec::new();
        if matches!(self.current.kind, TokenKind::RParen) {
            self.bump()?;
            return Ok(parameters);
        }
        loop {
            parameters.push(self.parse_parameter(depth)?);
            if matches!(self.current.kind, TokenKind::Comma) {
                self.bump()?;
            } else if matches!(self.current.kind, TokenKind::RParen) {
                self.bump()?;
                break;
            } else {
                return Err(self.error_current(format!(
                    "expected ',' or ')' in parameter list, found {}",
                    describe_token(&self.current.kind)
                )));
            }
        }
        Ok(parameters)
    }

    fn parse_parameter(&mut self, depth: usize) -> Result<Parameter, ParseError> {
        match &self.current.kind {
            TokenKind::Dollar => {
                self.bump()?;
                Ok(Parameter::Omitted)
            }
            TokenKind::Star => {
                self.bump()?;
                Ok(Parameter::Derived)
            }
            TokenKind::Number(value) => {
                let value = *value;
                self.bump()?;
                Ok(Parameter::Number(value))
            }
            TokenKind::Str(value) => {
                let value = value.clone();
                self.bump()?;
                Ok(Parameter::String(value))
            }
            TokenKind::Enum(value) => {
                let value = value.clone();
                self.bump()?;
                Ok(Parameter::Enumeration(value))
            }
            TokenKind::Entity(target) => {
                let target = *target;
                let start = self.current.start;
                if let Some(source) = self.source_index {
                    self.refs.push(RefSite {
                        source,
                        target,
                        line: start.line,
                        column: start.column,
                    });
                }
                self.bump()?;
                Ok(Parameter::Reference(target))
            }
            TokenKind::LParen => {
                self.bump()?;
                let list = self.parse_parameter_list_body(depth + 1)?;
                Ok(Parameter::List(list))
            }
            TokenKind::Ident(name) => {
                let name = name.clone();
                self.bump()?;
                if !matches!(self.current.kind, TokenKind::LParen) {
                    return Err(self.error_current(format!(
                        "typed parameter {name} must be followed by '(', found {}",
                        describe_token(&self.current.kind)
                    )));
                }
                self.bump()?;
                let parameters = self.parse_parameter_list_body(depth + 1)?;
                Ok(Parameter::Typed { name, parameters })
            }
            TokenKind::Eof => Err(self.error_current("unexpected end of file in parameter")),
            other => Err(self.error_current(format!(
                "expected parameter, found {}",
                describe_token(other)
            ))),
        }
    }

    fn validate(
        &self,
        header_entities: Vec<HeaderEntity>,
        instances: Vec<Instance>,
    ) -> Result<StepFile, ParseError> {
        let count = instances.len();
        let mut index: HashMap<u64, usize> = HashMap::with_capacity(count);
        for (position, instance) in instances.iter().enumerate() {
            if index.contains_key(&instance.id) {
                return Err(ParseError::new(
                    STEP_SYNTAX,
                    instance.span.line,
                    instance.span.column,
                    format!("duplicate instance #{}", instance.id),
                ));
            }
            index.insert(instance.id, position);
        }

        let mut adjacency: Vec<Vec<Edge>> = vec![Vec::new(); count];
        for site in &self.refs {
            let Some(&target) = index.get(&site.target) else {
                return Err(ParseError::new(
                    STEP_DANGLING_REFERENCE,
                    site.line,
                    site.column,
                    format!(
                        "instance #{} references missing #{}",
                        instances[site.source].id, site.target
                    ),
                ));
            };
            adjacency[site.source].push(Edge {
                target,
                target_id: site.target,
                line: site.line,
                column: site.column,
            });
        }

        let order = topological_order(&adjacency);
        if order.len() != count {
            let (line, column, id) = match find_cycle(&adjacency) {
                Some(found) => found,
                None => {
                    let instance = &instances[0];
                    (instance.span.line, instance.span.column, instance.id)
                }
            };
            return Err(ParseError::new(
                STEP_REFERENCE_CYCLE,
                line,
                column,
                format!("reference cycle through #{id}"),
            ));
        }

        let mut height = vec![0usize; count];
        for &node in order.iter().rev() {
            let mut node_height = 0usize;
            for edge in &adjacency[node] {
                let candidate = height[edge.target].saturating_add(1);
                if candidate > self.limits.max_reference_depth {
                    return Err(ParseError::new(
                        STEP_REFERENCE_DEPTH,
                        edge.line,
                        edge.column,
                        format!(
                            "reference depth exceeds limit of {}",
                            self.limits.max_reference_depth
                        ),
                    ));
                }
                if candidate > node_height {
                    node_height = candidate;
                }
            }
            height[node] = node_height;
        }

        Ok(StepFile {
            header: Header {
                entities: header_entities,
            },
            instances,
            index,
        })
    }
}

#[derive(Clone, Copy, Debug)]
struct Edge {
    target: usize,
    target_id: u64,
    line: u32,
    column: u32,
}

fn topological_order(adjacency: &[Vec<Edge>]) -> Vec<usize> {
    let count = adjacency.len();
    let mut indegree = vec![0usize; count];
    for edges in adjacency {
        for edge in edges {
            indegree[edge.target] += 1;
        }
    }
    let mut queue = VecDeque::new();
    for (node, &degree) in indegree.iter().enumerate() {
        if degree == 0 {
            queue.push_back(node);
        }
    }
    let mut order = Vec::with_capacity(count);
    while let Some(node) = queue.pop_front() {
        order.push(node);
        for edge in &adjacency[node] {
            indegree[edge.target] -= 1;
            if indegree[edge.target] == 0 {
                queue.push_back(edge.target);
            }
        }
    }
    order
}

fn find_cycle(adjacency: &[Vec<Edge>]) -> Option<(u32, u32, u64)> {
    let count = adjacency.len();
    // 0 = unseen, 1 = on the current path, 2 = finished.
    let mut state = vec![0u8; count];
    let mut stack: Vec<(usize, usize)> = Vec::new();
    for start in 0..count {
        if state[start] != 0 {
            continue;
        }
        state[start] = 1;
        stack.push((start, 0));
        while let Some(&(node, next_edge)) = stack.last() {
            if next_edge < adjacency[node].len() {
                let edge = adjacency[node][next_edge];
                let top = stack.len() - 1;
                stack[top].1 = next_edge + 1;
                match state[edge.target] {
                    0 => {
                        state[edge.target] = 1;
                        stack.push((edge.target, 0));
                    }
                    1 => return Some((edge.line, edge.column, edge.target_id)),
                    _ => {}
                }
            } else {
                state[node] = 2;
                stack.pop();
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_str(input: &str) -> Result<StepFile, ParseError> {
        parse(input.as_bytes())
    }

    fn file_with_data(data: &str) -> String {
        format!("ISO-10303-21;\nHEADER;\nENDSEC;\nDATA;\n{data}\nENDSEC;\nEND-ISO-10303-21;\n")
    }

    #[test]
    fn parses_header_and_simple_instances_with_spans() {
        let input = "ISO-10303-21;\n\
HEADER;\n\
FILE_DESCRIPTION(('Cadpad test'),'2;1');\n\
FILE_NAME('plate.step','2026-01-01T00:00:00',('A'),('B'),'Cadpad','Cadpad','');\n\
FILE_SCHEMA(('AUTOMOTIVE_DESIGN { 1 0 10303 214 1 1 1 1 }'));\n\
ENDSEC;\n\
DATA;\n\
#1 = CARTESIAN_POINT('origin',(0., 0., 0.));\n\
#2 = DIRECTION('axis',(+0., -1., 2.5E-1));\n\
#3 = AXIS2_PLACEMENT_3D('', #1, #2, $);\n\
#4 = SHAPE_REPRESENTATION('', (#3, *), #5);\n\
#5 = (LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT(.MILLI.,.METRE.));\n\
#6 = CONVERSION_BASED_UNIT('INCH',#7);\n\
#7 = LENGTH_MEASURE_WITH_UNIT(LENGTH_MEASURE(25.4),#5);\n\
ENDSEC;\n\
END-ISO-10303-21;\n";

        let file = parse_str(input).expect("valid Part 21 file");
        assert_eq!(file.header.entities.len(), 3);
        assert_eq!(file.header.entities[0].name, "FILE_DESCRIPTION");
        assert_eq!(file.header.entities[0].span.line, 3);
        assert_eq!(file.header.entities[0].span.column, 1);
        assert_eq!(
            &input[file.header.entities[0].span.start..file.header.entities[0].span.end],
            "FILE_DESCRIPTION(('Cadpad test'),'2;1');"
        );
        assert_eq!(
            file.header.entity("file_description").unwrap().parameters,
            vec![
                Parameter::List(vec![Parameter::String("Cadpad test".into())]),
                Parameter::String("2;1".into()),
            ]
        );
        assert_eq!(
            file.header.entity("FILE_SCHEMA").unwrap().parameters,
            vec![Parameter::List(vec![Parameter::String(
                "AUTOMOTIVE_DESIGN { 1 0 10303 214 1 1 1 1 }".into()
            )])]
        );

        assert_eq!(file.len(), 7);
        assert!(!file.is_empty());
        assert!(file.contains(7));
        assert!(!file.contains(8));
        assert!(file.instance(8).is_none());

        let first = file.instance(1).unwrap();
        assert_eq!(first.id, 1);
        assert_eq!(first.span.line, 8);
        assert_eq!(first.span.column, 1);
        assert_eq!(
            &input[first.span.start..first.span.end],
            "#1 = CARTESIAN_POINT('origin',(0., 0., 0.));"
        );
        let Entity::Simple(record) = &first.entity else {
            panic!("expected simple entity");
        };
        assert_eq!(record.name, "CARTESIAN_POINT");
        assert_eq!(
            record.parameters,
            vec![
                Parameter::String("origin".into()),
                Parameter::List(vec![
                    Parameter::Number(0.0),
                    Parameter::Number(0.0),
                    Parameter::Number(0.0),
                ]),
            ]
        );

        let direction = match &file.instance(2).unwrap().entity {
            Entity::Simple(record) => record,
            _ => panic!("expected simple entity"),
        };
        assert_eq!(
            direction.parameters,
            vec![
                Parameter::String("axis".into()),
                Parameter::List(vec![
                    Parameter::Number(0.0),
                    Parameter::Number(-1.0),
                    Parameter::Number(0.25),
                ]),
            ]
        );

        let placement = match &file.instance(3).unwrap().entity {
            Entity::Simple(record) => record,
            _ => panic!("expected simple entity"),
        };
        assert_eq!(
            placement.parameters,
            vec![
                Parameter::String(String::new()),
                Parameter::Reference(1),
                Parameter::Reference(2),
                Parameter::Omitted,
            ]
        );

        // Forward reference to #5 and a derived parameter '*'.
        let shape = match &file.instance(4).unwrap().entity {
            Entity::Simple(record) => record,
            _ => panic!("expected simple entity"),
        };
        assert_eq!(shape.name, "SHAPE_REPRESENTATION");
        assert_eq!(
            shape.parameters,
            vec![
                Parameter::String(String::new()),
                Parameter::List(vec![Parameter::Reference(3), Parameter::Derived]),
                Parameter::Reference(5),
            ]
        );

        // Complex (multi-type) instance with empty records and an enumeration.
        let complex = match &file.instance(5).unwrap().entity {
            Entity::Complex(records) => records,
            _ => panic!("expected complex entity"),
        };
        assert_eq!(
            complex.iter().map(|record| record.name.as_str()).collect::<Vec<_>>(),
            vec!["LENGTH_UNIT", "NAMED_UNIT", "SI_UNIT"]
        );
        assert!(complex[0].parameters.is_empty());
        assert_eq!(complex[1].parameters, vec![Parameter::Derived]);
        assert_eq!(
            complex[2].parameters,
            vec![
                Parameter::Enumeration("MILLI".into()),
                Parameter::Enumeration("METRE".into()),
            ]
        );

        // Typed parameter with a number inside a simple instance.
        let measure = match &file.instance(7).unwrap().entity {
            Entity::Simple(record) => record,
            _ => panic!("expected simple entity"),
        };
        assert_eq!(
            measure.parameters,
            vec![
                Parameter::Typed {
                    name: "LENGTH_MEASURE".into(),
                    parameters: vec![Parameter::Number(25.4)],
                },
                Parameter::Reference(5),
            ]
        );
    }

    #[test]
    fn parses_all_grammar_constructs() {
        let input = r#"ISO-10303-21;
HEADER;
ENDSEC;
DATA;
#1=EMPTY();
#2 = SIMPLE('it''s', .T., .UNSPECIFIED., 1., .5, +2, -3.5E-2, $, *);
#3 = WRAP((#1,(#2, TYPED(LIST_A(1),LIST_B())),()));
#4 = (
  FIRST()
  SECOND(#3)
  THIRD(.F.,'')
);
ENDSEC;
END-ISO-10303-21;
"#;
        let file = parse_str(input).expect("valid constructs");
        assert_eq!(file.len(), 4);

        let empty = match &file.instance(1).unwrap().entity {
            Entity::Simple(record) => record,
            _ => panic!("expected simple entity"),
        };
        assert_eq!(empty.name, "EMPTY");
        assert!(empty.parameters.is_empty());

        let simple = match &file.instance(2).unwrap().entity {
            Entity::Simple(record) => record,
            _ => panic!("expected simple entity"),
        };
        assert_eq!(
            simple.parameters,
            vec![
                Parameter::String("it's".into()),
                Parameter::Enumeration("T".into()),
                Parameter::Enumeration("UNSPECIFIED".into()),
                Parameter::Number(1.0),
                Parameter::Number(0.5),
                Parameter::Number(2.0),
                Parameter::Number(-0.035),
                Parameter::Omitted,
                Parameter::Derived,
            ]
        );

        let wrap = match &file.instance(3).unwrap().entity {
            Entity::Simple(record) => record,
            _ => panic!("expected simple entity"),
        };
        assert_eq!(wrap.name, "WRAP");
        assert_eq!(
            wrap.parameters,
            vec![Parameter::List(vec![
                Parameter::Reference(1),
                Parameter::List(vec![
                    Parameter::Reference(2),
                    Parameter::Typed {
                        name: "TYPED".into(),
                        parameters: vec![
                            Parameter::Typed {
                                name: "LIST_A".into(),
                                parameters: vec![Parameter::Number(1.0)],
                            },
                            Parameter::Typed {
                                name: "LIST_B".into(),
                                parameters: vec![],
                            },
                        ],
                    },
                ]),
                Parameter::List(vec![]),
            ])]
        );

        let complex = match &file.instance(4).unwrap().entity {
            Entity::Complex(records) => records,
            _ => panic!("expected complex entity"),
        };
        assert_eq!(
            complex.iter().map(|record| record.name.as_str()).collect::<Vec<_>>(),
            vec!["FIRST", "SECOND", "THIRD"]
        );
        assert_eq!(complex[1].parameters, vec![Parameter::Reference(3)]);
        assert_eq!(
            complex[2].parameters,
            vec![
                Parameter::Enumeration("F".into()),
                Parameter::String(String::new()),
            ]
        );
    }

    #[test]
    fn decodes_unicode_product_name_and_string_escapes() {
        let input = r#"ISO-10303-21;
HEADER;
ENDSEC;
DATA;
#1 = PRODUCT('DIN 912 \X2\00C400E9\X0\ \S\D \X\E9 ''quoted'' \\ \X2\D83DDE00\X0\ \X4\0001F680\X0\',#2,$,$);
#2 = PRODUCT_CONTEXT('',#3,$);
#3 = APPLICATION_CONTEXT('mechanical design');
ENDSEC;
END-ISO-10303-21;
"#;
        let file = parse_str(input).expect("valid unicode escapes");
        let product = match &file.instance(1).unwrap().entity {
            Entity::Simple(record) => record,
            _ => panic!("expected simple entity"),
        };
        assert_eq!(
            product.parameters[0],
            Parameter::String("DIN 912 Äé Ä é 'quoted' \\ 😀 🚀".into())
        );
        // Forward references remain ordinary references.
        assert_eq!(product.parameters[1], Parameter::Reference(2));
        assert_eq!(product.parameters[2], Parameter::Omitted);
        assert_eq!(product.parameters[3], Parameter::Omitted);
    }

    #[test]
    fn parses_complex_rational_b_spline_instance() {
        let input = r#"ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('rational B-spline'),'2;1');
FILE_NAME('bspline.step','',(''),(''),'','','');
FILE_SCHEMA(('AP242'));
ENDSEC;
DATA;
#1 = CARTESIAN_POINT('',(0.,0.,0.));
#2 = CARTESIAN_POINT('',(1.,1.,0.));
#3 = CARTESIAN_POINT('',(2.,0.,0.));
#4 = CARTESIAN_POINT('',(3.,1.,0.));
#10 = (
  BOUNDED_CURVE()
  B_SPLINE_CURVE(3,(#1,#2,#3,#4),.UNSPECIFIED.,.F.,.F.)
  B_SPLINE_CURVE_WITH_KNOTS((4,4),(0.,1.),.UNSPECIFIED.)
  CURVE()
  GEOMETRIC_REPRESENTATION_ITEM()
  RATIONAL_B_SPLINE_CURVE((1.,0.7071067811865476,1.,1.))
  REPRESENTATION_ITEM('')
);
ENDSEC;
END-ISO-10303-21;
"#;
        let file = parse_str(input).expect("valid rational b-spline");
        let instance = file.instance(10).expect("instance #10");
        let Entity::Complex(records) = &instance.entity else {
            panic!("expected complex entity");
        };
        let names: Vec<&str> = records.iter().map(|record| record.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "BOUNDED_CURVE",
                "B_SPLINE_CURVE",
                "B_SPLINE_CURVE_WITH_KNOTS",
                "CURVE",
                "GEOMETRIC_REPRESENTATION_ITEM",
                "RATIONAL_B_SPLINE_CURVE",
                "REPRESENTATION_ITEM",
            ]
        );
        assert!(records[0].parameters.is_empty());

        assert_eq!(
            records[1].parameters,
            vec![
                Parameter::Number(3.0),
                Parameter::List(vec![
                    Parameter::Reference(1),
                    Parameter::Reference(2),
                    Parameter::Reference(3),
                    Parameter::Reference(4),
                ]),
                Parameter::Enumeration("UNSPECIFIED".into()),
                Parameter::Enumeration("F".into()),
                Parameter::Enumeration("F".into()),
            ]
        );
        assert_eq!(
            records[2].parameters,
            vec![
                Parameter::List(vec![Parameter::Number(4.0), Parameter::Number(4.0)]),
                Parameter::List(vec![Parameter::Number(0.0), Parameter::Number(1.0)]),
                Parameter::Enumeration("UNSPECIFIED".into()),
            ]
        );
        let Parameter::List(weights) = &records[5].parameters[0] else {
            panic!("expected weight list");
        };
        assert_eq!(weights.len(), 4);
        match (&weights[0], &weights[1], &weights[2], &weights[3]) {
            (
                Parameter::Number(1.0),
                Parameter::Number(middle),
                Parameter::Number(1.0),
                Parameter::Number(1.0),
            ) => assert!((*middle - 0.7071067811865476).abs() < 1e-15),
            other => panic!("unexpected weights: {other:?}"),
        }
        assert_eq!(
            records[6].parameters,
            vec![Parameter::String(String::new())]
        );
    }

    #[test]
    fn parses_a_one_megabyte_data_line() {
        let payload_len = 1_000_000usize;
        let mut input = String::with_capacity(payload_len + 128);
        input.push_str("ISO-10303-21;HEADER;ENDSEC;DATA;\n#1 = LONG_LINE('");
        input.extend(std::iter::repeat_n('x', payload_len));
        input.push_str("');\nENDSEC;END-ISO-10303-21;\n");

        let file = parse_str(&input).expect("one megabyte line");
        let instance = file.instance(1).expect("instance #1");
        assert_eq!(instance.span.line, 2);
        assert!(instance.span.end - instance.span.start > payload_len);
        let Entity::Simple(record) = &instance.entity else {
            panic!("expected simple entity");
        };
        assert_eq!(
            record.parameters,
            vec![Parameter::String("x".repeat(payload_len))]
        );
    }

    #[test]
    fn rejects_truncated_files_and_malformed_syntax() {
        let truncated = "ISO-10303-21;\nHEADER;\nENDSEC;\nDATA;\n#1 = CARTESIAN_POINT('origin',(";
        let error = parse_str(truncated).unwrap_err();
        assert_eq!(error.code, STEP_SYNTAX);
        assert_eq!(error.line, 5);
        assert!(error.column > 1);
        assert!(error.to_string().contains("STEP_SYNTAX"));

        let missing_end = "ISO-10303-21;\nHEADER;\nENDSEC;\nDATA;\n#1 = A();\nENDSEC;\n";
        let error = parse_str(missing_end).unwrap_err();
        assert_eq!(error.code, STEP_SYNTAX);
        assert_eq!(error.line, 7);

        let unterminated_string = file_with_data("#1 = A('abc);");
        let error = parse_str(&unterminated_string).unwrap_err();
        assert_eq!(error.code, STEP_SYNTAX);
        assert_eq!(error.line, 5);
        assert_eq!(error.column, 8);

        let bad_escape = file_with_data(r"#1 = A('\X2\00G1\X0\');");
        assert_eq!(parse_str(&bad_escape).unwrap_err().code, STEP_SYNTAX);

        let missing_semicolon = file_with_data("#1 = A()");
        assert_eq!(parse_str(&missing_semicolon).unwrap_err().code, STEP_SYNTAX);

        let missing_id = file_with_data("= CARTESIAN_POINT('',(0.,0.,0.));");
        let error = parse_str(&missing_id).unwrap_err();
        assert_eq!(error.code, STEP_SYNTAX);
        assert_eq!(error.line, 5);
        assert_eq!(error.column, 1);

        let missing_hash_digits = file_with_data("# = A();");
        let error = parse_str(&missing_hash_digits).unwrap_err();
        assert_eq!(error.code, STEP_SYNTAX);
        assert_eq!(error.line, 5);
        assert_eq!(error.column, 1);

        let bad_enum = file_with_data("#1 = A(.BROKEN);");
        assert_eq!(parse_str(&bad_enum).unwrap_err().code, STEP_SYNTAX);

        let trailing = "ISO-10303-21;HEADER;ENDSEC;DATA;ENDSEC;END-ISO-10303-21; garbage";
        let error = parse_str(trailing).unwrap_err();
        assert_eq!(error.code, STEP_SYNTAX);
    }

    #[test]
    fn rejects_empty_and_non_part21_input() {
        let error = parse_str("").unwrap_err();
        assert_eq!(error.code, STEP_SYNTAX);
        assert_eq!((error.line, error.column), (1, 1));

        let error = parse_str("solid part\nendsolid part\n").unwrap_err();
        assert_eq!(error.code, STEP_SYNTAX);
    }

    #[test]
    fn detects_dangling_references() {
        let input = file_with_data("#1 = A(#9);\n#2 = B(#1);");
        let error = parse_str(&input).unwrap_err();
        assert_eq!(error.code, STEP_DANGLING_REFERENCE);
        assert_eq!(error.line, 5);
        assert_eq!(error.column, 8);
        assert!(error.message.contains("#9"));
    }

    #[test]
    fn detects_reference_cycles_including_self_cycles() {
        let input = file_with_data("#1 = A(#2);\n#2 = B(#3);\n#3 = C(#1);");
        let error = parse_str(&input).unwrap_err();
        assert_eq!(error.code, STEP_REFERENCE_CYCLE);
        assert_eq!(error.line, 7);
        assert_eq!(error.column, 8);

        let self_cycle = file_with_data("#1 = A(#1);");
        let error = parse_str(&self_cycle).unwrap_err();
        assert_eq!(error.code, STEP_REFERENCE_CYCLE);
        assert_eq!(error.line, 5);
        assert_eq!(error.column, 8);

        // Nested references inside typed parameters and lists are graph edges.
        let nested = file_with_data("#1 = A(LIST(TYPED(#2)));\n#2 = B((#1));");
        assert_eq!(parse_str(&nested).unwrap_err().code, STEP_REFERENCE_CYCLE);
    }

    #[test]
    fn enforces_reference_depth_limit() {
        let input = file_with_data("#1 = A(#2);\n#2 = B(#3);\n#3 = C();");
        let limits = Limits {
            max_reference_depth: 1,
            ..Limits::default()
        };
        let error = parse_with_limits(input.as_bytes(), limits).unwrap_err();
        assert_eq!(error.code, STEP_REFERENCE_DEPTH);
        assert_eq!(error.line, 5);
        assert_eq!(error.column, 8);

        let limits = Limits {
            max_reference_depth: 2,
            ..Limits::default()
        };
        assert!(parse_with_limits(input.as_bytes(), limits).is_ok());
    }

    #[test]
    fn enforces_instance_count_and_file_size_limits() {
        let input = file_with_data("#1 = A();\n#2 = B();");
        let limits = Limits {
            max_instances: 1,
            ..Limits::default()
        };
        let error = parse_with_limits(input.as_bytes(), limits).unwrap_err();
        assert_eq!(error.code, STEP_TOO_MANY_INSTANCES);
        assert_eq!(error.line, 6);
        assert_eq!(error.column, 1);

        let limits = Limits {
            max_file_bytes: input.len() - 1,
            ..Limits::default()
        };
        let error = parse_with_limits(input.as_bytes(), limits).unwrap_err();
        assert_eq!(error.code, STEP_FILE_TOO_LARGE);
        assert_eq!((error.line, error.column), (1, 1));

        let limits = Limits {
            max_file_bytes: input.len(),
            ..Limits::default()
        };
        assert!(parse_with_limits(input.as_bytes(), limits).is_ok());
    }

    #[test]
    fn streaming_reader_enforces_file_size_limit() {
        let input = file_with_data("#1 = A();");
        let limits = Limits {
            max_file_bytes: input.len() - 1,
            ..Limits::default()
        };
        let error = parse_reader_with_limits(input.as_bytes(), limits).unwrap_err();
        assert_eq!(error.code, STEP_FILE_TOO_LARGE);
    }

    #[test]
    fn rejects_duplicate_instance_ids() {
        let input = file_with_data("#1 = A();\n#1 = B();");
        let error = parse_str(&input).unwrap_err();
        assert_eq!(error.code, STEP_SYNTAX);
        assert_eq!(error.line, 6);
        assert_eq!(error.column, 1);
        assert!(error.message.contains("duplicate"));
    }

    #[test]
    fn rejects_excessive_parameter_nesting_without_panicking() {
        let depth = MAX_NESTING_DEPTH + 10;
        let mut data = String::from("#1 = A(");
        for _ in 0..depth {
            data.push('(');
        }
        for _ in 0..depth {
            data.push(')');
        }
        data.push_str(");");
        let input = file_with_data(&data);
        let error = parse_str(&input).unwrap_err();
        assert_eq!(error.code, STEP_SYNTAX);
    }

    #[test]
    fn accepts_comments_whitespace_and_case_insensitive_keywords() {
        let input = "iso-10303-21; /* header */\nheader;\nfile_description(('x'),'2;1');\nendsec;\ndata;\n#1 = cartesian_point( '', ( 0., 1. , 2. ) ) ; /* trailing */\nendsec;\nend-iso-10303-21;\n";
        let file = parse_str(input).expect("lowercase keywords and comments");
        let Entity::Simple(record) = &file.instance(1).unwrap().entity else {
            panic!("expected simple entity");
        };
        assert_eq!(record.name, "CARTESIAN_POINT");
        assert_eq!(
            record.parameters[1],
            Parameter::List(vec![
                Parameter::Number(0.0),
                Parameter::Number(1.0),
                Parameter::Number(2.0),
            ])
        );
    }

    #[test]
    fn parse_error_display_has_code_line_and_column() {
        let error = ParseError::new(STEP_SYNTAX, 12, 34, "bad token");
        assert_eq!(error.code, "STEP_SYNTAX");
        assert_eq!(error.line, 12);
        assert_eq!(error.column, 34);
        let text = error.to_string();
        assert!(text.contains("STEP_SYNTAX"));
        assert!(text.contains("line 12"));
        assert!(text.contains("column 34"));
        assert!(text.contains("bad token"));
    }
}
