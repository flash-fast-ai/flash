//! `{ ... }` blocks, maps and struct literals from other languages, rewritten
//! the way FLASH writes them. One error and one fix cover a whole program.

use super::{Tok, Token};
use crate::diag::Span;

/// Rewrites every brace in a program. `toks` are its tokens without layout,
/// where `leads_line` is set on the first token of every line. If a brace has
/// no certain equivalent, gives its index.
pub fn rewrite(src: &str, toks: &[Token]) -> Result<(Span, String), usize> {
    let first = toks.iter().position(|t| matches!(t.tok, Tok::Sym("{" | "}"))).unwrap_or(0);
    let close = pairs(toks).ok_or(first)?;
    let mut r = Rewriter { src, toks, close, edits: Vec::new(), inline: Vec::new() };
    for (i, t) in toks.iter().enumerate() {
        if t.tok == Tok::Sym("{") {
            r.brace(i).ok_or(i)?;
        }
    }
    r.merge().ok_or(first)
}

/// The closing token of every bracket, by the index of the opening one.
fn pairs(toks: &[Token]) -> Option<Vec<usize>> {
    let (mut close, mut open) = (vec![0; toks.len()], Vec::new());
    for (i, t) in toks.iter().enumerate() {
        let want = match t.tok {
            Tok::Sym("(" | "[" | "{") => {
                open.push(i);
                continue;
            }
            Tok::Sym(")") => "(",
            Tok::Sym("]") => "[",
            Tok::Sym("}") => "{",
            _ => continue,
        };
        let from = open.pop().filter(|o| toks[*o].tok == Tok::Sym(want))?;
        close[from] = i;
    }
    open.is_empty().then_some(close)
}

struct Rewriter<'a> {
    src: &'a str,
    toks: &'a [Token],
    close: Vec<usize>,
    edits: Vec<(usize, usize, String)>,
    /// The ends of the one-line blocks seen so far.
    inline: Vec<usize>,
}

impl Rewriter<'_> {
    /// All edits as one.
    fn merge(mut self) -> Option<(Span, String)> {
        self.edits.sort_by_key(|e| (e.0, e.1));
        let (first, last) = (self.edits.first()?.0, self.edits.last()?.1);
        let (mut out, mut at) = (String::new(), first);
        for (from, to, text) in &self.edits {
            out.push_str(self.src.get(at..*from)?); // `None` if edits overlap.
            out.push_str(text);
            at = *to;
        }
        Some((Span::new(first, last), out))
    }
    fn start(&self, i: usize) -> usize {
        self.toks[i].span.start as usize
    }
    fn end(&self, i: usize) -> usize {
        self.toks[i].span.end as usize
    }
    fn sym(&self, i: usize, s: &str) -> bool {
        matches!(self.toks[i].tok, Tok::Sym(x) if x == s)
    }
    fn edit(&mut self, from: usize, to: usize, text: impl Into<String>) {
        self.edits.push((from, to, text.into()));
    }
    /// The first token of the line that token `i` is on.
    fn line(&self, i: usize) -> usize {
        (0..=i).rev().find(|j| self.toks[*j].leads_line).unwrap_or(0)
    }
    /// The white space before the first token of a line.
    fn indent(&self, first: usize) -> &str {
        let before = &self.src[..self.start(first)];
        &before[before.rfind('\n').map_or(0, |n| n + 1)..]
    }
    /// The commas of a map or struct body, and its last token.
    fn separators(&self, open: usize) -> Vec<usize> {
        let (mut out, mut i) = (Vec::new(), open + 1);
        while i < self.close[open] {
            match self.toks[i].tok {
                Tok::Sym("(" | "[" | "{") => i = self.close[i],
                Tok::Sym("," | ";") => out.push(i),
                _ => {}
            }
            i += 1;
        }
        out
    }

    fn brace(&mut self, i: usize) -> Option<()> {
        let close = self.close[i];
        let pair = |a: usize| self.sym(a + 1, ":") && !self.sym(a + 2, ":");
        let key = matches!(self.toks[i + 1].tok, Tok::Str(_) | Tok::Int(_)) && pair(i + 1);
        let prev = i.checked_sub(1)?;
        let head = self.line(if self.toks[i].leads_line { prev } else { i });
        let is_struct = matches!(&self.toks[head].tok, Tok::Kw("struct"))
            || matches!(&self.toks[head].tok, Tok::Ident(w) if w == "class")
            || self.toks[prev].tok == Tok::Kw("struct");
        let is_list = i > 2 && self.sym(i - 2, "]") && self.sym(i - 3, "[");
        if is_list && matches!(self.toks[prev].tok, Tok::Ident(_)) {
            // `[]string{"a"}`
            self.edit(self.start(i - 3), self.end(i), "[");
            self.edit(self.start(close), self.end(close), "]");
            return Some(());
        }
        match &self.toks[prev].tok {
            _ if is_struct => self.fields(i, prev),
            Tok::Sym("=>" | "->") if !key => self.block(i, prev, head, ""),
            Tok::Sym(")" | "]" | "|" | "||" | "++" | "--" | ">" | ">>" | "?") | Tok::Kw("else" | "for") => {
                self.block(i, prev, head, " =>")
            }
            Tok::Sym(_) | Tok::Kw("ret" | "in") => self.map(i),
            Tok::Ident(w) if w == "return" => self.map(i),
            Tok::Ident(w)
                if w.starts_with(|c: char| c.is_ascii_uppercase())
                    && matches!(self.toks[i + 1].tok, Tok::Ident(_))
                    && pair(i + 1) =>
            {
                self.edit(self.end(prev), self.end(i), "(");
                self.gap_after(i);
                self.edit(self.gap_before(close), self.end(close), ")");
                Some(())
            }
            _ => self.block(i, prev, head, " =>"),
        }
    }

    /// Drops the spaces between `{` and the next token on the same line.
    fn gap_after(&mut self, i: usize) {
        if !self.toks[i + 1].leads_line {
            self.edit(self.end(i), self.start(i + 1), "");
        }
    }
    /// Where the spaces before a closing brace start.
    fn gap_before(&self, close: usize) -> usize {
        if self.toks[close].leads_line {
            self.start(close)
        } else {
            self.end(close - 1)
        }
    }

    fn map(&mut self, open: usize) -> Option<()> {
        let close = self.close[open];
        if close == open + 1 {
            self.edit(self.start(open), self.end(close), "[:]");
            return Some(());
        }
        let mut keys = vec![open + 1];
        keys.extend(self.separators(open).iter().map(|c| c + 1).filter(|k| *k < close));
        for k in keys {
            if !self.sym(k + 1, ":") {
                return None;
            }
            if let Tok::Ident(name) = &self.toks[k].tok {
                // `{a: 1}` means the text "a" in JavaScript and the variable
                // `a` in Python. It is text if nothing else is called `a`.
                let other = |j: usize| {
                    matches!(&self.toks[j].tok, Tok::Ident(n) if n == name)
                        && !self.sym(j + 1, ":")
                        && !(j > 0 && self.sym(j - 1, "."))
                };
                if (0..self.toks.len() - 1).any(other) {
                    return None;
                }
                self.edit(self.start(k), self.end(k), format!("\"{name}\""));
            }
        }
        self.edit(self.start(open), self.end(open), "[");
        self.edit(self.start(close), self.end(close), "]");
        Some(())
    }

    fn fields(&mut self, open: usize, prev: usize) -> Option<()> {
        let close = self.close[open];
        if close == open + 1 || (open..close).any(|j| self.sym(j, "(") || self.sym(j, "=")) {
            return None;
        }
        self.edit(self.end(prev), self.end(open), ":");
        for c in self.separators(open) {
            if c + 1 == close || self.toks[c + 1].leads_line {
                self.edit(self.start(c), self.end(c), "");
            }
        }
        self.end_block(close)
    }

    fn block(&mut self, open: usize, prev: usize, head: usize, arrow: &str) -> Option<()> {
        let (close, body) = (self.close[open], open + 1);
        // A comment before the brace would swallow the arrow.
        if close == body || !self.src[self.end(prev)..self.start(open)].trim().is_empty() {
            return None;
        }
        if self.toks[body].leads_line {
            if self.indent(body).len() <= self.indent(head).len() {
                return None;
            }
            self.edit(self.end(prev), self.end(open), arrow);
            return self.end_block(close);
        }
        if (body..=close).any(|j| self.toks[j].leads_line) {
            return None;
        }
        // On one line. After `} }`, an `else` would move to the inner `if`.
        let after = &self.toks[close + 1];
        let has_else = !after.leads_line && after.tok == Tok::Kw("else");
        if has_else && self.sym(close - 1, "}") {
            return None;
        }
        let nested = self.inline.iter().any(|end| *end > open);
        self.inline.push(close);
        let ends = self.separators(open).into_iter().filter(|s| self.sym(*s, ";")).collect::<Vec<_>>();
        if ends.iter().all(|s| s + 1 == close) {
            let space = if self.end(open) == self.start(body) { " " } else { "" };
            self.edit(self.end(prev), self.end(open), format!("{arrow}{space}"));
            for s in ends {
                self.edit(self.start(s), self.end(s), "");
            }
            return self.end_block(close);
        }
        // Several statements need lines of their own.
        if nested || has_else {
            return None;
        }
        let line = format!("\n{}    ", self.indent(head));
        self.edit(self.end(prev), self.start(body), format!("{arrow}{line}"));
        for s in ends {
            let last = s + 1 == close;
            let to = if last { self.end(s) } else { self.start(s + 1) };
            self.edit(self.start(s), to, if last { "" } else { &line });
        }
        self.end_block(close)
    }

    fn end_block(&mut self, close: usize) -> Option<()> {
        let (from, to) = (self.start(close), self.end(close));
        let next = &self.toks[close + 1];
        let shares_line = !next.leads_line && next.tok != Tok::Eof;
        if shares_line {
            match next.tok {
                Tok::Kw("else") if self.toks[close].leads_line => {
                    self.edit(from, next.span.start as usize, "");
                    return Some(());
                }
                Tok::Kw("else") | Tok::Sym(")" | "]" | "}" | "," | ";") => {}
                _ => return None,
            }
        }
        if !self.toks[close].leads_line {
            self.edit(self.end(close - 1), to, "");
        } else if shares_line || !self.src[to..].lines().next().unwrap_or("").trim().is_empty() {
            self.edit(from, to, "");
        } else {
            // The brace had a line of its own.
            let line = from - self.indent(close).len();
            match self.src[to..].find('\n') {
                Some(n) => self.edit(line, to + n + 1, ""),
                None => self.edit(line - 1, to, ""),
            }
        }
        Some(())
    }
}
