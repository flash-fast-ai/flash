//! Tokens to syntax tree: recursive descent with one token of lookahead
//! (two for named arguments). Grammar: specs/grammar.md.

use crate::ast::*;
use crate::diag::{Diag, Span};
use crate::lexer::{self, StrPart, Tok, Token};

pub mod habits;

type Res<T> = Result<T, Box<Diag>>;

const STEPS: &str = "a range has no step; `xs.reversed()` turns a list round";

/// Deeper nesting than this is an error rather than a stack overflow.
const MAX_DEPTH: u32 = 256;

/// Parses the program in `src[..user_len]` and the library after it.
pub fn parse(src: &str, user_len: usize) -> (Module, Vec<Diag>) {
    let mut module = Module::default();
    let mut diags = Vec::new();
    if src.len() > u32::MAX as usize {
        return (module, vec![Diag::error("E0008", Span::default(), "source file is larger than 4 GiB")]);
    }
    for (from, to) in [(0, user_len), (user_len, src.len())] {
        let (toks, found) = lexer::lex(src, from, to);
        diags.extend(found);
        let Some(toks) = toks else { continue };
        let mut p = Parser { src, toks, pos: 0, depth: 0, inline: 0, diags: Vec::new() };
        while p.peek() != &Tok::Eof {
            let (first, before) = (p.pos, sizes(&module));
            let start = p.span().start;
            if let Err(d) = p.item(&mut module) {
                p.diags.push(*d);
                p.recover();
            }
            let end = p.prev_span().end;
            if p.diags.iter().chain(&diags).any(|d| (start..=end).contains(&d.span.start)) {
                // What follows a mistake may not be what was meant.
                module.fns.truncate(before[0]);
                module.structs.truncate(before[1]);
                module.tests.truncate(before[2]);
                module.script.truncate(before[3]);
                let names = p.toks[first..].iter().take(4).filter_map(|t| match &t.tok {
                    Tok::Ident(n) => Some(n.clone()),
                    _ => None,
                });
                module.broken.extend(names);
            }
        }
        diags.append(&mut p.diags);
    }
    diags.sort_by_key(|d| d.span.start);
    (module, diags)
}

fn sizes(m: &Module) -> [usize; 4] {
    [m.fns.len(), m.structs.len(), m.tests.len(), m.script.len()]
}

struct Parser<'a> {
    src: &'a str,
    toks: Vec<Token>,
    pos: usize,
    depth: u32,
    /// How many one-line bodies enclose the current position. Inside one, an
    /// `else` that starts a line belongs to an outer `if`.
    inline: u32,
    diags: Vec<Diag>,
}

impl Parser<'_> {
    fn peek(&self) -> &Tok {
        &self.toks[self.pos].tok
    }
    fn span(&self) -> Span {
        self.toks[self.pos].span
    }
    /// The span of the last token consumed, ignoring layout.
    fn prev_span(&self) -> Span {
        let layout = |t: &&Token| !matches!(t.tok, Tok::Newline | Tok::Indent | Tok::Dedent);
        self.toks[..self.pos].iter().rev().find(layout).map_or(Span::default(), |t| t.span)
    }
    fn bump(&mut self) -> Tok {
        let t = self.toks[self.pos].tok.clone();
        if t != Tok::Eof {
            self.pos += 1;
        }
        t
    }
    fn is(&self, s: &str) -> bool {
        matches!(self.peek(), Tok::Kw(x) | Tok::Sym(x) if *x == s)
    }
    fn eat(&mut self, s: &str) -> bool {
        let yes = self.is(s);
        if yes {
            self.pos += 1;
        }
        yes
    }
    fn unexpected(&self, wanted: &str) -> Box<Diag> {
        let found = self.peek().describe();
        let span = self.span();
        let word = match self.peek() {
            Tok::Kw(w) if lexer::RESERVED.contains(w) => {
                let d =
                    Diag::error("E0007", span, format!("`{w}` is reserved for a future version of FLASH"));
                return Box::new(match habits::no_such(w).filter(|_| wanted == "an expression") {
                    Some(help) => d.help(help),
                    None => d.help("use another name"),
                });
            }
            Tok::Ident(w) => &w[..],
            Tok::Sym(s) => s,
            _ => "",
        };
        let d = Diag::error("E0101", span, format!("expected {wanted}, found {found}"));
        Box::new(match word {
            "as" => d.help("convert with the type name, as in `f64(x)`"),
            "elif" => d.help("FLASH writes `else if`").fix(span, "else if"),
            "++" | "--" => d.help("change the variable in a statement of its own, as in `i += 1`"),
            ":=" => d.help("declare the variable before, as in `let n = xs.len`"),
            _ if wanted == "a field or function name" && matches!(self.peek(), Tok::Str(_)) => {
                d.help("text is joined with `+`")
            }
            _ if matches!(self.peek(), Tok::Str(_))
                && self.pos > 0
                && matches!(self.toks[self.pos - 1].tok, Tok::Str(_)) =>
            {
                d.help("text is joined with `+`")
            }
            ":" if wanted == "`]`" => d.help(STEPS),
            "=" if wanted == "`)`" => {
                d.help("arguments are given by position; only a new struct names them, as in `P(x: 1)`")
            }
            _ => d,
        })
    }
    fn expect(&mut self, s: &str) -> Res<()> {
        if self.eat(s) {
            Ok(())
        } else {
            Err(self.unexpected(&format!("`{s}`")))
        }
    }
    fn name(&mut self, what: &str) -> Res<Name> {
        let span = self.span();
        match self.peek() {
            Tok::Ident(n) => {
                let text = n.clone();
                self.pos += 1;
                Ok(Name { text, span })
            }
            _ => Err(self.unexpected(what)),
        }
    }

    /// Skips to the next line that starts at the margin.
    fn recover(&mut self) {
        self.depth = 0;
        self.inline = 0;
        loop {
            self.bump();
            let t = &self.toks[self.pos];
            let start = t.span.start as usize;
            let at_margin = start == 0 || self.src.as_bytes()[start - 1] == b'\n';
            let layout = matches!(t.tok, Tok::Newline | Tok::Indent | Tok::Dedent)
                || self.is("else")
                || matches!(self.word(), "elif" | "except" | "catch" | "finally");
            if t.tok == Tok::Eof || (at_margin && !layout) {
                return;
            }
        }
    }

    fn deeper<T>(&mut self, f: impl FnOnce(&mut Self) -> Res<T>) -> Res<T> {
        if self.depth >= MAX_DEPTH {
            return Err(Box::new(Diag::error("E0103", self.span(), "this code is nested too deeply")));
        }
        self.depth += 1;
        let r = f(self);
        self.depth -= 1;
        r
    }

    /// An indented block just ended, so the next token starts a line.
    fn after_block(&self) -> bool {
        self.pos > 0 && self.toks[self.pos - 1].tok == Tok::Dedent
    }

    fn end_line(&mut self) -> Res<()> {
        match self.peek() {
            Tok::Newline => {
                self.pos += 1;
                Ok(())
            }
            Tok::Dedent | Tok::Eof => Ok(()),
            _ if self.after_block() => Ok(()),
            _ => Err(self.unexpected("the end of the line")),
        }
    }

    fn item(&mut self, m: &mut Module) -> Res<()> {
        let next_is_str = matches!(self.toks.get(self.pos + 1), Some(Token { tok: Tok::Str(_), .. }));
        let next_is_name = matches!(self.toks.get(self.pos + 1), Some(Token { tok: Tok::Ident(_), .. }));
        if self.main_guard()? {
            return self.end_line();
        }
        match self.peek() {
            Tok::Kw("fn") => {
                self.pos += 1;
                m.fns.push(self.function()?);
            }
            Tok::Kw("struct") => {
                self.pos += 1;
                m.structs.push(self.structure()?);
            }
            Tok::Ident(w) if w == "test" && next_is_str => {
                self.pos += 1;
                let Tok::Str(parts) = self.bump() else { unreachable!() };
                let name = match &parts[..] {
                    [] => String::new(),
                    [StrPart::Text(t)] => t.clone(),
                    _ => {
                        return Err(Box::new(Diag::error(
                            "E0101",
                            self.prev_span(),
                            "a test name is plain text",
                        )))
                    }
                };
                let body = self.body()?;
                m.tests.push(Test { name, body });
            }
            Tok::Ident(w) if next_is_name && matches!(&w[..], "def" | "func" | "function" | "fun") => {
                self.replace("fn", "a function starts with `fn`");
                self.pos += 1;
                m.fns.push(self.function()?);
            }
            Tok::Kw("pub" | "async") => return self.modifier(m),
            Tok::Ident(w) if matches!(&w[..], "export" | "public" | "private" | "static") => {
                return self.modifier(m);
            }
            Tok::Ident(w) if next_is_name && w == "type" && *self.ahead(2) == Tok::Kw("struct") => {
                // `type P struct`
                let at = self.span().to(self.toks[self.pos + 2].span);
                self.pos += 1;
                let name = self.name("a struct name")?;
                self.pos += 1;
                let d = Diag::error("E0101", at, "a struct is written `struct P: x: f64`");
                self.slip(d.fix(at, format!("struct {}", name.text)));
                self.fields(name)?;
            }
            Tok::Ident(w) if next_is_name && w == "class" => {
                let margin = |t: &Token| t.leads_line && self.src[..t.span.start as usize].ends_with('\n');
                let rest = &self.toks[self.pos + 1..];
                let end = rest.iter().position(margin).unwrap_or(rest.len());
                if rest[..end].iter().any(|t| matches!(t.tok, Tok::Sym("(" | "=") | Tok::Kw("fn"))) {
                    let d = Diag::error("E0101", self.span(), "FLASH has no `class`");
                    return Err(Box::new(d.help(habits::no_such("class").unwrap())));
                }
                self.replace("struct", "FLASH writes `struct` instead of `class`");
                self.pos += 1;
                m.structs.push(self.structure()?);
            }
            Tok::Kw("else") => {
                let d = self.unexpected("a statement");
                return Err(Box::new(d.help(
                    "an `else` on its own line pairs with an `if` that starts a statement in the same block",
                )));
            }
            _ => m.script.push(self.stmt()?),
        }
        self.end_line()
    }

    /// `pub fn`, `export function` or `async fn`: every item is visible.
    fn modifier(&mut self, m: &mut Module) -> Res<()> {
        let (at, next) = (self.span(), self.ahead(1).clone());
        let item = matches!(&next, Tok::Kw("fn" | "struct" | "let" | "mut" | "pub" | "async"))
            || matches!(&next, Tok::Ident(w) if matches!(&w[..], "def" | "func" | "function" | "class" | "const" | "async"));
        if !item {
            m.script.push(self.stmt()?);
            return self.end_line();
        }
        let d = Diag::error("E0101", at, format!("FLASH has no `{}`", self.text(at)));
        self.pos += 1;
        let gap = Span { start: at.start, end: self.span().start };
        self.slip(d.help("delete the word").fix(gap, ""));
        self.item(m)
    }

    fn function(&mut self) -> Res<Fn> {
        let name = self.name("a function name")?;
        if self.is("<") {
            let d = Diag::error("E0101", self.span(), "FLASH has no type parameters");
            return Err(Box::new(
                d.help("a parameter without a type takes any type, as in `fn first(xs) => xs[0]`"),
            ));
        }
        self.expect("(")?;
        let mut params = Vec::new();
        while !self.is(")") {
            if let Some(p) = self.foreign_param() {
                params.push(p);
            } else {
                let mutable = self.eat("mut");
                let name = self.name("a parameter name")?;
                let ty = if self.eat(":") { Some(self.type_expr()?) } else { None };
                params.push(Param { mutable, name, ty });
            }
            if self.is("=") {
                let d = Diag::error("E0101", self.span(), "a parameter has no default value");
                return Err(Box::new(
                    d.help("give the value in every call, or write a second function that calls this one"),
                ));
            }
            if !self.eat(",") {
                break;
            }
        }
        self.expect(")")?;
        let (before, at) = (self.prev_span(), self.span());
        let arrow = self.is("->") && *self.ahead(1) != Tok::Newline;
        let colon = self.is(":") && *self.ahead(1) != Tok::Newline;
        // `fn f() i64 =>`
        let bare = matches!(self.peek(), Tok::Ident(_)) && matches!(self.ahead(1), Tok::Sym("=>"));
        let ret = if arrow || colon || bare {
            self.pos += usize::from(!bare);
            let nothing = matches!(self.word(), "None" | "void" | "Void" | "Unit" | "none")
                && !matches!(self.ahead(1), Tok::Sym("|"))
                || self.is("(");
            if nothing {
                self.pos += if self.is("(") { 2 } else { 1 };
                let d = Diag::error("E0101", at, "a function that returns nothing has no return type");
                self.slip(d.fix(Span { start: before.end, end: self.prev_span().end }, ""));
                None
            } else {
                if arrow {
                    let d = Diag::error("E0101", at, "a return type is written with `:`")
                        .help("write `fn f(): i64 => ...`");
                    self.slip(d.fix(Span { start: before.end, end: at.end }, ":"));
                } else if bare {
                    let end = Span { start: before.end, end: before.end };
                    self.slip(Diag::error("E0101", at, "a return type is written with `:`").fix(end, ":"));
                }
                Some(self.type_expr()?)
            }
        } else {
            None
        };
        let body = self.body()?;
        Ok(Fn { name, params, ret, body })
    }

    fn type_expr(&mut self) -> Res<TypeExpr> {
        let (start, known) = (self.span(), self.diags.len());
        let (t, odd) = self.type_or_foreign()?;
        if odd {
            // The outermost type repairs the types inside it.
            self.diags.truncate(known);
            let (at, right) = (start.to(self.prev_span()), habits::type_text(&t));
            // `>>` may close the type around this one too.
            let at = if self.is(">") && self.text(self.span()) == ">>" {
                Span { start: at.start, end: self.span().start + 1 }
            } else {
                at
            };
            let d = Diag::error("E0101", at, format!("FLASH writes this type as `{right}`"));
            self.slip(d.fix(at, right));
        }
        Ok(t)
    }

    /// A type, and whether it was written as in another language.
    fn type_or_foreign(&mut self) -> Res<(TypeExpr, bool)> {
        self.deeper(|p| {
            let known = p.diags.len();
            let mut odd = false;
            if p.is("&") {
                p.pos += 1;
                if p.is("mut") {
                    let d = Diag::error("E0101", p.prev_span(), "a type has no `&`");
                    return Err(Box::new(d.help("a parameter that is changed is written `mut x: T`")));
                }
                odd = true;
            }
            let mut t = if p.eat("[") {
                if let Some(t) = p.foreign_type(None)? {
                    odd = true;
                    t
                } else {
                    let first = p.type_expr()?;
                    let t = if p.eat(":") {
                        TypeExpr::Map(Box::new(first), Box::new(p.type_expr()?))
                    } else {
                        TypeExpr::List(Box::new(first))
                    };
                    p.expect("]")?;
                    t
                }
            } else {
                let name = p.name("a type")?;
                match p.foreign_type(Some(&name))? {
                    Some(t) => {
                        odd = true;
                        t
                    }
                    None => TypeExpr::Name(name),
                }
            };
            loop {
                if p.or_none() {
                    t = TypeExpr::Opt(Box::new(t));
                    odd = true;
                    continue;
                }
                let count = if p.eat("??") { 2 } else { usize::from(p.eat("?")) };
                if count == 0 {
                    break;
                }
                for _ in 0..count {
                    t = TypeExpr::Opt(Box::new(t));
                }
            }
            Ok((t, odd || p.diags.len() > known))
        })
    }

    fn structure(&mut self) -> Res<Struct> {
        let name = self.name("a struct name")?;
        if self.is("=") || self.is("=>") {
            self.replace(":", "the fields of a struct follow a `:`");
        }
        self.fields(name)
    }

    fn fields(&mut self, name: Name) -> Res<Struct> {
        self.expect(":")?;
        let mut fields = Vec::new();
        if *self.peek() == Tok::Newline {
            self.pos += 1;
            if *self.peek() != Tok::Indent {
                return Err(self.unexpected("an indented list of fields"));
            }
            self.pos += 1;
            while *self.peek() != Tok::Dedent {
                self.field_line(&mut fields)?;
                self.end_line()?;
            }
            self.pos += 1;
        } else {
            self.field_line(&mut fields)?;
        }
        Ok(Struct { name, fields })
    }

    /// `x, y: f64, id: i32` — names before a `:` share its type.
    fn field_line(&mut self, fields: &mut Vec<(Name, TypeExpr)>) -> Res<()> {
        loop {
            if self.foreign_param().is_some() {
                return Ok(());
            }
            let mut names = vec![self.name("a field name")?];
            while self.eat(",") {
                names.push(self.name("a field name")?);
            }
            self.expect(":")?;
            let ty = self.type_expr()?;
            fields.extend(names.into_iter().map(|n| (n, ty.clone())));
            if !self.eat(",") {
                return Ok(());
            }
        }
    }

    /// `=>` followed by one statement on the same line or an indented block.
    fn body(&mut self) -> Res<Block> {
        self.foreign_body();
        self.expect("=>")?;
        self.deeper(|p| {
            let start = p.span();
            let mut stmts = Vec::new();
            if *p.peek() == Tok::Newline {
                p.pos += 1;
                if *p.peek() != Tok::Indent {
                    return Err(p.unexpected("an indented block after `=>`"));
                }
                p.pos += 1;
                let outer = std::mem::take(&mut p.inline);
                while *p.peek() != Tok::Dedent {
                    stmts.push(p.stmt()?);
                    p.end_line()?;
                }
                p.inline = outer;
                p.pos += 1;
            } else {
                p.inline += 1;
                stmts.push(p.stmt()?);
                p.inline -= 1;
            }
            let span = stmts.iter().fold(start, |a, s| a.to(s.span));
            Ok(Block { stmts, span })
        })
    }

    fn stmt(&mut self) -> Res<Stmt> {
        let start = self.span();
        if let Some(kind) = self.foreign_stmt()? {
            return Ok(Stmt { kind, span: start.to(self.prev_span()) });
        }
        let kind = if self.is("let") || self.is("mut") {
            let mutable = self.bump() == Tok::Kw("mut");
            if !mutable && self.is("mut") {
                let span = start.to(self.span());
                self.pos += 1;
                let d = Diag::error("E0101", span, "a mutable variable is declared with `mut` alone");
                self.slip(d.help("write `mut x = ...`").fix(span, "mut"));
            }
            if self.is("(") || matches!(self.ahead(1), Tok::Sym(",")) {
                let d = Diag::error("E0101", self.span(), "`let` declares one variable");
                return Err(Box::new(d.help(
                    "write one `let` per line; a function that returns several values returns a struct",
                )));
            }
            let name = self.name("a variable name")?;
            let ty = if self.eat(":") { Some(self.type_expr()?) } else { None };
            if matches!(self.peek(), Tok::Newline | Tok::Eof) {
                return Err(Box::new(
                    self.unexpected("`=`").help("a variable needs a first value, as in `mut n = 0`"),
                ));
            }
            if self.is(":=") {
                self.replace("=", "FLASH writes `=` instead of `:=`");
            }
            self.expect("=")?;
            if let Some(params) = self.lambda_params() {
                self.named_lambda(start, &name, &params)?;
                let init = Expr { kind: ExprKind::None, span: name.span };
                StmtKind::Let { mutable, name, ty, init }
            } else {
                StmtKind::Let { mutable, name, ty, init: self.expr()? }
            }
        } else if self.eat("while") {
            StmtKind::While { cond: self.cond()?, body: self.body()? }
        } else if self.eat("for") {
            if let Some(kind) = self.foreign_for()? {
                return Ok(Stmt { kind, span: start.to(self.prev_span()) });
            }
            let mut vars = vec![self.name("a loop variable")?];
            while self.eat(",") {
                vars.push(self.name("a loop variable")?);
            }
            self.expect("in")?;
            let start = self.expr()?;
            let inclusive = self.is("..=");
            let over = if inclusive || self.is("..") {
                self.pos += 1;
                Over::Range { start, end: self.expr()?, inclusive }
            } else {
                Over::Each(start)
            };
            StmtKind::For { vars, over, body: self.body()? }
        } else if self.eat("ret") {
            let bare = matches!(
                self.peek(),
                Tok::Newline | Tok::Dedent | Tok::Eof | Tok::Kw("else") | Tok::Sym(")" | "]" | "," | ":")
            );
            StmtKind::Ret(if bare { None } else { Some(self.expr()?) })
        } else if self.eat("break") {
            StmtKind::Break
        } else if self.eat("continue") {
            StmtKind::Continue
        } else {
            let e = self.expr()?;
            if self.foreign_assign(&e)? {
                return Ok(Stmt { kind: StmtKind::Expr(e), span: start.to(self.prev_span()) });
            }
            let op = match self.peek() {
                Tok::Sym("=") => Some(None),
                Tok::Sym(s) if s.len() > 1 && s.ends_with('=') => {
                    BinOp::from_symbol(&s[..s.len() - 1]).map(|(op, _)| Some(op))
                }
                _ => None,
            };
            match op {
                Some(op) => {
                    self.pos += 1;
                    StmtKind::Assign { target: e, op, value: self.expr()? }
                }
                None => StmtKind::Expr(e),
            }
        };
        Ok(Stmt { kind, span: start.to(self.prev_span()) })
    }

    fn cond(&mut self) -> Res<Cond> {
        let bind = if self.eat("let") {
            // `if let Some(x) = y`
            let start = self.span();
            let wrapped = self.word() == "Some" && *self.ahead(1) == Tok::Sym("(");
            self.pos += if wrapped { 2 } else { 0 };
            let n = self.name("a variable name")?;
            if wrapped {
                self.expect(")")?;
                let at = start.to(self.prev_span());
                self.slip(Diag::error("E0101", at, "`if let` takes the name alone").fix(at, &n.text[..]));
            }
            self.expect("=")?;
            Some(n)
        } else {
            None
        };
        let expr = self.expr()?;
        if bind.is_none() && self.is("=") {
            self.replace("==", "`=` changes a variable; `==` compares");
            self.pos += 1;
            self.expr()?;
        }
        Ok(Cond { bind, expr })
    }

    fn expr(&mut self) -> Res<Expr> {
        let e = self.binary(1)?;
        if !self.after_block() && (self.is("?") || self.is("if")) {
            return self.deeper(|p| p.conditional(e));
        }
        Ok(e)
    }

    fn binary(&mut self, min: u8) -> Res<Expr> {
        self.deeper(|p| {
            let mut left = p.unary()?;
            let mut chain = 0;
            loop {
                if p.after_block() {
                    break;
                }
                let word = p.word();
                let not_in = word == "not" && matches!(p.ahead(1), Tok::Kw("in"));
                if min <= 3 && (p.is("in") || not_in) {
                    // Each of these repeats the text before it in its fix.
                    chain += 100;
                    if chain > 10_000 {
                        return Err(Box::new(Diag::error("E0103", p.span(), "this expression is too long")));
                    }
                    left = p.membership(left)?;
                    continue;
                }
                let power = match word {
                    "and" => 2,
                    "or" => 1,
                    _ => 3,
                };
                if power >= min {
                    p.foreign_operator();
                }
                let Tok::Sym(s) = p.peek().clone() else { break };
                if s == "%"
                    && min <= 9
                    && matches!(left.kind, ExprKind::Str(_))
                    && p.src[..left.span.end as usize].ends_with('"')
                {
                    left = p.percent(left)?;
                    continue;
                }
                let Some((op, power)) = BinOp::from_symbol(s).filter(|o| o.1 >= min) else { break };
                let op_span = p.span();
                if let ExprKind::Binary(l, _, _, middle) = &left.kind {
                    if op.is_compare() && l.is_compare() && p.toks[p.pos - 1].tok != Tok::Sym(")") {
                        let middle = p.text(middle.span).to_string();
                        // Writing the middle twice must not run it twice.
                        let ordered = |o| matches!(o, BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge);
                        let simple =
                            ordered(op) && ordered(*l) && !middle.contains(['(', '[', '!', '?', '"']);
                        let d = Diag::error("E0102", op_span, "comparisons cannot be chained")
                            .help("join them with `&&`, as in `a < b && b < c`");
                        if !simple {
                            return Err(Box::new(d));
                        }
                        let at = Span { start: op_span.start, end: op_span.start };
                        p.slip(d.fix(at, format!("&& {middle} ")));
                    }
                }
                // A long flat chain still makes a deep tree.
                chain += 1;
                if chain > 10_000 {
                    return Err(Box::new(Diag::error("E0103", op_span, "this expression is too long")));
                }
                p.pos += 1;
                let leaves = op == BinOp::Else && (p.is("ret") || p.is("break") || p.is("continue"));
                let right = if leaves {
                    let s = p.stmt()?;
                    Expr { span: s.span, kind: ExprKind::Leave(Box::new(s)) }
                } else {
                    p.binary(power + 1)?
                };
                let span = left.span.to(right.span);
                left = Expr { kind: ExprKind::Binary(op, op_span, Box::new(left), Box::new(right)), span };
            }
            Ok(left)
        })
    }

    fn unary(&mut self) -> Res<Expr> {
        if self.value_prefix() {
            return self.deeper(Self::unary);
        }
        let start = self.span();
        let op = match self.peek() {
            Tok::Sym("-") => UnOp::Neg,
            Tok::Sym("!") => UnOp::Not,
            Tok::Sym("~") => UnOp::BitNot,
            Tok::Ident(w)
                if w == "not"
                    && (matches!(self.ahead(1), Tok::Ident(_) | Tok::Kw(_))
                        || *self.ahead(1) == Tok::Sym("(") && !self.src.contains("fn not(")) =>
            {
                return self.deeper(Self::not);
            }
            _ => {
                let e = self.postfix()?;
                return self.suffix(e);
            }
        };
        self.pos += 1;
        if let (UnOp::Neg, &Tok::Int(v)) = (op, self.peek()) {
            self.pos += 1;
            let span = start.to(self.prev_span());
            return Ok(Expr { kind: ExprKind::Int(-i128::from(v)), span });
        }
        let e = self.deeper(Self::unary)?;
        let span = start.to(e.span);
        Ok(Expr { kind: ExprKind::Unary(op, Box::new(e)), span })
    }

    /// `x as T` and `x ** y`, which bind tighter than any other operator.
    fn suffix(&mut self, mut e: Expr) -> Res<Expr> {
        for _ in 0..MAX_DEPTH {
            e = match self.peek() {
                _ if self.after_block() => return Ok(e),
                Tok::Sym("**") => self.power(e)?,
                Tok::Ident(w) if w == "as" => self.cast(e)?,
                _ => return Ok(e),
            };
        }
        Err(Box::new(Diag::error("E0103", self.span(), "this expression is too long")))
    }

    /// In `c ? a : b` a value follows the `?` directly.
    fn is_ternary(&self) -> bool {
        matches!(self.ahead(1), Tok::Str(_) | Tok::Int(_) | Tok::Float(_) | Tok::Char(_))
            || matches!(self.ahead(1), Tok::Kw("true" | "false") | Tok::Sym("("))
            || matches!(self.ahead(1), Tok::Ident(w) if !matches!(&w[..], "and" | "or" | "is" | "not" | "as" | "then" | "do" | "of"))
    }

    fn postfix(&mut self) -> Res<Expr> {
        let mut e = self.primary()?;
        for _ in 0..10_000 {
            if self.after_block() {
                return Ok(e);
            }
            let start = e.span;
            let kind = if self.eat(".") {
                let name = self.name("a field or function name")?;
                if self.eat("(") {
                    let mut args = vec![Arg { name: None, mutable: false, value: e }];
                    args.extend(self.args("")?);
                    ExprKind::Call { name, args, method: true }
                } else {
                    ExprKind::Field(Box::new(e), name)
                }
            } else if self.is("?") && self.is_ternary() {
                return Ok(e);
            } else if self.eat("?") {
                ExprKind::Try(Box::new(e))
            } else if self.eat("!") {
                ExprKind::Force(Box::new(e))
            } else if self.eat("[") {
                let lo = if self.is("..") || self.is(":") { None } else { Some(Box::new(self.expr()?)) };
                if self.is(":") {
                    if *self.ahead(1) == Tok::Sym(":") {
                        return Err(Box::new(self.unexpected("a range").help(STEPS)));
                    }
                    self.replace("..", "a range is written `a..b`, not `a:b`");
                }
                let kind = if self.eat("..") {
                    let hi = if self.is("]") { None } else { Some(Box::new(self.expr()?)) };
                    ExprKind::Slice(Box::new(e), lo, hi)
                } else {
                    ExprKind::Index(Box::new(e), lo.unwrap())
                };
                self.expect("]")?;
                kind
            } else {
                return Ok(e);
            };
            e = Expr { kind, span: start.to(self.prev_span()) };
        }
        Err(Box::new(Diag::error("E0103", self.span(), "this expression is too long")))
    }

    fn primary(&mut self) -> Res<Expr> {
        let start = self.span();
        if let Some(e) = self.macro_call() {
            return e;
        }
        let kind = match self.peek().clone() {
            Tok::Int(v) => {
                self.pos += 1;
                ExprKind::Int(v.into())
            }
            Tok::Float(v) => {
                self.pos += 1;
                ExprKind::Float(v)
            }
            Tok::Char(c) => {
                self.pos += 1;
                ExprKind::Char(c)
            }
            Tok::Kw(b @ ("true" | "false")) => {
                self.pos += 1;
                ExprKind::Bool(b == "true")
            }
            Tok::Str(parts) => {
                self.pos += 1;
                ExprKind::Str(self.pieces(parts)?)
            }
            Tok::Ident(_) if self.is_path() => return self.path(),
            Tok::Ident(text) => {
                self.pos += 1;
                if self.eat("(") {
                    let args = self.args(&text)?;
                    ExprKind::Call { name: Name { text, span: start }, args, method: false }
                } else if text == "none" {
                    ExprKind::None
                } else {
                    ExprKind::Name(text)
                }
            }
            Tok::Sym("(") => {
                self.pos += 1;
                let e = self.expr()?;
                if self.is(",") {
                    let d = Diag::error("E0101", start, "FLASH has no tuples");
                    return Err(Box::new(
                        d.help("use a list `[a, b]` for values of one type, or a `struct`"),
                    ));
                }
                self.expect(")")?;
                return Ok(Expr { kind: e.kind, span: start.to(self.prev_span()) });
            }
            Tok::Sym("[") => {
                self.pos += 1;
                self.collection()?
            }
            Tok::Kw("if") => {
                self.pos += 1;
                self.if_tail()?
            }
            _ => return Err(self.unexpected("an expression")),
        };
        Ok(Expr { kind, span: start.to(self.prev_span()) })
    }

    fn is_path(&self) -> bool {
        let colon = |n| *self.ahead(n) == Tok::Sym(":");
        let at = |n: usize| self.toks[(self.pos + n).min(self.toks.len() - 1)].span;
        colon(1) && colon(2) && at(1).end == at(2).start && at(1).start == at(0).end
    }

    /// Everything after the `if` keyword.
    fn if_tail(&mut self) -> Res<ExprKind> {
        let cond = self.cond()?;
        let then = self.body()?;
        let at = self.pos + usize::from(*self.peek() == Tok::Newline);
        let next = &self.toks[at];
        let elif = matches!(&next.tok, Tok::Ident(w) if matches!(&w[..], "elif" | "elsif" | "elseif"));
        let mine = (elif || next.tok == Tok::Kw("else")) && (!next.leads_line || self.inline == 0);
        if !mine {
            return Ok(ExprKind::If(Box::new(cond), then, None));
        }
        self.pos = at;
        if elif {
            self.replace("else if", format!("FLASH writes `else if` instead of `{}`", self.word()));
        }
        self.pos += 1;
        let start = self.span();
        let other = if elif || self.eat("if") {
            let kind = self.deeper(Self::if_tail)?;
            let span = start.to(self.prev_span());
            Block { stmts: vec![Stmt { kind: StmtKind::Expr(Expr { kind, span }), span }], span }
        } else {
            self.body()?
        };
        Ok(ExprKind::If(Box::new(cond), then, Some(other)))
    }

    /// The rest of `[a, b]`, `[k: v]`, `[]` or `[:]`.
    fn collection(&mut self) -> Res<ExprKind> {
        if self.eat(":") {
            self.expect("]")?;
            return Ok(ExprKind::Map(Vec::new()));
        }
        let (mut items, mut pairs) = (Vec::new(), Vec::new());
        while !self.is("]") {
            let first = self.expr()?;
            if self.is("for") {
                items.push(self.comprehension(first)?);
                break;
            }
            if pairs.is_empty() && !(items.is_empty() && self.is(":")) {
                items.push(first);
            } else {
                self.expect(":")?;
                pairs.push((first, self.expr()?));
            }
            if !self.eat(",") {
                break;
            }
        }
        self.expect("]")?;
        Ok(if pairs.is_empty() { ExprKind::List(items) } else { ExprKind::Map(pairs) })
    }

    /// The parameters of a function value if one starts here: `x =>` or `(a, b) =>`.
    fn lambda_params(&mut self) -> Option<Vec<Name>> {
        let at = |i: usize| self.toks.get(self.pos + i).map(|t| (&t.tok, t.span));
        let mut names = Vec::new();
        let mut i = 0;
        if let Some((Tok::Ident(n), span)) = at(0) {
            names.push(Name { text: n.clone(), span });
            i = 1;
        } else if matches!(at(0), Some((Tok::Sym("("), _))) {
            i = 1;
            while let Some((Tok::Ident(n), span)) = at(i) {
                names.push(Name { text: n.clone(), span });
                i += 1;
                if matches!(at(i), Some((Tok::Sym(","), _))) {
                    i += 1;
                }
            }
            if !matches!(at(i), Some((Tok::Sym(")"), _))) {
                return self.foreign_lambda();
            }
            i += 1;
        }
        if !matches!(at(i), Some((Tok::Sym("=>"), _))) || i == 0 {
            return self.foreign_lambda();
        }
        self.pos += i;
        Some(names)
    }

    /// The arguments of a call of `callee`, after the `(`.
    fn args(&mut self, callee: &str) -> Res<Vec<Arg>> {
        let mut args = Vec::new();
        while !self.is(")") {
            let named =
                matches!(self.peek(), Tok::Ident(_)) && *self.ahead(1) == Tok::Sym(":") && !self.is_path();
            if callee == "print" && !self.word().is_empty() && *self.ahead(1) == Tok::Sym("=") {
                let d = Diag::error("E0101", self.span(), "`print` has no options");
                return Err(Box::new(d.help(
                    "it joins with spaces and ends the line; to print a line in parts, build it first",
                )));
            }
            let is_struct = callee.starts_with(|c: char| c.is_ascii_uppercase());
            let named = named || {
                let odd = is_struct && !self.word().is_empty() && *self.ahead(1) == Tok::Sym("=");
                if odd {
                    let at = self.toks[self.pos + 1].span;
                    let gap = Span { start: self.span().end, end: at.end };
                    let gap_after = if self.src[at.end as usize..].starts_with(' ') { ":" } else { ": " };
                    self.slip(Diag::error("E0101", at, "a field is given with `:`").fix(gap, gap_after));
                }
                odd
            };
            let name = if named {
                let n = self.name("a field name")?;
                self.pos += 1;
                Some(n)
            } else {
                None
            };
            if self.is("&") && *self.ahead(1) == Tok::Kw("mut") {
                self.value_prefix();
            }
            let mutable = self.eat("mut");
            let start = self.span();
            let value = match self.lambda_params() {
                Some(params) => {
                    let body = self.body()?;
                    Expr { kind: ExprKind::Lambda(params, body), span: start.to(self.prev_span()) }
                }
                None => {
                    let e = self.expr()?;
                    if self.is("for") {
                        self.comprehension(e)?
                    } else {
                        e
                    }
                }
            };
            args.push(Arg { name, mutable, value });
            if !self.eat(",") {
                break;
            }
        }
        self.expect(")")?;
        Ok(args)
    }

    /// Looks at `{...}` in text before it is parsed: other languages have
    /// braces that insert nothing. Gives the range of the expression, and the
    /// format in `{x:.2f}`.
    fn check_insertion(&mut self, span: Span) -> Res<Option<(Span, Option<Format>)>> {
        let text = self.text(span);
        let inner = text.trim();
        let whole = Span { start: span.start - 1, end: span.end + 1 };
        let d = Diag::error("E0003", whole, "`{` in text starts a value to insert");
        if inner.is_empty() {
            self.slip(d.help("a brace as text is `\\{`").fix(whole, format!("\\{{{text}\\}}")));
            return Ok(None);
        }
        if inner.contains(',') && lexer::patterns::is_count(inner) {
            // `[a-z]{2,3}`
            self.slip(
                d.help("a repetition in a pattern is `\\{2,3\\}`, or `{2,3}` between `\"\"\"`")
                    .fix(whole, format!("\\{{{text}\\}}")),
            );
            return Ok(None);
        }
        let key = inner.trim_start_matches('\\').strip_prefix('"').and_then(|t| t.split_once('"'));
        if key.is_some_and(|(_, rest)| rest.trim_start().starts_with(':')) {
            return Err(Box::new(
                d.help("write JSON between `\"\"\"`, which inserts nothing, or write each brace as `\\{`"),
            ));
        }
        if inner.starts_with('{') {
            return Err(Box::new(d.help("a brace as text is `\\{`")));
        }
        let Some((value, format)) = inner.rsplit_once(':') else { return Ok(Some((span, None))) };
        if let Some(f) = Format::from_text(format) {
            let end = span.start as usize + text.rfind(':').unwrap_or(0);
            return Ok(Some((Span::new(span.start as usize, end), Some(f))));
        }
        // `{x:,}`, `{x:>8.2f}`: not the end of a map or a type.
        if format.is_empty() || format.contains(['"', ']', ')', '\'', ' ']) {
            return Ok(Some((span, None)));
        }
        let d = Diag::error("E0101", span, format!("unknown format `{format}`"));
        if format == "?" {
            self.slip(d.help(format!("write `{{{value}}}`")).fix(span, value));
            return Ok(None);
        }
        Err(Box::new(d.help(
            "formats are `{x:.2f}`, `{x:8}`, `{x:<8}`, `{x:>8}` and `{x:08}`; for both, `{fixed(x, 2):>8}`",
        )))
    }

    fn pieces(&mut self, parts: Vec<StrPart>) -> Res<Vec<StrPiece>> {
        let mut out = Vec::new();
        for part in parts {
            out.push(match part {
                StrPart::Text(t) => StrPiece::Text(t),
                StrPart::Interp(span) => {
                    let Some((span, format)) = self.check_insertion(span)? else { continue };
                    let (toks, found) = lexer::lex_interp(self.src, span);
                    self.diags.extend(found);
                    let Some(toks) = toks else {
                        return Err(Box::new(self.diags.pop().expect("a failed lexer reports")));
                    };
                    let depth = self.depth + 1;
                    let mut inner =
                        Parser { src: self.src, toks, pos: 0, depth, inline: 1, diags: Vec::new() };
                    let e = inner.deeper(Parser::expr);
                    self.diags.append(&mut inner.diags);
                    let e = e?;
                    if *inner.peek() != Tok::Eof {
                        return Err(inner.unexpected("`}`"));
                    }
                    StrPiece::Expr(e, format)
                }
            });
        }
        Ok(out)
    }
}

impl Format {
    fn from_text(s: &str) -> Option<Format> {
        let number = |s: &str| s.bytes().all(|b| b.is_ascii_digit()).then(|| s.parse::<u8>().ok()).flatten();
        let width = |s: &str| number(s).filter(|_| !s.starts_with('0'));
        Some(match s.as_bytes().first()? {
            b'.' => Format::Digits(number(s[1..].strip_suffix('f').unwrap_or(&s[1..])).filter(|n| *n <= 60)?),
            b'<' => Format::Left(width(&s[1..])?),
            b'>' => Format::Right(width(&s[1..])?),
            b'0' => Format::Zeros(width(&s[1..])?),
            _ => Format::Width(width(s)?),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On a large stack, like the compiler.
    fn parse_all(src: &str) -> (Module, Vec<Diag>) {
        let src = src.to_string();
        let run = move || parse(&src, src.len());
        std::thread::Builder::new().stack_size(crate::STACK).spawn(run).unwrap().join().unwrap()
    }

    /// Fully parenthesised form of the expression in `fn f() => ...`.
    fn shape(src: &str) -> String {
        fn go(e: &Expr) -> String {
            match &e.kind {
                ExprKind::Int(v) => v.to_string(),
                ExprKind::Name(n) => n.clone(),
                ExprKind::Unary(op, a) => format!("({op:?} {})", go(a)),
                ExprKind::Binary(op, _, a, b) => format!("({op:?} {} {})", go(a), go(b)),
                ExprKind::If(c, t, f) => {
                    let c = &c.expr;
                    let blk = |b: &Block| match &b.stmts[0].kind {
                        StmtKind::Expr(e) => go(e),
                        _ => "?".into(),
                    };
                    format!("(if {} {} {})", go(c), blk(t), f.as_ref().map_or("-".into(), blk))
                }
                _ => "?".into(),
            }
        }
        let (m, d) = parse(src, src.len());
        assert!(d.is_empty(), "{d:?}");
        match &m.fns[0].body.stmts[0].kind {
            StmtKind::Expr(e) => go(e),
            _ => panic!(),
        }
    }

    #[test]
    fn precedence() {
        assert_eq!(shape("fn f() => 1 + 2 * 3 - 4"), "(Sub (Add 1 (Mul 2 3)) 4)");
        // Unlike C, bit operators bind tighter than comparisons.
        assert_eq!(shape("fn f() => a & 1 == 0 && b"), "(And (Eq (BitAnd a 1) 0) b)");
        assert_eq!(shape("fn f() => -a * -2"), "(Mul (Neg a) -2)");
    }

    #[test]
    fn else_pairing() {
        assert_eq!(shape("fn f() => if a => if b => 1 else => 2"), "(if a (if b 1 2) -)");
        assert_eq!(shape("fn f() =>\n    if a => if b => 1\n    else => 2"), "(if a (if b 1 -) 2)");
        assert_eq!(
            shape("fn f() =>\n    if a =>\n        1\n    else if b => 2\n    else => 3"),
            "(if a 1 (if b 2 3))"
        );
    }

    #[test]
    fn chained_comparison_is_rejected() {
        assert_eq!(parse_all("fn f() => 1 < 2 < 3").1[0].code, "E0102");
        assert!(parse_all("fn f() => (1 < 2) == true").1.is_empty());
    }

    #[test]
    fn several_errors_in_one_run() {
        let (m, d) = parse_all("fn a => 1\nfn b() => 2\nfn c() => +\nfn d() => 3\n");
        assert_eq!((m.fns.len(), d.len()), (2, 2));
    }

    #[test]
    fn deep_nesting_is_an_error() {
        let src = format!("fn f() => {}1{}", "(".repeat(100_000), ")".repeat(100_000));
        assert_eq!(parse_all(&src).1[0].code, "E0103");
        assert_eq!(parse_all(&format!("fn f() => {}1", "~".repeat(100_000))).1[0].code, "E0103");
    }
}
