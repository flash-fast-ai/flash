//! Source text to tokens, including the layout tokens `Newline`, `Indent`
//! and `Dedent`. Rules: specs/grammar.md, "Layout".

use crate::diag::{Diag, Span};
use crate::types::Ty;

mod braces;
pub mod patterns;

#[derive(Clone, Debug, PartialEq)]
pub enum StrPart {
    Text(String),
    /// The source range between `{` and `}`.
    Interp(Span),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Int(u64),
    Float(f64),
    Str(Vec<StrPart>),
    Char(char),
    Ident(String),
    Kw(&'static str),
    Sym(&'static str),
    Newline,
    Indent,
    Dedent,
    Eof,
}

impl Tok {
    pub fn describe(&self) -> String {
        match self {
            Tok::Int(_) | Tok::Float(_) => "a number".into(),
            Tok::Str(_) => "a string".into(),
            Tok::Char(_) => "a character".into(),
            Tok::Ident(n) => format!("`{n}`"),
            Tok::Kw(s) | Tok::Sym(s) => format!("`{s}`"),
            Tok::Newline => "the end of the line".into(),
            Tok::Indent => "an indented block".into(),
            Tok::Dedent => "the end of the block".into(),
            Tok::Eof => "the end of the file".into(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Token {
    pub tok: Tok,
    pub span: Span,
    /// First token on its line.
    pub leads_line: bool,
}

const KEYWORDS: &[&str] = &[
    "fn", "let", "mut", "struct", "if", "else", "for", "in", "while", "ret", "break", "continue", "true",
    "false",
];

/// Not used yet; reserved so that later versions do not break programs.
/// Any word may be used after a `.`.
pub const RESERVED: &[&str] =
    &["async", "await", "enum", "match", "parallel", "pub", "trait", "unsafe", "use"];

/// Longest first, so that the first match is the right one. The parser
/// replaces `===`, `!==`, `**` and `:=`, which other languages have.
const SYMBOLS: &[&str] = &[
    "===", "!==", "..=", "<<=", ">>=", "??", "=>", "->", "..", "==", "!=", "<=", ">=", "&&", "||", "<<",
    ">>", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "+%", "-%", "*%", "**", ":=", "+", "-", "*", "/",
    "%", "&", "|", "^", "~", "!", "<", ">", "=", "(", ")", "[", "]", ",", ":", ".", "?",
];

/// A line that ends in one of these continues on the next line.
const CONTINUES: &[&str] = &[
    "+", "-", "*", "/", "%", "&", "|", "^", "+%", "-%", "*%", "<<", ">>", "==", "!=", "<", "<=", ">", ">=",
    "&&", "||", "=", ",",
];

type Res<T> = Result<T, Box<Diag>>;

fn err<T>(code: &'static str, start: usize, end: usize, msg: impl Into<String>) -> Res<T> {
    Err(Box::new(Diag::error(code, Span::new(start, end), msg)))
}

/// What a lexer produced: the tokens, unless an error made them useless, and
/// the errors. After an error with a certain fix the tokens are as if it had
/// been applied.
pub type Lexed = (Option<Vec<Token>>, Vec<Diag>);

/// Lexes `src[from..to]`; spans are relative to `src`.
pub fn lex(src: &str, from: usize, to: usize) -> Lexed {
    Lexer::new(src, from, to).finish(true)
}

/// Lexes an interpolated expression; `span` is its range in `src`.
pub fn lex_interp(src: &str, span: Span) -> Lexed {
    Lexer::new(src, span.start as usize, span.end as usize).finish(false)
}

struct Lexer<'a> {
    src: &'a str,
    pos: usize,
    end: usize,
    out: Vec<Token>,
    brackets: Vec<(&'static str, usize)>,
    /// Indentation of the open blocks.
    indents: Vec<usize>,
    /// Blocks inside brackets, such as the body of a function value: how many
    /// brackets and blocks were open before each.
    nested: Vec<(usize, usize)>,
    leads_line: bool,
    diags: Vec<Diag>,
    /// Indentation with tabs: where each such line starts and ends.
    tabs: Vec<(usize, usize)>,
    /// Some line is indented with spaces.
    spaces: bool,
    /// The line break before a line where `;` follows a one-line body.
    unclear: Option<Option<usize>>,
    /// Keep `{`, `}` and `;` as tokens, for `braces`.
    raw: bool,
}

impl<'a> Lexer<'a> {
    fn new(src: &'a str, pos: usize, end: usize) -> Self {
        Lexer {
            src,
            pos,
            end,
            out: Vec::new(),
            brackets: Vec::new(),
            indents: vec![0],
            nested: Vec::new(),
            leads_line: true,
            diags: Vec::new(),
            tabs: Vec::new(),
            spaces: false,
            unclear: None,
            raw: false,
        }
    }

    fn finish(mut self, layout: bool) -> Lexed {
        let result = self.run(layout);
        if let Some(&(first, _)) = self.tabs.first() {
            let all_tabs = |&(a, b): &(usize, usize)| !self.src[a..b].contains(' ');
            let certain = !self.spaces && self.tabs.iter().all(all_tabs);
            let d =
                Diag::error("E0004", Span::new(first, first + 1), "indentation must use spaces, not tabs")
                    .help("indent with four spaces");
            if !certain {
                return (None, vec![d]);
            }
            let last = self.tabs.last().unwrap().1;
            let (mut text, mut at) = (String::new(), first);
            for (from, to) in &self.tabs {
                text.push_str(&self.src[at..*from]);
                text.push_str(&"    ".repeat(to - from));
                at = *to;
            }
            self.diags.push(d.fix(Span::new(first, last), text));
        }
        match result {
            Ok(()) => (Some(self.out), self.diags),
            Err(d) => {
                self.diags.push(*d);
                (None, self.diags)
            }
        }
    }

    fn peek(&self) -> Option<char> {
        self.src[self.pos..self.end].chars().next()
    }
    fn byte(&self, ahead: usize) -> u8 {
        let i = self.pos + ahead;
        if i < self.end {
            self.src.as_bytes()[i]
        } else {
            0
        }
    }
    fn push(&mut self, tok: Tok, start: usize) {
        let span = Span::new(start, self.pos);
        self.out.push(Token { tok, span, leads_line: self.leads_line });
        self.leads_line = false;
    }
    fn last_sym(&self) -> Option<&'static str> {
        match self.out.last() {
            Some(Token { tok: Tok::Sym(s), .. }) => Some(s),
            _ => None,
        }
    }

    fn run(&mut self, layout: bool) -> Res<()> {
        if layout {
            self.start_line()?;
        }
        while let Some(c) = self.peek() {
            let start = self.pos;
            match c {
                '\n' => {
                    self.pos += 1;
                    // A line that ends in `=>` opens a block even inside brackets.
                    let base = self.nested.last().map_or(0, |n| n.0);
                    let inside = self.brackets.len() > base;
                    let opens = inside
                        && self.last_sym() == Some("=>")
                        && self.next_width() > *self.indents.last().unwrap();
                    if opens {
                        self.nested.push((self.brackets.len(), self.indents.len()));
                    }
                    let joined =
                        !opens && (inside || self.last_sym().is_some_and(|s| CONTINUES.contains(&s)));
                    if layout && !joined {
                        if !matches!(
                            self.out.last(),
                            None | Some(Token { tok: Tok::Newline | Tok::Dedent, .. })
                        ) {
                            self.pos -= 1;
                            self.push(Tok::Newline, start);
                            self.pos += 1;
                        }
                        self.start_line()?;
                    }
                    self.leads_line |= self.raw;
                }
                ' ' => self.pos += 1,
                '\r' if self.byte(1) == b'\n' => self.pos += 1,
                '\t' => self.pos += 1,
                '\u{a0}' | '\u{feff}' => {
                    self.pos += c.len_utf8();
                    let at = Span::new(start, self.pos);
                    let name = if c == '\u{a0}' { "a no-break space" } else { "a byte order mark" };
                    let text = if c == '\u{a0}' { " " } else { "" };
                    self.diags
                        .push(Diag::error("E0001", at, format!("{name} is not allowed here")).fix(at, text));
                }
                '.' if self.byte(1).is_ascii_digit()
                    && !self.after_value()
                    && self.last_sym() != Some("..") =>
                {
                    let d = Diag::error("E0002", Span::new(start, start + 1), "a number starts with a digit");
                    self.diags.push(d.fix(Span::new(start, start), "0"));
                    self.number()?;
                }
                '#' => self.skip_comment(),
                '"' => self.string()?,
                '\'' => self.character()?,
                '0'..='9' => self.number()?,
                c if c == '_' || c.is_ascii_alphabetic() => self.word()?,
                _ => self.symbol(c)?,
            }
        }
        if let Some(&(open, at)) = self.brackets.last() {
            return err("E0006", at, at + 1, format!("this `{open}` is never closed"));
        }
        let end = self.pos;
        if layout {
            if !matches!(self.out.last(), None | Some(Token { tok: Tok::Newline | Tok::Dedent, .. })) {
                self.push(Tok::Newline, end);
            }
            for _ in 1..self.indents.len() {
                self.push(Tok::Dedent, end);
            }
        }
        self.push(Tok::Eof, end);
        Ok(())
    }

    fn skip_comment(&mut self) {
        let rest = &self.src[self.pos..self.end];
        self.pos += rest.find('\n').unwrap_or(rest.len());
    }

    /// The indentation of the next line with code.
    fn next_width(&self) -> usize {
        let rest = &self.src[self.pos..self.end];
        let code = |l: &&str| !l.trim().is_empty() && !l.trim_start().starts_with('#');
        rest.lines().find(code).map_or(0, |l| l.len() - l.trim_start_matches(' ').len())
    }

    /// Ends the blocks inside the innermost bracket, before it closes.
    fn end_nested(&mut self) {
        let Some(&(brackets, blocks)) = self.nested.last() else { return };
        if self.brackets.len() == brackets {
            self.nested.pop();
            if !matches!(self.out.last(), Some(Token { tok: Tok::Newline | Tok::Dedent, .. })) {
                self.push(Tok::Newline, self.pos);
            }
            while self.indents.len() > blocks {
                self.indents.pop();
                self.push(Tok::Dedent, self.pos);
            }
        }
    }

    /// Measures the indentation of the next non-blank line and emits
    /// `Indent`/`Dedent` tokens.
    fn start_line(&mut self) -> Res<()> {
        self.leads_line = true;
        loop {
            let line = self.pos;
            while matches!(self.byte(0), b' ' | b'\t') {
                self.pos += 1;
            }
            let tabs = self.src[line..self.pos].matches('\t').count();
            let width = self.pos - line + 3 * tabs;
            match self.byte(0) {
                b'\r' if self.byte(1) == b'\n' => {
                    self.pos += 2;
                    continue;
                }
                b'\n' => {
                    self.pos += 1;
                    continue;
                }
                b'#' => {
                    self.skip_comment();
                    if self.pos < self.end {
                        self.pos += 1;
                    }
                    continue;
                }
                _ if self.pos >= self.end => return Ok(()),
                _ => {}
            }
            let start = self.pos;
            if tabs > 0 {
                self.tabs.push((line, start));
            } else if width > 0 {
                self.spaces = true;
            }
            let current = *self.indents.last().unwrap();
            if width > current {
                let opener = self
                    .out
                    .iter()
                    .rev()
                    .find(|t| t.tok != Tok::Newline)
                    .is_some_and(|t| matches!(t.tok, Tok::Sym("=>" | ":")));
                if !opener && !self.add_opener() {
                    return Err(Box::new(
                        Diag::error("E0005", Span::new(line, start), "unexpected indentation")
                            .help("only a line ending in `=>` or `:` opens a block"),
                    ));
                }
                self.indents.push(width);
                self.push(Tok::Indent, start);
            }
            while width < *self.indents.last().unwrap() {
                self.indents.pop();
                if self.nested.last().is_some_and(|n| n.1 == self.indents.len()) {
                    // The rest belongs to the brackets around the block.
                    self.nested.pop();
                    self.push(Tok::Dedent, start);
                    break;
                }
                if width > *self.indents.last().unwrap() {
                    return err("E0005", line, start.max(line + 1), "this indentation matches no open block");
                }
                self.push(Tok::Dedent, start);
            }
            self.leads_line = true;
            return Ok(());
        }
    }

    /// The tokens of the current line.
    fn line(&self) -> &[Token] {
        let layout = |t: &Token| matches!(t.tok, Tok::Newline | Tok::Indent | Tok::Dedent);
        let end = self.out.iter().rposition(|t| !layout(t)).map_or(0, |i| i + 1);
        let start = self.out[..end].iter().rposition(|t| t.leads_line && !layout(t)).unwrap_or(0);
        &self.out[start..end]
    }
    /// Does the last token end a value?
    fn after_value(&self) -> bool {
        self.out.last().is_some_and(|t| match &t.tok {
            Tok::Sym(s) => matches!(*s, ")" | "]" | "?" | "!"),
            Tok::Kw(k) => matches!(*k, "true" | "false"),
            Tok::Newline | Tok::Indent | Tok::Dedent => false,
            _ => true,
        })
    }

    /// The last line opens a block but lacks its `=>`: reports and adds it.
    fn add_opener(&mut self) -> bool {
        let line = self.line();
        let opens = |t: &Token| match &t.tok {
            Tok::Kw(k) => matches!(*k, "fn" | "if" | "else" | "for" | "while" | "struct"),
            Tok::Ident(w) => t.leads_line && matches!(&w[..], "def" | "func" | "function" | "elif" | "test"),
            _ => false,
        };
        let Some(at) = line.iter().rposition(opens) else { return false };
        let last = &line[line.len() - 1];
        if line[at..].iter().any(|t| t.tok == Tok::Sym("=>")) || matches!(last.tok, Tok::Sym("->" | "=")) {
            return false;
        }
        let (sym, text) = if line[at].tok == Tok::Kw("struct") { (":", ":") } else { ("=>", " =>") };
        let end = last.span.end as usize;
        // `if x then` and `while x do`: the parser replaces the word.
        if !matches!(&last.tok, Tok::Ident(w) if line.len() > 2 && matches!(&w[..], "then" | "do")) {
            let d = Diag::error("E0101", last.span, format!("a line that opens a block ends in `{sym}`"));
            self.diags.push(d.fix(Span::new(end, end), text));
            let i = self.out.len() - usize::from(self.out.last().is_some_and(|t| t.tok == Tok::Newline));
            self.out.insert(i, Token { tok: Tok::Sym(sym), span: Span::new(end, end), leads_line: false });
        }
        true
    }

    /// `import x` and its relatives: a whole line that FLASH does not need.
    fn import(&mut self, start: usize) -> bool {
        let line = self.src[start..self.end].lines().next().unwrap_or("");
        let (word, rest) = (&self.src[start..self.pos], &line[self.pos - start..]);
        let rest = rest.trim_start();
        let named =
            rest.starts_with(|c: char| c.is_alphabetic() || matches!(c, '_' | '"' | '\'' | '{' | '*'));
        let certain = match word {
            "import" | "use" | "package" => rest.len() < line.len() - word.len() && named,
            "from" => named && rest.contains(" import "),
            // `const fs = require("fs")`
            "const" | "let" | "var" => {
                let value = rest.split_once('=').map_or("", |p| p.1.trim()).trim_end_matches(';');
                value.strip_prefix("require(").is_some_and(|v| v.find(')') == Some(v.len() - 1))
            }
            _ => false,
        };
        // A list that continues on the next lines.
        if !certain || line.matches(['{', '(']).count() != line.matches(['}', ')']).count() {
            return false;
        }
        let from = self.src[..start].rfind('\n').map_or(0, |n| n + 1);
        self.pos = start + line.len();
        let to = (self.pos + 1).min(self.end);
        let d = Diag::error("E0101", Span::new(start, start + word.len()), "the library needs no import");
        self.diags.push(
            d.help("delete the line; it has no modules except `json`, `http` and `mcp`")
                .fix(Span::new(from, to), ""),
        );
        true
    }

    fn word(&mut self) -> Res<()> {
        let start = self.pos;
        while self.byte(0) == b'_' || self.byte(0).is_ascii_alphanumeric() {
            self.pos += 1;
        }
        let w = &self.src[start..self.pos];
        if self.leads_line && self.import(start) {
            return Ok(());
        }
        if self.last_sym() == Some(".") {
            self.push(Tok::Ident(w.to_string()), start);
        } else if let Some(k) = KEYWORDS.iter().find(|k| **k == w) {
            self.push(Tok::Kw(k), start);
        } else if let Some(k) = RESERVED.iter().find(|k| **k == w) {
            self.push(Tok::Kw(k), start); // The parser accepts it nowhere.
        } else {
            self.push(Tok::Ident(w.to_string()), start);
        }
        Ok(())
    }

    fn symbol(&mut self, c: char) -> Res<()> {
        let start = self.pos;
        let rest = &self.src[self.pos..self.end];
        if rest.starts_with("//") || rest.starts_with("/*") {
            return self.foreign_comment();
        }
        // `a - -b` may be written `a --b`, but nothing else has a use for these.
        let word_before = self.out.last().is_some_and(|t| t.span.end as usize == start)
            && self.out.last().is_some_and(|t| matches!(t.tok, Tok::Ident(_)));
        let ends = |s: &str| {
            s.trim_start_matches(' ').starts_with(['\n', '\r', ';', ')', '}', '#']) || s.trim().is_empty()
        };
        if rest.starts_with("++") || rest.starts_with("--") && (word_before || ends(&rest[2..])) {
            self.pos += 2;
            self.push(Tok::Sym(if c == '+' { "++" } else { "--" }), start);
            return Ok(());
        }
        let braces: &[&str] = if self.raw { &["{", "}", ";"] } else { &[] };
        let Some(&s) = SYMBOLS.iter().chain(braces).find(|s| rest.starts_with(**s)) else {
            return self.foreign_symbol(c);
        };
        if matches!(s, ")" | "]") {
            self.end_nested();
        }
        self.pos += s.len();
        match s {
            "(" | "[" => self.brackets.push((s, start)),
            ")" | "]" => {
                let want = if s == ")" { "(" } else { "[" };
                if self.brackets.pop().map(|b| b.0) != Some(want) {
                    return err("E0006", start, self.pos, format!("this `{s}` has no matching `{want}`"));
                }
            }
            _ => {}
        }
        self.push(Tok::Sym(s), start);
        Ok(())
    }

    /// `//` and `/* */`.
    fn foreign_comment(&mut self) -> Res<()> {
        let start = self.pos;
        let rest = &self.src[start..self.end];
        let at = Span::new(start, start + 2);
        let d = Diag::error("E0001", at, "comments start with `#`");
        if let Some(inner) = rest.strip_prefix("/*") {
            let Some(len) = inner.find("*/").map(|n| n + 4) else { return Err(Box::new(d)) };
            let before = &self.src[..start];
            let indent = &before[before.rfind('\n').map_or(0, |n| n + 1)..];
            let whole_lines =
                indent.trim().is_empty() && rest[len..].lines().next().unwrap_or("").trim().is_empty();
            let text = rest[2..len - 2].trim_start_matches(['*', '!']);
            let lines = text.lines().enumerate().map(|(i, l)| {
                let l = if i > 0 { l.trim_start().trim_start_matches('*') } else { l }.trim();
                let start = if i > 0 { format!("\n{indent}#") } else { "#".into() };
                if l.is_empty() {
                    start
                } else {
                    format!("{start} {l}")
                }
            });
            self.pos += len;
            let text = if whole_lines { lines.collect() } else { String::new() };
            self.diags.push(if whole_lines || !text.contains('\n') {
                d.fix(Span::new(start, start + len), text)
            } else {
                d
            });
            return Ok(());
        }
        // After a value, `//` may be meant as a division. Two words in a row
        // are never code.
        let line = rest.lines().next().unwrap_or("");
        let slashes = line.len() - line.trim_start_matches('/').len();
        let words: Vec<&str> = line[slashes..].split(' ').filter(|w| !w.is_empty()).collect();
        let is_word = |w: &str| {
            w.starts_with(|c: char| c.is_alphanumeric())
                && w.chars().all(|c| c.is_alphanumeric() || matches!(c, '\'' | '-' | '_' | '.' | ',' | ':'))
                && !matches!(w, "and" | "or" | "if" | "else" | "in" | "is" | "not" | "for" | "then" | "as")
        };
        let prose = words.windows(2).any(|w| {
            is_word(w[0])
                && is_word(w[1])
                && !w[0].ends_with(',')
                && w[1].starts_with(|c: char| c.is_alphabetic())
        });
        if prose || !self.after_value() {
            self.diags.push(d.fix(Span::new(start, start + slashes), "#"));
            self.pos += line.len();
        } else {
            let d = Diag::error("E0001", at, "FLASH has no `//`");
            self.diags.push(d.help("integers divide with `/`: `7 / 2` is `3`; a comment starts with `#`"));
            self.pos += 2;
            self.push(Tok::Sym("/"), start);
        }
        Ok(())
    }

    /// Characters that mean nothing in FLASH.
    fn foreign_symbol(&mut self, c: char) -> Res<()> {
        let start = self.pos;
        let at = Span::new(start, start + c.len_utf8());
        let d = Diag::error("E0001", at, format!("unexpected character `{}`", c.escape_debug()));
        match c {
            ';' => self.semicolon(d),
            '`' => {
                self.pos += 1;
                self.foreign_text(start, '`', Some("${"), "text uses double quotes, and `{x}` inserts a value")
            }
            '{' | '}' => Err(Box::new(self.braces(d))),
            '@' => Err(Box::new(d.help("FLASH has no decorators or attributes; delete it"))),
            '$' => Err(Box::new(d.help("a value goes into text as `{x}`; the parameter of a function value has a name, as in `x => x * 2`"))),
            _ => Err(Box::new(d)),
        }
    }

    fn semicolon(&mut self, d: Diag) -> Res<()> {
        let start = self.pos;
        self.pos += 1;
        // The parser knows `for (let i = 0; i < n; i++)`.
        if self.line().first().is_some_and(|t| t.tok == Tok::Kw("for")) {
            self.push(Tok::Sym(";"), start);
            return Ok(());
        }
        let rest = &self.src[self.pos..self.end];
        let next = rest.trim_start_matches([' ', '\t']);
        let at = Span::new(start, self.pos);
        let d = d.help("FLASH statements end at the end of the line; remove the `;`");
        if next.is_empty() || next.starts_with(['\n', '\r', '#', ';']) || next.starts_with("//") {
            self.diags.push(d.fix(at, ""));
            return Ok(());
        }
        if !self.brackets.is_empty() {
            return Err(Box::new(d));
        }
        // Another statement follows. After a one-line body it is not clear
        // whether it belongs to the body.
        let line = self.line();
        let simple = self.unclear != Some(self.src[..start].rfind('\n'))
            && !line
                .iter()
                .any(|t| matches!(t.tok, Tok::Kw("if" | "else" | "for" | "while" | "fn") | Tok::Sym("=>")));
        let d = d.help("write each statement on its own line");
        let first = line.first().map_or(start, |t| t.span.start as usize);
        let indent = &self.src[self.src[..first].rfind('\n').map_or(0, |n| n + 1)..first];
        let indent = &indent[..indent.len() - indent.trim_start().len()];
        self.diags.push(if simple {
            let gap = Span::new(start, self.pos + rest.len() - next.len());
            d.fix(gap, format!("\n{indent}"))
        } else {
            self.unclear = Some(self.src[..start].rfind('\n'));
            d
        });
        self.push(Tok::Newline, start);
        self.leads_line = true;
        Ok(())
    }

    /// The error for the first brace covers all of them.
    fn braces(&self, d: Diag) -> Diag {
        let line = self.line();
        let go_struct = line.iter().any(|t| t.tok == Tok::Kw("struct"));
        if let Some((t, help)) = line.iter().find_map(|t| match &t.tok {
            Tok::Ident(w) if t.leads_line && w == "class" || go_struct => None,
            Tok::Ident(w) if t.leads_line => Some((t, crate::parser::habits::no_such(w)?)),
            Tok::Kw(w) => Some((t, crate::parser::habits::no_such(w)?)),
            _ => None,
        }) {
            let code = if matches!(t.tok, Tok::Kw(_)) { "E0007" } else { "E0101" };
            return Diag::error(code, t.span, format!("FLASH has no {}", t.tok.describe())).help(help);
        }
        let d = d.help("blocks use `=>` and indentation; maps and json are written `[\"key\": value]`");
        if self.brackets.is_empty() && self.out.is_empty() || !self.nested.is_empty() && self.raw {
            return d;
        }
        let from = self.out.first().map_or(self.pos, |t| t.span.start as usize);
        let mut all = Lexer::new(self.src, from, self.end);
        all.raw = true;
        match all.run(false).ok().map(|()| braces::rewrite(&self.src[..self.end], &all.out)) {
            Some(Ok((span, text))) => d.fix(span, text),
            // One block has no certain equivalent: point at it.
            Some(Err(i)) => Diag { span: all.out[i].span, ..d },
            None => d,
        }
    }

    fn number(&mut self) -> Res<()> {
        let start = self.pos;
        let radix = match (self.byte(0), self.byte(1)) {
            (b'0', b'x') => 16,
            (b'0', b'b') => 2,
            (b'0', b'o') => 8,
            _ => 10,
        };
        let mut float = false;
        if radix != 10 {
            self.pos += 2;
            while self.byte(0) == b'_' || self.byte(0).is_ascii_alphanumeric() {
                self.pos += 1;
            }
        } else {
            self.digits();
            if self.byte(0) == b'.' && self.byte(1).is_ascii_digit() {
                float = true;
                self.pos += 1;
                self.digits();
            }
            if matches!(self.byte(0), b'e' | b'E') {
                let sign = usize::from(matches!(self.byte(1), b'+' | b'-'));
                if self.byte(1 + sign).is_ascii_digit() {
                    float = true;
                    self.pos += 1 + sign;
                    self.digits();
                }
            }
            if self.byte(0) == b'_' || self.byte(0).is_ascii_alphabetic() {
                let digits = self.pos;
                while self.byte(0) == b'_' || self.byte(0).is_ascii_alphanumeric() {
                    self.pos += 1;
                }
                let (value, suffix) = (&self.src[start..digits], &self.src[digits..self.pos]);
                let suffix = suffix.trim_start_matches('_');
                if let Some(v) = value
                    .replace('_', "")
                    .parse()
                    .ok()
                    .filter(|_| Ty::builtin(suffix).is_some_and(Ty::is_numeric))
                {
                    let at = Span::new(start, self.pos);
                    let right = format!("{suffix}({})", value.trim_end_matches('_'));
                    let d = Diag::error("E0002", at, "a number has no type suffix");
                    self.diags.push(d.help(format!("write `{right}`")).fix(at, right));
                    self.push(Tok::Float(v), start);
                    return Ok(());
                }
                return Err(Box::new(
                    Diag::error("E0002", Span::new(start, self.pos), "invalid number")
                        .help("write a conversion such as `u8(10)` to choose a type"),
                ));
            }
        }
        let text = self.src[start..self.pos].replace('_', "");
        if float {
            match text.parse::<f64>() {
                Ok(v) if v.is_finite() => self.push(Tok::Float(v), start),
                _ => return err("E0002", start, self.pos, "this number is too large for `f64`"),
            }
            return Ok(());
        }
        let digits = if radix == 10 { &text[..] } else { &text[2..] };
        match u64::from_str_radix(digits, radix) {
            Ok(v) => self.push(Tok::Int(v), start),
            Err(e) if *e.kind() == std::num::IntErrorKind::PosOverflow => {
                return err("E0002", start, self.pos, "this number does not fit in 64 bits")
            }
            Err(_) => return err("E0002", start, self.pos, "invalid number"),
        }
        Ok(())
    }

    fn digits(&mut self) {
        while self.byte(0) == b'_' || self.byte(0).is_ascii_digit() {
            self.pos += 1;
        }
    }

    /// Reads one escape; `pos` is at the backslash.
    fn escape(&mut self) -> Res<char> {
        let start = self.pos;
        self.pos += 1;
        let c = self.peek().unwrap_or('\n');
        self.pos += if c == '\n' { 0 } else { c.len_utf8() };
        Ok(match c {
            'n' => '\n',
            't' => '\t',
            'r' => '\r',
            '0' => '\0',
            '\\' | '"' | '\'' | '{' | '}' => c,
            'u' if self.byte(0) == b'{' => {
                let hex = self.pos + 1;
                while self.byte(0).is_ascii_hexdigit() || self.pos < hex {
                    self.pos += 1;
                }
                let v = u32::from_str_radix(&self.src[hex..self.pos], 16).ok().and_then(char::from_u32);
                match (v, self.byte(0)) {
                    (Some(v), b'}') => {
                        self.pos += 1;
                        v
                    }
                    _ => return err("E0003", start, self.pos, "invalid `\\u{...}` escape"),
                }
            }
            '\n' => return err("E0003", start, self.pos, "this string is never closed"),
            _ => {
                let d = Diag::error("E0003", Span::new(start, self.pos), "unknown escape sequence");
                // `\x1b` and `\u001b`
                let digits = match c {
                    'x' => 2,
                    'u' => 4,
                    _ => 0,
                };
                let hex = self.src[self.pos..self.end].get(..digits).unwrap_or("");
                let v = u32::from_str_radix(hex, 16).ok().and_then(char::from_u32);
                if v.is_some() && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                    self.pos += digits;
                    let at = Span::new(start, self.pos);
                    let hex = hex.trim_start_matches('0');
                    self.diags.push(d.fix(at, format!("\\u{{{}}}", if hex.is_empty() { "0" } else { hex })));
                } else {
                    let help = "a backslash is `\\\\`; text between `\"\"\"` has no escapes";
                    self.diags.push(d.help(help));
                }
                ' '
            }
        })
    }

    fn character(&mut self) -> Res<()> {
        let start = self.pos;
        let about = "text uses double quotes; `'` is for one character";
        let prefix = self.prefix();
        if prefix.is_none() && !self.src[start..self.end].starts_with("''") {
            self.pos += 1;
            let known = self.diags.len();
            let c = match self.peek() {
                Some('\\') => self.escape().ok(),
                Some(c) if c != '\n' => {
                    self.pos += c.len_utf8();
                    Some(c)
                }
                _ => None,
            };
            if let (Some(c), b'\'') = (c, self.byte(0)) {
                self.pos += 1;
                self.push(Tok::Char(c), start);
                return Ok(());
            }
            self.diags.truncate(known);
        }
        self.pos = start + 1;
        if self.src[start..self.end].starts_with("'''") {
            let at = Span::new(start, start + 3);
            let d = Diag::error("E0003", at, "text of several lines is written between `\"\"\"`");
            let body = start + 3;
            let Some(len) = self.src[body..self.end].find("'''") else { return Err(Box::new(d)) };
            let inner = &self.src[body..body + len];
            self.pos = body + len + 3;
            let certain = prefix.is_none() && !inner.contains("\"\"\"") && !inner.ends_with('"');
            let fixed = format!("\"\"\"{inner}\"\"\"");
            self.diags.push(if certain { d.fix(Span::new(start, self.pos), fixed) } else { d });
            self.push(Tok::Str(Vec::new()), start);
            return Ok(());
        }
        self.quoted(start, '\'', prefix, about)
    }

    /// The letter directly before a quote, as in `f"..."`.
    fn prefix(&self) -> Option<char> {
        let Some(Token { tok: Tok::Ident(n), span, .. }) = self.out.last() else { return None };
        let c = n.to_ascii_lowercase().chars().next()?;
        (n.len() == 1 && span.end as usize == self.pos && matches!(c, 'f' | 'r' | 'b' | 'u')).then_some(c)
    }

    /// Text with a prefix or other quotes; `pos` is after the quote.
    fn quoted(&mut self, quote: usize, q: char, prefix: Option<char>, about: &str) -> Res<()> {
        let Some(prefix) = prefix else { return self.foreign_text(quote, q, None, about) };
        let start = self.out.pop().unwrap().span.start as usize;
        let rest = &self.src[self.pos..self.end];
        match prefix {
            'f' => {
                let about = "text needs no `f` in front; `{...}` always inserts a value";
                self.foreign_text(start, q, Some("{"), about)
            }
            'u' => self.foreign_text(start, q, None, "text needs no `u` in front"),
            'r' => {
                let d = Diag::error(
                    "E0003",
                    Span::new(start, quote + 1),
                    "text without escapes is written between `\"\"\"`",
                );
                let line = rest.lines().next().unwrap_or("");
                let Some(len) = line.find(q) else { return Err(Box::new(d)) };
                self.pos += len + 1;
                let certain = !line[..len].ends_with('\\')
                    && !line[..len].ends_with('"')
                    && !line[..len].contains("\"\"\"");
                let fixed = format!("\"\"\"{}\"\"\"", &line[..len]);
                self.diags.push(if certain { d.fix(Span::new(start, self.pos), fixed) } else { d });
                self.push(Tok::Str(Vec::new()), start);
                Ok(())
            }
            _ => err(
                "E0003",
                start,
                quote + 1,
                "FLASH has no byte text; a list of `u8` or plain text does the job",
            ),
        }
    }

    /// Reports text written as in another language and reads it as text.
    fn foreign_text(&mut self, start: usize, q: char, holes: Option<&str>, about: &str) -> Res<()> {
        let d = Diag::error("E0003", Span::new(start, self.pos), about);
        let Some((len, text)) = requote(&self.src[self.pos..self.end], q, holes) else {
            return Err(Box::new(match q {
                '`' => d.help("text of several lines is written between `\"\"\"`; it takes no values"),
                _ => d,
            }));
        };
        self.pos += len;
        self.diags.push(d.fix(Span::new(start, self.pos), format!("\"{text}\"")));
        self.push(Tok::Str(Vec::new()), start);
        Ok(())
    }

    fn string(&mut self) -> Res<()> {
        let start = self.pos;
        let raw = self.src[start..self.end].starts_with("\"\"\"");
        match self.prefix() {
            Some('f') if raw => {
                let at = self.out.last().unwrap().span;
                let d = Diag::error("E0003", at, "text between `\"\"\"` cannot insert values");
                return Err(Box::new(d.help("join lines instead, as in `\"a {x}\\n\" + \"b {y}\\n\"`")));
            }
            Some(_) if raw => {
                let at = self.out.pop().unwrap().span;
                self.diags.push(Diag::error("E0003", at, "text needs no prefix").fix(at, ""));
            }
            None => {}
            prefix => {
                self.pos += 1;
                return self.quoted(start, '"', prefix, "");
            }
        }
        if raw {
            return self.raw_string();
        }
        self.pos += 1;
        let mut parts = Vec::new();
        let mut text = String::new();
        // The first unknown escape of a regular expression, and whether one
        // surely belongs to a pattern; `\\d` after which `{4}` is no value.
        let (mut wrong, mut certain, mut pattern, mut count) = (None, false, false, None);
        loop {
            match self.peek() {
                None | Some('\n') => return err("E0003", start, self.pos, "this string is never closed"),
                Some('"') => {
                    self.pos += 1;
                    break;
                }
                Some('\\') if self.byte(1) == b'(' && self.swift_value() => {}
                Some('\\') if patterns::is_escape(self.byte(1)) => {
                    wrong = wrong.or(Some(self.pos));
                    certain |= !matches!(self.byte(1), b'/' | b'-' | b'$');
                    self.pos += 2;
                }
                Some('\\') => {
                    pattern |= self.byte(1) == b'\\' && patterns::is_escape(self.byte(2));
                    text.push(self.escape()?);
                }
                Some('{') => {
                    if !text.is_empty() {
                        parts.push(StrPart::Text(std::mem::take(&mut text)));
                    }
                    let open = self.pos;
                    self.pos += 1;
                    let inner = self.pos;
                    self.skip_interp(open)?;
                    if patterns::is_count(&self.src[inner..self.pos]) {
                        count = count.or(Some(Span::new(open, self.pos + 1)));
                    }
                    parts.push(StrPart::Interp(Span::new(inner, self.pos)));
                    self.pos += 1;
                }
                Some(c) => {
                    self.pos += c.len_utf8();
                    text.push(c);
                }
            }
        }
        if !text.is_empty() {
            parts.push(StrPart::Text(text));
        }
        let d = match (wrong, count) {
            (Some(at), _) => Some(Diag::error("E0003", Span::new(at, at + 2), "unknown escape sequence")),
            (None, Some(at)) if pattern => Some(count_inserted(self.src, at)),
            _ => None,
        };
        if let Some(d) = d {
            let right = patterns::rewrite(&self.src[start..self.pos]).filter(|_| certain || wrong.is_none());
            self.diags.push(match right {
                Some(r) => d
                    .help(format!("a pattern is best written between `\"\"\"`, without escapes: `{r}`"))
                    .fix(Span::new(start, self.pos), r),
                None => d.help("a backslash is `\\\\`; text between `\"\"\"` has no escapes"),
            });
            parts.clear();
        }
        self.push(Tok::Str(parts), start);
        Ok(())
    }

    /// `\(x)` in text, which is `{x}`.
    fn swift_value(&mut self) -> bool {
        let start = self.pos;
        let mut depth = 0;
        let close = self.src[start..self.end].find(|c| {
            depth += i32::from(c == '(') - i32::from(c == ')');
            matches!(c, '"' | '\n') || c == ')' && depth == 0
        });
        let Some(len) = close.filter(|n| *n > 2 && self.src[start + n..].starts_with(')')) else {
            return false;
        };
        if self.src[start + 1..start + len].contains('\\') {
            return false; // `\(\d+\)` is a pattern.
        }
        self.pos = start + len + 1;
        let at = Span::new(start, self.pos);
        let right = format!("{{{}}}", &self.src[start + 2..start + len]);
        let d = Diag::error("E0003", at, "a value goes into text between `{` and `}`");
        self.diags.push(d.help(format!("write `{right}`")).fix(at, right));
        true
    }

    /// `"""` text: several lines, taken as they are. Drops a line break after
    /// the opening quotes, the last line if it is blank, and the indentation
    /// that all lines share.
    fn raw_string(&mut self) -> Res<()> {
        let start = self.pos;
        let body = start + 3;
        let Some(len) = self.src[body..self.end].find("\"\"\"") else {
            return err("E0003", start, body, "this `\"\"\"` text is never closed");
        };
        self.pos = body + len + 3;
        let raw = self.src[body..body + len].replace("\r\n", "\n");
        let text = match raw.strip_prefix('\n') {
            None => raw,
            Some(block) => {
                let mut lines: Vec<&str> = block.split('\n').collect();
                if lines.last().is_some_and(|l| l.trim().is_empty()) {
                    lines.pop();
                }
                let indent = |l: &&str| l.len() - l.trim_start_matches(' ').len();
                let shared = lines.iter().filter(|l| !l.trim().is_empty()).map(indent).min().unwrap_or(0);
                let cut = |l: &&str| l.get(shared..).unwrap_or("").to_string();
                lines.iter().map(cut).collect::<Vec<_>>().join("\n")
            }
        };
        let parts = if text.is_empty() { Vec::new() } else { vec![StrPart::Text(text)] };
        self.push(Tok::Str(parts), start);
        Ok(())
    }

    /// Moves to the `}` that closes the interpolation, stepping over nested
    /// strings (which may hold interpolations) and character literals.
    fn skip_interp(&mut self, open: usize) -> Res<()> {
        // One entry per open construct: `{` for an interpolation, `"` for a string.
        let mut stack = vec!['{'];
        loop {
            let in_string = stack.last() == Some(&'"');
            match self.peek() {
                None | Some('\n') => {
                    return Err(Box::new(
                        Diag::error("E0003", Span::new(open, open + 1), "this `{` is never closed")
                            .help("write `\\{` for a literal brace"),
                    ))
                }
                Some('\\') => {
                    self.pos += 1;
                    self.pos += self.peek().filter(|c| *c != '\n').map_or(0, char::len_utf8);
                    continue;
                }
                Some('"') if in_string => {
                    stack.pop();
                }
                Some('"') => stack.push('"'),
                Some('{') => stack.push('{'),
                Some('}') if !in_string => {
                    stack.pop();
                    if stack.is_empty() {
                        return Ok(());
                    }
                }
                Some('\'') if !in_string && self.byte(2) == b'\'' => self.pos += 2,
                Some(c) => {
                    self.pos += c.len_utf8();
                    continue;
                }
            }
            self.pos += 1;
        }
    }
}

/// `{4}` at `at` in a pattern.
pub fn count_inserted(src: &str, at: Span) -> Diag {
    let text = &src[at.start as usize..at.end as usize];
    Diag::error("E0003", at, format!("`{text}` in text inserts a value; it is not a repetition"))
}

/// Rewrites text for double quotes. `src` starts after the opening quote `q`
/// and `holes` is what starts an inserted value. Gives the length up to and
/// with the closing quote, and the new text without quotes.
fn requote(src: &str, q: char, holes: Option<&str>) -> Option<(usize, String)> {
    let (mut out, mut at) = (String::new(), 0);
    loop {
        let rest = &src[at..];
        let c = rest.chars().next()?;
        let next = rest[c.len_utf8()..].chars().next();
        at += c.len_utf8();
        match c {
            _ if c == q => return Some((at, out)),
            '\n' => return None,
            '\\' => {
                let next = next.filter(|n| *n != '\n')?;
                at += next.len_utf8();
                if !matches!(next, '\'' | '`' | '$') {
                    out.push('\\');
                }
                out.push(next);
            }
            '"' => out.push_str("\\\""),
            '{' if holes == Some("{") && next == Some('{') => {
                at += 1;
                out.push_str("\\{");
            }
            '}' => {
                at += usize::from(holes == Some("{") && next == Some('}'));
                out.push_str("\\}");
            }
            '$' if holes == Some("${") && next == Some('{') => {}
            '{' if holes == Some("{") || (holes == Some("${") && src[..at - 1].ends_with('$')) => {
                let mut depth = 1;
                let len = src[at..].find(|c| {
                    depth += i32::from(c == '{') - i32::from(c == '}');
                    depth == 0 || c == '\n' || c == q
                })?;
                if !src[at + len..].starts_with('}') {
                    return None;
                }
                out.push_str(&src[at - 1..=at + len]);
                at += len + 1;
            }
            '{' => out.push_str("\\{"),
            c => out.push(c),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(src: &str) -> Vec<Tok> {
        lex(src, 0, src.len()).0.unwrap().into_iter().map(|t| t.tok).collect()
    }

    #[test]
    fn layout_tokens() {
        use Tok::*;
        let id = |s: &str| Ident(s.into());
        assert_eq!(
            kinds("a =>\n  b\n\n  # note\n  c\nd"),
            vec![
                id("a"),
                Sym("=>"),
                Newline,
                Indent,
                id("b"),
                Newline,
                id("c"),
                Newline,
                Dedent,
                id("d"),
                Newline,
                Eof
            ]
        );
    }

    #[test]
    fn lines_join_after_operators_and_in_brackets() {
        for src in ["a +\n      b", "f(\n  a,\n b\n)"] {
            let n = kinds(src).iter().filter(|t| **t == Tok::Newline).count();
            assert_eq!(n, 1, "{src}");
        }
    }

    #[test]
    fn numbers_and_ranges() {
        assert_eq!(kinds("0..1_0")[..3], [Tok::Int(0), Tok::Sym(".."), Tok::Int(10)]);
        assert_eq!(kinds("0xff 1.5e-3")[..2], [Tok::Int(255), Tok::Float(0.0015)]);
        for bad in ["10u8", "0b2", "0x", "99999999999999999999", "1e999"] {
            assert_eq!(lex(bad, 0, bad.len()).1[0].code, "E0002", "{bad}");
        }
    }

    #[test]
    fn errors_never_panic_on_odd_input() {
        for bad in [
            "\"",
            "'",
            "\"\\",
            "'\\",
            "\"\\u{",
            "\"{",
            "\"{\"",
            "é",
            "(",
            "]",
            "\t",
            "\"\\é\"",
            "\"{'\\",
            "\"\\u{é}\"",
        ] {
            assert!(!lex(bad, 0, bad.len()).1.is_empty() || bad == "\t", "{bad}");
        }
    }

    #[test]
    fn nested_strings_in_interpolation() {
        let toks = kinds(r#""a{f("}{x}")}b""#);
        let Tok::Str(parts) = &toks[0] else { panic!() };
        assert_eq!(parts.len(), 3);
    }
}
