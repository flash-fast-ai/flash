//! Other languages' ways to write things, recognized to say what FLASH
//! writes instead. A fix is offered only if it surely keeps the meaning.
//! A repaired mistake is recorded with `slip`, and parsing goes on.

use super::*;

/// What FLASH calls a type.
pub fn type_alias(name: &str) -> Option<&'static str> {
    Some(match name {
        "int" | "Int" | "isize" | "number" | "integer" | "Integer" | "long" => "i64",
        "uint" | "usize" => "u64",
        "byte" => "u8",
        "float" | "double" | "Float" | "Double" | "float64" => "f64",
        "float32" => "f32",
        "int8" => "i8",
        "int16" => "i16",
        "int32" => "i32",
        "int64" => "i64",
        "uint8" => "u8",
        "uint16" => "u16",
        "uint32" => "u32",
        "uint64" => "u64",
        "string" | "String" => "str",
        "boolean" | "Bool" => "bool",
        "any" | "Any" | "object" | "dict" | "Json" | "JSON" => "json",
        _ => return None,
    })
}

/// What FLASH calls a value, function or field.
pub fn alias(name: &str, what: &str) -> Option<&'static str> {
    Some(match name {
        "None" | "null" | "nil" | "undefined" | "NULL" => "none",
        "True" => "true",
        "False" => "false",
        "println" | "puts" | "echo" => "print",
        "str_lower" | "toLowerCase" | "to_lower" | "to_lowercase" | "lowercased" => "lower",
        "toUpperCase" | "to_upper" | "to_uppercase" | "uppercased" => "upper",
        "strip" => "trim",
        "startsWith" | "startswith" | "hasPrefix" => "starts_with",
        "endsWith" | "endswith" | "hasSuffix" => "ends_with",
        "includes" | "has" | "contains_key" | "containsKey" | "has_key" => "contains",
        "indexOf" | "index_of" => "find",
        "add" | "push_back" | "insert_back" => "push",
        "forEach" | "for_each" => "each",
        "reduce" => "fold",
        "delete" | "del" => "remove",
        "read_file" | "readFile" | "read_to_string" => "read",
        "write_file" | "writeFile" => "write",
        "getenv" => "env",
        "read_line" | "readline" | "input" => "line",
        "splitlines" => "lines",
        "every" => "all",
        "Some" => "some",
        "parseInt" if what == "function" => "i64",
        "parseFloat" if what == "function" => "f64",
        "length" | "size" | "count" if what == "field" => "len",
        _ if what == "function" => return type_alias(name).filter(|t| *t != "json"),
        _ => return None,
    })
}

/// A function in another language's module. The library here has no modules
/// except `json`, `http` and `mcp`.
pub fn module_function(module: &str, name: &str) -> Option<&'static str> {
    Some(match (module, name) {
        ("console", "log") | ("fmt", "Println") => "print",
        ("Math" | "math", "max") => "max",
        ("Math" | "math", "min") => "min",
        ("Math" | "math", "abs" | "fabs") => "abs",
        ("Math" | "math", "sqrt") => "sqrt",
        ("Math" | "math", "pow") => "pow",
        ("Math" | "math", "floor") => "floor",
        ("Math" | "math", "ceil") => "ceil",
        ("Math" | "math", "sin") => "sin",
        ("Math" | "math", "cos") => "cos",
        ("Math" | "math", "tan") => "tan",
        ("Math" | "math", "exp") => "exp",
        ("JSON", "parse") => "json.parse",
        ("JSON", "stringify") => "str",
        ("time", "sleep") => "sleep",
        ("time", "time") => "now",
        ("sys" | "process" | "os", "exit") => "exit",
        ("os", "getenv") => "env",
        ("strconv", "Itoa") => "str",
        _ => return None,
    })
}

/// Words for things that FLASH does another way.
pub fn no_such(word: &str) -> Option<&'static str> {
    Some(match word {
        "match" | "switch" | "case" => {
            "write `if x == 1 => ...`, then `else if x == 2 => ...` and `else => ...`"
        }
        "enum" | "union" => "use text or integers, as in `let state = \"open\"`, or a `struct` with a `kind: str` field",
        "class" | "trait" | "interface" | "impl" | "extends" | "type" | "protocol" => {
            "use `struct P: x: f64` and plain functions: `fn area(p: P) => ...` is called as `p.area()`"
        }
        "try" | "except" | "catch" | "finally" => {
            "functions that can fail return an optional: `if let text = read(path) => ... else => print(error())`"
        }
        "throw" | "raise" => {
            "to report a failure return `none`; to stop the program write `panic(\"why\")`"
        }
        "do" => "write `while true =>` and end it with `if done => break`",
        "with" | "using" | "defer" => "files need no closing: `read(path)` gives all the text",
        "pass" => "leave the statement out; a body that does nothing is `none`",
        "yield" => "return a list instead",
        "global" | "nonlocal" => "pass the value to the function, and give it back with `ret`",
        "del" | "delete" => "a map has `m.remove(key)`, a list `xs.remove(index)`; variables end with their block",
        "end" | "fi" | "done" => "a block ends where the indentation ends; delete the word",
        "async" | "await" | "parallel" => "every call waits for its result; there are no threads",
        "unsafe" | "pub" => "delete the word",
        "goto" => "use a loop or a function",
        _ => return None,
    })
}

/// The text of an expression, in parentheses if a `.` or `!` after it would
/// not apply to all of it.
pub fn operand(src: &str, e: &Expr) -> String {
    let text = &src[e.span.start as usize..e.span.end as usize];
    let loose = match &e.kind {
        ExprKind::Binary(_, _, l, _) => l.span.start == e.span.start,
        ExprKind::Unary(..) | ExprKind::If(..) => !text.starts_with('('),
        ExprKind::Int(_) | ExprKind::Float(_) => text.starts_with('-'),
        _ => false,
    };
    if loose {
        format!("({text})")
    } else {
        text.to_string()
    }
}

/// Can this token start a value? Not true for words like `and`, which other
/// languages put between values.
fn starts_value(t: &Tok) -> bool {
    match t {
        Tok::Int(_) | Tok::Float(_) | Tok::Str(_) | Tok::Char(_) | Tok::Kw("true" | "false" | "if") => true,
        Tok::Ident(w) => !matches!(&w[..], "and" | "or" | "as" | "is" | "of" | "then" | "do" | "elif"),
        _ => false,
    }
}

/// The arguments between two brackets, as source text.
fn split_args<'a>(src: &'a str, toks: &[Token]) -> Vec<&'a str> {
    let (mut out, mut depth, mut from) = (Vec::new(), 0, 0);
    let text = |a: usize, b: usize| &src[toks[a].span.start as usize..toks[b - 1].span.end as usize];
    for (i, t) in toks.iter().enumerate() {
        match t.tok {
            Tok::Sym("(" | "[") => depth += 1,
            Tok::Sym(")" | "]") => depth -= 1,
            Tok::Sym(",") if depth == 0 => {
                if i > from {
                    out.push(text(from, i));
                }
                from = i + 1;
            }
            _ => {}
        }
    }
    if toks.len() > from {
        out.push(text(from, toks.len()));
    }
    out
}

/// Puts arguments into the holes of a format text: `{}`, `{:?}` and `{:.2}`,
/// or `%s`, `%d` and `%.2f`. `None` unless they match one to one.
fn fill(text: &str, args: &[&str], percent: bool) -> Option<String> {
    let (mut out, mut rest, mut args) = (String::new(), text, args.iter());
    let mark = if percent { '%' } else { '{' };
    while let Some(at) = rest.find(mark) {
        out.push_str(&rest[..at]);
        let hole = &rest[at + 1..];
        let (spec, len) = if percent {
            let len = hole.find(|c: char| !matches!(c, '.' | '0'..='9'))?;
            match hole[len..].get(..1).unwrap_or("") {
                "s" | "d" | "i" if len == 0 => ("", 1),
                "f" if len > 0 => (&hole[..len], len + 1),
                _ => return None,
            }
        } else {
            let len = hole.find('}')?;
            (hole[..len].trim_start_matches(':'), len + 1)
        };
        let arg = args.next()?;
        match spec.strip_prefix('.') {
            Some(digits) if digits.parse::<u8>().is_ok() => {
                out.push_str(&format!("{{fixed({arg}, {digits})}}"))
            }
            None if matches!(spec, "" | "?") => out.push_str(&format!("{{{arg}}}")),
            _ => return None,
        }
        rest = &hole[len..];
    }
    out.push_str(rest);
    args.next().is_none().then_some(out)
}

impl Parser<'_> {
    pub(super) fn slip(&mut self, d: Diag) {
        self.diags.push(d);
    }
    pub(super) fn text(&self, s: Span) -> &str {
        &self.src[s.start as usize..s.end as usize]
    }
    pub(super) fn ahead(&self, n: usize) -> &Tok {
        &self.toks[(self.pos + n).min(self.toks.len() - 1)].tok
    }
    pub(super) fn word(&self) -> &str {
        match self.peek() {
            Tok::Ident(w) => w,
            _ => "",
        }
    }
    fn sym_ahead(&self, n: usize, s: &str) -> bool {
        matches!(self.ahead(n), Tok::Sym(x) | Tok::Kw(x) if *x == s)
    }
    /// Replaces the current token and reports it.
    pub(super) fn replace(&mut self, with: &'static str, message: impl Into<String>) {
        let span = self.span();
        self.slip(Diag::error("E0101", span, message).fix(span, with));
        self.toks[self.pos].tok =
            if with.starts_with(char::is_alphabetic) { Tok::Kw(with) } else { Tok::Sym(with) };
    }
    /// The index of the bracket that closes the one at `open`.
    fn closing(&self, open: usize) -> usize {
        let mut depth = 0;
        for (i, t) in self.toks.iter().enumerate().skip(open) {
            match t.tok {
                Tok::Sym("(" | "[") => depth += 1,
                Tok::Sym(")" | "]") => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                return i;
            }
        }
        self.toks.len() - 1
    }

    /// Operators between values. Gives the FLASH operator if there is one.
    pub(super) fn foreign_operator(&mut self) -> Option<&'static str> {
        let (right, wrong) = match self.peek() {
            Tok::Sym("===") => ("==", "==="),
            Tok::Sym("!==") => ("!=", "!=="),
            Tok::Ident(w) => match &w[..] {
                "and" => ("&&", "and"),
                "or" => ("||", "or"),
                "is" => {
                    let not = matches!(self.ahead(1), Tok::Ident(w) if w == "not");
                    let what = self.ahead(1 + usize::from(not));
                    let certain = matches!(what, Tok::Kw("true" | "false"))
                        || matches!(what, Tok::Ident(w) if alias(w, "name").is_some() || w == "none");
                    let right = if not { "!=" } else { "==" };
                    let at = self.span().to(self.toks[self.pos + usize::from(not)].span);
                    let d = Diag::error(
                        "E0101",
                        at,
                        format!("FLASH writes `{right}` instead of `{}`", self.text(at)),
                    );
                    self.slip(if certain { d.fix(at, right) } else { d.help("`==` compares values") });
                    self.pos += usize::from(not);
                    self.toks[self.pos].tok = Tok::Sym(right);
                    return Some(right);
                }
                _ => return None,
            },
            _ => return None,
        };
        self.replace(right, format!("FLASH writes `{right}` instead of `{wrong}`"));
        Some(right)
    }

    /// `x in xs` and `x not in xs`, after `x`.
    pub(super) fn membership(&mut self, left: Expr) -> Res<Expr> {
        let at = self.span();
        let not = !self.is("in");
        self.pos += 1 + usize::from(not);
        let right = self.binary(4)?;
        let span = left.span.to(right.span);
        let call = format!("{}.contains({})", operand(self.src, &right), self.text(left.span));
        let call = if not { format!("!{call}") } else { call };
        let d = Diag::error("E0101", at, "`in` belongs to `for`; a list, map or text has `contains`");
        self.slip(d.help(format!("write `{call}`")).fix(span, call));
        Ok(Expr { kind: ExprKind::Bool(true), span })
    }

    /// `c ? a : b` after `c`, and `a if c else b` after `a`.
    pub(super) fn conditional(&mut self, first: Expr) -> Res<Expr> {
        let at = self.span();
        let python = self.is("if");
        self.pos += 1;
        let second = self.expr()?;
        if !self.eat(if python { "else" } else { ":" }) {
            return Err(self.unexpected(if python { "`else`" } else { "`:`" }));
        }
        let third = self.expr()?;
        let span = first.span.to(third.span);
        let (c, a) = if python { (&second, &first) } else { (&first, &second) };
        let (c, a, b) = (self.text(c.span), self.text(a.span), self.text(third.span));
        let right = format!("if {c} => {a} else => {b}");
        let d = Diag::error("E0101", at, "a choice between two values is an `if` with `=>`");
        self.slip(d.help(format!("write `{right}`")).fix(span, right));
        Ok(Expr { kind: third.kind, span })
    }

    /// `[f(x) for x in xs if c]` and `sum(f(x) for x in xs)`, after `f(x)`.
    pub(super) fn comprehension(&mut self, item: Expr) -> Res<Expr> {
        let at = self.span();
        self.pos += 1;
        let var = self.name("a loop variable")?;
        self.expect("in")?;
        let over = self.binary(1)?;
        let test = if self.eat("if") { Some(self.binary(1)?) } else { None };
        let mut right = operand(self.src, &over);
        if let Some(c) = &test {
            right.push_str(&format!(".filter({} => {})", var.text, self.text(c.span)));
        }
        if self.text(item.span) != var.text {
            right.push_str(&format!(".map({} => {})", var.text, self.text(item.span)));
        }
        let d = Diag::error("E0101", at, "a list is built from another with `map` and `filter`");
        let d = d.help(format!("write `{right}`"));
        let nested = self.is("for");
        let span = Span { start: item.span.start, end: self.prev_span().end };
        if nested {
            return Err(Box::new(d.help("build it with nested `for` loops and `push`")));
        }
        // The brackets go too.
        let open = self.src[..span.start as usize].trim_end();
        let close = &self.src[span.end as usize..];
        let gap = close.len() - close.trim_start().len();
        let whole = if open.ends_with('[') && close.trim_start().starts_with(']') {
            Span::new(open.len() - 1, span.end as usize + gap + 1)
        } else {
            span
        };
        self.slip(d.fix(whole, right));
        Ok(Expr { kind: item.kind, span })
    }

    /// `x as T`, after `x`.
    pub(super) fn cast(&mut self, e: Expr) -> Res<Expr> {
        let at = self.span();
        let Tok::Ident(name) = self.ahead(1).clone() else { return Err(self.unexpected("an operator")) };
        let ty = type_alias(&name).unwrap_or(&name);
        let d = Diag::error("E0101", at, "a conversion is written like a call");
        if crate::types::Ty::builtin(ty).is_none() {
            return Err(Box::new(d.help("convert with the type name, as in `f64(x)`")));
        }
        self.pos += 2;
        let span = e.span.to(self.prev_span());
        let text = self.text(e.span);
        let wrapped =
            text.starts_with('(') && operand(self.src, &e) == text && matches!(e.kind, ExprKind::Binary(..));
        let right = format!("{ty}({})", if wrapped { &text[1..text.len() - 1] } else { text });
        self.slip(d.help(format!("write `{right}`")).fix(span, right));
        Ok(Expr { kind: e.kind, span })
    }

    /// `a ** b`, after `a`.
    pub(super) fn power(&mut self, e: Expr) -> Res<Expr> {
        let at = self.span();
        self.pos += 1;
        let right = self.deeper(Self::unary)?;
        let span = e.span.to(right.span);
        let call = format!("pow({}, {})", self.text(e.span), self.text(right.span));
        let d = Diag::error("E0101", at, "FLASH has no `**`");
        self.slip(d.help(format!("write `{call}`")).fix(span, call));
        Ok(Expr { kind: e.kind, span })
    }

    /// `not x`, at `not`.
    pub(super) fn not(&mut self) -> Res<Expr> {
        let start = self.span();
        self.pos += 1;
        let e = self.binary(3)?;
        let span = start.to(e.span);
        let right = format!("!{}", operand(self.src, &e));
        let d = Diag::error("E0101", start, "FLASH writes `!` instead of `not`");
        self.slip(d.fix(span, right));
        Ok(Expr { kind: ExprKind::Bool(true), span })
    }

    /// Words and signs that other languages put before a value. True if one
    /// was removed and a value follows.
    pub(super) fn value_prefix(&mut self) -> bool {
        let at = self.span();
        let what = match self.peek() {
            Tok::Ident(w) if w == "new" && matches!(self.ahead(1), Tok::Ident(_)) => "new",
            Tok::Kw("await") => "await",
            Tok::Sym("&") => "&",
            _ => return false,
        };
        self.pos += 1;
        let d = Diag::error("E0101", at, format!("FLASH has no `{what}` before a value"));
        let help = if what == "&" {
            "values are passed as they are; to let a function change one write `mut x`"
        } else {
            "delete it"
        };
        let gap = Span { start: at.start, end: self.span().start };
        self.slip(d.help(help).fix(gap, ""));
        true
    }

    /// `println!(...)`, `format!(...)`, `vec![...]` and `"...".format(...)`.
    /// `None` if this is something else.
    pub(super) fn macro_call(&mut self) -> Option<Res<Expr>> {
        let start = self.span();
        let (name, open) = match self.peek() {
            Tok::Str(_) if self.sym_ahead(1, ".") => match self.ahead(2) {
                // A program may have its own `format`.
                Tok::Ident(w)
                    if w == "format" && self.sym_ahead(3, "(") && !self.src.contains("fn format(") =>
                {
                    ("format", self.pos + 3)
                }
                _ => return None,
            },
            Tok::Ident(w) if self.sym_ahead(1, "!") => match &w[..] {
                "vec" if self.sym_ahead(2, "[") => {
                    // `vec` may be a list of the program.
                    let used =
                        |i: usize| self.toks[i].tok == *self.peek() && self.toks[i + 1].tok != Tok::Sym("!");
                    if (0..self.toks.len() - 1).any(used) {
                        return None;
                    }
                    self.pos += 2;
                    let gap = Span { start: start.start, end: self.span().start };
                    self.slip(Diag::error("E0101", start, "a list needs no `vec!`").fix(gap, ""));
                    return Some(self.primary());
                }
                "println" | "print" | "eprintln" | "eprint" => ("print", self.pos + 2),
                "format" => ("format", self.pos + 2),
                "panic" | "assert" | "assert_eq" => ("", self.pos + 2),
                _ => return None,
            },
            _ => return None,
        };
        if self.toks[open].tok != Tok::Sym("(") {
            return None;
        }
        let close = self.closing(open);
        let args = split_args(self.src, &self.toks[open + 1..close]);
        let method = matches!(self.peek(), Tok::Str(_));
        let word = self.word().to_string();
        let filled = match &args[..] {
            _ if method => fill(self.text(start), &args, false),
            _ if word == "assert_eq" => match &args[..] {
                [a, b] => Some(format!("{a} == {b}")),
                _ => None,
            },
            [] => Some(String::new()),
            [text, rest @ ..] if text.starts_with('"') => {
                if rest.is_empty() && !text.contains("{}") {
                    Some(text.to_string())
                } else {
                    fill(text, rest, false)
                }
            }
            _ if word == "assert" => Some(args.join(", ")),
            _ => None,
        };
        self.pos = close + 1;
        let span = start.to(self.prev_span());
        let d = if method {
            Diag::error("E0101", start, "text has no `format`; `{x}` in it inserts a value")
        } else {
            Diag::error("E0101", start, format!("FLASH has no `{word}!`"))
        };
        let name = match &word[..] {
            "panic" => "panic",
            "assert" | "assert_eq" => "assert",
            _ => name,
        };
        self.slip(match filled {
            // `print` always ends the line.
            Some(text) if name == "format" => d.fix(span, text),
            Some(text) if !matches!(&word[..], "eprintln" | "eprint" | "print") || method => {
                d.fix(span, format!("{name}({text})"))
            }
            _ => d.help("put the values in the text, as in `print(\"{x} and {y}\")`"),
        });
        Some(Ok(Expr { kind: ExprKind::Str(Vec::new()), span }))
    }

    /// `"%d items" % n`, at the `%`.
    pub(super) fn percent(&mut self, text: Expr) -> Res<Expr> {
        let at = self.span();
        self.pos += 1;
        let from = self.pos;
        let args = if self.is("(") {
            let close = self.closing(from);
            self.pos = close + 1;
            split_args(self.src, &self.toks[from + 1..close])
        } else {
            self.unary()?;
            split_args(self.src, &self.toks[from..self.pos])
        };
        let span = text.span.to(self.prev_span());
        let d = Diag::error("E0101", at, "text has no `%`; `{x}` in it inserts a value");
        self.slip(match fill(self.text(text.span), &args, true) {
            Some(right) => d.fix(span, right),
            None => d.help("put the values in the text, as in `\"{x} and {y}\"`; `fixed(x, 2)` rounds"),
        });
        Ok(Expr { kind: text.kind, span })
    }

    /// `String::from(x)` and other paths, at the first word.
    pub(super) fn path(&mut self) -> Res<Expr> {
        let start = self.span();
        let head = self.word().to_string();
        let tail = match self.ahead(3) {
            Tok::Ident(w) => w.clone(),
            _ => String::new(),
        };
        let d = Diag::error("E0101", start, "FLASH has no `::`");
        let right = match (&head[..], &tail[..]) {
            ("String", "from") => "str",
            ("String", "new") => "\"\"",
            ("Vec", "new") => "[]",
            ("HashMap" | "BTreeMap", "new") => "[:]",
            _ => {
                return Err(Box::new(
                    d.help("call the function by its own name, as in `max(a, b)` or `x.max(b)`"),
                ))
            }
        };
        self.pos += 4;
        if right != "str" {
            self.expect("(")?;
            self.expect(")")?;
        }
        let at = start.to(self.prev_span());
        self.slip(d.fix(at, right));
        if right == "str" {
            self.expect("(")?;
            self.args("str")?;
        }
        Ok(Expr { kind: ExprKind::Str(Vec::new()), span: start.to(self.prev_span()) })
    }

    /// The parameters of a function value in another notation: `|x|`,
    /// `lambda x:`, `x ->`, `fn(x) =>` or `(x: i64) =>`. Leaves the position
    /// at a `=>`.
    pub(super) fn foreign_lambda(&mut self) -> Option<Vec<Name>> {
        let from = self.pos;
        let sym = |i: usize| match &self.toks[i.min(self.toks.len() - 1)].tok {
            Tok::Sym(s) => *s,
            _ => "",
        };
        let word = self.word();
        let (mut i, close, message) = match self.peek() {
            Tok::Sym("||") => (from, "||", "a function value starts with its parameters and `=>`"),
            Tok::Sym("|") => (from + 1, "|", "a function value starts with its parameters and `=>`"),
            Tok::Sym("(") => (from + 1, ")", "a function value starts with its parameters and `=>`"),
            Tok::Kw("fn") if sym(from + 1) == "(" => (from + 2, ")", "a function value has no `fn`"),
            _ if word == "lambda" => {
                (from + 1, ":", "a function value is written `x => ...`, without `lambda`")
            }
            _ if matches!(word, "function" | "func" | "def") && sym(from + 1) == "(" => {
                (from + 2, ")", "a function value is written `x => ...`")
            }
            Tok::Ident(_) if sym(from + 1) == "->" => (from, "->", "a function value is written with `=>`"),
            _ => return None,
        };
        let mut names = Vec::new();
        while sym(i) != close {
            while matches!(sym(i), "&" | "*") {
                i += 1;
            }
            let Tok::Ident(n) = &self.toks[i].tok else { return None };
            names.push(Name { text: n.clone(), span: self.toks[i].span });
            i += 1;
            if sym(i) == ":" && close != ":" {
                // Types are inferred.
                let mut depth = 0;
                loop {
                    i += 1;
                    match &self.toks[i.min(self.toks.len() - 1)].tok {
                        Tok::Sym("[" | "(" | "<") => depth += 1,
                        Tok::Sym("]" | ">") => depth -= 1,
                        Tok::Sym("," | ")" | "|") if depth == 0 => break,
                        Tok::Ident(_) | Tok::Sym("?" | "," | ":" | "&") => {}
                        _ => return None,
                    }
                }
            }
            if sym(i) == "," {
                i += 1;
            } else if sym(i) != close {
                return None;
            }
        }
        i += usize::from(close != "->");
        // Closures of Rust have no arrow.
        let arrow = matches!(sym(i), "=>" | "->");
        if !arrow && matches!(close, ")") {
            return None;
        }
        let end = if arrow { self.toks[i].span.end } else { self.toks[i - 1].span.end };
        let list = names.iter().map(|n| &n.text[..]).collect::<Vec<_>>().join(", ");
        let params = if names.len() == 1 { list } else { format!("({list})") };
        let span = Span { start: self.toks[from].span.start, end };
        let d = Diag::error("E0101", self.toks[from].span, message);
        self.slip(d.fix(span, format!("{params} =>")));
        if arrow {
            self.toks[i].tok = Tok::Sym("=>");
            self.pos = i;
        } else {
            self.pos = i - 1;
            self.toks[i - 1].tok = Tok::Sym("=>");
        }
        Some(names)
    }

    /// `let f = x => ...`, at the parameters. `start` is the `let`.
    pub(super) fn named_lambda(&mut self, start: Span, name: &Name, params: &[Name]) -> Res<()> {
        let list = params.iter().map(|n| &n.text[..]).collect::<Vec<_>>().join(", ");
        let arrow = self.span().start as usize;
        let known = self.diags.len();
        self.body()?;
        let span = start.to(self.prev_span());
        let d = Diag::error("E0309", name.span, "a function value cannot be stored in a variable");
        let d = d.help(format!("write `fn {}({list}) => ...` at the top level", name.text));
        let top = start.start == 0 || self.src.as_bytes()[start.start as usize - 1] == b'\n';
        if self.diags.len() == known {
            let text = format!("fn {}({list}) {}", name.text, &self.src[arrow..span.end as usize]);
            self.slip(if top { d.fix(span, text) } else { d });
        }
        Ok(())
    }

    /// Statements that start in a way FLASH does not know. Gives a statement
    /// if it could be read, and may replace the first token.
    pub(super) fn foreign_stmt(&mut self) -> Res<Option<StmtKind>> {
        let start = self.span();
        if let Tok::Sym("++" | "--") = self.peek() {
            let op = if self.is("++") { "+= 1" } else { "-= 1" };
            self.pos += 1;
            let e = self.postfix()?;
            let d = Diag::error("E0001", start, format!("FLASH has no `{}`", self.text(start)));
            let right = format!("{} {op}", self.text(e.span));
            self.slip(d.help(format!("write `{right}`")).fix(start.to(e.span), right));
            return Ok(Some(StmtKind::Expr(e)));
        }
        let Tok::Ident(w) = self.peek() else { return Ok(None) };
        let (word, next) = (w.clone(), self.ahead(1).clone());
        let opens = matches!(next, Tok::Sym("=>" | ":"));
        let right = match &word[..] {
            "return" => "ret",
            "var" => "mut",
            "const" => "let",
            _ => "",
        };
        let is_call = right != "ret" && matches!(next, Tok::Sym("("));
        if !right.is_empty()
            && !is_call
            && !matches!(next, Tok::Sym(s) if !matches!(s, "(" | "[" | "-" | "!"))
        {
            self.replace(right, format!("FLASH writes `{right}` instead of `{word}`"));
            return Ok(None);
        }
        if word == "loop" && opens {
            let d = Diag::error("E0101", start, "an endless loop is `while true`");
            self.slip(d.fix(start, "while true"));
            self.pos += 1;
            let cond = Cond { bind: None, expr: Expr { kind: ExprKind::Bool(true), span: start } };
            return Ok(Some(StmtKind::While { cond, body: self.body()? }));
        }
        // `print x` and `assert x, "why"`
        let call = alias(&word, "function").unwrap_or(&word).to_string();
        if matches!(&call[..], "print" | "assert") && starts_value(&next) {
            self.pos += 1;
            let first = self.expr()?;
            while self.eat(",") {
                self.expr()?;
            }
            let span = start.to(self.prev_span());
            let args = Span { start: first.span.start, end: span.end };
            let right = format!("{call}({})", self.text(args));
            let d = Diag::error("E0101", start, format!("`{call}` is a function"));
            self.slip(d.help(format!("write `{right}`")).fix(span, right));
            return Ok(Some(StmtKind::Expr(first)));
        }
        // `int x = 1`
        if let (Some(ty), Tok::Ident(name)) =
            (type_alias(&word).or(crate::types::Ty::builtin(&word).map(|_| "")), &next)
        {
            if self.sym_ahead(2, "=") {
                let ty = if ty.is_empty() { &word } else { ty };
                let span = start.to(self.toks[self.pos + 1].span);
                let right = format!("let {name}: {ty}");
                let d = Diag::error("E0101", start, "a variable starts with `let` or `mut`");
                self.slip(d.help(format!("write `{right} = ...`")).fix(span, right));
                self.pos += 3;
                return Ok(Some(StmtKind::Expr(self.expr()?)));
            }
        }
        if let Some(help) = no_such(&word).filter(|_| opens || starts_value(&next)) {
            let d = Diag::error("E0101", start, format!("FLASH has no `{word}`"));
            return Err(Box::new(d.help(help)));
        }
        Ok(None)
    }

    /// After an expression that starts a statement: `x++` and `x := 1`.
    pub(super) fn foreign_assign(&mut self, target: &Expr) -> Res<bool> {
        let at = self.span();
        match self.peek() {
            Tok::Sym(s @ ("++" | "--")) => {
                let right = if *s == "++" { " += 1" } else { " -= 1" };
                let d = Diag::error("E0001", at, format!("FLASH has no `{s}`"));
                self.pos += 1;
                self.slip(d.help(format!("write `{}{right}`", self.text(target.span))).fix(at, right));
                Ok(true)
            }
            Tok::Sym(":=") if matches!(target.kind, ExprKind::Name(_)) => {
                let right = format!("let {} =", self.text(target.span));
                let d = Diag::error("E0101", at, "a variable starts with `let` or `mut`");
                self.pos += 1;
                self.slip(d.help(format!("write `{right} ...`")).fix(target.span.to(at), right));
                self.expr()?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// The header of a `for` loop that is not `for x in xs`, after `for`.
    /// Leaves the position at the body. `None` if it is a normal one.
    pub(super) fn foreign_for(&mut self) -> Res<Option<StmtKind>> {
        let keyword = self.toks[self.pos - 1].span;
        let from = self.pos;
        let ends = |t: &Token| matches!(t.tok, Tok::Newline | Tok::Eof | Tok::Sym("=>")) || t.leads_line;
        let len = self.toks[from..].iter().position(ends).unwrap_or(0);
        let head = &self.toks[from..from + len];
        let has = |s: &str| head.iter().any(|t| matches!(t.tok, Tok::Sym(x) | Tok::Kw(x) if x == s));
        if len == 0 || head.len() == 1 && has(":") {
            let d = Diag::error("E0101", keyword, "an endless loop is `while true`");
            self.slip(d.fix(keyword, "while true"));
            self.body()?;
            return Ok(Some(StmtKind::Continue));
        }
        if has(";") {
            return self.counting_for(keyword).map(Some);
        }
        let words = |w: &str| head.iter().any(|t| matches!(&t.tok, Tok::Ident(x) if x == w));
        if !has("in") && !words("of") && !has(":=") {
            if head
                .iter()
                .any(|t| matches!(t.tok, Tok::Sym("<" | "<=" | ">" | ">=" | "==" | "!=" | "&&" | "||")))
            {
                self.slip(
                    Diag::error("E0101", keyword, "a loop with a condition is `while`").fix(keyword, "while"),
                );
                self.cond()?;
                self.body()?;
                return Ok(Some(StmtKind::Continue));
            }
            return Ok(None);
        }
        // `for (const x of xs)`, `for (i, x) in xs`, `for _, x := range xs`
        let close = self.closing(from) + 1;
        let outer = self.is("(") && !matches!(&self.toks[close].tok, Tok::Kw("in")) && {
            !matches!(&self.toks[close].tok, Tok::Ident(w) if w == "of")
        };
        let mut odd = outer;
        self.pos += usize::from(outer);
        while self.is("let")
            || self.is("mut")
            || matches!(self.word(), "const" | "var") && !self.sym_ahead(1, "in")
        {
            self.pos += 1;
            odd = true;
        }
        let inner = matches!(self.peek(), Tok::Sym("(" | "["));
        odd |= inner;
        self.pos += usize::from(inner);
        let mut vars = vec![self.name("a loop variable")?.text];
        while self.eat(",") {
            vars.push(self.name("a loop variable")?.text);
        }
        if inner {
            self.pos += 1;
        }
        let go = self.is(":=");
        odd |= go || self.word() == "of";
        if !odd {
            self.pos = from;
            return Ok(None);
        }
        if self.word() == "of" || go {
            self.pos += 1;
        } else {
            self.expect("in")?;
        }
        if go && self.word() == "range" {
            self.pos += 1;
        }
        let over = self.pos;
        self.expr()?;
        if matches!(self.peek(), Tok::Sym(".." | "..=")) {
            self.pos += 1;
            self.expr()?;
        }
        let over = self.toks[over].span.to(self.prev_span());
        if outer {
            self.expect(")")?;
        }
        let d = Diag::error(
            "E0101",
            keyword,
            "a loop is written `for x in xs`, or `for i, x in xs` with positions",
        );
        let span = self.toks[from].span.to(self.prev_span());
        let over = self.text(over);
        let blank = vars.len() == 2 && vars[0] == "_";
        self.slip(if go && vars.len() == 1 {
            d.help("`for i in 0..n` counts, `for i in 0..xs.len` gives the positions of a list")
        } else if !go || vars.len() == 2 {
            let vars = if blank { vars[1].clone() } else { vars.join(", ") };
            d.fix(span, format!("{vars} in {over}"))
        } else {
            d
        });
        self.body()?;
        Ok(Some(StmtKind::Continue))
    }

    /// `(let i = 0; i < n; i++)`
    fn counting_for(&mut self, keyword: Span) -> Res<StmtKind> {
        let from = self.pos;
        let d = Diag::error("E0101", keyword, "a loop that counts is written `for i in 0..n`");
        let other = || Box::new(d.clone().help("`for i in 0..n` counts up by one; other loops use `while`"));
        let paren = self.eat("(");
        while self.is("let") || self.is("mut") || matches!(self.ahead(1), Tok::Ident(_)) {
            self.pos += 1;
        }
        let i = self.name("a loop variable")?.text;
        if !self.eat("=") && !self.eat(":=") {
            return Err(other());
        }
        let first = self.expr()?;
        if !self.eat(";") || self.word() != i {
            return Err(other());
        }
        self.pos += 1;
        let dots = if self.eat("<") {
            ".."
        } else if self.eat("<=") {
            "..="
        } else {
            return Err(other());
        };
        let last = self.binary(4)?;
        if !self.eat(";") {
            return Err(other());
        }
        let step = (0..3).map(|n| self.ahead(n)).collect::<Vec<_>>();
        let is_i = |t: &Tok| matches!(t, Tok::Ident(w) if *w == i);
        let len = match step[..] {
            [a, Tok::Sym("++"), _] if is_i(a) => 2,
            [Tok::Sym("++"), a, _] if is_i(a) => 2,
            [a, Tok::Sym("+="), Tok::Int(1)] if is_i(a) => 3,
            _ => return Err(other()),
        };
        self.pos += len;
        if paren {
            self.expect(")")?;
        }
        let span = self.toks[from].span.to(self.prev_span());
        let right = format!("{i} in {}{dots}{}", self.text(first.span), self.text(last.span));
        self.slip(d.clone().help(format!("write `for {right}`")).fix(span, right));
        self.body()?;
        Ok(StmtKind::Continue)
    }

    /// Before a body that does not start with `=>`.
    pub(super) fn foreign_body(&mut self) {
        let (at, before) = (self.span(), self.prev_span());
        let gap = Span { start: before.end, end: at.end };
        let starts =
            |t: &Tok| starts_value(t) || matches!(t, Tok::Kw("ret" | "break" | "continue" | "let" | "mut"));
        match self.peek() {
            Tok::Sym(s @ (":" | "=" | "->")) => {
                let d = Diag::error("E0101", at, format!("a body starts with `=>`, not `{s}`"));
                self.slip(d.fix(gap, " =>"));
                self.toks[self.pos].tok = Tok::Sym("=>");
            }
            Tok::Ident(w) if matches!(&w[..], "then" | "do") => {
                self.replace("=>", format!("a body starts with `=>`, not `{w}`"));
            }
            // `if (x) f()` and `else f()`
            t if starts(t)
                && self.pos > 0
                && matches!(self.toks[self.pos - 1].tok, Tok::Sym(")") | Tok::Kw("else")) =>
            {
                let end = Span { start: before.end, end: before.end };
                self.slip(Diag::error("E0101", at, "a body starts with `=>`").fix(end, " =>"));
                self.toks.insert(self.pos, Token { tok: Tok::Sym("=>"), span: end, leads_line: false });
            }
            _ => {}
        }
    }

    /// `if __name__ == "__main__":`, at the `if`.
    pub(super) fn main_guard(&mut self) -> Res<bool> {
        if !(self.is("if") && matches!(self.ahead(1), Tok::Ident(w) if w == "__name__")) {
            return Ok(false);
        }
        let start = self.span();
        self.pos += 1;
        self.cond()?;
        let known = self.diags.len();
        self.foreign_body();
        self.diags.truncate(known);
        let first = self.toks[(self.pos + 3).min(self.toks.len() - 1)].span.start as usize;
        let block = *self.ahead(1) == Tok::Newline;
        self.body()?;
        let end = self.prev_span().end as usize;
        let d = Diag::error("E0101", start, "statements at the top level are the program");
        let d = d.help("write them without this `if`");
        if block && first < end && !self.src[first..end].contains("\"\"\"") {
            let line = self.src[..first].rfind('\n').map_or(0, |n| n + 1);
            let indent = format!("\n{}", &self.src[line..first]);
            self.slip(
                d.fix(Span::new(start.start as usize, end), self.src[first..end].replace(&indent, "\n")),
            );
        } else {
            self.slip(d);
        }
        Ok(true)
    }

    /// A type in another language's notation, such as `Vec<T>`, `list[T]`,
    /// `T[]` or `Option<T>`, after its first name if it has one.
    pub(super) fn foreign_type(&mut self, name: Option<&Name>) -> Res<Option<TypeExpr>> {
        let Some(name) = name else {
            // `[]T`
            if self.is("]") {
                self.pos += 1;
                return Ok(Some(TypeExpr::List(Box::new(self.type_expr()?))));
            }
            return Ok(None);
        };
        let open = match self.peek() {
            Tok::Sym("<") => "<",
            Tok::Sym("[") => "[",
            _ => return Ok(None),
        };
        if open == "[" && self.sym_ahead(1, "]") {
            self.pos += 2;
            return Ok(Some(TypeExpr::List(Box::new(TypeExpr::Name(name.clone())))));
        }
        self.pos += 1;
        let mut args = vec![self.type_expr()?];
        while self.eat(",") {
            args.push(self.type_expr()?);
        }
        if open == "[" {
            self.expect("]")?;
        } else if self.is(">>") {
            self.toks[self.pos].tok = Tok::Sym(">"); // Closes two.
        } else {
            self.expect(">")?;
        }
        let mut args = args.into_iter().map(Box::new);
        let (first, second) = (args.next().unwrap(), args.next());
        Ok(Some(match (&name.text[..], second) {
            ("map", None) if open == "[" => TypeExpr::Map(first, Box::new(self.type_expr()?)),
            ("Vec" | "List" | "list" | "Array" | "Sequence" | "Iterable", None) => TypeExpr::List(first),
            ("Option" | "Optional", None) => TypeExpr::Opt(first),
            ("HashMap" | "BTreeMap" | "Map" | "map" | "dict" | "Dict" | "Dictionary" | "Record", Some(v)) => {
                TypeExpr::Map(first, v)
            }
            _ => {
                let d = Diag::error("E0101", name.span, format!("FLASH has no type `{}<...>`", name.text));
                return Err(Box::new(d.help("the types with parts are `[T]`, `[K: V]` and `T?`")));
            }
        }))
    }

    /// `T | None`, after `T`.
    pub(super) fn or_none(&mut self) -> bool {
        let none = matches!(self.ahead(1), Tok::Ident(w) if w == "none" || alias(w, "name") == Some("none"));
        let yes = self.is("|") && none;
        self.pos += 2 * usize::from(yes);
        yes
    }

    /// A parameter written as `int a` or `a int`, at its first word.
    pub(super) fn foreign_param(&mut self) -> Option<Param> {
        let (Tok::Ident(a), Tok::Ident(b)) = (self.peek(), self.ahead(1)) else { return None };
        let known = |w: &str| type_alias(w).is_some() || crate::types::Ty::builtin(w).is_some();
        let (s, t) = (self.span(), self.toks[self.pos + 1].span);
        let (name, ty) = match (known(a), known(b)) {
            (true, false) => (Name { text: b.clone(), span: t }, Name { text: a.clone(), span: s }),
            (false, true) => (Name { text: a.clone(), span: s }, Name { text: b.clone(), span: t }),
            _ => return None,
        };
        let right = format!("{}: {}", name.text, type_alias(&ty.text).unwrap_or(&ty.text));
        self.pos += 2;
        self.slip(Diag::error("E0101", s, "the name comes first, then `:` and the type").fix(s.to(t), right));
        Some(Param { mutable: false, name, ty: Some(TypeExpr::Name(ty)) })
    }
}

/// How FLASH writes a type.
pub(super) fn type_text(t: &TypeExpr) -> String {
    match t {
        TypeExpr::Name(n) => type_alias(&n.text).unwrap_or(&n.text).to_string(),
        TypeExpr::List(a) => format!("[{}]", type_text(a)),
        TypeExpr::Map(k, v) => format!("[{}: {}]", type_text(k), type_text(v)),
        TypeExpr::Opt(a) => format!("{}?", type_text(a)),
    }
}
