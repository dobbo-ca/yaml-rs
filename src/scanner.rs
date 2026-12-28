//! Tokenizer: a port of PyYAML's `Reader` + `Scanner` (YAML 1.1).

use crate::error::{Error, ErrorKind, Mark, Res, repr};
use crate::simd::ByteSet;
use std::borrow::Cow;
use std::cell::Cell;
use std::collections::VecDeque;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum T {
    StreamStart,
    StreamEnd,
    Directive,
    DocStart,
    DocEnd,
    BlockSeqStart,
    BlockMapStart,
    BlockEnd,
    FlowSeqStart,
    FlowMapStart,
    FlowSeqEnd,
    FlowMapEnd,
    Key,
    Value,
    BlockEntry,
    FlowEntry,
    Alias,
    Anchor,
    Tag,
    Scalar,
}

impl T {
    pub fn id(self) -> &'static str {
        match self {
            T::StreamStart => "<stream start>",
            T::StreamEnd => "<stream end>",
            T::Directive => "<directive>",
            T::DocStart => "<document start>",
            T::DocEnd => "<document end>",
            T::BlockSeqStart => "<block sequence start>",
            T::BlockMapStart => "<block mapping start>",
            T::BlockEnd => "<block end>",
            T::FlowSeqStart => "[",
            T::FlowMapStart => "{",
            T::FlowSeqEnd => "]",
            T::FlowMapEnd => "}",
            T::Key => "?",
            T::Value => ":",
            T::BlockEntry => "-",
            T::FlowEntry => ",",
            T::Alias => "<alias>",
            T::Anchor => "<anchor>",
            T::Tag => "<tag>",
            T::Scalar => "<scalar>",
        }
    }
}

/// Presentation style of a scalar, as PyYAML's `ScalarNode.style` (`None`, `'`, `"`, `|`, `>`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ScalarStyle {
    Plain,
    SingleQuoted,
    DoubleQuoted,
    Literal,
    Folded,
}

pub(crate) enum Payload {
    None,
    /// Anchor or alias name.
    Text(String),
    Tag {
        handle: Option<String>,
        suffix: String,
    },
    /// `%YAML major minor` (`a`, `b` = digits) or `%TAG handle prefix`; other names carry empty strings.
    Directive {
        name: String,
        a: String,
        b: String,
    },
    Scalar {
        value: String,
        plain: bool,
        style: ScalarStyle,
    },
}

pub(crate) struct Token {
    pub t: T,
    pub start: Mark,
    pub end: Mark,
    pub p: Payload,
}

struct SimpleKey {
    level: i32,
    token_number: usize,
    required: bool,
    index: usize,
    line: usize,
    mark: Mark,
}

pub(crate) struct Scanner {
    text: String,
    /// Whole input is ASCII: byte offsets equal char offsets.
    ascii: bool,
    /// No NEL, LS or PS in the input, so every byte the hot loops stop at is ASCII and they can
    /// search UTF-8 bytes directly.
    byte_scan: bool,
    /// Byte offset of the cursor into `text`.
    pointer: usize,
    /// Non-ASCII `peek` memo: `(pointer, k, byte offset of char k from pointer)`.
    peek_memo: Cell<(usize, usize, usize)>,
    index: usize,
    line: usize,
    column: usize,
    done: bool,
    flow_level: i32,
    tokens: VecDeque<Token>,
    tokens_taken: usize,
    /// `tokens[0]` is final. The composer peeks each token several times; only the first peek
    /// needs the fetch and stale-key checks, as nothing moves until the token is taken.
    head_ready: bool,
    indent: i64,
    indents: Vec<i64>,
    allow_simple_key: bool,
    keys: Vec<SimpleKey>,
}

// `byte_scan` stop sets for the vector search, mirroring the char predicates beside each use.
static BREAKS: ByteSet = ByteSet::new(b"\r\n");
static PLAIN_BLOCK: ByteSet = ByteSet::new(b" \t\r\n:");
static PLAIN_FLOW: ByteSet = ByteSet::new(b" \t\r\n:,?[]{}");
static FLOW_TEXT: ByteSet = ByteSet::new(b" \t\r\n'\"\\");

fn is_breakz(c: char) -> bool {
    matches!(c, '\0' | '\r' | '\n' | '\u{85}' | '\u{2028}' | '\u{2029}')
}
fn is_blankz(c: char) -> bool {
    c == ' ' || c == '\t' || is_breakz(c)
}
fn is_spacez(c: char) -> bool {
    c == ' ' || is_breakz(c)
}
fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '-' || c == '_'
}

fn reader_error(text: &str, at: usize, c: char) -> Box<Error> {
    let (mut line, mut column) = (0, 0);
    let mut next = text.chars().skip(1);
    for ch in text.chars().take(at) {
        let after = next.next();
        if matches!(ch, '\n' | '\u{85}' | '\u{2028}' | '\u{2029}')
            || (ch == '\r' && after != Some('\n'))
        {
            line += 1;
            column = 0;
        } else if ch != '\u{feff}' {
            column += 1;
        }
    }
    Box::new(Error::new(
        ErrorKind::Reader,
        None,
        None,
        format!(
            "unacceptable character #x{:04x}: special characters are not allowed",
            c as u32
        ),
        Some(Mark {
            index: at,
            line,
            column,
        }),
    ))
}

/// Whether UTF-8 text may hold an unprintable char, NEL, LS or PS: an unprintable ASCII byte,
/// or the leading bytes of U+0080..U+009F, U+2028, U+2029, U+FFFE or U+FFFF.
fn may_be_special(b: &[u8]) -> bool {
    let control = b.iter().fold(false, |f, &a| {
        f | (a < 0x20) & (a != b'\t') & (a != b'\n') & (a != b'\r') | (a == 0x7f)
    });
    let pairs = b.iter().zip(b.iter().skip(1)).fold(false, |f, (&a, &c)| {
        f | (a == 0xc2) & (c < 0xa0) | (a == 0xef) & (c == 0xbf)
    });
    let breaks = b
        .iter()
        .zip(b.iter().skip(1))
        .zip(b.iter().skip(2))
        .fold(false, |f, ((&a, &c), &d)| {
            f | (a == 0xe2) & (c == 0x80) & (d & 0xfe == 0xa8)
        });
    control | pairs | breaks
}

/// Rejects unprintable chars; `Ok(true)` if the input also has no NEL, LS or PS.
fn check_printable(text: &str, ascii: bool) -> Res<bool> {
    // ASCII fast path: only the C0 controls other than \t \n \r, and DEL, are rejected.
    // A fold without early exit, so the compiler can vectorize it.
    if ascii
        && !text.as_bytes().iter().fold(false, |f, &a| {
            f | (a < 0x20) & (a != b'\t') & (a != b'\n') & (a != b'\r') | (a == 0x7f)
        })
    {
        return Ok(true);
    }
    // Vectorizable pre-check for non-ASCII input: no unprintable char, NEL, LS or PS.
    if !ascii && !may_be_special(text.as_bytes()) {
        return Ok(true);
    }
    let mut byte_scan = true;
    for (i, c) in text.chars().enumerate() {
        let ok = matches!(c, '\t' | '\n' | '\r' | '\u{20}'..='\u{7e}' | '\u{85}' | '\u{a0}'..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..='\u{10ffff}');
        if !ok {
            return Err(reader_error(text, i, c));
        }
        byte_scan &= !matches!(c, '\u{85}' | '\u{2028}' | '\u{2029}');
    }
    Ok(byte_scan)
}

impl Scanner {
    pub fn new(text: &str) -> Res<Scanner> {
        let ascii = text.is_ascii();
        let byte_scan = check_printable(text, ascii)?;
        let mut s = Scanner {
            text: text.to_owned(),
            ascii,
            byte_scan,
            pointer: 0,
            peek_memo: Cell::new((0, 0, 0)),
            index: 0,
            line: 0,
            column: 0,
            done: false,
            flow_level: 0,
            tokens: VecDeque::new(),
            tokens_taken: 0,
            head_ready: false,
            indent: -1,
            indents: Vec::new(),
            allow_simple_key: true,
            keys: Vec::new(),
        };
        let m = s.mark();
        s.push(T::StreamStart, m, m);
        Ok(s)
    }

    // ---- reader ----

    /// The `k`-th char ahead of the cursor (`'\0'` past the end).
    #[inline]
    fn peek(&self, k: usize) -> char {
        if self.ascii {
            return self
                .text
                .as_bytes()
                .get(self.pointer + k)
                .map_or('\0', |&b| b as char);
        }
        // While the chars up to the `k`-th are ASCII, byte `k` is char `k`.
        if k < 4
            && let Some(b) = self.text.as_bytes().get(self.pointer..=self.pointer + k)
            && b.is_ascii()
        {
            return b[k] as char;
        }
        // Sequential `peek(len)` loops stay linear: resume from the last offset.
        let (p, mut ck, mut off) = self.peek_memo.get();
        if p != self.pointer || ck > k {
            (ck, off) = (0, 0);
        }
        let rest = &self.text[self.pointer..];
        let mut it = rest[off..].chars();
        while ck < k {
            match it.next() {
                Some(c) => off += c.len_utf8(),
                None => return '\0',
            }
            ck += 1;
        }
        self.peek_memo.set((self.pointer, ck, off));
        it.next().unwrap_or('\0')
    }

    /// The next `n` bytes (fewer at the end of the input). `n` is a [`span`](Self::span) or
    /// [`plain_run`](Self::plain_run) length, or a count of ASCII chars.
    fn prefix(&self, n: usize) -> &str {
        let rest = &self.text[self.pointer..];
        &rest[..n.min(rest.len())]
    }

    /// Length in bytes of the run from the cursor while `f` holds; `f('\0')` must be false.
    fn span(&self, f: impl Fn(char) -> bool) -> usize {
        if self.ascii {
            let b = &self.text.as_bytes()[self.pointer..];
            return b.iter().position(|&c| !f(c as char)).unwrap_or(b.len());
        }
        let rest = &self.text[self.pointer..];
        rest.char_indices()
            .find(|&(_, c)| !f(c))
            .map_or(rest.len(), |(i, _)| i)
    }

    /// Like [`span`](Self::span), where `f(c)` is `!set.contains(c)` for ASCII `c` and true for
    /// every other `c` but NEL, LS and PS.
    fn span_to(&self, set: &ByteSet, f: impl Fn(char) -> bool) -> usize {
        if self.byte_scan {
            return set.find(&self.text.as_bytes()[self.pointer..]);
        }
        self.span(f)
    }

    /// `forward` over `n` bytes known to contain no line break.
    fn skip(&mut self, n: usize) {
        if self.ascii {
            self.pointer += n;
            self.index += n;
            self.column += n;
        } else {
            self.skip_utf8(n);
        }
    }

    /// Out of line: inlined into the hot loops it slows ASCII input down.
    #[inline(never)]
    fn skip_utf8(&mut self, n: usize) {
        let run = self.prefix(n);
        // Runs are mostly short words: count char starts inline.
        let chars = run.bytes().filter(|&b| b & 0xc0 != 0x80).count();
        let feff = if chars == n {
            0
        } else {
            run.matches('\u{feff}').count()
        };
        self.pointer += n;
        self.index += chars;
        self.column += chars - feff;
    }

    fn forward(&mut self, n: usize) {
        for _ in 0..n {
            let ch = self.peek(0);
            self.pointer += ch.len_utf8();
            self.index += 1;
            if matches!(ch, '\n' | '\u{85}' | '\u{2028}' | '\u{2029}')
                || (ch == '\r' && self.peek(0) != '\n')
            {
                self.line += 1;
                self.column = 0;
            } else if ch != '\u{feff}' {
                self.column += 1;
            }
        }
    }

    fn mark(&self) -> Mark {
        Mark {
            index: self.index,
            line: self.line,
            column: self.column,
        }
    }

    fn err(&self, ctx: Option<&str>, cm: Option<Mark>, problem: impl Into<String>) -> Box<Error> {
        Box::new(Error::new(
            ErrorKind::Scanner,
            ctx,
            cm,
            problem,
            Some(self.mark()),
        ))
    }

    fn push(&mut self, t: T, start: Mark, end: Mark) {
        self.tokens.push_back(Token {
            t,
            start,
            end,
            p: Payload::None,
        });
    }

    // ---- token queue ----

    #[inline]
    pub fn peek_token(&mut self) -> Res<&Token> {
        if !self.head_ready {
            self.fill_head()?;
        }
        Ok(&self.tokens[0])
    }

    pub fn get_token(&mut self) -> Res<Token> {
        if !self.head_ready {
            self.fill_head()?;
        }
        self.head_ready = false;
        self.tokens_taken += 1;
        Ok(self.tokens.pop_front().expect("token queued"))
    }

    fn fill_head(&mut self) -> Res<()> {
        while self.need_more_tokens()? {
            self.fetch_more_tokens()?;
        }
        self.head_ready = true;
        Ok(())
    }

    fn need_more_tokens(&mut self) -> Res<bool> {
        if self.done {
            return Ok(false);
        }
        if self.tokens.is_empty() {
            return Ok(true);
        }
        self.stale_possible_simple_keys()?;
        // `keys` is ordered by token number (pushed as tokens are queued), so the oldest is first.
        Ok(self.keys.first().map(|k| k.token_number) == Some(self.tokens_taken))
    }

    fn fetch_more_tokens(&mut self) -> Res<()> {
        self.scan_to_next_token();
        self.stale_possible_simple_keys()?;
        self.unwind_indent(self.column as i64);
        let ch = self.peek(0);
        match ch {
            '\0' => return self.fetch_stream_end(),
            '%' if self.column == 0 => return self.fetch_directive(),
            '-' if self.check_document_indicator('-') => {
                return self.fetch_document_indicator(T::DocStart);
            }
            '.' if self.check_document_indicator('.') => {
                return self.fetch_document_indicator(T::DocEnd);
            }
            '[' => return self.fetch_flow_collection_start(T::FlowSeqStart),
            '{' => return self.fetch_flow_collection_start(T::FlowMapStart),
            ']' => return self.fetch_flow_collection_end(T::FlowSeqEnd),
            '}' => return self.fetch_flow_collection_end(T::FlowMapEnd),
            ',' => return self.fetch_flow_entry(),
            '-' if is_blankz(self.peek(1)) => return self.fetch_block_entry(),
            '?' if self.flow_level > 0 || is_blankz(self.peek(1)) => return self.fetch_key(),
            ':' if self.flow_level > 0 || is_blankz(self.peek(1)) => return self.fetch_value(),
            '*' => return self.fetch_anchor(true),
            '&' => return self.fetch_anchor(false),
            '!' => return self.fetch_tag(),
            '|' if self.flow_level == 0 => return self.fetch_block_scalar(false),
            '>' if self.flow_level == 0 => return self.fetch_block_scalar(true),
            '\'' => return self.fetch_flow_scalar(false),
            '"' => return self.fetch_flow_scalar(true),
            _ => {}
        }
        if self.check_plain() {
            return self.fetch_plain();
        }
        Err(self.err(
            Some("while scanning for the next token"),
            None,
            format!("found character {} that cannot start any token", repr(ch)),
        ))
    }

    // ---- simple keys ----

    fn stale_possible_simple_keys(&mut self) -> Res<()> {
        let (line, index) = (self.line, self.index);
        let mut i = 0;
        while i < self.keys.len() {
            let k = &self.keys[i];
            if k.line != line || index - k.index > 1024 {
                if k.required {
                    return Err(self.err(
                        Some("while scanning a simple key"),
                        Some(k.mark),
                        "could not find expected ':'",
                    ));
                }
                self.keys.remove(i);
            } else {
                i += 1;
            }
        }
        Ok(())
    }

    fn save_possible_simple_key(&mut self) -> Res<()> {
        let required = self.flow_level == 0 && self.indent == self.column as i64;
        if self.allow_simple_key {
            self.remove_possible_simple_key()?;
            self.keys.push(SimpleKey {
                level: self.flow_level,
                token_number: self.tokens_taken + self.tokens.len(),
                required,
                index: self.index,
                line: self.line,
                mark: self.mark(),
            });
        }
        Ok(())
    }

    fn remove_possible_simple_key(&mut self) -> Res<()> {
        if let Some(pos) = self.keys.iter().position(|k| k.level == self.flow_level) {
            let k = &self.keys[pos];
            if k.required {
                return Err(self.err(
                    Some("while scanning a simple key"),
                    Some(k.mark),
                    "could not find expected ':'",
                ));
            }
            self.keys.remove(pos);
        }
        Ok(())
    }

    // ---- indentation ----

    fn unwind_indent(&mut self, column: i64) {
        if self.flow_level > 0 {
            return;
        }
        while self.indent > column {
            let m = self.mark();
            self.indent = self.indents.pop().expect("indent stack");
            self.push(T::BlockEnd, m, m);
        }
    }

    fn add_indent(&mut self, column: i64) -> bool {
        if self.indent < column {
            self.indents.push(self.indent);
            self.indent = column;
            true
        } else {
            false
        }
    }

    // ---- fetchers ----

    fn fetch_stream_end(&mut self) -> Res<()> {
        self.unwind_indent(-1);
        self.remove_possible_simple_key()?;
        self.allow_simple_key = false;
        self.keys.clear();
        let m = self.mark();
        self.push(T::StreamEnd, m, m);
        self.done = true;
        Ok(())
    }

    fn fetch_directive(&mut self) -> Res<()> {
        self.unwind_indent(-1);
        self.remove_possible_simple_key()?;
        self.allow_simple_key = false;
        let t = self.scan_directive()?;
        self.tokens.push_back(t);
        Ok(())
    }

    fn fetch_document_indicator(&mut self, t: T) -> Res<()> {
        self.unwind_indent(-1);
        self.remove_possible_simple_key()?;
        self.allow_simple_key = false;
        let s = self.mark();
        self.forward(3);
        let e = self.mark();
        self.push(t, s, e);
        Ok(())
    }

    fn fetch_flow_collection_start(&mut self, t: T) -> Res<()> {
        self.save_possible_simple_key()?;
        self.flow_level += 1;
        self.allow_simple_key = true;
        let s = self.mark();
        self.forward(1);
        let e = self.mark();
        self.push(t, s, e);
        Ok(())
    }

    fn fetch_flow_collection_end(&mut self, t: T) -> Res<()> {
        self.remove_possible_simple_key()?;
        self.flow_level -= 1;
        self.allow_simple_key = false;
        let s = self.mark();
        self.forward(1);
        let e = self.mark();
        self.push(t, s, e);
        Ok(())
    }

    fn fetch_flow_entry(&mut self) -> Res<()> {
        self.allow_simple_key = true;
        self.remove_possible_simple_key()?;
        let s = self.mark();
        self.forward(1);
        let e = self.mark();
        self.push(T::FlowEntry, s, e);
        Ok(())
    }

    fn fetch_block_entry(&mut self) -> Res<()> {
        if self.flow_level == 0 {
            if !self.allow_simple_key {
                return Err(self.err(None, None, "sequence entries are not allowed here"));
            }
            if self.add_indent(self.column as i64) {
                let m = self.mark();
                self.push(T::BlockSeqStart, m, m);
            }
        }
        self.allow_simple_key = true;
        self.remove_possible_simple_key()?;
        let s = self.mark();
        self.forward(1);
        let e = self.mark();
        self.push(T::BlockEntry, s, e);
        Ok(())
    }

    fn fetch_key(&mut self) -> Res<()> {
        if self.flow_level == 0 {
            if !self.allow_simple_key {
                return Err(self.err(None, None, "mapping keys are not allowed here"));
            }
            if self.add_indent(self.column as i64) {
                let m = self.mark();
                self.push(T::BlockMapStart, m, m);
            }
        }
        self.allow_simple_key = self.flow_level == 0;
        self.remove_possible_simple_key()?;
        let s = self.mark();
        self.forward(1);
        let e = self.mark();
        self.push(T::Key, s, e);
        Ok(())
    }

    fn fetch_value(&mut self) -> Res<()> {
        if let Some(pos) = self.keys.iter().position(|k| k.level == self.flow_level) {
            let key = self.keys.remove(pos);
            let at = key.token_number - self.tokens_taken;
            self.tokens.insert(
                at,
                Token {
                    t: T::Key,
                    start: key.mark,
                    end: key.mark,
                    p: Payload::None,
                },
            );
            if self.flow_level == 0 && self.add_indent(key.mark.column as i64) {
                self.tokens.insert(
                    at,
                    Token {
                        t: T::BlockMapStart,
                        start: key.mark,
                        end: key.mark,
                        p: Payload::None,
                    },
                );
            }
            self.allow_simple_key = false;
        } else {
            if self.flow_level == 0 {
                if !self.allow_simple_key {
                    return Err(self.err(None, None, "mapping values are not allowed here"));
                }
                if self.add_indent(self.column as i64) {
                    let m = self.mark();
                    self.push(T::BlockMapStart, m, m);
                }
            }
            self.allow_simple_key = self.flow_level == 0;
            self.remove_possible_simple_key()?;
        }
        let s = self.mark();
        self.forward(1);
        let e = self.mark();
        self.push(T::Value, s, e);
        Ok(())
    }

    fn fetch_anchor(&mut self, alias: bool) -> Res<()> {
        self.save_possible_simple_key()?;
        self.allow_simple_key = false;
        let t = self.scan_anchor(alias)?;
        self.tokens.push_back(t);
        Ok(())
    }

    fn fetch_tag(&mut self) -> Res<()> {
        self.save_possible_simple_key()?;
        self.allow_simple_key = false;
        let t = self.scan_tag()?;
        self.tokens.push_back(t);
        Ok(())
    }

    fn fetch_block_scalar(&mut self, folded: bool) -> Res<()> {
        self.allow_simple_key = true;
        self.remove_possible_simple_key()?;
        let t = self.scan_block_scalar(folded)?;
        self.tokens.push_back(t);
        Ok(())
    }

    fn fetch_flow_scalar(&mut self, double: bool) -> Res<()> {
        self.save_possible_simple_key()?;
        self.allow_simple_key = false;
        let t = self.scan_flow_scalar(double)?;
        self.tokens.push_back(t);
        Ok(())
    }

    fn fetch_plain(&mut self) -> Res<()> {
        self.save_possible_simple_key()?;
        self.allow_simple_key = false;
        let t = self.scan_plain()?;
        self.tokens.push_back(t);
        Ok(())
    }

    // ---- checkers ----

    fn check_document_indicator(&self, c: char) -> bool {
        self.column == 0
            && self.peek(0) == c
            && self.peek(1) == c
            && self.peek(2) == c
            && is_blankz(self.peek(3))
    }

    fn check_plain(&self) -> bool {
        let ch = self.peek(0);
        !(is_blankz(ch)
            || matches!(
                ch,
                '-' | '?'
                    | ':'
                    | ','
                    | '['
                    | ']'
                    | '{'
                    | '}'
                    | '#'
                    | '&'
                    | '*'
                    | '!'
                    | '|'
                    | '>'
                    | '\''
                    | '"'
                    | '%'
                    | '@'
                    | '`'
            ))
            || (!is_blankz(self.peek(1))
                && (ch == '-' || (self.flow_level == 0 && (ch == '?' || ch == ':'))))
    }

    // ---- scanners ----

    fn scan_to_next_token(&mut self) {
        if self.index == 0 && self.peek(0) == '\u{feff}' {
            self.forward(1);
        }
        loop {
            let n = self.span(|c| c == ' ');
            self.skip(n);
            if self.peek(0) == '#' {
                let n = self.span_to(&BREAKS, |c| !is_breakz(c));
                self.skip(n);
            }
            if !self.scan_line_break().is_empty() {
                if self.flow_level == 0 {
                    self.allow_simple_key = true;
                }
            } else {
                break;
            }
        }
    }

    fn scan_line_break(&mut self) -> &'static str {
        match self.peek(0) {
            '\r' | '\n' | '\u{85}' => {
                if self.peek(0) == '\r' && self.peek(1) == '\n' {
                    self.forward(2);
                } else {
                    self.forward(1);
                }
                "\n"
            }
            c @ ('\u{2028}' | '\u{2029}') => {
                self.forward(1);
                if c == '\u{2028}' {
                    "\u{2028}"
                } else {
                    "\u{2029}"
                }
            }
            _ => "",
        }
    }

    fn scan_directive(&mut self) -> Res<Token> {
        let start = self.mark();
        self.forward(1);
        let name = self.scan_directive_name(start)?;
        let (mut a, mut b) = (String::new(), String::new());
        let end;
        if name == "YAML" {
            while self.peek(0) == ' ' {
                self.forward(1);
            }
            a = self.scan_yaml_directive_number(start)?;
            if self.peek(0) != '.' {
                return Err(self.err(
                    Some("while scanning a directive"),
                    Some(start),
                    format!("expected a digit or '.', but found {}", repr(self.peek(0))),
                ));
            }
            self.forward(1);
            b = self.scan_yaml_directive_number(start)?;
            if !is_spacez(self.peek(0)) {
                return Err(self.err(
                    Some("while scanning a directive"),
                    Some(start),
                    format!("expected a digit or ' ', but found {}", repr(self.peek(0))),
                ));
            }
            end = self.mark();
        } else if name == "TAG" {
            while self.peek(0) == ' ' {
                self.forward(1);
            }
            a = self.scan_tag_handle("directive", start)?;
            if self.peek(0) != ' ' {
                return Err(self.err(
                    Some("while scanning a directive"),
                    Some(start),
                    format!("expected ' ', but found {}", repr(self.peek(0))),
                ));
            }
            while self.peek(0) == ' ' {
                self.forward(1);
            }
            b = self.scan_tag_uri("directive", start)?;
            if !is_spacez(self.peek(0)) {
                return Err(self.err(
                    Some("while scanning a directive"),
                    Some(start),
                    format!("expected ' ', but found {}", repr(self.peek(0))),
                ));
            }
            end = self.mark();
        } else {
            end = self.mark();
            while !is_breakz(self.peek(0)) {
                self.forward(1);
            }
        }
        // scan_directive_ignored_line
        while self.peek(0) == ' ' {
            self.forward(1);
        }
        if self.peek(0) == '#' {
            while !is_breakz(self.peek(0)) {
                self.forward(1);
            }
        }
        if !is_breakz(self.peek(0)) {
            return Err(self.err(
                Some("while scanning a directive"),
                Some(start),
                format!(
                    "expected a comment or a line break, but found {}",
                    repr(self.peek(0))
                ),
            ));
        }
        self.scan_line_break();
        Ok(Token {
            t: T::Directive,
            start,
            end,
            p: Payload::Directive { name, a, b },
        })
    }

    fn scan_directive_name(&mut self, start: Mark) -> Res<String> {
        let mut len = 0;
        while is_word(self.peek(len)) {
            len += 1;
        }
        if len == 0 {
            return Err(self.err(
                Some("while scanning a directive"),
                Some(start),
                format!(
                    "expected alphabetic or numeric character, but found {}",
                    repr(self.peek(0))
                ),
            ));
        }
        let v = self.prefix(len).to_owned();
        self.forward(len);
        if !is_spacez(self.peek(0)) {
            return Err(self.err(
                Some("while scanning a directive"),
                Some(start),
                format!(
                    "expected alphabetic or numeric character, but found {}",
                    repr(self.peek(0))
                ),
            ));
        }
        Ok(v)
    }

    fn scan_yaml_directive_number(&mut self, start: Mark) -> Res<String> {
        if !self.peek(0).is_ascii_digit() {
            return Err(self.err(
                Some("while scanning a directive"),
                Some(start),
                format!("expected a digit, but found {}", repr(self.peek(0))),
            ));
        }
        let mut len = 0;
        while self.peek(len).is_ascii_digit() {
            len += 1;
        }
        let v = self.prefix(len).to_owned();
        self.forward(len);
        Ok(v)
    }

    fn scan_anchor(&mut self, alias: bool) -> Res<Token> {
        let start = self.mark();
        let name = if alias { "alias" } else { "anchor" };
        self.forward(1);
        let mut len = 0;
        while is_word(self.peek(len)) {
            len += 1;
        }
        let ctx = format!("while scanning an {name}");
        if len == 0 {
            return Err(self.err(
                Some(&ctx),
                Some(start),
                format!(
                    "expected alphabetic or numeric character, but found {}",
                    repr(self.peek(0))
                ),
            ));
        }
        let value = self.prefix(len).to_owned();
        self.forward(len);
        let ch = self.peek(0);
        if !(is_blankz(ch) || "?:,]}%@`".contains(ch)) {
            return Err(self.err(
                Some(&ctx),
                Some(start),
                format!(
                    "expected alphabetic or numeric character, but found {}",
                    repr(ch)
                ),
            ));
        }
        let t = if alias { T::Alias } else { T::Anchor };
        Ok(Token {
            t,
            start,
            end: self.mark(),
            p: Payload::Text(value),
        })
    }

    fn scan_tag(&mut self) -> Res<Token> {
        let start = self.mark();
        let mut ch = self.peek(1);
        let handle;
        let suffix;
        if ch == '<' {
            handle = None;
            self.forward(2);
            suffix = self.scan_tag_uri("tag", start)?;
            if self.peek(0) != '>' {
                return Err(self.err(
                    Some("while parsing a tag"),
                    Some(start),
                    format!("expected '>', but found {}", repr(self.peek(0))),
                ));
            }
            self.forward(1);
        } else if is_blankz(ch) {
            handle = None;
            suffix = "!".to_string();
            self.forward(1);
        } else {
            let mut len = 1;
            let mut use_handle = false;
            while !is_spacez(ch) {
                if ch == '!' {
                    use_handle = true;
                    break;
                }
                len += 1;
                ch = self.peek(len);
            }
            if use_handle {
                handle = Some(self.scan_tag_handle("tag", start)?);
            } else {
                handle = Some("!".to_string());
                self.forward(1);
            }
            suffix = self.scan_tag_uri("tag", start)?;
        }
        if !is_spacez(self.peek(0)) {
            return Err(self.err(
                Some("while scanning a tag"),
                Some(start),
                format!("expected ' ', but found {}", repr(self.peek(0))),
            ));
        }
        Ok(Token {
            t: T::Tag,
            start,
            end: self.mark(),
            p: Payload::Tag { handle, suffix },
        })
    }

    fn scan_tag_handle(&mut self, name: &str, start: Mark) -> Res<String> {
        let ctx = format!("while scanning a {name}");
        if self.peek(0) != '!' {
            return Err(self.err(
                Some(&ctx),
                Some(start),
                format!("expected '!', but found {}", repr(self.peek(0))),
            ));
        }
        let mut len = 1;
        if self.peek(1) != ' ' {
            while is_word(self.peek(len)) {
                len += 1;
            }
            if self.peek(len) != '!' {
                self.forward(len);
                return Err(self.err(
                    Some(&ctx),
                    Some(start),
                    format!("expected '!', but found {}", repr(self.peek(0))),
                ));
            }
            len += 1;
        }
        let v = self.prefix(len).to_owned();
        self.forward(len);
        Ok(v)
    }

    fn scan_tag_uri(&mut self, name: &str, start: Mark) -> Res<String> {
        let mut out = String::new();
        let mut len = 0;
        let mut ch = self.peek(0);
        while ch.is_ascii_alphanumeric() || "-;/?:@&=+$,_.!~*'()[]%".contains(ch) {
            if ch == '%' {
                out.push_str(self.prefix(len));
                self.forward(len);
                len = 0;
                out.push_str(&self.scan_uri_escapes(name, start)?);
            } else {
                len += 1;
            }
            ch = self.peek(len);
        }
        if len > 0 {
            out.push_str(self.prefix(len));
            self.forward(len);
        }
        if out.is_empty() {
            return Err(self.err(
                Some(&format!("while parsing a {name}")),
                Some(start),
                format!("expected URI, but found {}", repr(self.peek(0))),
            ));
        }
        Ok(out)
    }

    fn scan_uri_escapes(&mut self, name: &str, start: Mark) -> Res<String> {
        let ctx = format!("while scanning a {name}");
        let mut bytes = Vec::new();
        let m = self.mark();
        while self.peek(0) == '%' {
            self.forward(1);
            for k in 0..2 {
                if !self.peek(k).is_ascii_hexdigit() {
                    return Err(self.err(
                        Some(&ctx),
                        Some(start),
                        format!(
                            "expected URI escape sequence of 2 hexdecimal numbers, but found {}",
                            repr(self.peek(k))
                        ),
                    ));
                }
            }
            bytes.push(u8::from_str_radix(self.prefix(2), 16).expect("hex"));
            self.forward(2);
        }
        String::from_utf8(bytes).map_err(|e| {
            Box::new(Error::new(
                ErrorKind::Scanner,
                Some(&ctx),
                Some(start),
                format!("cannot decode URI escape sequence: {e}"),
                Some(m),
            ))
        })
    }

    fn scan_block_scalar(&mut self, folded: bool) -> Res<Token> {
        let start = self.mark();
        self.forward(1);
        // indicators
        let ctx = "while scanning a block scalar";
        let mut chomping: Option<bool> = None;
        let mut increment: Option<usize> = None;
        let bad_inc = |s: &Scanner| {
            s.err(
                Some(ctx),
                Some(start),
                "expected indentation indicator in the range 1-9, but found 0",
            )
        };
        let ch = self.peek(0);
        if ch == '+' || ch == '-' {
            chomping = Some(ch == '+');
            self.forward(1);
            let d = self.peek(0);
            if d.is_ascii_digit() {
                let n = d as usize - '0' as usize;
                if n == 0 {
                    return Err(bad_inc(self));
                }
                increment = Some(n);
                self.forward(1);
            }
        } else if ch.is_ascii_digit() {
            let n = ch as usize - '0' as usize;
            if n == 0 {
                return Err(bad_inc(self));
            }
            increment = Some(n);
            self.forward(1);
            let c = self.peek(0);
            if c == '+' || c == '-' {
                chomping = Some(c == '+');
                self.forward(1);
            }
        }
        if !is_spacez(self.peek(0)) {
            return Err(self.err(
                Some(ctx),
                Some(start),
                format!(
                    "expected chomping or indentation indicators, but found {}",
                    repr(self.peek(0))
                ),
            ));
        }
        // ignored line
        while self.peek(0) == ' ' {
            self.forward(1);
        }
        if self.peek(0) == '#' {
            while !is_breakz(self.peek(0)) {
                self.forward(1);
            }
        }
        if !is_breakz(self.peek(0)) {
            return Err(self.err(
                Some(ctx),
                Some(start),
                format!(
                    "expected a comment or a line break, but found {}",
                    repr(self.peek(0))
                ),
            ));
        }
        self.scan_line_break();

        let min_indent = (self.indent + 1).max(1) as usize;
        let mut chunks = String::new();
        let (mut breaks, mut end);
        let indent;
        match increment {
            None => {
                // scan_block_scalar_indentation
                let mut b = String::new();
                let mut max_indent = 0;
                end = self.mark();
                while matches!(
                    self.peek(0),
                    ' ' | '\r' | '\n' | '\u{85}' | '\u{2028}' | '\u{2029}'
                ) {
                    if self.peek(0) != ' ' {
                        b.push_str(self.scan_line_break());
                        end = self.mark();
                    } else {
                        self.forward(1);
                        max_indent = max_indent.max(self.column);
                    }
                }
                breaks = b;
                indent = min_indent.max(max_indent);
            }
            Some(inc) => {
                indent = min_indent + inc - 1;
                (breaks, end) = self.scan_block_scalar_breaks(indent);
            }
        }
        let mut line_break = "";
        while self.column == indent && self.peek(0) != '\0' {
            chunks.push_str(&breaks);
            let leading_non_space = !matches!(self.peek(0), ' ' | '\t');
            let len = self.span_to(&BREAKS, |c| !is_breakz(c));
            chunks.push_str(self.prefix(len));
            self.skip(len);
            line_break = self.scan_line_break();
            (breaks, end) = self.scan_block_scalar_breaks(indent);
            if self.column == indent && self.peek(0) != '\0' {
                if folded
                    && line_break == "\n"
                    && leading_non_space
                    && !matches!(self.peek(0), ' ' | '\t')
                {
                    if breaks.is_empty() {
                        chunks.push(' ');
                    }
                } else {
                    chunks.push_str(line_break);
                }
            } else {
                break;
            }
        }
        if chomping != Some(false) {
            chunks.push_str(line_break);
        }
        if chomping == Some(true) {
            chunks.push_str(&breaks);
        }
        let style = if folded {
            ScalarStyle::Folded
        } else {
            ScalarStyle::Literal
        };
        Ok(Token {
            t: T::Scalar,
            start,
            end,
            p: Payload::Scalar {
                value: chunks,
                plain: false,
                style,
            },
        })
    }

    fn scan_block_scalar_breaks(&mut self, indent: usize) -> (String, Mark) {
        let mut chunks = String::new();
        let mut end = self.mark();
        while self.column < indent && self.peek(0) == ' ' {
            self.forward(1);
        }
        while matches!(
            self.peek(0),
            '\r' | '\n' | '\u{85}' | '\u{2028}' | '\u{2029}'
        ) {
            chunks.push_str(self.scan_line_break());
            end = self.mark();
            while self.column < indent && self.peek(0) == ' ' {
                self.forward(1);
            }
        }
        (chunks, end)
    }

    fn scan_flow_scalar(&mut self, double: bool) -> Res<Token> {
        let start = self.mark();
        let quote = self.peek(0);
        self.forward(1);
        let mut chunks = String::new();
        self.scan_flow_scalar_non_spaces(double, start, &mut chunks)?;
        while self.peek(0) != quote {
            self.scan_flow_scalar_spaces(start, &mut chunks)?;
            self.scan_flow_scalar_non_spaces(double, start, &mut chunks)?;
        }
        self.forward(1);
        let style = if double {
            ScalarStyle::DoubleQuoted
        } else {
            ScalarStyle::SingleQuoted
        };
        Ok(Token {
            t: T::Scalar,
            start,
            end: self.mark(),
            p: Payload::Scalar {
                value: chunks,
                plain: false,
                style,
            },
        })
    }

    fn scan_flow_scalar_non_spaces(
        &mut self,
        double: bool,
        start: Mark,
        out: &mut String,
    ) -> Res<()> {
        let ctx = "while scanning a double-quoted scalar";
        loop {
            let len = self.span_to(&FLOW_TEXT, |c| {
                !matches!(
                    c,
                    '\'' | '"'
                        | '\\'
                        | '\0'
                        | ' '
                        | '\t'
                        | '\r'
                        | '\n'
                        | '\u{85}'
                        | '\u{2028}'
                        | '\u{2029}'
                )
            });
            if len > 0 {
                out.push_str(self.prefix(len));
                self.skip(len);
            }
            let ch = self.peek(0);
            if !double && ch == '\'' && self.peek(1) == '\'' {
                out.push('\'');
                self.forward(2);
            } else if (double && ch == '\'') || (!double && (ch == '"' || ch == '\\')) {
                out.push(ch);
                self.forward(1);
            } else if double && ch == '\\' {
                self.forward(1);
                let ch = self.peek(0);
                let simple = match ch {
                    '0' => Some('\0'),
                    'a' => Some('\x07'),
                    'b' => Some('\x08'),
                    't' | '\t' => Some('\t'),
                    'n' => Some('\n'),
                    'v' => Some('\x0b'),
                    'f' => Some('\x0c'),
                    'r' => Some('\r'),
                    'e' => Some('\x1b'),
                    ' ' => Some(' '),
                    '"' => Some('"'),
                    '\\' => Some('\\'),
                    '/' => Some('/'),
                    'N' => Some('\u{85}'),
                    '_' => Some('\u{a0}'),
                    'L' => Some('\u{2028}'),
                    'P' => Some('\u{2029}'),
                    _ => None,
                };
                if let Some(c) = simple {
                    out.push(c);
                    self.forward(1);
                } else if let Some(len) = match ch {
                    'x' => Some(2),
                    'u' => Some(4),
                    'U' => Some(8),
                    _ => None,
                } {
                    self.forward(1);
                    for k in 0..len {
                        if !self.peek(k).is_ascii_hexdigit() {
                            return Err(self.err(
                                Some(ctx),
                                Some(start),
                                format!(
                                    "expected escape sequence of {len} hexdecimal numbers, but found {}",
                                    repr(self.peek(k))
                                ),
                            ));
                        }
                    }
                    let code = u32::from_str_radix(self.prefix(len), 16).expect("hex");
                    match char::from_u32(code) {
                        Some(c) => out.push(c),
                        None => {
                            return Err(self.err(
                                Some(ctx),
                                Some(start),
                                format!("invalid unicode code point #x{code:x} in escape sequence"),
                            ));
                        }
                    }
                    self.forward(len);
                } else if is_breakz(ch) && ch != '\0' {
                    self.scan_line_break();
                    self.scan_flow_scalar_breaks(start, out)?;
                } else {
                    return Err(self.err(
                        Some(ctx),
                        Some(start),
                        format!("found unknown escape character {}", repr(ch)),
                    ));
                }
            } else {
                return Ok(());
            }
        }
    }

    fn scan_flow_scalar_spaces(&mut self, start: Mark, out: &mut String) -> Res<()> {
        let len = self.span(|c| matches!(c, ' ' | '\t'));
        let ws0 = self.pointer;
        self.skip(len);
        let ws1 = self.pointer;
        let ch = self.peek(0);
        if ch == '\0' {
            return Err(self.err(
                Some("while scanning a quoted scalar"),
                Some(start),
                "found unexpected end of stream",
            ));
        } else if is_breakz(ch) {
            let lb = self.scan_line_break();
            let mut breaks = String::new();
            self.scan_flow_scalar_breaks(start, &mut breaks)?;
            if lb != "\n" {
                out.push_str(lb);
            } else if breaks.is_empty() {
                out.push(' ');
            }
            out.push_str(&breaks);
        } else {
            out.push_str(&self.text[ws0..ws1]);
        }
        Ok(())
    }

    fn scan_flow_scalar_breaks(&mut self, start: Mark, out: &mut String) -> Res<()> {
        loop {
            if self.doc_marker_here() {
                return Err(self.err(
                    Some("while scanning a quoted scalar"),
                    Some(start),
                    "found unexpected document separator",
                ));
            }
            while matches!(self.peek(0), ' ' | '\t') {
                self.forward(1);
            }
            if is_breakz(self.peek(0)) && self.peek(0) != '\0' {
                out.push_str(self.scan_line_break());
            } else {
                return Ok(());
            }
        }
    }

    /// `---` or `...` followed by a blank, at the current position (any column).
    fn doc_marker_here(&self) -> bool {
        let c = self.peek(0);
        (c == '-' || c == '.') && self.peek(1) == c && self.peek(2) == c && is_blankz(self.peek(3))
    }

    fn scan_plain(&mut self) -> Res<Token> {
        let mut chunks = String::new();
        // `text[from..to]` (words and the spaces between them on one line) is verbatim value text
        // not yet in `chunks`; only a folded line break splits it.
        let (mut from, mut to, mut line) = (self.pointer, self.pointer, self.line);
        let start = self.mark();
        let mut end = start;
        let indent = self.indent + 1;
        let mut spaces = Cow::Borrowed("");
        loop {
            if self.peek(0) == '#' {
                break;
            }
            let len = self.plain_run();
            if len == 0 {
                break;
            }
            self.allow_simple_key = false;
            if self.line != line {
                chunks.push_str(&self.text[from..to]);
                chunks.push_str(&spaces);
                (from, line) = (self.pointer, self.line);
            }
            self.skip(len);
            to = self.pointer;
            end = self.mark();
            spaces = self.scan_plain_spaces();
            if spaces.is_empty()
                || self.peek(0) == '#'
                || (self.flow_level == 0 && (self.column as i64) < indent)
            {
                break;
            }
        }
        chunks.push_str(&self.text[from..to]);
        Ok(Token {
            t: T::Scalar,
            start,
            end,
            p: Payload::Scalar {
                value: chunks,
                plain: true,
                style: ScalarStyle::Plain,
            },
        })
    }

    /// Length in bytes of the plain-scalar word at the cursor.
    fn plain_run(&self) -> usize {
        let flow = self.flow_level > 0;
        let stop = |ch: char, nx: char| {
            is_blankz(ch)
                || (ch == ':'
                    && (is_blankz(nx) || (flow && matches!(nx, ',' | '[' | ']' | '{' | '}'))))
                || (flow && matches!(ch, ',' | '?' | '[' | ']' | '{' | '}'))
        };
        if self.byte_scan {
            let b = &self.text.as_bytes()[self.pointer..];
            let set = if flow { &PLAIN_FLOW } else { &PLAIN_BLOCK };
            let mut i = 0;
            loop {
                i += set.find(&b[i..]);
                let nx = b.get(i + 1).map_or('\0', |&c| c as char);
                // Only a ':' not ending the scalar (e.g. `a:b`) lets the run continue.
                if i >= b.len() || stop(b[i] as char, nx) {
                    return i;
                }
                i += 1;
            }
        }
        let mut it = self.text[self.pointer..].chars().peekable();
        let mut len = 0;
        while let Some(ch) = it.next() {
            if stop(ch, it.peek().copied().unwrap_or('\0')) {
                break;
            }
            len += ch.len_utf8();
        }
        len
    }

    fn scan_plain_spaces(&mut self) -> Cow<'static, str> {
        let mut chunks = String::new();
        let len = self.span(|c| c == ' ');
        let ws0 = self.pointer;
        self.skip(len);
        let ws1 = self.pointer;
        if is_breakz(self.peek(0)) && self.peek(0) != '\0' {
            let lb = self.scan_line_break();
            self.allow_simple_key = true;
            if self.doc_marker_here() {
                return Cow::Borrowed("");
            }
            let mut breaks = String::new();
            while matches!(
                self.peek(0),
                ' ' | '\r' | '\n' | '\u{85}' | '\u{2028}' | '\u{2029}'
            ) {
                if self.peek(0) == ' ' {
                    let n = self.span(|c| c == ' ');
                    self.skip(n);
                } else {
                    breaks.push_str(self.scan_line_break());
                    if self.doc_marker_here() {
                        return Cow::Borrowed("");
                    }
                }
            }
            if lb == "\n" && breaks.is_empty() {
                return Cow::Borrowed(" ");
            }
            if lb != "\n" {
                chunks.push_str(lb);
            }
            chunks.push_str(&breaks);
        } else if ws0 != ws1 {
            // Within a line only "non-empty" matters: `scan_plain` copies the spaces from the input.
            return Cow::Borrowed(" ");
        }
        Cow::Owned(chunks)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every char the slow loop rejects, and NEL, LS and PS, must get past the pre-check.
    #[test]
    fn pre_check_misses_no_special_char() {
        for c in '\0'..=char::MAX {
            let special = !matches!(c, '\t' | '\n' | '\r' | '\u{20}'..='\u{7e}' | '\u{a0}'..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..)
                || matches!(c, '\u{2028}' | '\u{2029}');
            if special {
                for s in [format!("{c}"), format!("\u{e9}{c}"), format!("{c}ab")] {
                    assert!(may_be_special(s.as_bytes()), "{:04x}", c as u32);
                }
            }
        }
        assert!(!may_be_special(
            "caf\u{e9} \u{2014} \u{1f600}\r\n\t".as_bytes()
        ));
    }
}
