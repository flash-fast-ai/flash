//! Name resolution, type inference, reference counting and lowering to FIR,
//! in one pass.
//!
//! Each function is checked once per distinct list of parameter types, on
//! first call. A call that passes a function value, and every call of a
//! library function, is expanded in place instead: the body of the function
//! value is lowered where it is called, so it costs nothing at run time.
//! Types may still be inference variables while FIR is built; `finish` runs
//! the postponed checks and replaces every variable.
//! Rationale: docs/adr/0003-one-pass-sema.md, 0007 and 0008.
//!
//! Counting: an expression yields a value that is *borrowed* (kept alive by
//! something else) or *owned*. Owned values wait on `Fx::cleanups` until
//! something takes them over (`own`) or their statement ends.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::ast::{
    self, BinOp, Block, Cond, Expr, ExprKind, Format, Module, Name, Over, Stmt, StmtKind, StrPiece, TypeExpr,
    UnOp,
};
use crate::diag::{Diag, Source, Span};
use crate::ir::{self, Loc, Op, Proj, RtRet, Term, Val};
use crate::parser::habits;
use crate::types::{Comp, IntTy, Kind, Table, Ty, I64};

const MAX_EXPANSION: usize = 64;
/// Expanded calls in the whole program. Nested ones can double at each level.
const MAX_EXPANSIONS: usize = 1 << 18;
/// How often a function may be on the way of being checked, each time with
/// other types.
const MAX_INSTANCES: usize = 64;

/// Types in the signatures below.
#[derive(Clone, Copy, PartialEq)]
enum Sig {
    Void,
    S,
    I,
    F,
    B,
    J,
    /// Lists of `str`, `char`, `u8`, `json`.
    LS,
    LC,
    LB,
    LJ,
    /// `str?`, `json?`, and an index or none.
    OS,
    OJ,
    OI,
    /// `[str]?`
    OL,
    /// `[[str]]`
    LL,
}
use Sig::*;

/// Library functions written in C: name, parameters, result.
/// The symbol is `flash_rt_` and the name, unless the name has a `:`.
const RT: &[(&str, &[Sig], Sig)] = &[
    ("trim", &[S], S),
    ("upper", &[S], S),
    ("lower", &[S], S),
    ("split", &[S, S], LS),
    ("lines", &[S], LS),
    ("contains:str_contains", &[S, S], B),
    ("starts_with", &[S, S], B),
    ("ends_with", &[S, S], B),
    ("find", &[S, S], OI),
    ("replace", &[S, S, S], S),
    ("chars", &[S], LC),
    ("bytes", &[S], LB),
    ("json_parse", &[S], OJ),
    ("re_test", &[S, S], B),
    ("re_find", &[S, S], OL),
    ("re_all", &[S, S], LL),
    ("re_replace", &[S, S, S], S),
    ("re_split", &[S, S], LS),
    ("items", &[J], LJ),
    ("keys", &[J], LS),
    ("read", &[S], OS),
    ("write", &[S, S], B),
    ("append", &[S, S], B),
    ("write_bytes:write", &[S, LB], B),
    ("write_base64", &[S, S], B),
    ("read_base64", &[S], OS),
    ("exists", &[S], B),
    ("env", &[S], OS),
    ("set_env", &[S, S], Void),
    ("cd", &[S], B),
    ("cwd", &[], S),
    ("args", &[], LS),
    ("stdin", &[], S),
    ("line", &[], OS),
    ("error", &[], S),
    ("set_error", &[S], Void),
    ("now", &[], F),
    ("sleep", &[F], Void),
    ("files", &[S], OL),
    ("fixed", &[F, I], S),
    ("next_id", &[], I),
    ("exit", &[I], Void),
    ("proc_run", &[LS, S, F], LS),
    ("proc_spawn", &[LS, I], OI),
    ("proc_send", &[I, S, F], B),
    ("proc_recv", &[I, F], OS),
    ("proc_close", &[I], I),
    ("sqrt:=sqrt", &[F], F),
    ("sin:=sin", &[F], F),
    ("cos:=cos", &[F], F),
    ("tan:=tan", &[F], F),
    ("atan2:=atan2", &[F, F], F),
    ("exp:=exp", &[F], F),
    ("ln:=log", &[F], F),
    ("pow:=pow", &[F, F], F),
    ("floor:=floor", &[F], F),
    ("ceil:=ceil", &[F], F),
    ("round:=round", &[F], F),
];

/// Library functions that the compiler itself handles.
const BUILTINS: &[&str] = &[
    "print", "assert", "panic", "some", "push", "pop", "get", "remove", "contains", "to_i64", "to_f64",
    "zero_of",
];
/// Is this the name of a function in the library?
pub fn in_library(src: &Source, module: &Module, name: &str) -> bool {
    BUILTINS.contains(&name)
        || rt_entries(name).next().is_some()
        || module.fns.iter().any(|f| f.name.text == name && f.name.span.start as usize >= src.user_len)
}

/// Library functions that only give a value, and what changes the list instead.
const PURE: &[(&str, &str)] = &[
    ("sorted", "sort()"),
    ("reversed", "reverse()"),
    ("map", ""),
    ("filter", ""),
    ("trim", ""),
    ("upper", ""),
    ("lower", ""),
    ("replace", ""),
    ("split", ""),
    ("join", ""),
];
/// Prefixes that read as a module: `json.parse(x)` is `json_parse(x)`.
const MODULES: &[&str] = &["json", "re", "http", "mcp", "web", "android", "ios", "video"];

pub fn check(src: &Source, module: &Module, tests: bool, diags: &mut Vec<Diag>) -> ir::Program {
    let mut cx = Cx {
        src,
        module,
        diags,
        table: Table::default(),
        structs: Vec::new(),
        struct_ids: HashMap::new(),
        std_structs: HashMap::new(),
        fn_ids: HashMap::new(),
        std_ids: HashMap::new(),
        std_more: Vec::new(),
        mutators: HashSet::from(["push", "pop", "remove"]),
        consts: HashMap::new(),
        used: HashSet::new(),
        instances: HashMap::new(),
        funcs: Vec::new(),
        rets: Vec::new(),
        strings: Vec::new(),
        string_ids: HashMap::new(),
        checks: Vec::new(),
        origin: None,
        std_at: None,
        active: Vec::new(),
        expansions: 0,
        endless: false,
    };
    cx.collect();
    let (main, tests) = cx.check_roots(tests);
    cx.finish();
    let funcs = std::mem::take(&mut cx.funcs).into_iter().flatten().collect();
    ir::Program {
        file: src.path.clone(),
        funcs,
        structs: std::mem::take(&mut cx.structs),
        comps: std::mem::take(&mut cx.table.comps),
        strings: std::mem::take(&mut cx.strings),
        main,
        tests,
        optimized: false,
    }
}

/// A requirement on a type that may not be known yet.
enum Need {
    Numeric(BinOp),
    Integer(&'static str),
    Negatable,
    Ordered,
    HasValue,
    CastTo(Ty),
    Fits(i128),
    Key,
    Json,
}

/// Where a generic function was called, and with which types.
type Origin = Option<(Span, String)>;

struct Cx<'a> {
    src: &'a Source,
    module: &'a Module,
    diags: &'a mut Vec<Diag>,
    table: Table,
    structs: Vec<ir::Struct>,
    struct_ids: HashMap<&'a str, u32>,
    std_structs: HashMap<&'a str, u32>,
    fn_ids: HashMap<&'a str, usize>,
    /// Library functions by name and number of parameters.
    std_ids: HashMap<(&'a str, usize), usize>,
    /// Further functions with a name and number of parameters in `std_ids`.
    std_more: Vec<((&'a str, usize), usize)>,
    /// Functions that change their first argument.
    mutators: HashSet<&'a str>,
    /// Top-level `let`s with a literal value; visible in every function.
    consts: HashMap<&'a str, &'a Expr>,
    used: HashSet<usize>,
    /// (function, parameter types) → index into `funcs`.
    instances: HashMap<(usize, Vec<Ty>), u32>,
    /// `None` while the function is being checked.
    funcs: Vec<Option<ir::Func>>,
    rets: Vec<(Ty, Span)>,
    strings: Vec<String>,
    string_ids: HashMap<String, u32>,
    checks: Vec<(Need, Ty, Span, Origin)>,
    /// The call that caused the current generic code to be checked.
    origin: Origin,
    /// The user's call, while library code is being expanded.
    std_at: Option<Span>,
    /// The functions whose bodies are being checked.
    active: Vec<usize>,
    expansions: usize,
    /// Code that would grow without end was found, so nothing more is expanded.
    endless: bool,
}

/// What evaluating an expression may change while values read before are
/// still in use. Such values must be kept.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Hazard {
    None,
    /// The variables behind `mut` parameters of expanded functions: a function
    /// value given by the caller can change them, but nothing else in reach.
    Aliases,
    All,
}

/// The function being built.
struct Fx<'a> {
    locals: Vec<Ty>,
    blocks: Vec<ir::Block>,
    current: usize,
    tmps: u32,
    /// The function, and one more frame for each expanded call.
    frames: Vec<Frame<'a>>,
    /// The frame whose code is being lowered. A function value runs in the
    /// frame that contains it.
    frame: usize,
    cleanups: Vec<Cleanup>,
    /// Of the current statement.
    hazard: Hazard,
    /// Expanded calls around the current code.
    depth: usize,
}

struct Frame<'a> {
    scopes: Vec<HashMap<String, Binding<'a>>>,
    loops: Vec<Loop>,
    ret: Target,
}

#[derive(Clone)]
enum Binding<'a> {
    Local(Local),
    /// A `mut` parameter of an expanded function.
    Alias(Place, Span),
    Lambda(Rc<Lambda<'a>>),
    Fn(usize),
}

#[derive(Clone, Copy)]
struct Local {
    id: u32,
    mutable: bool,
    /// An optional that cannot be none here: reads give the value inside.
    some: bool,
    /// The name comes from an outer block, so this one may define it again.
    outer: bool,
    span: Span,
}

struct Lambda<'a> {
    params: &'a [Name],
    body: &'a Block,
    span: Span,
    frame: usize,
    origin: Origin,
    std_at: Option<Span>,
}

/// Where `ret` goes.
#[derive(Clone, Copy)]
enum Target {
    Func(Ty),
    /// An expanded call: store the value, clean up to `mark`, go to `exit`.
    /// With `stops`, it is a function value in `main`, where `?` stops the
    /// program.
    Inline {
        slot: u32,
        ty: Ty,
        exit: u32,
        mark: usize,
        stops: bool,
    },
    /// `main` and tests: `?` on none stops the program.
    Main,
}

struct Loop {
    next: u32,
    exit: u32,
    mark: usize,
    has_break: bool,
}

#[derive(Clone, Copy)]
enum Cleanup {
    Tmp(Val, Ty),
    Local(u32, Ty),
}

/// Something that can be assigned to.
#[derive(Clone)]
struct Place {
    local: u32,
    path: Vec<(Proj, Ty)>,
    ty: Ty,
}

enum ArgV<'a> {
    Val(Val, Ty, Span),
    Place(Place, Span),
    Func(Binding<'a>, Span),
}

type Typed = (Val, Ty);
const NOTHING: Typed = (Val::Unit, Ty::Unit);
const FAILED: Typed = (Val::Unit, Ty::Error);

impl<'a> Fx<'a> {
    fn new(ret: Target) -> Self {
        let mut f = Fx {
            locals: Vec::new(),
            blocks: Vec::new(),
            current: 0,
            tmps: 0,
            frames: vec![Frame { scopes: vec![HashMap::new()], loops: Vec::new(), ret }],
            frame: 0,
            cleanups: Vec::new(),
            hazard: Hazard::None,
            depth: 0,
        };
        f.block();
        f
    }
    fn block(&mut self) -> u32 {
        self.blocks.push(ir::Block { insts: Vec::new(), term: Term::Unreachable });
        self.blocks.len() as u32 - 1
    }
    fn go_to(&mut self, b: u32) {
        self.current = b as usize;
    }
    fn end(&mut self, t: Term) {
        self.blocks[self.current].term = t;
    }
    /// Ends the block and continues in a new one that nothing jumps to.
    fn end_dead(&mut self, t: Term) {
        self.end(t);
        let b = self.block();
        self.go_to(b);
    }
    fn emit(&mut self, op: Op) -> Val {
        let dst = self.tmps;
        self.tmps += 1;
        self.blocks[self.current].insts.push(ir::Inst { dst: Some(dst), op });
        Val::Tmp(dst)
    }
    fn effect(&mut self, op: Op) {
        self.blocks[self.current].insts.push(ir::Inst { dst: None, op });
    }
    fn slot(&mut self, ty: Ty) -> u32 {
        self.locals.push(ty);
        self.locals.len() as u32 - 1
    }
    fn store(&mut self, local: u32, ty: Ty, val: Val) {
        self.effect(Op::Store { local, ty, val });
    }
    fn load(&mut self, local: u32, ty: Ty) -> Val {
        self.emit(Op::Load { local, ty })
    }
    fn scopes(&mut self) -> &mut Vec<HashMap<String, Binding<'a>>> {
        let f = self.frame;
        &mut self.frames[f].scopes
    }
    fn find(&self, name: &str) -> Option<&Binding<'a>> {
        self.frames[self.frame].scopes.iter().rev().find_map(|s| s.get(name))
    }

    // ---- Ownership ----

    /// Marks a new value as owned until its statement ends.
    fn owned(&mut self, val: Val, ty: Ty) -> Typed {
        self.cleanups.push(Cleanup::Tmp(val, ty));
        (val, ty)
    }
    fn emit_owned(&mut self, op: Op, ty: Ty) -> Typed {
        let v = self.emit(op);
        self.owned(v, ty)
    }
    /// If the list `val` comes from `lines` just now, takes that back and gives
    /// the text.
    fn lines_of(&mut self, val: Val) -> Option<Val> {
        let insts = &mut self.blocks[self.current].insts;
        let last = insts.last()?;
        let (Op::Rt { name: "lines", args, .. }, true) = (&last.op, last.dst.map(Val::Tmp) == Some(val))
        else {
            return None;
        };
        let text = args[0].1;
        insts.pop();
        self.cleanups.retain(|c| !matches!(c, Cleanup::Tmp(v, _) if *v == val));
        Some(text)
    }
    /// Takes a value over: the result has a count that is ours.
    fn own(&mut self, (val, ty): Typed) -> Val {
        if !matches!(val, Val::Tmp(_)) {
            return val; // Constants are never freed.
        }
        let at = self.cleanups.iter().rposition(|c| matches!(c, Cleanup::Tmp(v, _) if *v == val));
        match at {
            Some(i) => {
                self.cleanups.remove(i);
            }
            None => self.effect(Op::Retain { ty, val }),
        }
        val
    }
    /// Releases everything above `mark` without forgetting it, for jumps.
    fn unwind(&mut self, mark: usize) {
        for i in (mark..self.cleanups.len()).rev() {
            match self.cleanups[i] {
                Cleanup::Tmp(val, ty) => self.effect(Op::Release { ty, val }),
                Cleanup::Local(id, ty) => {
                    let val = self.load(id, ty);
                    self.effect(Op::Release { ty, val });
                }
            }
        }
    }
    fn flush(&mut self, mark: usize) {
        self.unwind(mark);
        self.cleanups.truncate(mark);
    }
}

impl<'a> Cx<'a> {
    // ---- Diagnostics ----

    /// Library code has no position of its own: it is the user's call.
    fn here(&self, span: Span) -> Span {
        match self.std_at {
            Some(at) if span.start as usize >= self.src.user_len => at,
            _ => span,
        }
    }
    fn loc(&self, span: Span) -> Loc {
        self.src.line_col(self.here(span).start)
    }

    fn report(&mut self, mut d: Diag) {
        let in_std = d.span.start as usize >= self.src.user_len;
        d.span = self.here(d.span);
        if in_std {
            if !d.is_error() {
                return;
            }
            (d.fix, d.help) = (None, None);
        }
        d.related.retain(|r| (r.0.start as usize) < self.src.user_len);
        if let Some((span, text)) = &self.origin {
            d.related.push((*span, text.clone()));
        }
        self.diags.push(d);
    }
    fn fail(&mut self, code: &'static str, span: Span, msg: impl Into<String>) -> Typed {
        self.report(Diag::error(code, span, msg));
        FAILED
    }

    fn type_text(&self, ty: Ty) -> String {
        match self.table.get(ty) {
            Ty::Struct(i) => self.structs[i as usize].name.clone(),
            Ty::Unit => "nothing".into(),
            Ty::Never => "never".into(),
            t @ Ty::Var(_) => match self.table.kind(t) {
                Some(Kind::Int) => "integer".into(),
                Some(Kind::Float) => "float".into(),
                _ => "_".into(),
            },
            Ty::Int(i) => format!("{i:?}").to_lowercase(),
            t => match self.table.parts(t) {
                Some(Comp::List(a)) => format!("[{}]", self.type_text(a)),
                Some(Comp::Map(a, b)) => format!("[{}: {}]", self.type_text(a), self.type_text(b)),
                Some(Comp::Opt(a)) => format!("{}?", self.type_text(a)),
                None => format!("{t:?}").to_lowercase(),
            },
        }
    }
    fn show(&self, ty: Ty) -> String {
        match self.table.get(ty) {
            Ty::Unit => "no value".into(),
            Ty::Never => "code that never finishes".into(),
            t => match self.table.kind(t) {
                Some(Kind::Int) => "an integer".into(),
                Some(Kind::Float) => "a float".into(),
                Some(Kind::Any) => "an unknown type".into(),
                None => format!("`{}`", self.type_text(t)),
            },
        }
    }
    fn text(&self, s: Span) -> &str {
        &self.src.text[s.start as usize..s.end as usize]
    }

    fn mismatch(&mut self, expected: Ty, found: Ty, span: Span) {
        let mut d = Diag::error(
            "E0301",
            span,
            format!("expected {}, found {}", self.show(expected), self.show(found)),
        );
        let (e, f) = (self.table.get(expected), self.table.get(found));
        let is_literal = |t: &Self, x| matches!(t.table.kind(x), Some(Kind::Int | Kind::Float));
        let found_number = f.is_numeric() || is_literal(self, f);
        let target = match self.table.kind(e) {
            Some(Kind::Int) => Some("i64".to_string()),
            Some(Kind::Float) => Some("f64".to_string()),
            _ if e.is_numeric() || e == Ty::Str => Some(self.type_text(e)),
            _ => None,
        };
        let is_text = self.text(span).starts_with('"');
        let convertible = found_number || f == Ty::Json || (f == Ty::Str && !is_text);
        let quoted = self.text(span);
        if e == Ty::Str && f == Ty::Char && quoted.starts_with('\'') {
            let inner = match &quoted[1..quoted.len() - 1] {
                c @ ("\"" | "{" | "}") => format!("\\{c}"),
                c => c.to_string(),
            };
            d = d.help("text uses double quotes; `'` is for one character").fix(span, format!("\"{inner}\""));
        } else if let (Ty::Char, Ty::Str, Some(c)) = (e, f, one_char(quoted)) {
            d = d.help("one character is written between `'`").fix(span, format!("'{c}'"));
        } else if let Some(Comp::Opt(inner)) = self.table.parts(f) {
            let literal = |k| self.table.kind(e) == Some(k);
            let i = self.table.get(inner);
            if i == e || (literal(Kind::Int) && i.is_int()) || (literal(Kind::Float) && i.is_float()) {
                d = d.help(format!(
                    "it may be none: use `{0} ?? default`, `{0}!` or `if let`",
                    self.text(span)
                ));
            }
        } else if let Some(target) = target.filter(|_| convertible && !self.text(span).contains('\n')) {
            let conv = format!("{target}({})", self.text(span));
            // Only offer an automatic edit when no digits can be lost.
            if self.table.floaty(f) && target != "str" && !self.table.floaty(e) {
                d = d.help(format!("`{conv}` converts it and drops the fraction"));
            } else {
                d = d.help(format!("convert it: `{conv}`")).fix(span, conv);
            }
        }
        self.report(d);
    }

    fn need(&mut self, need: Need, ty: Ty, span: Span) {
        self.checks.push((need, ty, self.here(span), self.origin.clone()));
    }

    fn unknown(&mut self, code: &'static str, what: &str, name: &Name, known: Vec<&str>) {
        let mut d = Diag::error(code, name.span, format!("unknown {what} `{}`", name.text));
        if what == "name" {
            // `Math.max(a, b)`, `os.getenv(x)`
            let rest = &self.src.text[name.span.end as usize..self.src.user_len.max(name.span.end as usize)];
            let member = rest.strip_prefix('.').unwrap_or("");
            let end = member.find(|c: char| !c.is_alphanumeric() && c != '_').unwrap_or(member.len());
            if let Some(right) = habits::module_function(&name.text, &member[..end]) {
                let end = name.span.end + 1 + end as u32;
                d = d.help(format!("FLASH calls it `{right}`"));
                self.report(d.fix(Span { start: name.span.start, end }, right));
                return;
            }
            if let Some(help) = habits::no_such(&name.text) {
                self.report(d.help(help));
                return;
            }
        }
        // A struct has only its own fields.
        let alias = habits::alias(&name.text, what)
            .filter(|a| what != "type" && (what != "field" || known.contains(a)));
        if let Some(alias) = alias {
            self.report(d.help(format!("FLASH calls it `{alias}`")).fix(name.span, alias));
            return;
        }
        if what == "function" {
            let help = match &name.text[..] {
                "printf" => "put the values in the text: `print(\"{x} items\")`; `fixed(x, 2)` rounds",
                "require" => "the library is always there: delete the line",
                "substring" | "substr" | "slice" => {
                    "a part of text or a list is `s[a..b]`, `s[a..]` or `s[..b]`"
                }
                "open" => {
                    "`read(path)` gives all the text of a file or none, `write(path, text)` replaces it"
                }
                "set" | "put" => "write `m[key] = value`",
                "zip" => "loop over the positions: `for i in 0..xs.len => print(xs[i], ys[i])`",
                "isinstance" | "type" | "typeof" => "every value has one type, known before the program runs",
                "setdefault" => "write `if !m.contains(key) => m[key] = value`",
                _ => "",
            };
            if !help.is_empty() {
                self.report(d.help(help));
                return;
            }
        }
        if let Some((k, certain)) = closest(&name.text, &known) {
            d = d.help(format!("did you mean `{k}`?"));
            if certain {
                d = d.fix(name.span, k);
            }
        }
        self.report(d);
    }

    // ---- Coercion ----

    /// What a value holds if it is not none. A json value is none if it is null.
    fn inner(&self, ty: Ty) -> Option<Ty> {
        match self.table.parts(ty) {
            Some(Comp::Opt(a)) => Some(a),
            _ => Some(Ty::Json).filter(|j| self.table.get(ty) == *j),
        }
    }

    /// Makes a value fit where `want` is expected. A plain value becomes an
    /// optional or json where one is wanted, and json becomes what is needed;
    /// nothing else converts.
    fn coerce(&mut self, fx: &mut Fx<'a>, (v, t): Typed, want: Ty, span: Span) -> Val {
        let (w, t) = (self.table.get(want), self.table.get(t));
        if t == Ty::Never || t == Ty::Error {
            return v;
        }
        if t == Ty::Json && w != Ty::Json && self.takes_json(w) {
            return self.convert_json(fx, v, w, span, span);
        }
        let open = self.table.kind(t) == Some(Kind::Any);
        if let (Some(Comp::Opt(inner)), false) = (self.table.parts(w), open) {
            if !matches!(t, Ty::Opt(_)) {
                let v = self.coerce(fx, (v, t), inner, span);
                let v = fx.own((v, inner));
                return fx.emit_owned(Op::Some { ty: w, val: v }, w).0;
            }
        }
        if w == Ty::Json && matches!((v, t), (Val::Zero, Ty::Opt(_))) {
            if let Some(a) = self.inner(t).filter(|a| self.table.kind(*a).is_some()) {
                self.table.unify(a, Ty::Json);
            }
            return v; // `none` is null.
        }
        if w == Ty::Json && t != Ty::Json && !open {
            if t == Ty::Unit {
                return v; // `HasValue` reports it.
            }
            self.need(Need::Json, t, span);
            return fx.emit_owned(Op::ToJson { from: t, val: v }, Ty::Json).0;
        }
        if !self.table.unify(w, t) {
            self.mismatch(want, t, span);
        }
        v
    }

    /// Can a json value become a `ty`? Decides what is still open in it.
    fn takes_json(&mut self, ty: Ty) -> bool {
        let part = |cx: &mut Self, t: Ty| {
            if cx.table.kind(t) == Some(Kind::Any) {
                cx.table.unify(t, Ty::Json);
            }
            cx.table.get(t) == Ty::Json || cx.takes_json(t)
        };
        match (self.table.get(ty), self.table.parts(ty)) {
            (Ty::Var(_), _) => self.table.kind(ty) != Some(Kind::Any) && self.table.settle(ty) != ty,
            (Ty::Bool | Ty::Str, _) => true,
            (_, Some(Comp::List(a))) => part(self, a),
            (_, Some(Comp::Map(k, v))) => self.table.unify(k, Ty::Str) && part(self, v),
            // A `json?` holds a json value, which may be null.
            (_, Some(Comp::Opt(a))) => {
                self.table.get(a) != Ty::Json && self.table.kind(a) != Some(Kind::Any) && self.takes_json(a)
            }
            (t, _) => t.is_numeric(),
        }
    }

    /// Converts json. The value is new, so it is owned by the statement.
    fn convert_json(&mut self, fx: &mut Fx<'a>, val: Val, to: Ty, source: Span, at: Span) -> Val {
        let op = Op::FromJson { to, val, what: self.source(source), loc: self.loc(at) };
        fx.emit_owned(op, to).0
    }

    /// The source of a json value, for messages when the program runs.
    fn source(&mut self, s: Span) -> Val {
        // Library code stands for the call that uses it.
        let text = self.text(self.here(s));
        let text = if text.contains('\n') || text.len() > 60 { String::new() } else { text.to_string() };
        self.string(&text)
    }

    /// A call of the runtime that needs the source and the position.
    fn json_op(&mut self, name: &'static str, args: Vec<(Ty, Val)>, ret: Ty, source: Span, at: Span) -> Op {
        let mut args = args;
        args.push((Ty::Str, self.source(source)));
        Op::Rt { name, args, ret: RtRet::Val(ret), loc: Some(self.loc(at)) }
    }

    /// Makes a value fit as a map key.
    fn key(&mut self, fx: &mut Fx<'a>, r: Typed, key: Ty, span: Span) -> Val {
        if self.table.get(r.1) == Ty::Json && self.table.kind(key) == Some(Kind::Any) {
            self.table.unify(key, Ty::Str);
        }
        self.coerce(fx, r, key, span)
    }

    /// The type of a value whose parts are about to be used.
    fn known(&mut self, ty: Ty, span: Span) -> Option<Ty> {
        match self.table.get(ty) {
            Ty::Error | Ty::Never => None,
            t if self.table.kind(t) == Some(Kind::Any) => {
                self.report(
                    Diag::error("E0303", span, "the type of this value is not known yet")
                        .help("write a type where it is created, as in `mut xs: [i64] = []`"),
                );
                None
            }
            t => Some(t),
        }
    }

    // ---- Declarations ----

    /// Library code sees the library's own names, whatever the user defines.
    fn struct_id(&self, n: &Name) -> Option<u32> {
        let ids = if self.is_std(n.span) { &self.std_structs } else { &self.struct_ids };
        ids.get(&n.text[..]).copied()
    }
    fn fn_id(&self, text: &str, span: Span) -> Option<usize> {
        self.fn_ids.get(text).copied().filter(|_| !self.is_std(span))
    }

    fn is_std(&self, span: Span) -> bool {
        span.start as usize >= self.src.user_len
    }

    fn collect(&mut self) {
        let module = self.module;
        let mut names: HashMap<&str, Span> = HashMap::new();
        let all = module.structs.iter().map(|s| &s.name).chain(module.fns.iter().map(|f| &f.name));
        for n in all.filter(|n| !self.is_std(n.span)).collect::<Vec<_>>() {
            if Ty::builtin(&n.text).is_some() || n.text == "print" || n.text == "assert" {
                self.report(Diag::error("E0202", n.span, format!("`{}` is a built-in name", n.text)));
            } else if let Some(first) = names.insert(&n.text, n.span) {
                let mut d = Diag::error("E0202", n.span, format!("`{}` is defined twice", n.text));
                d.related.push((first, "first defined here".into()));
                self.report(d);
            }
        }
        // Library items come last and never replace the user's.
        for (i, s) in module.structs.iter().enumerate() {
            self.struct_ids.entry(&s.name.text).or_insert(i as u32);
            if self.is_std(s.name.span) {
                self.std_structs.insert(&s.name.text, i as u32);
            }
            self.structs.push(ir::Struct { name: s.name.text.clone(), fields: Vec::new() });
        }
        for (i, f) in module.fns.iter().enumerate() {
            if self.is_std(f.name.span) {
                let same = (&f.name.text[..], f.params.len());
                // Several may differ only in the type of the first parameter.
                if *self.std_ids.entry(same).or_insert(i) != i {
                    self.std_more.push((same, i));
                }
            } else {
                self.fn_ids.insert(&f.name.text, i);
            }
            if f.params.first().is_some_and(|p| p.mutable) {
                self.mutators.insert(&f.name.text);
            }
            if let Some(p) = f
                .params
                .iter()
                .enumerate()
                .find(|(i, p)| f.params[..*i].iter().any(|q| q.name.text == p.name.text))
            {
                self.fail("E0202", p.1.name.span, format!("parameter `{}` is defined twice", p.1.name.text));
            }
        }
        for s in &module.script {
            if let StmtKind::Let { mutable: false, name, ty: None, init } = &s.kind {
                let literal = match &init.kind {
                    ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Char(_) => true,
                    ExprKind::Str(p) => p.iter().all(|p| matches!(p, StrPiece::Text(_))),
                    _ => false,
                };
                if literal {
                    self.consts.insert(&name.text, init);
                }
            }
        }
        for (i, s) in module.structs.iter().enumerate() {
            let mut fields: Vec<(String, Ty)> = Vec::new();
            for (name, ty) in &s.fields {
                if fields.iter().any(|f| f.0 == name.text) {
                    self.fail("E0202", name.span, format!("field `{}` is defined twice", name.text));
                }
                let ty = self.type_of(ty);
                fields.push((name.text.clone(), ty));
            }
            self.structs[i].fields = fields;
        }
        self.reject_recursive_structs();
    }

    fn reject_recursive_structs(&mut self) {
        /// The structs stored directly inside a value of this type.
        fn inside(t: &Table, ty: Ty, out: &mut Vec<usize>) {
            match (ty, t.parts(ty)) {
                (Ty::Struct(s), _) => out.push(s as usize),
                (_, Some(Comp::Opt(a))) => inside(t, a, out),
                _ => {}
            }
        }
        // 0 = not visited, 1 = on the current path, 2 = done.
        fn visit(cx: &mut Cx, i: usize, state: &mut [u8]) -> bool {
            if state[i] != 0 {
                return state[i] == 1;
            }
            state[i] = 1;
            let mut inner = Vec::new();
            for f in &cx.structs[i].fields {
                inside(&cx.table, f.1, &mut inner);
            }
            for s in inner {
                if visit(cx, s, state) {
                    let name = &cx.module.structs[s].name;
                    let msg = format!("struct `{}` contains itself, so it has no finite size", name.text);
                    let d = Diag::error("E0204", name.span, msg);
                    cx.report(d.help("hold it in a list, as in `next: [Node]`"));
                }
            }
            state[i] = 2;
            false
        }
        let mut state = vec![0; self.structs.len()];
        for i in 0..state.len() {
            visit(self, i, &mut state);
        }
    }

    fn type_of(&mut self, t: &TypeExpr) -> Ty {
        match t {
            TypeExpr::Name(n) => self.named_type(n),
            TypeExpr::List(a) => {
                let a = self.type_of(a);
                self.table.list(a)
            }
            TypeExpr::Opt(a) => {
                let a = self.type_of(a);
                self.table.opt(a)
            }
            TypeExpr::Map(k, v) => {
                let (kt, v) = (self.type_of(k), self.type_of(v));
                let mut name = &**k;
                while let TypeExpr::List(a) | TypeExpr::Opt(a) | TypeExpr::Map(a, _) = name {
                    name = a;
                }
                let TypeExpr::Name(n) = name else { unreachable!() };
                self.need(Need::Key, kt, n.span);
                self.table.make(Comp::Map(kt, v))
            }
        }
    }

    fn named_type(&mut self, n: &Name) -> Ty {
        if let Some(t) = Ty::builtin(&n.text) {
            return t;
        }
        if let Some(i) = self.struct_id(n) {
            return Ty::Struct(i);
        }
        if let Some(alias) = habits::type_alias(&n.text) {
            let msg = format!("unknown type `{}`", n.text);
            self.report(
                Diag::error("E0203", n.span, msg)
                    .help(format!("FLASH calls it `{alias}`"))
                    .fix(n.span, alias),
            );
            return Ty::Error;
        }
        let mut known = vec![
            "i8", "i16", "i32", "i64", "u8", "u16", "u32", "u64", "f32", "f64", "bool", "char", "str", "json",
        ];
        known.extend(self.struct_ids.keys());
        self.unknown("E0203", "type", n, known);
        Ty::Error
    }

    /// Checks everything that can be checked without a caller.
    fn check_roots(&mut self, tests: bool) -> (Option<u32>, Vec<(String, u32)>) {
        let module = self.module;
        let mut main = None;
        for (i, f) in
            module.fns.iter().enumerate().filter(|(_, f)| !self.is_std(f.name.span)).collect::<Vec<_>>()
        {
            let is_main = f.name.text == "main";
            if is_main && !(f.params.is_empty() && f.ret.is_none()) {
                self.fail("E0205", f.name.span, "`main` takes no parameters and returns nothing");
                main = Some(0);
                continue;
            }
            if is_main {
                main = Some(self.root("main", f.name.span, &f.body.stmts));
            } else if f.params.iter().all(|p| p.ty.is_some()) {
                let tys: Vec<Ty> = f.params.iter().map(|p| self.type_of(p.ty.as_ref().unwrap())).collect();
                if !tys.contains(&Ty::Error) {
                    self.instance(i, tys, None);
                }
            }
        }
        if let Some(first) = module.script.first() {
            if main.is_some() {
                let msg = "this statement is outside `main`; use a `main` function or top-level statements, not both";
                let d = Diag::error("E0205", first.span, msg);
                let calls_main = |s: &Stmt| {
                    matches!(&s.kind, StmtKind::Expr(Expr { kind: ExprKind::Call { name, args, .. }, .. })
                        if name.text == "main" && args.is_empty())
                };
                self.report(if module.script.iter().all(calls_main) {
                    d.help("`main` runs by itself; delete the call").fix(first.span, "")
                } else {
                    d
                });
            }
            main = Some(self.root("main", first.span, &module.script));
        }
        let mut roots = Vec::new();
        for t in &module.tests {
            let f = self.root(&t.name, t.body.span, &t.body.stmts);
            roots.push((t.name.clone(), f));
        }
        let instances: HashSet<usize> = self.instances.keys().map(|k| k.0).collect();
        for (i, f) in module.fns.iter().enumerate() {
            let checked = self.used.contains(&i) || instances.contains(&i);
            let failed = self.diags.iter().any(Diag::is_error);
            if !failed && !checked && f.name.text != "main" && !self.is_std(f.name.span) {
                self.diags.push(
                    Diag::warning(
                        "W0001",
                        f.name.span,
                        format!("`{}` is never called, so its body was not type-checked", f.name.text),
                    )
                    .help("give its parameters types to check it on its own"),
                );
            }
        }
        if main.is_none() && !tests && module.tests.is_empty() {
            self.diags.push(
                Diag::error(
                    "E0205",
                    Span::new(0, 0),
                    "this program does nothing: it has no statements and no `main`",
                )
                .help("add a statement such as `print(\"Hello\")`"),
            );
        }
        (main, roots)
    }

    /// Lowers `main`, a script or a test.
    fn root(&mut self, name: &str, span: Span, stmts: &'a [Stmt]) -> u32 {
        let id = self.funcs.len() as u32;
        self.funcs.push(None);
        self.rets.push((Ty::Unit, span));
        let mut fx = Fx::new(Target::Main);
        self.stmts(&mut fx, stmts, None, false);
        fx.end(Term::Ret(Val::Unit));
        self.funcs[id as usize] = Some(ir::Func {
            name: name.into(),
            params: Vec::new(),
            locals: fx.locals,
            ret: Ty::Unit,
            blocks: fx.blocks,
            sure: Default::default(),
            apart: Default::default(),
            separate: false,
        });
        id
    }

    /// Returns the copy of function `f` for these parameter types, checking
    /// it now if this is the first use.
    fn instance(&mut self, f: usize, params: Vec<Ty>, call: Option<Span>) -> u32 {
        let key = (f, params);
        if let Some(&id) = self.instances.get(&key) {
            return id;
        }
        let id = self.funcs.len() as u32;
        self.instances.insert(key.clone(), id);
        self.active.push(f);
        let (params, decl) = (key.1, &self.module.fns[f]);
        let ret = match &decl.ret {
            Some(n) => self.type_of(n),
            None => self.table.fresh(Kind::Any),
        };
        self.funcs.push(None);
        self.rets.push((ret, decl.name.span));

        let generic = decl.params.iter().any(|p| p.ty.is_none());
        let origin = call.filter(|_| generic).map(|s| {
            let args: Vec<String> = params.iter().map(|t| self.type_text(*t)).collect();
            (self.here(s), format!("in `{}({})`, called here", decl.name.text, args.join(", ")))
        });
        // Problems in library code are shown at the first call.
        let std_at = call.map(|s| self.here(s)).filter(|_| self.is_std(decl.name.span));
        let outer =
            (std::mem::replace(&mut self.origin, origin), std::mem::replace(&mut self.std_at, std_at));

        let mut fx = Fx::new(Target::Func(ret));
        for (p, ty) in decl.params.iter().zip(&params) {
            self.declare(&mut fx, &p.name, *ty, p.mutable);
        }
        let (val, ty) = self.stmts(&mut fx, &decl.body.stmts, Some(ret), true);
        let end = tail_span(&decl.body);
        let val = if self.table.get(ty) == Ty::Unit && self.table.get(ret) != Ty::Unit && decl.ret.is_some() {
            let msg = format!(
                "`{}` must return {}, but its body can end without a value",
                decl.name.text,
                self.show(ret)
            );
            self.fail("E0302", end, msg).0
        } else {
            self.finish_value(&mut fx, (val, ty), ret, end)
        };
        // Code after a `ret` is unreachable, whatever its value.
        let never = self.table.get(ty) == Ty::Never;
        fx.end(if never { Term::Unreachable } else { Term::Ret(val) });
        if never && self.table.kind(ret) == Some(Kind::Any) {
            self.table.unify(ret, Ty::Never); // Like `panic`.
        }
        self.active.pop();
        (self.origin, self.std_at) = outer;
        self.funcs[id as usize] = Some(ir::Func {
            name: decl.name.text.clone(),
            params: decl.params.iter().map(|p| p.mutable).collect(),
            locals: fx.locals,
            ret,
            blocks: fx.blocks,
            sure: Default::default(),
            apart: Default::default(),
            separate: false,
        });
        id
    }

    /// Converts a value that `stmts` returned, which is owned but no longer
    /// on the cleanup list, and keeps it that way.
    fn finish_value(&mut self, fx: &mut Fx<'a>, (val, ty): Typed, want: Ty, span: Span) -> Val {
        if self.table.get(ty) == Ty::Unit && matches!(self.table.get(want), Ty::Opt(_)) {
            let msg = format!("expected {}, found no value", self.show(want));
            let help = "this function returns none elsewhere (`?` does); to return nothing, write `x ?? ret`";
            self.report(Diag::error("E0301", span, msg).help(help));
            return val;
        }
        let mark = fx.cleanups.len();
        fx.owned(val, ty);
        let v = self.coerce(fx, (val, ty), want, span);
        let v = fx.own((v, want));
        fx.flush(mark);
        v
    }

    // ---- Statements ----

    fn bind(&mut self, fx: &mut Fx<'a>, name: &Name, b: Binding<'a>) {
        let old = fx.scopes().last_mut().unwrap().insert(name.text.clone(), b);
        let old = match old {
            Some(Binding::Local(l)) if !l.outer => l.span,
            Some(Binding::Alias(_, s)) => s,
            _ => return,
        };
        if name.text == "_" {
            return;
        }
        let mut d =
            Diag::error("E0202", name.span, format!("`{}` is already defined in this block", name.text));
        d.related.push((old, "first defined here".into()));
        self.report(d.help("write `x = ...` to change a `mut` variable"));
    }

    fn declare(&mut self, fx: &mut Fx<'a>, name: &Name, ty: Ty, mutable: bool) -> u32 {
        let id = fx.slot(ty);
        self.bind(
            fx,
            name,
            Binding::Local(Local { id, mutable, some: false, outer: false, span: name.span }),
        );
        id
    }

    /// Declares a variable that owns its value.
    fn declare_owned(&mut self, fx: &mut Fx<'a>, name: &Name, ty: Ty, mutable: bool, val: Val) {
        let id = self.declare(fx, name, ty, mutable);
        fx.store(id, ty, val);
        fx.cleanups.push(Cleanup::Local(id, ty));
    }

    /// Checks a block. With `keep`, its last expression is its value, which
    /// the caller then owns; it is not on the cleanup list.
    fn block(&mut self, fx: &mut Fx<'a>, b: &'a Block, want: Option<Ty>, keep: bool) -> Typed {
        self.stmts(fx, &b.stmts, want, keep)
    }

    fn stmts(&mut self, fx: &mut Fx<'a>, stmts: &'a [Stmt], want: Option<Ty>, keep: bool) -> Typed {
        fx.scopes().push(HashMap::new());
        let mark = fx.cleanups.len();
        let hazard = fx.hazard;
        let mut result = NOTHING;
        for (i, s) in stmts.iter().enumerate() {
            let last = i + 1 == stmts.len();
            result = self.stmt(fx, s, want.filter(|_| last), keep && last);
            if self.table.get(result.1) == Ty::Never && !last {
                self.report(Diag::warning("W0002", stmts[i + 1].span, "this code never runs"));
                // Keep checking it, but the block as a whole still never finishes.
                for s in &stmts[i + 1..] {
                    self.stmt(fx, s, None, false);
                }
                break;
            }
        }
        if keep && !matches!(self.table.get(result.1), Ty::Never | Ty::Unit) {
            let ty = self.table.get(result.1);
            // Convert here, so that the branches of an `if` agree.
            if let Some(w) =
                want.map(|w| self.table.get(w)).filter(|w| matches!(w, Ty::Opt(_) | Ty::Json) && *w != ty)
            {
                let span = stmts.last().unwrap().span;
                result = (self.coerce(fx, result, w, span), w);
            }
            result.0 = fx.own(result);
        }
        fx.flush(mark);
        fx.hazard = hazard;
        fx.scopes().pop();
        result
    }

    fn stmt(&mut self, fx: &mut Fx<'a>, s: &'a Stmt, want: Option<Ty>, keep: bool) -> Typed {
        let mark = fx.cleanups.len();
        fx.hazard = match &s.kind {
            StmtKind::Let { init, .. } => self.hazard(fx, init),
            StmtKind::Assign { target, value, .. } => self.hazard(fx, target).max(self.hazard(fx, value)),
            StmtKind::Expr(e) if matches!(e.kind, ExprKind::If(..)) => Hazard::None,
            StmtKind::Expr(e) | StmtKind::Ret(Some(e)) => self.hazard(fx, e),
            _ => Hazard::None,
        };
        let mut result = NOTHING;
        match &s.kind {
            StmtKind::Expr(e) => {
                result = self.expr_stmt(fx, e, want, keep);
                if keep {
                    return result; // `stmts` cleans up after taking the value.
                }
            }
            StmtKind::Let { mutable, name, ty, init } => {
                let declared = ty.as_ref().map(|t| self.type_of(t));
                let (val, found) = self.value(fx, init, declared);
                let ty = declared.unwrap_or(found);
                let val = self.coerce(fx, (val, found), ty, init.span);
                let val = fx.own((val, ty));
                fx.flush(mark);
                self.declare_owned(fx, name, ty, *mutable, val);
                return NOTHING;
            }
            StmtKind::Assign { target, op, value } => self.assign(fx, target, *op, value, s.span),
            StmtKind::While { cond, body } => result = self.while_loop(fx, cond, body),
            StmtKind::For { vars, over, body } => match over {
                Over::Range { start, end, inclusive } => {
                    if let Some(v) = vars.get(1) {
                        self.fail("E0306", v.span, "a range gives one value");
                    }
                    self.for_range(fx, &vars[0], start, end, *inclusive, body);
                }
                Over::Each(e) => self.for_each(fx, vars, e, body),
            },
            StmtKind::Ret(e) => {
                self.ret(fx, e.as_ref(), s.span);
                result = (Val::Unit, Ty::Never);
            }
            StmtKind::Break | StmtKind::Continue => {
                let is_break = matches!(s.kind, StmtKind::Break);
                let frame = fx.frame;
                let Some(l) = fx.frames[frame].loops.last_mut() else {
                    let word = if is_break { "break" } else { "continue" };
                    return self.fail("E0206", s.span, format!("`{word}` outside a loop"));
                };
                l.has_break |= is_break;
                let (to, mark) = (if is_break { l.exit } else { l.next }, l.mark);
                fx.unwind(mark);
                fx.end_dead(Term::Br(to));
                result = (Val::Unit, Ty::Never);
            }
        }
        fx.flush(mark);
        result
    }

    /// Which variables can evaluating this change?
    fn hazard(&self, fx: &Fx<'a>, e: &Expr) -> Hazard {
        let mut most = Hazard::None;
        any_part(e, &mut |e| {
            let foreign = |n: &str| matches!(fx.find(n), Some(Binding::Lambda(_)));
            let here = match &e.kind {
                ExprKind::If(..) | ExprKind::Lambda(..) => Hazard::All,
                ExprKind::Call { name, args, method }
                    if (*method && self.mutators.contains(&name.text[..]))
                        || args.iter().any(|a| a.mutable) =>
                {
                    Hazard::All
                }
                ExprKind::Call { name, .. } if foreign(&name.text) => Hazard::Aliases,
                ExprKind::Name(n) if foreign(n) => Hazard::Aliases,
                _ => Hazard::None,
            };
            most = most.max(here);
            most == Hazard::All
        });
        most
    }

    fn ret(&mut self, fx: &mut Fx<'a>, e: Option<&'a Expr>, span: Span) {
        let ty = match fx.frames[fx.frame].ret {
            Target::Func(t) | Target::Inline { ty: t, .. } => t,
            Target::Main => Ty::Unit,
        };
        let val = match e {
            Some(e) if self.table.get(ty) == Ty::Unit => {
                self.fail("E0301", e.span, "nothing is returned here, so `ret` takes no value").0
            }
            Some(e) => {
                let (v, t) = self.value(fx, e, Some(ty));
                let v = self.coerce(fx, (v, t), ty, e.span);
                fx.own((v, ty))
            }
            None => {
                if !self.table.unify(ty, Ty::Unit) {
                    self.mismatch(ty, Ty::Unit, span);
                }
                Val::Unit
            }
        };
        self.leave(fx, val);
    }

    /// Returns an owned value from the current function or expanded call.
    fn leave(&mut self, fx: &mut Fx<'a>, val: Val) {
        match fx.frames[fx.frame].ret {
            Target::Func(_) | Target::Main => {
                fx.unwind(0);
                fx.end_dead(Term::Ret(val));
            }
            Target::Inline { slot, ty, exit, mark, .. } => {
                fx.store(slot, ty, val);
                fx.unwind(mark);
                fx.end_dead(Term::Br(exit));
            }
        }
    }

    /// An expression used as a statement: its value is the block's value, or
    /// is dropped.
    fn expr_stmt(&mut self, fx: &mut Fx<'a>, e: &'a Expr, want: Option<Ty>, keep: bool) -> Typed {
        if let ExprKind::If(c, t, f) = &e.kind {
            return self.if_expr(fx, c, t, f.as_ref(), want, keep);
        }
        let r = self.expr(fx, e, want);
        if keep || self.table.get(r.1) == Ty::Never {
            return r;
        }
        let acts = e.kind.is_action();
        let unused = match &e.kind {
            ExprKind::Call { name, method: true, .. } if self.fn_id(&name.text, name.span).is_none() => {
                PURE.iter().find(|p| p.0 == name.text)
            }
            _ => None,
        };
        if let Some((name, in_place)) = unused.filter(|_| r.1 != Ty::Error) {
            let d = Diag::warning("W0003", e.span, format!("`{name}` gives a new value, which is not used"));
            self.report(match *in_place {
                "" => d.help("assign it, as in `let ys = ...`"),
                other => d.help(format!("to change the list itself write `.{other}`")),
            });
        } else if !acts && r.1 != Ty::Error {
            self.report(Diag::warning("W0003", e.span, "this value is not used"));
        }
        NOTHING
    }

    /// Lowers a condition; continues in `yes` with the name bound, if any.
    /// What it adds to the scope and the cleanups is the caller's to remove.
    fn branch(&mut self, fx: &mut Fx<'a>, c: &'a Cond, yes: u32, no: u32) {
        let hazard = self.hazard(fx, &c.expr);
        let hazard = std::mem::replace(&mut fx.hazard, hazard);
        let mark = fx.cleanups.len();
        match &c.bind {
            None => {
                let v = self.condition(fx, &c.expr);
                fx.flush(mark);
                fx.end(Term::CondBr(v, yes, no));
                fx.go_to(yes);
                self.narrow(fx, &c.expr, true);
            }
            Some(name) => {
                let r = self.optional(fx, &c.expr, None);
                let known = self.known(r.1, c.expr.span);
                let (ty, inner) = match known.map(|t| (t, self.inner(t))) {
                    Some((t, Some(a))) => (t, a),
                    Some((t, _)) => {
                        let msg = format!("`let` in a condition needs an optional, found {}", self.show(t));
                        self.fail("E0307", c.expr.span, msg);
                        (Ty::Error, Ty::Error)
                    }
                    None => (Ty::Error, Ty::Error),
                };
                let val = fx.own(r);
                fx.flush(mark);
                let slot = fx.slot(ty);
                fx.store(slot, ty, val);
                let is = fx.emit(Op::IsSome { ty, val });
                fx.end(Term::CondBr(is, yes, no));
                fx.go_to(yes);
                fx.cleanups.push(Cleanup::Local(slot, ty));
                let id = self.declare(fx, name, inner, false);
                let v = fx.emit(Op::Get { ty, val });
                fx.store(id, inner, v);
            }
        }
        fx.hazard = hazard;
    }

    fn while_loop(&mut self, fx: &mut Fx<'a>, cond: &'a Cond, body: &'a Block) -> Typed {
        let (head, inside, exit) = (fx.block(), fx.block(), fx.block());
        fx.end(Term::Br(head));
        fx.go_to(head);
        fx.scopes().push(HashMap::new());
        let mark = fx.cleanups.len();
        self.branch(fx, cond, inside, exit);
        let has_break = self.loop_body(fx, body, mark, head, exit);
        fx.scopes().pop();
        fx.go_to(exit);
        if matches!(cond.expr.kind, ExprKind::Bool(true)) && !has_break {
            return (Val::Unit, Ty::Never);
        }
        NOTHING
    }

    /// Checks a loop body in the current block; it continues at `next`.
    /// Returns whether it has a `break`.
    fn loop_body(&mut self, fx: &mut Fx<'a>, body: &'a Block, mark: usize, next: u32, exit: u32) -> bool {
        let frame = fx.frame;
        fx.frames[frame].loops.push(Loop { next, exit, mark, has_break: false });
        self.block(fx, body, None, false);
        fx.flush(mark);
        fx.end(Term::Br(next));
        fx.frames[frame].loops.pop().unwrap().has_break
    }

    fn for_range(
        &mut self,
        fx: &mut Fx<'a>,
        var: &Name,
        start: &'a Expr,
        end: &'a Expr,
        inclusive: bool,
        body: &'a Block,
    ) {
        fx.hazard = self.hazard(fx, start).max(self.hazard(fx, end));
        let mark = fx.cleanups.len();
        let [(mut lo, mut ty), (hi, hi_ty)] = self.pair(fx, start, end, None);
        if self.table.get(ty) == Ty::Json {
            (lo, ty) = (self.coerce(fx, (lo, ty), I64, start.span), I64);
        }
        let hi = self.coerce(fx, (hi, hi_ty), ty, end.span);
        self.need(Need::Integer("a range"), ty, start.span.to(end.span));
        fx.flush(mark);
        // The counter is separate from the visible variable.
        let (counter, limit) = (fx.slot(ty), fx.slot(ty));
        fx.store(counter, ty, lo);
        fx.store(limit, ty, hi);
        let (head, inside, next, step, exit) = (fx.block(), fx.block(), fx.block(), fx.block(), fx.block());
        fx.end(Term::Br(head));

        fx.go_to(head);
        let (i, n) = (fx.load(counter, ty), fx.load(limit, ty));
        let op = if inclusive { BinOp::Le } else { BinOp::Lt };
        let more = fx.emit(Op::Cmp { op, ty, l: i, r: n });
        fx.end(Term::CondBr(more, inside, exit));

        fx.scopes().push(HashMap::new());
        fx.go_to(inside);
        let id = self.declare(fx, var, ty, false);
        let i = fx.load(counter, ty);
        fx.store(id, ty, i);
        self.loop_body(fx, body, mark, next, exit);
        fx.scopes().pop();

        // `a..=b` must stop at `b` without stepping past the type's maximum.
        fx.go_to(next);
        if inclusive {
            let (i, n) = (fx.load(counter, ty), fx.load(limit, ty));
            let done = fx.emit(Op::Cmp { op: BinOp::Eq, ty, l: i, r: n });
            fx.end(Term::CondBr(done, exit, step));
        } else {
            fx.end(Term::Br(step));
        }
        fx.go_to(step);
        self.step(fx, counter, ty);
        fx.end(Term::Br(head));
        fx.go_to(exit);
    }

    fn step(&mut self, fx: &mut Fx<'a>, counter: u32, ty: Ty) {
        let i = fx.load(counter, ty);
        let i = fx.emit(Op::Bin { op: BinOp::AddWrap, ty, l: i, r: Val::Int(1), loc: (0, 0) });
        fx.store(counter, ty, i);
    }

    /// Keeps a value alive until the end of the statement and returns it.
    fn hold(&mut self, fx: &mut Fx<'a>, v: Typed) -> Val {
        let val = fx.own(v);
        fx.owned(val, v.1).0
    }

    /// `for x in xs`. The loop goes over the value as it was at the start,
    /// even if the body changes the variable.
    fn for_each(&mut self, fx: &mut Fx<'a>, vars: &'a [Name], over: &'a Expr, body: &'a Block) {
        fx.hazard = self.hazard(fx, over);
        let r = self.value(fx, over, None);
        let Some(mut ty) = self.known(r.1, over.span) else { return };
        if let Some(text) = fx.lines_of(r.0) {
            self.for_lines(fx, vars, text, body);
            return;
        }
        let mut val = self.hold(fx, r);
        let mut keys = None;
        let rt =
            |name, val, from, ret| Op::Rt { name, args: vec![(from, val)], ret: RtRet::Val(ret), loc: None };
        if ty == Ty::Str {
            let t = self.table.list(Ty::Char);
            (val, ty) = fx.emit_owned(rt("chars", val, Ty::Str, t), t);
        } else if ty == Ty::Json {
            let object = val;
            let t = self.table.list(Ty::Json);
            (val, ty) = fx.emit_owned(rt("items", object, Ty::Json, t), t);
            if vars.len() == 2 {
                let t = self.table.list(Ty::Str);
                keys = Some(fx.emit_owned(rt("keys", object, Ty::Json, t), t));
            }
        }
        let is_map = matches!(ty, Ty::Map(_));
        let (a, b) = match self.table.parts(ty) {
            Some(Comp::List(a)) if keys.is_some() => (Ty::Str, a),
            Some(Comp::List(a)) if vars.len() == 2 => (I64, a),
            Some(Comp::List(a)) => (a, Ty::Error),
            Some(Comp::Map(k, v)) => (k, v),
            _ => {
                let msg = format!("cannot loop over {}", self.show(ty));
                let mut d = Diag::error("E0307", over.span, msg);
                if self.table.unify(ty, I64) {
                    d = d.help(format!("to count, write `0..{}`", self.text(over.span)));
                }
                self.report(d);
                return;
            }
        };
        if vars.len() > 2 {
            self.fail("E0306", vars[2].span, "a loop gives at most two values");
        }
        let counter = fx.slot(I64);
        fx.store(counter, I64, Val::Int(0));
        let limit = match keys {
            Some((k, _)) => fx.emit(Op::Len(k)),
            None if is_map => fx.emit(Op::MapUsed(val)),
            None => fx.emit(Op::Len(val)),
        };
        let (head, inside, next, exit) = (fx.block(), fx.block(), fx.block(), fx.block());
        fx.end(Term::Br(head));
        fx.go_to(head);
        let i = fx.load(counter, I64);
        let more = fx.emit(Op::Cmp { op: BinOp::Lt, ty: I64, l: i, r: limit });
        fx.end(Term::CondBr(more, inside, exit));
        fx.go_to(inside);
        if is_map {
            let live = fx.emit(Op::MapLive { val, index: i });
            let body = fx.block();
            fx.end(Term::CondBr(live, body, next));
            fx.go_to(body);
        }
        fx.scopes().push(HashMap::new());
        let x = match keys {
            _ if is_map => fx.emit(Op::MapKey { ty, val, index: i }),
            Some((k, kt)) => fx.emit(Op::Index { ty: kt, val: k, index: i, loc: None }),
            None if vars.len() == 2 => i,
            None => fx.emit(Op::Index { ty, val, index: i, loc: None }),
        };
        let id = self.declare(fx, &vars[0], a, false);
        fx.store(id, a, x);
        if vars.len() >= 2 {
            let y = if is_map {
                fx.emit(Op::MapVal { ty, val, index: i })
            } else {
                fx.emit(Op::Index { ty, val, index: i, loc: None })
            };
            let id = self.declare(fx, &vars[1], b, false);
            fx.store(id, b, y);
        }
        let mark = fx.cleanups.len();
        self.loop_body(fx, body, mark, next, exit);
        fx.scopes().pop();
        fx.go_to(next);
        self.step(fx, counter, I64);
        fx.end(Term::Br(head));
        fx.go_to(exit);
    }

    /// `for line in text.lines()` takes one line at a time from the text.
    fn for_lines(&mut self, fx: &mut Fx<'a>, vars: &'a [Name], text: Val, body: &'a Block) {
        let text = self.hold(fx, (text, Ty::Str));
        if vars.len() > 2 {
            self.fail("E0306", vars[2].span, "a loop gives at most two values");
        }
        let (at, count) = (fx.slot(I64), fx.slot(I64));
        fx.store(at, I64, Val::Int(0));
        fx.store(count, I64, Val::Int(0));
        let len = fx.emit(Op::Len(text));
        let (head, inside, next, exit) = (fx.block(), fx.block(), fx.block(), fx.block());
        fx.end(Term::Br(head));
        fx.go_to(head);
        let start = fx.load(at, I64);
        let more = fx.emit(Op::Cmp { op: BinOp::Lt, ty: I64, l: start, r: len });
        fx.end(Term::CondBr(more, inside, exit));
        fx.go_to(inside);
        let call = |name, args, ret| Op::Rt { name, args, ret: RtRet::Val(ret), loc: None };
        let end = fx.emit(call("line_end", vec![(Ty::Str, text), (I64, start)], I64));
        fx.store(at, I64, end);
        let mark = fx.cleanups.len();
        let line = call("line_at", vec![(Ty::Str, text), (I64, start), (I64, end)], Ty::Str);
        let line = fx.emit_owned(line, Ty::Str).0;
        fx.scopes().push(HashMap::new());
        if vars.len() >= 2 {
            let id = self.declare(fx, &vars[0], I64, false);
            let i = fx.load(count, I64);
            fx.store(id, I64, i);
        }
        let id = self.declare(fx, &vars[vars.len().min(2) - 1], Ty::Str, false);
        fx.store(id, Ty::Str, line);
        self.loop_body(fx, body, mark, next, exit);
        fx.scopes().pop();
        fx.go_to(next);
        self.step(fx, count, I64);
        fx.end(Term::Br(head));
        fx.go_to(exit);
    }

    // ---- Assignment ----

    fn assign(&mut self, fx: &mut Fx<'a>, target: &'a Expr, op: Option<BinOp>, value: &'a Expr, span: Span) {
        if let (ExprKind::Name(text), None) = (&target.kind, op) {
            if fx.find(text).is_none() && self.undeclared(text, target.span) {
                let (_, ty) = self.value(fx, value, None);
                // Declared from here on, so that this is the only error.
                self.declare(fx, &Name { text: text.clone(), span: target.span }, ty, true);
                return;
            }
        }
        let Some(place) = self.place(fx, target) else {
            self.value(fx, value, None);
            return;
        };
        let ty = place.ty;
        match op {
            None => {
                let r = self.value(fx, value, Some(ty));
                let v = self.coerce(fx, r, ty, value.span);
                let v = fx.own((v, ty));
                self.set(fx, &place, v);
            }
            Some(BinOp::Add) if self.table.get(ty) == Ty::Str => {
                // `s += s` must not read the text while it grows.
                fx.hazard = Hazard::All;
                let r = self.value(fx, value, Some(ty));
                let val = self.coerce(fx, r, ty, value.span);
                let ptr = self.addr(fx, &place, true);
                fx.effect(Op::Append { ptr, val });
            }
            Some(op) => {
                let r = self.value(fx, value, Some(ty));
                if self.table.get(r.1) == Ty::Json && self.table.kind(ty) == Some(Kind::Any) {
                    self.table.unify(ty, Ty::Json);
                }
                let all = target.span.to(value.span);
                // `j.n += 1` keeps the kind of number that `j.n` is.
                let mut r = r;
                let simple = matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Rem);
                let simple = simple && self.table.get(ty) == Ty::Json && self.computes(r.1);
                if simple {
                    r = (self.coerce(fx, r, ty, value.span), ty);
                }
                let mark = fx.cleanups.len();
                let done = if simple && op == BinOp::Add { self.first_value(fx, &place, r.0) } else { None };
                let ptr = self.addr(fx, &place, true);
                let old = fx.emit(Op::LoadAt { ptr, ty });
                let new = self.arith(fx, op, (old, ty), r, None, all, value.span, span);
                let val = self.coerce(fx, new, ty, all);
                let val = fx.own((val, ty));
                fx.effect(Op::StoreAt { ptr, ty, val });
                fx.effect(Op::Release { ty, val: old });
                if let Some(done) = done {
                    fx.flush(mark);
                    fx.end(Term::Br(done));
                    fx.go_to(done);
                }
            }
        }
    }

    /// `m[key] += x` with a new key and json values: there is no zero that
    /// suits both numbers and text, so the result is `x`. Gives the block after
    /// the assignment and continues where the key exists.
    fn first_value(&mut self, fx: &mut Fx<'a>, p: &Place, val: Val) -> Option<u32> {
        let (Proj::Key { key, .. }, map) = *p.path.last()? else { return None };
        let whole = Place { local: p.local, path: p.path[..p.path.len() - 1].to_vec(), ty: map };
        // Nothing runs before the assignment that could change the map.
        let hazard = std::mem::replace(&mut fx.hazard, Hazard::None);
        let m = self.read(fx, &whole).0;
        fx.hazard = hazard;
        let has = fx.emit(Op::MapHas { ty: map, val: m, key });
        let (yes, no, done) = (fx.block(), fx.block(), fx.block());
        fx.end(Term::CondBr(has, yes, no));
        fx.go_to(no);
        fx.effect(Op::Retain { ty: p.ty, val });
        self.set(fx, p, val);
        fx.end(Term::Br(done));
        fx.go_to(yes);
        Some(done)
    }

    /// Reports `x = 1` where nothing is called `x`, unless `x` is something
    /// else or a misspelling.
    fn undeclared(&mut self, name: &str, at: Span) -> bool {
        let taken = |s: &Stmt| matches!(&s.kind, StmtKind::Let { name: n, .. } if n.text == name);
        if self.consts.contains_key(name)
            || self.fn_ids.contains_key(name)
            || self.module.script.iter().any(taken)
        {
            return false;
        }
        let start = at.start as usize;
        let text = self.src.user_text();
        let Some(rest) = text.get(at.end as usize..) else { return false };
        let line = &text[text[..start].rfind('\n').map_or(0, |n| n + 1)..start];
        // A `let` in a block ends with the block. Is the name used after it?
        let width = |l: &str| l.len() - l.trim_start().len();
        let mut after = rest.lines().skip(1).filter(|l| !l.trim().is_empty() && !l.trim().starts_with('#'));
        let word = |c: char| !(c.is_alphanumeric() || c == '_');
        let used = after
            .by_ref()
            .skip_while(|l| width(l) >= line.len())
            .take_while(|l| !l.starts_with("fn "))
            .any(|l| l.split(word).any(|w| w == name));
        let d = Diag::error("E0201", at, format!("`{name}` is not declared"));
        self.report(if !line.trim().is_empty() || used {
            d.help(format!("declare it before this block, as in `mut {name} = ...`"))
        } else {
            let insert = Span { start: at.start, end: at.start };
            d.help(format!("write `let {name} = ...`, or `mut {name} = ...` if it changes later"))
                .fix(insert, "let ")
        });
        true
    }

    /// Stores an owned value and releases the old one.
    fn set(&mut self, fx: &mut Fx<'a>, p: &Place, val: Val) {
        if p.path.is_empty() {
            let old = fx.load(p.local, p.ty);
            fx.store(p.local, p.ty, val);
            fx.effect(Op::Release { ty: p.ty, val: old });
            return;
        }
        let ptr = self.addr(fx, p, true);
        let old = fx.emit(Op::LoadAt { ptr, ty: p.ty });
        fx.effect(Op::StoreAt { ptr, ty: p.ty, val });
        fx.effect(Op::Release { ty: p.ty, val: old });
    }

    /// The address of a place. `create` adds a missing last map key.
    fn addr(&mut self, fx: &mut Fx<'a>, p: &Place, create: bool) -> Val {
        let mut path = p.path.clone();
        if let Some((Proj::Key { create: c, .. }, _)) = path.last_mut() {
            *c = create;
        }
        fx.emit(Op::Addr { local: p.local, path })
    }

    /// Reads a place without changing it. The result is borrowed, or kept if
    /// the statement could change the variable.
    fn read(&mut self, fx: &mut Fx<'a>, p: &Place) -> Typed {
        let ty = fx.locals[p.local as usize];
        let mut v = fx.load(p.local, ty);
        if fx.hazard >= Hazard::Aliases {
            v = self.hold(fx, (v, ty));
        }
        for (proj, t) in &p.path {
            v = match *proj {
                Proj::Field(index) => fx.emit(Op::Field { ty: *t, val: v, index }),
                Proj::Index(index, loc) | Proj::Unique(index, loc) => {
                    fx.emit(Op::Index { ty: *t, val: v, index, loc: Some(loc) })
                }
                Proj::Key { key, loc, .. } => fx.emit(Op::MapIndex { ty: *t, val: v, key, loc }),
                Proj::JsonKey(k, _) => fx.emit(rt_json("json_key", v, Ty::Str, k)),
                Proj::JsonAt(k, _) => fx.emit(rt_json("json_at", v, I64, k)),
            };
        }
        (v, p.ty)
    }

    /// Resolves something that will be changed.
    fn place(&mut self, fx: &mut Fx<'a>, e: &'a Expr) -> Option<Place> {
        match &e.kind {
            ExprKind::Name(text) => match fx.find(text).cloned() {
                Some(Binding::Alias(p, _)) => Some(p),
                Some(Binding::Local(l)) if l.mutable => {
                    Some(Place { local: l.id, path: Vec::new(), ty: fx.locals[l.id as usize] })
                }
                Some(Binding::Local(l)) => {
                    let mut d = Diag::error("E0207", e.span, format!("cannot change `{text}`"));
                    let before = &self.src.text[..l.span.start as usize];
                    d = if before.ends_with("let ")
                        && !before.ends_with("if let ")
                        && !before.ends_with("while let ")
                    {
                        d.help("declare it with `mut` instead of `let`")
                            .fix(Span::new(before.len() - 4, before.len() - 1), "mut")
                    } else if before.trim_end().ends_with(['(', ',']) {
                        d.help("a function changes its caller's variable only through a `mut` parameter; otherwise copy it into a `mut` variable")
                    } else {
                        d.help("loop variables are read-only; copy it into a `mut` variable")
                    };
                    self.report(d);
                    None
                }
                None if self.consts.contains_key(&text[..]) => {
                    let d = Diag::error("E0207", e.span, format!("cannot change `{text}`"));
                    self.report(
                        d.help("a function changes its caller's variable only through a `mut` parameter"),
                    );
                    None
                }
                _ => {
                    self.expr(fx, e, None);
                    None
                }
            },
            ExprKind::Field(base, field) => {
                let mut p = self.place(fx, base)?;
                let t = self.known(p.ty, base.span)?;
                if t == Ty::Json {
                    let key = self.string(&field.text);
                    p.path.push((Proj::JsonKey(key, self.loc(field.span)), t));
                    return Some(p);
                }
                let (i, ty) = self.field(t, field)?;
                p.path.push((Proj::Field(i), t));
                p.ty = ty;
                Some(p)
            }
            ExprKind::Index(base, index) => {
                let mut p = self.place(fx, base)?;
                let t = self.known(p.ty, base.span)?;
                let loc = self.loc(index.span);
                let (proj, ty) = match self.table.parts(t) {
                    Some(Comp::List(a)) => {
                        self.negative_position(base, index);
                        (Proj::Index(self.index(fx, index)?, loc), a)
                    }
                    Some(Comp::Map(k, v)) => {
                        let r = self.value(fx, index, Some(k));
                        let key = self.key(fx, r, k, index.span);
                        (Proj::Key { key, create: false, loc }, v)
                    }
                    _ if t == Ty::Json => {
                        let (v, it) = self.value(fx, index, None);
                        if self.table.get(it) == Ty::Str {
                            (Proj::JsonKey(v, loc), t)
                        } else if self.table.get(it) == Ty::Json {
                            let i = self.text(index.span);
                            let help = format!("write `str({i})` for an object or `i64({i})` for a list");
                            let msg = "is this a key or a position? The index is json too";
                            self.report(Diag::error("E0307", index.span, msg).help(help));
                            return None;
                        } else {
                            (Proj::JsonAt(self.coerce(fx, (v, it), I64, index.span), loc), t)
                        }
                    }
                    _ => {
                        self.no_index(t, base.span, index.span);
                        return None;
                    }
                };
                p.path.push((proj, t));
                p.ty = ty;
                Some(p)
            }
            _ => {
                self.fail("E0208", e.span, "only a variable or a part of one can be changed");
                None
            }
        }
    }

    fn index(&mut self, fx: &mut Fx<'a>, e: &'a Expr) -> Option<Val> {
        let (v, t) = self.value(fx, e, Some(I64));
        let v = self.coerce(fx, (v, t), I64, e.span);
        (self.table.get(t) != Ty::Error).then_some(v)
    }

    fn no_index(&mut self, t: Ty, base: Span, index: Span) {
        let mut d = Diag::error("E0307", base, format!("{} has no elements to index", self.show(t)));
        if t == Ty::Str {
            let (b, i) = (self.text(base), self.text(index));
            d = d.help(format!(
                "text is indexed by range in bytes, `{b}[a..b]`; for characters use `{b}.chars()[{i}]`"
            ));
        }
        self.report(d);
    }

    // ---- Expressions ----

    /// An expression that must produce a value.
    fn value(&mut self, fx: &mut Fx<'a>, e: &'a Expr, want: Option<Ty>) -> Typed {
        let r = self.expr(fx, e, want);
        if self.table.get(r.1) == Ty::Never {
            return self.fail(
                "E0305",
                e.span,
                "every path here leaves the function or loop, so there is no value",
            );
        }
        self.need(Need::HasValue, r.1, e.span);
        r
    }

    fn condition(&mut self, fx: &mut Fx<'a>, e: &'a Expr) -> Val {
        let r = self.value(fx, e, Some(Ty::Bool));
        if let Some(Comp::Opt(_)) = self.table.parts(r.1) {
            let msg = format!("a condition is a `bool`, found {}", self.show(r.1));
            let d = Diag::error("E0301", e.span, msg);
            self.report(d.help(format!("write `if let x = {0}` or `{0} != none`", self.text(e.span))));
            return Val::Unit;
        }
        let ty = self.table.get(r.1);
        if ty == Ty::Json {
            let op = self.json_op("json_true", vec![(ty, r.0)], Ty::Bool, e.span, e.span);
            return fx.emit(op);
        }
        let (number, text) = (ty.is_int() || self.table.kind(ty) == Some(Kind::Int), ty == Ty::Str);
        if number || text || matches!(ty, Ty::List(_) | Ty::Map(_)) {
            let msg = format!("a condition is a `bool`, found {}", self.show(ty));
            let test = if number { " != 0" } else { ".len > 0" };
            let mut right = format!("{}{test}", self.operand(e));
            if self.src.text[..e.span.start as usize].trim_end().ends_with('!') {
                right = format!("({right})");
            }
            let d = Diag::error("E0301", e.span, msg).help(format!("write `{right}`"));
            // Whether an empty list counts as false depends on the language.
            self.report(match self.text(e.span) {
                "1" => d.fix(e.span, "true"),
                _ if number || text => d.fix(e.span, right),
                _ => d,
            });
            return Val::Unit;
        }
        self.coerce(fx, r, Ty::Bool, e.span)
    }

    /// The source of an expression, ready for a `.` after it.
    fn operand(&self, e: &Expr) -> String {
        habits::operand(&self.src.text, e)
    }

    /// `xs[-1]` is the last item in other languages, and always a panic here.
    fn negative_position(&mut self, base: &Expr, index: &Expr) {
        let ExprKind::Int(v @ ..=-1) = index.kind else { return };
        let d = Diag::error("E0307", index.span, "positions count from the start, so this is never one");
        let right = format!("{}.len - {}", self.operand(base), -v);
        let d = d.help(format!("from the end it is `{right}`"));
        // Writing the list twice must not compute it twice.
        let simple = !self.text(base.span).contains(['(', '[', '"', '!', '?']);
        self.report(if simple { d.fix(index.span, right) } else { d });
    }

    /// Notes the optionals that are not none if `e` is `truth`. Only variables
    /// that never change count. It holds until the current scope ends.
    fn narrow(&self, fx: &mut Fx<'a>, e: &Expr, truth: bool) {
        match &e.kind {
            ExprKind::Unary(UnOp::Not, a) => self.narrow(fx, a, !truth),
            ExprKind::Binary(op, _, a, b) if *op == if truth { BinOp::And } else { BinOp::Or } => {
                self.narrow(fx, a, truth);
                self.narrow(fx, b, truth);
            }
            ExprKind::Binary(op, _, a, b) if *op == if truth { BinOp::Ne } else { BinOp::Eq } => {
                let ((ExprKind::Name(n), ExprKind::None) | (ExprKind::None, ExprKind::Name(n))) =
                    (&a.kind, &b.kind)
                else {
                    return;
                };
                let Some(&Binding::Local(l)) = fx.find(n) else { return };
                // For `T??`, a second check would look like it asks about the inside.
                let inner = match self.table.get(fx.locals[l.id as usize]) {
                    Ty::Opt(_) => self.inner(fx.locals[l.id as usize]).map(|t| self.table.get(t)),
                    _ => None,
                };
                if l.mutable || l.some || matches!(inner, None | Some(Ty::Opt(_))) {
                    return;
                }
                let scope = fx.scopes().last_mut().unwrap();
                let outer = l.outer || !scope.contains_key(n);
                scope.insert(n.clone(), Binding::Local(Local { some: true, outer, ..l }));
            }
            _ => {}
        }
    }

    /// Like `value`, but a variable that is known not to be none is still an
    /// optional, for operators that ask whether it is.
    fn optional(&mut self, fx: &mut Fx<'a>, e: &'a Expr, want: Option<Ty>) -> Typed {
        if let ExprKind::Name(n) = &e.kind {
            if let Some(&Binding::Local(l @ Local { some: true, .. })) = fx.find(n) {
                let ty = fx.locals[l.id as usize];
                return (fx.load(l.id, ty), ty);
            }
        }
        self.value(fx, e, want)
    }

    fn string(&mut self, s: &str) -> Val {
        Val::Str(self.string_id(s))
    }
    fn string_id(&mut self, s: &str) -> u32 {
        if let Some(&i) = self.string_ids.get(s) {
            return i;
        }
        let i = self.strings.len() as u32;
        self.strings.push(s.to_string());
        self.string_ids.insert(s.to_string(), i);
        i
    }

    fn name(&mut self, fx: &mut Fx<'a>, text: &'a str, span: Span, want: Option<Ty>) -> Typed {
        match fx.find(text).cloned() {
            Some(Binding::Local(l)) => {
                let ty = fx.locals[l.id as usize];
                let v = fx.load(l.id, ty);
                if l.mutable && fx.hazard == Hazard::All {
                    return (self.hold(fx, (v, ty)), ty);
                }
                if let (true, Some(inner)) = (l.some, self.inner(ty)) {
                    return (fx.emit(Op::Get { ty, val: v }), inner);
                }
                return (v, ty);
            }
            Some(Binding::Alias(p, _)) => return self.read(fx, &p),
            Some(Binding::Lambda(_) | Binding::Fn(_)) => {
                return self.fail("E0309", span, "a function value can only be called or passed on");
            }
            None => {}
        }
        if let Some(&e) = self.consts.get(text).filter(|_| !self.is_std(span)) {
            return self.expr(fx, e, want);
        }
        let name = Name { text: text.into(), span };
        if self.fn_ids.contains_key(text) {
            return self.fail(
                "E0309",
                span,
                format!("`{text}` is a function; call it or pass it to a function"),
            );
        }
        let script = self
            .module
            .script
            .iter()
            .any(|s| matches!(&s.kind, StmtKind::Let { name, .. } if name.text == text));
        if script {
            let d = Diag::error(
                "E0201",
                span,
                format!("`{text}` belongs to the top-level code, not to this function"),
            );
            self.report(d.help(
                "pass it as a parameter; only top-level `let`s with a literal value are visible everywhere",
            ));
            return FAILED;
        }
        let mut known: Vec<&str> =
            fx.frames[fx.frame].scopes.iter().flat_map(|s| s.keys()).map(|s| &s[..]).collect();
        known.extend(self.consts.keys());
        known.sort_unstable();
        self.unknown("E0201", "name", &name, known);
        FAILED
    }

    /// `want` is a hint that lets literals take the right type. The caller
    /// still converts the result to what it expects.
    fn expr(&mut self, fx: &mut Fx<'a>, e: &'a Expr, want: Option<Ty>) -> Typed {
        // A literal for an optional takes the type inside it.
        let inner_want = want.map(|w| match self.table.parts(w) {
            Some(Comp::Opt(a)) => a,
            _ => w,
        });
        match &e.kind {
            ExprKind::Int(v) => {
                if let Some(w) = inner_want.filter(|w| self.table.floaty(*w)) {
                    if v.unsigned_abs() > 1 << 53 {
                        let msg = "this integer has no exact `f64` value; write it as a float";
                        return self.fail("E0304", e.span, msg);
                    }
                    return (Val::Float(*v as f64), w);
                }
                let ty = self.table.fresh(Kind::Int);
                self.need(Need::Fits(*v), ty, e.span);
                (Val::Int(*v), ty)
            }
            ExprKind::Float(v) => (Val::Float(*v), self.table.fresh(Kind::Float)),
            ExprKind::Bool(b) => (Val::Bool(*b), Ty::Bool),
            ExprKind::Char(c) => (Val::Char(*c), Ty::Char),
            ExprKind::None => {
                let a = self.table.fresh(Kind::Any);
                (Val::Zero, self.table.opt(a))
            }
            ExprKind::Str(pieces) => match &pieces[..] {
                [] => (self.string(""), Ty::Str),
                [StrPiece::Text(t)] => (self.string(t), Ty::Str),
                _ => {
                    let mut parts = Vec::new();
                    self.pieces(fx, pieces, &mut parts);
                    fx.effect(Op::FmtBegin);
                    self.put_all(fx, parts);
                    fx.emit_owned(Op::FmtEnd, Ty::Str)
                }
            },
            ExprKind::List(items) => self.list(fx, items, inner_want),
            ExprKind::Map(pairs) => self.map(fx, pairs, inner_want, e.span),
            ExprKind::Name(text) => self.name(fx, text, e.span, want),
            ExprKind::Unary(op, a) => self.unary(fx, *op, a, want, e.span),
            ExprKind::Binary(op @ (BinOp::And | BinOp::Or), _, a, b) => {
                let slot = fx.slot(Ty::Bool);
                let l = self.condition(fx, a);
                fx.store(slot, Ty::Bool, l);
                let (more, done) = (fx.block(), fx.block());
                let (t, f) = if *op == BinOp::And { (more, done) } else { (done, more) };
                fx.end(Term::CondBr(l, t, f));
                fx.go_to(more);
                let mark = fx.cleanups.len();
                fx.scopes().push(HashMap::new());
                self.narrow(fx, a, *op == BinOp::And);
                let r = self.condition(fx, b);
                fx.scopes().pop();
                fx.store(slot, Ty::Bool, r);
                fx.flush(mark);
                fx.end(Term::Br(done));
                fx.go_to(done);
                (fx.load(slot, Ty::Bool), Ty::Bool)
            }
            ExprKind::Binary(BinOp::Else, _, a, b) => self.or_else(fx, a, b, want),
            ExprKind::Binary(op, op_span, a, b) => {
                let hint = want.filter(|w| !op.is_compare() && self.table.get(*w) != Ty::Json);
                let [l, r] = self.pair(fx, a, b, hint);
                let (lt, rt) = (self.table.get(l.1), self.table.get(r.1));
                if *op == BinOp::Add
                    && rt == Ty::Str
                    && (lt.is_numeric() || self.table.kind(lt).is_some_and(|k| k != Kind::Any))
                {
                    let (left, right) = (self.text(a.span), self.text(b.span));
                    if right.starts_with('"') || right.ends_with('"') {
                        self.mismatch(Ty::Str, lt, a.span);
                    } else {
                        let msg = format!("`+` cannot join {} and `str`", self.show(lt));
                        let help = format!(
                            "write `str({left}) + {right}` for text, `{left} + i64({right})` for a sum"
                        );
                        self.report(Diag::error("E0301", e.span, msg).help(help));
                    }
                    return FAILED;
                }
                self.arith(fx, *op, l, r, hint, e.span, b.span, *op_span)
            }
            ExprKind::Call { name, args, method } => self.call(fx, name, args, *method, e.span, want),
            ExprKind::Field(..) | ExprKind::Index(..) => {
                let mark = fx.cleanups.len();
                let r = self.part(fx, e);
                if fx.hazard == Hazard::None || r.1 == Ty::Error {
                    return r;
                }
                // Keep only the part, not the whole variable. Otherwise
                // `xs.push(xs[0])` finds the list in use and copies it.
                let v = fx.own(r);
                fx.flush(mark);
                fx.owned(v, r.1)
            }
            ExprKind::Slice(base, lo, hi) => {
                let (val, t) = self.value(fx, base, None);
                let Some(ty) = self.known(t, base.span) else { return FAILED };
                for e in [lo, hi].into_iter().flatten().filter(|_| matches!(ty, Ty::Str | Ty::List(_))) {
                    self.negative_position(base, e);
                }
                let mut bound = |cx: &mut Self, e: &'a Option<Box<Expr>>| {
                    e.as_ref().map(|e| cx.index(fx, e).unwrap_or(Val::Int(0)))
                };
                let (lo, hi) = (bound(self, lo).unwrap_or(Val::Int(0)), bound(self, hi));
                if ty == Ty::Json {
                    let args = vec![(ty, val), (I64, lo), (I64, hi.unwrap_or(Val::Int(i64::MAX.into())))];
                    let op = self.json_op("json_slice", args, ty, base.span, e.span);
                    return fx.emit_owned(op, ty);
                }
                if !matches!(ty, Ty::Str | Ty::List(_)) {
                    return self.fail(
                        "E0307",
                        base.span,
                        format!("{} cannot be cut into ranges", self.show(ty)),
                    );
                }
                let loc = self.loc(e.span);
                fx.emit_owned(Op::Slice { ty, val, lo, hi, loc }, ty)
            }
            ExprKind::Try(a) | ExprKind::Force(a) => {
                let (val, t) = self.optional(fx, a, None);
                let Some(ty) = self.known(t, a.span) else { return FAILED };
                let Some(inner) = self.inner(ty) else {
                    if self.checked_conversion(fx, a) {
                        return FAILED;
                    }
                    let msg =
                        format!("this is never none, so it needs no `?` or `!` (it is {})", self.show(ty));
                    let at = Span { start: a.span.end, end: e.span.end };
                    self.report(Diag::error("E0307", a.span, msg).fix(at, ""));
                    return FAILED;
                };
                let (ok, bad) = (fx.block(), fx.block());
                let is = fx.emit(Op::IsSome { ty, val });
                fx.end(Term::CondBr(is, ok, bad));
                fx.go_to(bad);
                let loc = self.loc(Span { start: e.span.end - 1, end: e.span.end });
                self.none_found(fx, matches!(e.kind, ExprKind::Force(_)), e.span, loc);
                fx.go_to(ok);
                (fx.emit(Op::Get { ty, val }), inner)
            }
            ExprKind::If(c, t, f) => {
                if f.is_none() {
                    return self.fail("E0305", e.span, "an `if` used as a value needs an `else`");
                }
                self.if_expr(fx, c, t, f.as_ref(), want, true)
            }
            ExprKind::Lambda(..) => {
                self.fail("E0309", e.span, "a function value can only be passed to a function")
            }
            ExprKind::Leave(s) => {
                let hazard = fx.hazard;
                let r = self.stmt(fx, s, None, false);
                fx.hazard = hazard;
                r
            }
        }
    }

    /// Reads a field or an element. The result is borrowed.
    fn part(&mut self, fx: &mut Fx<'a>, e: &'a Expr) -> Typed {
        match &e.kind {
            ExprKind::Field(base, field) => {
                let (v, t) = self.value(fx, base, None);
                let Some(t) = self.known(t, base.span) else { return FAILED };
                if t == Ty::Json && field.text == "len" {
                    let op = Op::Rt { name: "json_len", args: vec![(t, v)], ret: RtRet::Val(I64), loc: None };
                    return (fx.emit(op), I64);
                }
                if t == Ty::Json {
                    let key = self.string(&field.text);
                    return (fx.emit(rt_json("json_key", v, Ty::Str, key)), Ty::Json);
                }
                if field.text == "len" && matches!(t, Ty::Str | Ty::List(_) | Ty::Map(_)) {
                    return (fx.emit(Op::Len(v)), I64);
                }
                match self.field(t, field) {
                    Some((index, ty)) => (fx.emit(Op::Field { ty: t, val: v, index }), ty),
                    None => FAILED,
                }
            }
            ExprKind::Index(base, index) => {
                let (val, t) = self.value(fx, base, None);
                let Some(ty) = self.known(t, base.span) else { return FAILED };
                let loc = self.loc(index.span);
                match self.table.parts(ty) {
                    Some(Comp::List(a)) => {
                        self.negative_position(base, index);
                        match self.index(fx, index) {
                            Some(index) => (fx.emit(Op::Index { ty, val, index, loc: Some(loc) }), a),
                            None => FAILED,
                        }
                    }
                    Some(Comp::Map(k, v)) => {
                        let r = self.value(fx, index, Some(k));
                        let key = self.key(fx, r, k, index.span);
                        (fx.emit(Op::MapIndex { ty, val, key, loc }), v)
                    }
                    _ if ty == Ty::Json => {
                        let (i, it) = self.value(fx, index, None);
                        if self.table.get(it) == Ty::Str {
                            return (fx.emit(rt_json("json_key", val, Ty::Str, i)), Ty::Json);
                        }
                        if self.table.get(it) == Ty::Json {
                            let op = self.json_op(
                                "json_pick",
                                vec![(ty, val), (it, i)],
                                ty,
                                index.span,
                                index.span,
                            );
                            return (fx.emit(op), ty);
                        }
                        let i = self.coerce(fx, (i, it), I64, index.span);
                        (fx.emit(rt_json("json_at", val, I64, i)), Ty::Json)
                    }
                    _ => {
                        self.no_index(ty, base.span, index.span);
                        FAILED
                    }
                }
            }
            _ => unreachable!(),
        }
    }

    /// `i64(text)!` and `i64(text) ?? 0` mean the conversion that can fail.
    fn checked_conversion(&mut self, fx: &mut Fx<'a>, e: &'a Expr) -> bool {
        let ExprKind::Call { name, args, method: false } = &e.kind else { return false };
        let right = match &name.text[..] {
            "i64" => "to_i64",
            "f64" => "to_f64",
            _ => return false,
        };
        let ty = self.value(fx, &args[0].value, None).1;
        if args.len() != 1 || self.table.get(ty) != Ty::Str {
            return false;
        }
        let msg =
            format!("`{}` stops the program if the text is no number, so this is never none", name.text);
        let d = Diag::error("E0307", name.span, msg);
        self.report(d.help(format!("`{right}` gives an optional")).fix(name.span, right));
        true
    }

    /// Lowers what `?` or `!` does with none.
    fn none_found(&mut self, fx: &mut Fx<'a>, force: bool, span: Span, loc: Loc) {
        let target = fx.frames[fx.frame].ret;
        let ret = match target {
            _ if force => None,
            Target::Main | Target::Inline { stops: true, .. } => None,
            Target::Func(t) | Target::Inline { ty: t, .. } => Some(t),
        };
        let Some(ret) = ret else {
            fx.effect(Op::PanicNone { loc });
            fx.end(Term::Unreachable);
            return;
        };
        let any = self.table.fresh(Kind::Any);
        let none = self.table.opt(any);
        if !self.table.unify(ret, none) {
            let msg = format!("`?` returns none from here, but the result is {}", self.show(ret));
            let d = Diag::error("E0310", span, msg);
            self.report(d.help(
                "use `!` to stop the program, `??` for a default, or an optional return type such as `i64?`",
            ));
            return;
        }
        // `leave` starts a dead block; the caller moves on from there.
        self.leave(fx, Val::Zero);
    }

    /// `a ?? b`
    fn or_else(&mut self, fx: &mut Fx<'a>, a: &'a Expr, b: &'a Expr, want: Option<Ty>) -> Typed {
        let (val, t) = self.optional(fx, a, None);
        let Some(ty) = self.known(t, a.span) else {
            self.expr(fx, b, want);
            return FAILED;
        };
        let is_json = ty == Ty::Json;
        let Some(inner) = self.inner(ty) else {
            self.expr(fx, b, want);
            if self.checked_conversion(fx, a) {
                return FAILED;
            }
            let msg = format!("this is never none, so `??` has no effect (it is {})", self.show(ty));
            return self.fail("E0307", a.span, msg);
        };
        let (yes, no, done) = (fx.block(), fx.block(), fx.block());
        let is = fx.emit(Op::IsSome { ty, val });
        fx.end(Term::CondBr(is, yes, no));
        fx.go_to(no);
        let mark = fx.cleanups.len();
        fx.scopes().push(HashMap::new());
        let r = self.expr(fx, b, Some(inner));
        fx.scopes().pop();
        if self.table.get(r.1) == Ty::Never {
            // `x ?? panic("...")`: only a value comes past this.
            fx.flush(mark);
            fx.end(Term::Unreachable);
            fx.go_to(yes);
            return (fx.emit(Op::Get { ty, val }), inner);
        }
        self.need(Need::HasValue, r.1, b.span);
        // In `a ?? b ?? c`, `b` may be optional too.
        let result = if !is_json
            && matches!(self.table.get(r.1), Ty::Opt(_))
            && !matches!(self.table.get(inner), Ty::Opt(_))
        {
            ty
        } else {
            inner
        };
        let v = self.coerce(fx, r, result, b.span);
        let v = fx.own((v, result));
        let slot = fx.slot(result);
        fx.store(slot, result, v);
        fx.flush(mark);
        fx.end(Term::Br(done));
        fx.go_to(yes);
        let v = if result == ty { val } else { fx.emit(Op::Get { ty, val }) };
        fx.effect(Op::Retain { ty: result, val: v });
        fx.store(slot, result, v);
        fx.end(Term::Br(done));
        fx.go_to(done);
        let v = fx.load(slot, result);
        fx.owned(v, result)
    }

    fn list(&mut self, fx: &mut Fx<'a>, items: &'a [Expr], want: Option<Ty>) -> Typed {
        let elem = match want.map(|w| (self.table.get(w), self.table.parts(w))) {
            Some((_, Some(Comp::List(a)))) => a,
            Some((Ty::Json, _)) => Ty::Json,
            _ => self.table.fresh(Kind::Any),
        };
        let vals: Vec<Val> = items
            .iter()
            .map(|e| {
                let r = self.value(fx, e, Some(elem));
                if want.is_none() && self.is_mixed(elem, r.1) {
                    self.mixed(elem, r.1, items[0].span, e.span, false);
                    return r.0;
                }
                self.coerce(fx, r, elem, e.span)
            })
            .collect();
        let ty = self.table.list(elem);
        if vals.is_empty() {
            return (Val::Zero, ty);
        }
        let vals = vals.into_iter().map(|v| fx.own((v, elem))).collect();
        fx.emit_owned(Op::List { ty, vals }, ty)
    }

    fn map(&mut self, fx: &mut Fx<'a>, pairs: &'a [(Expr, Expr)], want: Option<Ty>, span: Span) -> Typed {
        let (k, v) = match want.map(|w| (self.table.get(w), self.table.parts(w))) {
            Some((_, Some(Comp::Map(k, v)))) => (k, v),
            Some((Ty::Json, _)) => (Ty::Str, Ty::Json),
            _ => (self.table.fresh(Kind::Any), self.table.fresh(Kind::Any)),
        };
        self.need(Need::Key, k, pairs.first().map_or(span, |p| p.0.span));
        let vals: Vec<(Val, Val)> = pairs
            .iter()
            .map(|(a, b)| {
                let r = self.value(fx, a, Some(k));
                let key = self.key(fx, r, k, a.span);
                let r = self.value(fx, b, Some(v));
                if want.is_none() && self.is_mixed(v, r.1) {
                    self.mixed(v, r.1, pairs[0].0.span, b.span, true);
                    return (key, r.0);
                }
                (key, self.coerce(fx, r, v, b.span))
            })
            .collect();
        let ty = self.table.make(Comp::Map(k, v));
        if vals.is_empty() {
            return (Val::Zero, ty);
        }
        let local = fx.slot(ty);
        fx.store(local, ty, Val::Zero);
        for (key, val) in vals {
            let val = fx.own((val, v));
            let place =
                Place { local, path: vec![(Proj::Key { key, create: true, loc: (0, 0) }, ty)], ty: v };
            self.set(fx, &place, val);
        }
        let v = fx.load(local, ty);
        fx.owned(v, ty)
    }

    /// Can these two values be in one list or map only as json?
    fn is_mixed(&self, a: Ty, b: Ty) -> bool {
        let class = |t: Ty| {
            let t = self.table.get(t);
            match (t, self.table.kind(t)) {
                (_, Some(Kind::Any))
                | (Ty::Error | Ty::Never | Ty::Unit | Ty::Opt(_) | Ty::Json | Ty::Char, _) => 0,
                (_, Some(Kind::Int | Kind::Float)) => 1,
                (t, _) if t.is_numeric() => 1,
                (Ty::Str, _) => 2,
                (Ty::Bool, _) => 3,
                (Ty::List(_), _) => 4,
                (Ty::Map(_), _) => 5,
                _ => 0,
            }
        };
        class(a) != class(b) && class(a) * class(b) != 0
    }

    /// Reports values of several types in one list or map. `first` is where
    /// its content starts.
    fn mixed(&mut self, expected: Ty, found: Ty, first: Span, at: Span, is_map: bool) {
        let before = self.src.text[..first.start as usize].trim_end();
        // The literal may be the whole value of a `let`.
        let name = before.strip_suffix('[').and_then(|s| s.trim_end().strip_suffix('=')).map(str::trim_end);
        let start = name.map_or(0, |s| s.rfind(['\n', ' ']).map_or(0, |n| n + 1));
        let declared = name.filter(|s| {
            let head = s[..start].trim_end();
            head.ends_with("let") || head.ends_with("mut")
        });
        let what = if is_map { "map" } else { "list" };
        let msg = format!("this {what} holds {}, but this is {}", self.show(expected), self.show(found));
        let already = self.diags.last().is_some_and(|d| d.related.iter().any(|r| r.0 == first));
        if already {
            return;
        }
        let mut d = Diag::error("E0301", at, msg);
        d.related.push((first, format!("the {what} starts here")));
        d = d.help(
            "values of several types are `json`, as in `let user: json = [\"name\": \"Ann\", \"age\": 30]`",
        );
        if let (Some(s), true) = (declared, is_map) {
            d = d.fix(Span::new(s.len(), s.len()), ": json");
        }
        self.report(d);
    }

    /// Checks two operands that should have the same type. A literal takes
    /// the type of the other side, so it is checked second, unless one of
    /// them contains a call: the order of evaluation must not show.
    fn pair(&mut self, fx: &mut Fx<'a>, a: &'a Expr, b: &'a Expr, want: Option<Ty>) -> [Typed; 2] {
        let literal = |e: &Expr| {
            matches!(&e.kind, ExprKind::Int(_) | ExprKind::List(_) | ExprKind::Map(_) | ExprKind::None)
        };
        let calls = |e: &Expr| {
            any_part(e, &mut |e| {
                matches!(e.kind, ExprKind::Call { .. } | ExprKind::If(..) | ExprKind::Leave(_))
            })
        };
        if literal(a) && !literal(b) && (is_constant(a) || !(calls(a) || calls(b))) {
            let r = match a.kind {
                ExprKind::None => self.optional(fx, b, want),
                _ => self.value(fx, b, want),
            };
            let l = self.value(fx, a, Some(self.literal_hint(r.1, want)));
            [l, r]
        } else {
            let l = match b.kind {
                ExprKind::None => self.optional(fx, a, want),
                _ => self.value(fx, a, want),
            };
            let hint = if literal(b) { Some(self.literal_hint(l.1, want)) } else { want };
            let r = self.value(fx, b, hint);
            [l, r]
        }
    }

    /// What a literal next to a value of type `other` should be. Beside json,
    /// it is what the result should be, as in `let x: f64 = j.n * 2`.
    fn literal_hint(&self, other: Ty, want: Option<Ty>) -> Ty {
        match want {
            Some(w) if self.table.get(other) == Ty::Json && self.table.floaty(w) => w,
            _ => other,
        }
    }

    /// Can a value of this type be used with an operator on json?
    fn computes(&self, ty: Ty) -> bool {
        let ty = self.table.get(ty);
        ty.is_numeric() || matches!(ty, Ty::Str | Ty::Json) || self.table.kind(ty).is_some()
    }

    /// An operator with json on at least one side. Gives the result, or the
    /// operands with the json one converted.
    fn json_arith(
        &mut self,
        fx: &mut Fx<'a>,
        op: BinOp,
        [l, r]: [Typed; 2],
        want: Option<Ty>,
        [span, l_span, r_span, op_span]: [Span; 4],
    ) -> Result<Typed, [Typed; 2]> {
        use BinOp::*;
        let is_json = |cx: &Self, t: Typed| cx.table.get(t.1) == Ty::Json;
        let left = is_json(self, l);
        let other = if left { r } else { l };
        if self.table.kind(other.1) == Some(Kind::Any) {
            self.table.unify(other.1, Ty::Json);
        }
        if matches!(self.table.get(other.1), Ty::Error | Ty::Never) {
            return Ok(FAILED);
        }
        if !self.computes(other.1) {
            let what = if op.is_compare() { "`<`, `<=`, `>` and `>=` need" } else { "arithmetic needs" };
            let msg = format!("{what} numbers or text, found {}", self.show(other.1));
            return Ok(self.fail("E0307", if left { r_span } else { l_span }, msg));
        }
        let both = is_json(self, other);
        let order = [Lt, Le, Gt, Ge].iter().position(|o| *o == op);
        if let Some(order) = order {
            // `j.price > 5` compares exactly, whatever kind of number it is.
            let (name, ty) = match self.table.settle(other.1) {
                Ty::Json => ("json_order", Ty::Json),
                Ty::Str => ("json_order_str", Ty::Str),
                Ty::F32 | Ty::F64 | Ty::Int(IntTy::U64) => ("json_order_f64", Ty::F64),
                _ => ("json_order_i64", I64),
            };
            let mut val = other.0;
            let from = self.table.settle(other.1);
            if from != ty {
                val = fx.emit(Op::Cast { from, to: ty, val, loc: self.loc(op_span) });
            }
            let (j, order) = if left { (l.0, order) } else { (r.0, [2, 3, 0, 1][order]) };
            let args = vec![(Ty::Json, j), (ty, val), (I64, Val::Int(order as i128))];
            let op = self.json_op(name, args, Ty::Bool, span, op_span);
            return Ok((fx.emit(op), Ty::Bool));
        }
        let float = want.filter(|w| self.table.floaty(*w) && self.table.get(*w) != Ty::F32);
        let to = match (both, float) {
            (false, _) => other.1,
            // The result is an `f64`, so the operands may be converted first.
            (true, Some(w)) if matches!(op, Add | Sub | Mul | Div | Rem) => w,
            (true, _) => {
                let name = match op {
                    Add => "json_plus",
                    Sub => "json_minus",
                    Mul => "json_times",
                    Rem => "json_rem",
                    Div => {
                        let (a, b) = (self.text(l_span).to_string(), self.text(r_span));
                        let msg = "integers divide to integers, and json may hold either kind of number";
                        let mut help =
                            format!("write `f64({a}) / {b}`, or `i64({a}) / {b}` for whole numbers");
                        if l_span == span {
                            help = format!("write `/= f64({b})`, or `/= i64({b})` for whole numbers");
                        }
                        let fixed = format!("f64({a})");
                        let d = Diag::error("E0307", span, msg).help(help);
                        self.report(if l_span == span { d } else { d.fix(l_span, fixed) });
                        return Ok(FAILED);
                    }
                    _ => return Err([l, r]), // An error: these need integers.
                };
                let op = self.json_op(name, vec![(Ty::Json, l.0), (Ty::Json, r.0)], Ty::Json, span, op_span);
                return Ok(fx.emit_owned(op, Ty::Json));
            }
        };
        let to = self.table.settle(to);
        let mut fit = |cx: &mut Self, t: Typed, s: Span| {
            if cx.table.get(t.1) == Ty::Json {
                (cx.convert_json(fx, t.0, to, s, s), to)
            } else {
                t
            }
        };
        Err([fit(self, l, l_span), fit(self, r, r_span)])
    }

    #[allow(clippy::too_many_arguments)]
    fn arith(
        &mut self,
        fx: &mut Fx<'a>,
        op: BinOp,
        l: Typed,
        r: Typed,
        want: Option<Ty>,
        span: Span,
        r_span: Span,
        op_span: Span,
    ) -> Typed {
        use BinOp::*;
        let (mut l, mut r) = (l, r);
        if !matches!(op, Eq | Ne) && [l, r].iter().any(|t| self.table.get(t.1) == Ty::Json) {
            // In `x += y` the operator has no position of its own.
            let l_span = match self.src.text.get(span.start as usize..op_span.start as usize) {
                Some(left) if !left.is_empty() => {
                    Span { start: span.start, end: span.start + left.trim_end().len() as u32 }
                }
                _ => span,
            };
            match self.json_arith(fx, op, [l, r], want, [span, l_span, r_span, op_span]) {
                Ok(done) => return done,
                Err(fitted) => [l, r] = fitted,
            }
        }
        // `x == 1` works if either side is an optional or json.
        if op.is_compare() {
            let (lt, rt) = (self.table.get(l.1), self.table.get(r.1));
            let wide = |t: Ty| matches!(t, Ty::Opt(_)) as u8 + 2 * u8::from(t == Ty::Json);
            if wide(rt) > wide(lt) {
                l = (self.coerce(fx, l, rt, span), rt);
            }
        }
        r.0 = self.coerce(fx, r, l.1, r_span);
        let ty = l.1;
        match op {
            Eq | Ne => {}
            Lt | Le | Gt | Ge => self.need(Need::Ordered, ty, span),
            Add | Sub | Mul | Div | Rem => self.need(Need::Numeric(op), ty, span),
            AddWrap | SubWrap | MulWrap => self.need(Need::Integer("a wrapping operator"), ty, span),
            _ => self.need(Need::Integer("a bit operator"), ty, span),
        }
        if op.is_compare() {
            return (fx.emit(Op::Cmp { op, ty, l: l.0, r: r.0 }), Ty::Bool);
        }
        let loc = self.loc(op_span);
        let op = Op::Bin { op, ty, l: l.0, r: r.0, loc };
        fx.emit_owned(op, ty)
    }

    fn unary(&mut self, fx: &mut Fx<'a>, op: UnOp, a: &'a Expr, want: Option<Ty>, span: Span) -> Typed {
        if op == UnOp::Not {
            let v = self.condition(fx, a);
            return (fx.emit(Op::Not(v)), Ty::Bool);
        }
        let (val, ty) = self.value(fx, a, want);
        if op == UnOp::Neg && self.table.get(ty) == Ty::Json {
            let op = self.json_op("json_neg", vec![(ty, val)], ty, a.span, span);
            return fx.emit_owned(op, ty);
        }
        if op == UnOp::Neg {
            self.need(Need::Negatable, ty, span);
            let loc = self.loc(span);
            (fx.emit(Op::Neg { ty, val, loc }), ty)
        } else {
            self.need(Need::Integer("a bit operator"), ty, span);
            (fx.emit(Op::BitNot { ty, val }), ty)
        }
    }

    fn if_expr(
        &mut self,
        fx: &mut Fx<'a>,
        cond: &'a Cond,
        then: &'a Block,
        other: Option<&'a Block>,
        want: Option<Ty>,
        keep: bool,
    ) -> Typed {
        let keep = keep && other.is_some();
        let (yes, no, done) = (fx.block(), fx.block(), fx.block());
        fx.scopes().push(HashMap::new());
        let mark = fx.cleanups.len();
        self.branch(fx, cond, yes, no);
        let (v1, t1) = self.block(fx, then, want, keep);
        fx.flush(mark);
        fx.scopes().pop();
        let end1 = fx.current;
        fx.go_to(no);
        fx.scopes().push(HashMap::new());
        if cond.bind.is_none() {
            self.narrow(fx, &cond.expr, false);
        }
        let hint = want.or(Some(t1)).filter(|t| !matches!(self.table.get(*t), Ty::Never | Ty::Unit));
        let (v2, t2) = match other {
            Some(b) => self.block(fx, b, hint, keep),
            None => NOTHING,
        };
        fx.scopes().pop();
        let end2 = fx.current;

        let (never1, never2) = (self.table.get(t1) == Ty::Never, self.table.get(t2) == Ty::Never);
        // Without a written type, a function that gives a value on one path
        // only returns nothing.
        let nothing = |cx: &Self, t| cx.table.get(t) == Ty::Unit;
        let drops = keep
            && !(never1 || never2)
            && nothing(self, t1) != nothing(self, t2)
            && want.is_some_and(|w| self.table.kind(w) == Some(Kind::Any) || nothing(self, w));
        let keep = keep && !drops;
        if drops {
            let (end, val, ty, b) =
                if nothing(self, t2) { (end1, v1, t1, then) } else { (end2, v2, t2, other.unwrap()) };
            fx.current = end;
            fx.effect(Op::Release { ty, val });
            self.unused(b);
        }
        let mut ends = [end1, end2];
        let mut vals = [(v1, t1), (v2, t2)];
        if keep && !never1 && !never2 {
            // If one branch gives json, so does the other.
            for (i, b) in [(0, then), (1, other.unwrap())] {
                let (t, u) = (self.table.get(vals[i].1), self.table.get(vals[1 - i].1));
                if u == Ty::Json && !matches!(t, Ty::Json | Ty::Unit) && self.table.kind(t) != Some(Kind::Any)
                {
                    fx.current = ends[i];
                    vals[i] = (self.finish_value(fx, vals[i], u, tail_span(b)), u);
                    ends[i] = fx.current;
                }
            }
        }
        let [(v1, t1), (v2, t2)] = vals;
        let [end1, end2] = ends;
        let ty = if never1 { t2 } else { t1 };
        if keep && !never1 && !never2 && !self.table.unify(t1, t2) {
            self.mismatch(t1, t2, tail_span(other.unwrap()));
        }
        let slot = keep.then(|| fx.slot(if never1 && never2 { Ty::Unit } else { ty }));
        for (end, val, never) in [(end1, v1, never1), (end2, v2, never2)] {
            fx.current = end;
            if never {
                fx.end(Term::Unreachable);
                continue;
            }
            if let Some(s) = slot {
                fx.store(s, ty, val);
            }
            fx.end(Term::Br(done));
        }
        fx.go_to(done);
        if never1 && never2 {
            return (Val::Unit, Ty::Never);
        }
        if cond.bind.is_none() && (never1 || never2) {
            self.narrow(fx, &cond.expr, never2);
        }
        match slot {
            Some(s) => {
                let v = fx.load(s, ty);
                fx.owned(v, ty)
            }
            None => NOTHING,
        }
    }

    /// Warns if the last value of a block, which is dropped, has no effect.
    fn unused(&mut self, b: &Block) {
        if let Some(Stmt { kind: StmtKind::Expr(e), span }) = b.stmts.last() {
            let acts = e.kind.is_action() || matches!(e.kind, ExprKind::If(..));
            if !acts {
                self.report(Diag::warning("W0003", *span, "this value is not used"));
            }
        }
    }

    fn field(&mut self, ty: Ty, field: &Name) -> Option<(u32, Ty)> {
        match self.table.get(ty) {
            Ty::Struct(s) => {
                let fields = &self.structs[s as usize].fields;
                if let Some(i) = fields.iter().position(|f| f.0 == field.text) {
                    return Some((i as u32, fields[i].1));
                }
                let known: Vec<String> = fields.iter().map(|f| f.0.clone()).collect();
                self.unknown("E0209", "field", field, known.iter().map(|s| &s[..]).collect());
            }
            Ty::Error => {}
            t => {
                let mut d = Diag::error(
                    "E0209",
                    field.span,
                    format!("{} has no field `{}`", self.show(t), field.text),
                );
                if matches!(&field.text[..], "length" | "size" | "count")
                    && matches!(t, Ty::Str | Ty::List(_) | Ty::Map(_))
                {
                    d = d.help("FLASH calls it `len`").fix(field.span, "len");
                } else if matches!(&field.text[..], "isEmpty" | "is_empty" | "empty") {
                    d = d.help("write `x.len == 0`");
                } else if let Some(Comp::Map(k, _)) = self
                    .table
                    .parts(t)
                    .filter(|_| !self.is_library(&field.text) && habits::alias(&field.text, "").is_none())
                {
                    if self.table.get(k) == Ty::Str {
                        let dot = Span { start: field.span.start - 1, end: field.span.end };
                        d = d.help(format!("a map is read as `m[\"{}\"]`", field.text));
                        if self.text(dot).starts_with('.') {
                            d = d.fix(dot, format!("[\"{}\"]", field.text));
                        }
                    }
                } else if let Some(Comp::Opt(_)) = self.table.parts(t) {
                    d = d.help("it may be none: use `?`, `!`, `??` or `if let` first");
                } else if self.fn_ids.contains_key(&field.text[..]) || self.is_library(&field.text) {
                    let at = Span { start: field.span.end, end: field.span.end };
                    d = d.help(format!("to call it, write `.{}()`", field.text)).fix(at, "()");
                }
                self.report(d);
            }
        }
        None
    }

    fn is_library(&self, name: &str) -> bool {
        BUILTINS.contains(&name)
            || rt_entries(name).next().is_some()
            || self.std_ids.keys().any(|k| k.0 == name)
    }

    // ---- Calls ----

    fn call(
        &mut self,
        fx: &mut Fx<'a>,
        name: &'a Name,
        args: &'a [ast::Arg],
        method: bool,
        span: Span,
        want: Option<Ty>,
    ) -> Typed {
        // `json.parse(x)`
        if method {
            if let ExprKind::Name(m) = &args[0].value.kind {
                if MODULES.contains(&&m[..]) && fx.find(m).is_none() {
                    if m == "re" {
                        if let Some(d) = self.pattern_call(&name.text, name.span, &args[1..], span) {
                            let wrong = d.is_error();
                            self.report(d);
                            if wrong {
                                return FAILED;
                            }
                        }
                    }
                    let full = Name { text: format!("{m}_{}", name.text), span: name.span };
                    return self.library(fx, &full, &args[1..], false, span);
                }
            }
        }
        if let Some(b) =
            fx.find(&name.text).filter(|b| matches!(b, Binding::Lambda(_) | Binding::Fn(_))).cloned()
        {
            return self.call_binding(fx, b, args, span);
        }
        if !method {
            if let Some(s) = self.struct_id(name) {
                return self.construct(fx, s, args, span);
            }
        }
        if let Some(a) = args.iter().find_map(|a| a.name.as_ref()) {
            self.fail("E0306", a.span, "only struct fields can be named in a call");
        }
        if let Some(f) = self.fn_id(&name.text, name.span) {
            return self.call_fn(fx, f, args, method, span);
        }
        if !method {
            if name.text == "print" {
                return self.print(fx, args);
            }
            if let Some(to) = Ty::builtin(&name.text) {
                return self.convert(fx, to, args, span);
            }
            if name.text == "assert" {
                return self.assert(fx, args, span);
            }
            if fx.find(&name.text).is_some() {
                return self.fail("E0309", name.span, format!("`{}` is a value, not a function", name.text));
            }
        }
        if let ("some", [a]) = (&name.text[..], args) {
            let inner = want.and_then(|w| self.table.parts(w)).and_then(|c| {
                if let Comp::Opt(a) = c {
                    Some(a)
                } else {
                    None
                }
            });
            let r = self.value(fx, &a.value, inner);
            let ty = self.table.opt(r.1);
            let val = fx.own(r);
            return fx.emit_owned(Op::Some { ty, val }, ty);
        }
        self.library(fx, name, args, method, span)
    }

    /// Evaluates an argument; one that will be changed must be a place.
    fn arg(
        &mut self,
        fx: &mut Fx<'a>,
        a: &'a ast::Arg,
        mutable: bool,
        implied: bool,
        want: Option<Ty>,
    ) -> Option<ArgV<'a>> {
        let span = a.value.span;
        match &a.value.kind {
            ExprKind::Lambda(params, body) => {
                let l = Lambda {
                    params,
                    body,
                    span,
                    frame: fx.frame,
                    origin: self.origin.clone(),
                    std_at: self.std_at,
                };
                return Some(ArgV::Func(Binding::Lambda(Rc::new(l)), span));
            }
            ExprKind::Name(n) => match fx.find(n) {
                Some(b @ (Binding::Lambda(_) | Binding::Fn(_))) => return Some(ArgV::Func(b.clone(), span)),
                None if !self.consts.contains_key(&n[..]) => {
                    if let Some(f) = self.fn_id(n, span) {
                        return Some(ArgV::Func(Binding::Fn(f), span));
                    }
                }
                _ => {}
            },
            _ => {}
        }
        if mutable {
            if !a.mutable && !implied {
                let at = Span { start: span.start, end: span.start };
                let d = Diag::error("E0211", span, "this function changes its argument");
                self.report(d.help(format!("write `mut {}` to allow it", self.text(span))).fix(at, "mut "));
                return None;
            }
            return Some(ArgV::Place(self.place(fx, &a.value)?, span));
        }
        if a.mutable {
            self.fail("E0211", span, "this function does not change its argument; remove `mut`");
            return None;
        }
        let (v, t) = self.value(fx, &a.value, want);
        (self.table.get(t) != Ty::Error).then_some(ArgV::Val(v, t, span))
    }

    fn call_fn(
        &mut self,
        fx: &mut Fx<'a>,
        f: usize,
        args: &'a [ast::Arg],
        method: bool,
        span: Span,
    ) -> Typed {
        let decl = &self.module.fns[f];
        if decl.params.len() != args.len() {
            for a in args.iter().filter(|a| !matches!(a.value.kind, ExprKind::Lambda(..))) {
                self.expr(fx, &a.value, None);
            }
            return self.wrong_count(&decl.name, decl.params.len(), args.len(), span);
        }
        if decl.name.text == "main" {
            return self.fail("E0205", span, "`main` cannot be called");
        }
        let mut vals = Vec::new();
        for (i, (p, a)) in decl.params.iter().zip(args).enumerate() {
            let declared = p.ty.as_ref().map(|t| self.type_of(t));
            let v = self.arg(fx, a, p.mutable, method && i == 0, declared);
            vals.push(v.map(|v| match (v, declared) {
                (ArgV::Val(v, t, s), Some(d)) => ArgV::Val(self.coerce(fx, (v, t), d, s), d, s),
                (ArgV::Place(p, s), Some(d)) => {
                    if !self.table.unify(p.ty, d) {
                        self.mismatch(d, p.ty, s);
                    }
                    ArgV::Place(p, s)
                }
                (ArgV::Func(b, s), Some(_)) => {
                    self.fail("E0309", s, "this parameter takes a value, not a function");
                    ArgV::Func(b, s)
                }
                (v, None) => v,
            }));
        }
        let Some(vals) = vals.into_iter().collect::<Option<Vec<_>>>() else { return FAILED };
        self.no_overlap(&vals);
        if vals.iter().any(|v| matches!(v, ArgV::Func(..))) {
            return self.expand(fx, f, vals, span);
        }
        self.call_instance(fx, f, vals, span)
    }

    fn call_instance(&mut self, fx: &mut Fx<'a>, f: usize, vals: Vec<ArgV<'a>>, span: Span) -> Typed {
        let mut tys = Vec::new();
        for v in &vals {
            let (ArgV::Val(_, t, s) | ArgV::Place(Place { ty: t, .. }, s)) = v else { unreachable!() };
            // The callee is checked now, so the type must be settled.
            let ty = self.table.settle(*t);
            if ty == Ty::Unit {
                return FAILED; // `HasValue` reports it.
            }
            if self.table.is_open(ty) {
                let d = Diag::error("E0303", *s, "the type of this argument is not known yet");
                self.report(d.help("write a type where it is created, as in `let xs: [i64] = []`, or give the called function's parameter a type"));
                return FAILED;
            }
            tys.push(ty);
        }
        if tys.contains(&Ty::Error) {
            return FAILED;
        }
        if self.active.iter().filter(|a| **a == f).count() > MAX_INSTANCES {
            if !std::mem::replace(&mut self.endless, true) {
                let name = &self.module.fns[f].name.text;
                self.fail("E0311", span, format!("`{name}` calls itself with new types without end"));
            }
            return FAILED;
        }
        let func = self.instance(f, tys.clone(), Some(span));
        let ret = self.rets[func as usize].0;
        // Addresses come last: evaluating arguments may move list contents.
        let args = vals
            .into_iter()
            .zip(tys)
            .map(|(v, t)| match v {
                ArgV::Place(p, _) => ir::Arg::Ref(self.addr(fx, &p, false)),
                ArgV::Val(v, ..) => ir::Arg::Val(t, v),
                ArgV::Func(..) => unreachable!(),
            })
            .collect();
        let op = Op::Call { func, args, ret };
        if self.table.get(ret) == Ty::Never {
            fx.effect(op);
            fx.end_dead(Term::Unreachable);
            return (Val::Unit, Ty::Never);
        }
        fx.emit_owned(op, ret)
    }

    /// Two `mut` arguments must be different variables.
    fn no_overlap(&mut self, vals: &[ArgV<'a>]) {
        for (i, a) in vals.iter().enumerate() {
            for b in &vals[..i] {
                if let (ArgV::Place(a, s), ArgV::Place(b, _)) = (a, b) {
                    if a.local == b.local {
                        self.fail("E0210", *s, "the same variable cannot be changed through two arguments");
                    }
                }
            }
        }
    }

    fn call_binding(&mut self, fx: &mut Fx<'a>, b: Binding<'a>, args: &'a [ast::Arg], span: Span) -> Typed {
        let l = match b {
            Binding::Fn(f) => return self.call_fn(fx, f, args, false, span),
            Binding::Lambda(l) => l,
            _ => unreachable!(),
        };
        let vals: Option<Vec<_>> = args.iter().map(|a| self.arg(fx, a, false, false, None)).collect();
        let Some(vals) = vals else { return FAILED };
        if l.params.len() != args.len() {
            let msg = format!(
                "this function value takes {}, but it is called with {}",
                count(l.params.len(), "argument"),
                args.len()
            );
            return self.fail("E0306", l.span, msg);
        }
        if !self.may_expand(fx, span, || "function values are nested too deeply".into()) {
            return FAILED;
        }
        let want = self.table.fresh(Kind::Any);
        // The body runs in the frame it was written in.
        let state = (fx.frame, fx.hazard, self.origin.clone(), self.std_at);
        fx.frame = l.frame;
        fx.scopes().push(HashMap::new());
        let loops = std::mem::take(&mut fx.frames[l.frame].loops);
        let outer = fx.frames[l.frame].ret;
        (self.origin, self.std_at) = (l.origin.clone(), l.std_at);
        let r = self.inline_body(
            fx,
            l.params.iter().zip(vals),
            l.body,
            want,
            matches!(outer, Target::Main | Target::Inline { stops: true, .. }),
        );
        fx.scopes().pop();
        fx.frames[l.frame].loops = loops;
        fx.frames[l.frame].ret = outer;
        (fx.frame, fx.hazard, self.origin, self.std_at) = state;
        r
    }

    /// Checks the limits of expansion. Only the first problem is reported:
    /// the code around it was expanded for nothing already.
    fn may_expand(&mut self, fx: &Fx<'a>, span: Span, deep: impl FnOnce() -> String) -> bool {
        self.expansions += 1;
        let deep = match () {
            _ if self.endless => return false,
            _ if fx.depth > MAX_EXPANSION => deep(),
            _ if self.expansions > MAX_EXPANSIONS => "calls with function values make too much code".into(),
            _ => return true,
        };
        self.endless = true;
        self.fail("E0311", span, deep);
        false
    }

    /// Expands a call of a function in place.
    fn expand(&mut self, fx: &mut Fx<'a>, f: usize, vals: Vec<ArgV<'a>>, span: Span) -> Typed {
        let decl = &self.module.fns[f];
        self.used.insert(f);
        let text =
            || format!("`{}` calls itself with a function value, which is not possible", decl.name.text);
        if !self.may_expand(fx, span, text) {
            return FAILED;
        }
        let ret = match &decl.ret {
            Some(t) => self.type_of(t),
            None => self.table.fresh(Kind::Any),
        };
        let outer = (self.origin.clone(), self.std_at, fx.frame, fx.hazard);
        if self.is_std(decl.name.span) {
            self.std_at = Some(self.here(span));
        } else {
            self.origin = Some((self.here(span), format!("in `{}`, called here", decl.name.text)));
        }
        fx.frames.push(Frame { scopes: vec![HashMap::new()], loops: Vec::new(), ret: Target::Main });
        fx.frame = fx.frames.len() - 1;
        let r = self.inline_body(fx, decl.params.iter().map(|p| &p.name).zip(vals), &decl.body, ret, false);
        fx.frames.pop();
        (self.origin, self.std_at, fx.frame, fx.hazard) = outer;
        r
    }

    /// Binds arguments in the current scope and lowers a body whose `ret`
    /// continues after the call.
    fn inline_body(
        &mut self,
        fx: &mut Fx<'a>,
        args: impl Iterator<Item = (&'a Name, ArgV<'a>)>,
        body: &'a Block,
        ret: Ty,
        stops: bool,
    ) -> Typed {
        let mark = fx.cleanups.len();
        for (name, v) in args {
            match v {
                ArgV::Val(v, t, _) => {
                    let val = fx.own((v, t));
                    self.declare_owned(fx, name, t, false, val);
                }
                ArgV::Place(p, s) => self.bind(fx, name, Binding::Alias(p, s)),
                ArgV::Func(b, _) => self.bind(fx, name, b),
            }
        }
        let (slot, exit) = (fx.slot(ret), fx.block());
        let frame = fx.frame;
        fx.frames[frame].ret = Target::Inline { slot, ty: ret, exit, mark, stops };
        fx.depth += 1;
        let (v, t) = self.block(fx, body, Some(ret), true);
        fx.depth -= 1;
        let never = self.table.get(t) == Ty::Never;
        if !never {
            let v = self.finish_value(fx, (v, t), ret, tail_span(body));
            fx.store(slot, ret, v);
        }
        fx.flush(mark);
        fx.end(if never { Term::Unreachable } else { Term::Br(exit) });
        fx.go_to(exit);
        if never && self.table.kind(ret) == Some(Kind::Any) {
            return (Val::Unit, Ty::Never); // No `ret` either, so it never comes here.
        }
        let v = fx.load(slot, ret);
        fx.owned(v, ret)
    }

    /// A function of the standard library. The first argument decides which
    /// of several functions with the same name is meant.
    fn library(
        &mut self,
        fx: &mut Fx<'a>,
        name: &Name,
        args: &'a [ast::Arg],
        method: bool,
        span: Span,
    ) -> Typed {
        let text = &name.text[..];
        if !self.is_library(text) {
            let known = self.diags.len();
            let types: Vec<Ty> = args
                .iter()
                .map(|a| match a.value.kind {
                    ExprKind::Lambda(..) => Ty::Unit,
                    _ => {
                        let t = self.expr(fx, &a.value, None).1;
                        self.table.get(t)
                    }
                })
                .collect();
            // `Math.f(x)`: `Math` is already reported.
            if method && types[0] == Ty::Error && self.diags.len() > known {
                return FAILED;
            }
            if let Some((msg, right)) = self.foreign_call(text, args, method, &types, span) {
                let d = Diag::error("E0201", name.span, msg);
                self.report(d.help(format!("write `{right}`")).fix(span, right));
                return FAILED;
            }
            let mut known: Vec<&str> = self.fn_ids.keys().chain(self.struct_ids.keys()).copied().collect();
            known.extend(BUILTINS);
            known.extend(RT.iter().map(|r| r.0.split(':').next().unwrap()));
            known.extend(self.std_ids.keys().map(|k| k.0));
            known.sort_unstable();
            self.unknown("E0201", "function", name, known);
            return FAILED;
        }
        let mut std_fn = self.std_ids.get(&(text, args.len())).copied();
        let more: Vec<usize> =
            self.std_more.iter().filter(|m| m.0 == (text, args.len())).map(|m| m.1).collect();
        // Hints for literals: `xs.push(1)` on a list of floats.
        let mut first: Option<Ty> = None;
        let mut vals = Vec::new();
        for (i, a) in args.iter().enumerate() {
            // Until the first argument is known, it may be for either library.
            let sig = rt_entries(text).find(|r| {
                r.1.len() == args.len() && if i == 0 { std_fn.is_none() } else { self.fits(text, r, first) }
            });
            let param = std_fn.map(|f| &self.module.fns[f].params[i]);
            let declared = param.and_then(|p| p.ty.as_ref());
            // `fold` may start with a value of another type than the elements.
            let free = param.is_some_and(|p| p.name.text == "start");
            let hint = match (sig, first) {
                _ if i == 0 && !more.is_empty() => None,
                _ if declared.is_some() => declared.map(|t| self.type_of(t)),
                (Some(r), _) => Some(self.sig_type(r.1[i])),
                _ if free && !matches!(a.value.kind, ExprKind::Int(_)) => None,
                (None, Some(f)) => match self.table.parts(f) {
                    Some(Comp::List(a)) => Some(a),
                    Some(Comp::Map(k, _)) => Some(k),
                    _ => Some(f),
                },
                _ => None,
            };
            let mutable = match std_fn {
                Some(f) => self.module.fns[f].params[i].mutable,
                None => i == 0 && self.mutators.contains(text) && BUILTINS.contains(&text),
            };
            let Some(v) = self.arg(fx, a, mutable, method && i == 0, hint) else { return FAILED };
            if i == 0 {
                first = match &v {
                    ArgV::Val(_, t, _) | ArgV::Place(Place { ty: t, .. }, _) => Some(self.table.get(*t)),
                    ArgV::Func(..) => None,
                };
                for &f in &more {
                    let ty = self.module.fns[f].params[0].ty.as_ref().map(|t| self.type_of(t));
                    if ty.is_some_and(|t| Some(self.table.get(t)) == first) {
                        std_fn = Some(f);
                    }
                }
            }
            vals.push(v);
        }
        self.no_overlap(&vals);
        let types: Vec<Ty> = vals
            .iter()
            .map(|v| match v {
                ArgV::Val(_, t, _) | ArgV::Place(Place { ty: t, .. }, _) => self.table.get(*t),
                ArgV::Func(..) => Ty::Unit,
            })
            .collect();
        if let Some((msg, right)) = self.foreign_call(text, args, method, &types, span) {
            let d = Diag::error("E0306", span, msg);
            self.report(d.help(format!("write `{right}`")).fix(span, right));
            return FAILED;
        }
        if let Some(t) = first {
            if self.known(t, args[0].value.span).is_none() {
                return FAILED;
            }
        }
        if let Some(r) = self.builtin(fx, text, &vals, span) {
            return r;
        }
        if let Some(r) = rt_entries(text)
            .find(|r| r.1.len() == vals.len() && (vals.is_empty() || self.fits(text, r, first)))
        {
            if r.1.first() == Some(&S) {
                self.receiver(fx, &mut vals);
            }
            // A wrong pattern stops the program.
            let loc = text.starts_with("re_").then(|| self.loc(span));
            return self.call_rt(fx, r, vals, loc);
        }
        if let Some(f) = std_fn {
            let decl = &self.module.fns[f];
            let text = decl.params.first().and_then(|p| p.ty.as_ref()).map(|t| self.type_of(t));
            if text == Some(Ty::Str) {
                self.receiver(fx, &mut vals);
            }
            let mut typed = Vec::new();
            for (p, v) in decl.params.iter().zip(vals) {
                typed.push(match (&p.ty, v) {
                    (Some(t), ArgV::Val(v, vt, s)) => {
                        let t = self.type_of(t);
                        ArgV::Val(self.coerce(fx, (v, vt), t, s), t, s)
                    }
                    (Some(_), ArgV::Func(_, s)) => {
                        return self.fail("E0309", s, "this parameter takes a value, not a function");
                    }
                    (_, v) => v,
                });
            }
            if decl.params.iter().all(|p| p.ty.is_some()) {
                return self.call_instance(fx, f, typed, span);
            }
            return self.expand(fx, f, typed, span);
        }
        // The name exists, but not for these arguments.
        let module = MODULES.iter().find(|m| text.strip_prefix(**m).is_some_and(|r| r.starts_with('_')));
        let shown = module.map_or(text.to_string(), |m| format!("{m}.{}", &text[m.len() + 1..]));
        let mut forms: Vec<String> = Vec::new();
        for r in rt_entries(text) {
            let sigs: Vec<Ty> = r.1.iter().map(|s| self.sig_type(*s)).collect();
            forms.push(format!(
                "`{shown}({})`",
                sigs.iter().map(|t| self.type_text(*t)).collect::<Vec<_>>().join(", ")
            ));
        }
        for ((n, _), i) in self.std_ids.iter().filter(|k| k.0 .0 == text) {
            let ps: Vec<&str> = self.module.fns[*i].params.iter().map(|p| &p.name.text[..]).collect();
            forms.push(format!("`{n}({})`", ps.join(", ")));
        }
        forms.sort();
        let found = match first {
            Some(t) => {
                format!("`{shown}` does not work on {} with {}", self.show(t), count(args.len(), "argument"))
            }
            None => format!("`{shown}` does not take {}", count(args.len(), "argument")),
        };
        let mut d = Diag::error("E0306", span, found);
        if text == "append" && matches!(first, Some(Ty::List(_))) {
            d = d.help("FLASH calls it `push`").fix(name.span, "push");
        } else if text == "items" && matches!(first, Some(Ty::Map(_))) {
            d = d.help("loop over the map itself: `for key, value in m => ...`");
        } else if text == "split" && args.len() == 1 {
            d = d.help("name the separator: `s.split(\" \")`; `s.lines()` gives the lines");
        } else if text == "fixed" && args.len() == 2 {
            d = d.help("convert first: `fixed(f64(total) / 2.0, 1)`; integers divide to integers");
        } else if !forms.is_empty() {
            d = d.help(format!("available: {}", forms.join(", ")));
        }
        self.report(d);
        FAILED
    }

    /// Mistakes in `re.name(...)` that would give a wrong result without a
    /// word: the order of the arguments in Python, `{4}` in text, and `\\1`.
    fn pattern_call(&self, name: &str, at: Span, args: &[ast::Arg], span: Span) -> Option<Diag> {
        let text = |i: usize| self.text(args[i].value.span);
        let pieces = |i: usize| match args.get(i).map(|a| &a.value.kind) {
            Some(ExprKind::Str(p)) => Some(p),
            _ => None,
        };
        let right = match name {
            "find" | "test" | "all" | "replace" | "split" => name,
            "search" | "match" | "exec" => "find",
            "findall" | "finditer" | "matchAll" | "match_all" | "find_all" => "all",
            "sub" | "subn" | "gsub" | "replace_all" => "replace",
            "compile" => {
                let d = Diag::error("E0201", at, "a pattern needs no `re.compile`");
                return Some(d.help(
                    "pass the text of the pattern, as in `re.find(text, pattern)`; it is compiled once",
                ));
            }
            "fullmatch" => {
                let d = Diag::error("E0201", at, "unknown function `re.fullmatch`");
                return Some(d.help("write `re.find(text, pattern)` with `^` and `$` in the pattern"));
            }
            _ => {
                let d = Diag::error("E0201", at, format!("unknown function `re.{name}`"));
                return Some(d.help(
                    "there are `re.test find all replace split`; the text comes first, then the pattern",
                ));
            }
        };
        let count = if right == "replace" { 3 } else { 2 };
        if name != right {
            let d = Diag::error("E0201", at, format!("FLASH calls it `re.{right}`"));
            let order = if count == 3 { "text, pattern, with" } else { "text, pattern" };
            let d = match (args.len() == count, pieces(0).is_some(), pieces(1).is_some()) {
                (true, true, false) if count == 2 => {
                    let call = format!("re.{right}({}, {})", text(1), text(0));
                    return Some(d.help(format!("the text comes first: `{call}`")).fix(span, call));
                }
                (true, false, true) if count == 2 => return Some(d.fix(at, right)),
                (true, ..) if count == 3 => d.help(format!(
                    "the order is `re.replace({order})`; from Python: `re.replace({}, {}, {})`, with `$1` for a group",
                    text(2),
                    text(0),
                    text(1)
                )),
                _ => d.help(format!("write `re.{right}({order})`; flags go into the pattern, as in `(?i)`")),
            };
            return Some(d);
        }
        if args.len() != count {
            return None;
        }
        // `{4}` that was meant as a repetition.
        for p in pieces(1).into_iter().flatten() {
            let StrPiece::Expr(e, _) = p else { continue };
            if matches!(e.kind, ExprKind::Int(0..)) && crate::lexer::patterns::is_count(self.text(e.span)) {
                let whole = Span { start: e.span.start - 1, end: e.span.end + 1 };
                let d = crate::lexer::count_inserted(&self.src.text, whole);
                return Some(match crate::lexer::patterns::rewrite(text(1)) {
                    Some(r) => d
                        .help(format!("text between `\"\"\"` inserts nothing: `{r}`"))
                        .fix(args[1].value.span, r),
                    None => d.help("write `\\{` and `\\}`, or the pattern between `\"\"\"`"),
                });
            }
        }
        // `\1` instead of `$1`.
        if count == 3 {
            let group = |t: &String| {
                t.as_bytes().windows(2).any(|w| w[0] == b'\\' && matches!(w[1], b'1'..=b'9'))
                    || t.contains("\\g<")
            };
            if pieces(2).into_iter().flatten().any(|p| matches!(p, StrPiece::Text(t) if group(t))) {
                let d =
                    Diag::error("E0306", args[2].value.span, "a group in the replacement is `$1`, not `\\1`");
                let slash = if text(2).starts_with("\"\"\"") { "\\" } else { "\\\\" };
                let mut fixed = text(2).to_string();
                for n in 1..10 {
                    fixed = fixed.replace(&format!("{slash}{n}"), &format!("${n}"));
                }
                return Some(if fixed == text(2) { d } else { d.fix(args[2].value.span, fixed) });
            }
        }
        let looks_like = |p: &Vec<StrPiece>| {
            p.iter().any(|p| matches!(p, StrPiece::Text(t) if t.contains(['\\', '^', '|']) || t.contains('[') && t.contains(']') || t.ends_with(['+', '*', '$'])))
        };
        if pieces(0).is_some_and(looks_like) && pieces(1).is_none() {
            let d = Diag::warning("W0004", args[0].value.span, "the text comes first, then the pattern");
            return Some(d.help(format!(
                "if this is the pattern, write `re.{name}({}, {}{})`",
                text(1),
                text(0),
                {
                    if count == 3 {
                        format!(", {}", text(2))
                    } else {
                        String::new()
                    }
                }
            )));
        }
        None
    }

    /// Calls that other languages write in another way: what is wrong, and
    /// the whole expression in FLASH.
    fn foreign_call(
        &self,
        name: &str,
        args: &[ast::Arg],
        method: bool,
        types: &[Ty],
        span: Span,
    ) -> Option<(String, String)> {
        let base = self.operand(&args.first()?.value);
        let first = types.first().copied();
        let arg = |i: usize| self.text(args[i].value.span);
        // Operators need parentheses unless the whole value is replaced.
        let (before, after) = (&self.src.text[..span.start as usize], &self.src.text[span.end as usize..]);
        let (before, after) = (before.trim_end_matches(' '), after.trim_start_matches(' '));
        let alone =
            (before.is_empty() || before.ends_with(['(', ',', '=', '\n', '[']) || before.ends_with("=>"))
                && (after.is_empty() || after.starts_with([')', ',', '\n', '\r', ']']));
        let whole = |s: String| if alone { s } else { format!("({s})") };
        let looped = before.ends_with(" in") && !args.is_empty();
        let is_list = matches!(first, Some(Ty::List(_)));
        let is_map = matches!(first, Some(Ty::Map(_)));
        let unknown = || format!("unknown function `{name}`");
        Some(match (name, args.len()) {
            ("len" | "length" | "size", 1) => ("the length is a field, `len`".into(), format!("{base}.len")),
            ("to_string" | "toString" | "to_str", 1) => (unknown(), format!("str({})", arg(0))),
            ("unwrap", 1) => (unknown(), format!("{base}!")),
            ("unwrap_or", 2) => (unknown(), whole(format!("{base} ?? {}", arg(1)))),
            ("is_some", 1) => (unknown(), whole(format!("{base} != none"))),
            ("is_none", 1) => (unknown(), whole(format!("{base} == none"))),
            ("is_empty" | "isEmpty", 1) => (unknown(), whole(format!("{base}.len == 0"))),
            ("clone" | "to_owned" | "copy" | "iter" | "into_iter" | "collect" | "to_vec" | "as_str", 1)
                if method =>
            {
                (format!("values are always copied, so there is no `{name}`"), base)
            }
            ("enumerate" | "entries" | "items", 1) if looped && (is_list || is_map) => {
                (format!("a loop needs no `{name}`: `for i, x in xs` and `for key, value in m`"), base)
            }
            ("range", 1) if first.is_some_and(|t| t.is_int() || self.table.kind(t) == Some(Kind::Int)) => {
                let right = if looped { format!("0..{}", arg(0)) } else { format!("range(0, {})", arg(0)) };
                ("a range has a start and an end".into(), right)
            }
            ("join", 2) if first == Some(Ty::Str) && matches!(types[1], Ty::List(_)) => {
                ("the list comes first, then the text between its items".into(), {
                    format!("{}.join({})", self.operand(&args[1].value), arg(0))
                })
            }
            ("map" | "filter", 2) if matches!(args[0].value.kind, ExprKind::Lambda(..)) => {
                ("the list comes first, then the function".into(), {
                    format!("{}.{name}({})", self.operand(&args[1].value), arg(0))
                })
            }
            ("insert" | "set" | "put", 3)
                if is_map && method && (before.is_empty() || before.ends_with('\n')) =>
            {
                (format!("a map has no `{name}`"), format!("{base}[{}] = {}", arg(1), arg(2)))
            }
            ("fixed", 2)
                if first.is_some_and(|t| t.is_int() || self.table.kind(t) == Some(Kind::Int))
                    && !arg(0).contains('/') =>
            {
                ("`fixed` takes an `f64`".into(), format!("fixed(f64({}), {})", arg(0), arg(1)))
            }
            ("slice", 2) if is_list => (unknown(), format!("{base}[{}..]", arg(1))),
            ("slice", 3) if is_list => (unknown(), format!("{base}[{}..{}]", arg(1), arg(2))),
            _ => return None,
        })
    }

    fn sig_type(&mut self, s: Sig) -> Ty {
        match s {
            Void => Ty::Unit,
            S => Ty::Str,
            I | OI => I64,
            F => Ty::F64,
            B => Ty::Bool,
            J => Ty::Json,
            LS => self.table.list(Ty::Str),
            LC => self.table.list(Ty::Char),
            LB => self.table.list(Ty::Int(IntTy::U8)),
            LJ => self.table.list(Ty::Json),
            OS => self.table.opt(Ty::Str),
            OJ => self.table.opt(Ty::Json),
            OL => {
                let t = self.table.list(Ty::Str);
                self.table.opt(t)
            }
            LL => {
                let t = self.table.list(Ty::Str);
                self.table.list(t)
            }
        }
    }

    /// Can the first argument be of this kind?
    fn sig_ok(&self, s: Sig, t: Option<Ty>) -> bool {
        let Some(t) = t.map(|t| self.table.get(t)) else { return false };
        match s {
            S => t == Ty::Str,
            J => t == Ty::Json,
            I => t.is_int() || self.table.kind(t) == Some(Kind::Int),
            F => t.is_float() || self.table.kind(t).is_some(),
            LS => matches!(t, Ty::List(_)),
            _ => true,
        }
    }

    /// Json before the dot of a function on text.
    fn receiver(&mut self, fx: &mut Fx<'a>, vals: &mut [ArgV<'a>]) {
        if let Some(ArgV::Val(v, t, s)) = vals.first_mut() {
            if self.table.get(*t) == Ty::Json {
                let op = self.json_op("json_text", vec![(Ty::Json, *v)], Ty::Str, *s, *s);
                (*v, *t) = fx.emit_owned(op, Ty::Str);
            }
        }
    }

    /// Is this the function to call with such a first argument? Json becomes
    /// what the function needs if no other function has the name.
    fn fits(&self, name: &str, r: &(&str, &[Sig], Sig), first: Option<Ty>) -> bool {
        let n = r.1.len();
        self.sig_ok(r.1[0], first)
            || first.is_some_and(|t| self.table.get(t) == Ty::Json)
                && !BUILTINS.contains(&name)
                && !self.std_ids.contains_key(&(name, n))
                && !rt_entries(name).any(|r| r.1.len() == n && r.1[0] == J)
    }

    fn call_rt(
        &mut self,
        fx: &mut Fx<'a>,
        (name, params, ret): (&'static str, &'static [Sig], Sig),
        vals: Vec<ArgV<'a>>,
        loc: Option<Loc>,
    ) -> Typed {
        let mut args = Vec::new();
        for (p, v) in params.iter().zip(vals) {
            let t = self.sig_type(*p);
            let ArgV::Val(v, vt, s) = v else {
                return self.fail("E0309", v.span(), "this parameter takes a value, not a function");
            };
            args.push((t, self.coerce(fx, (v, vt), t, s)));
        }
        let ty = self.sig_type(ret);
        let name = name.split(':').nth(1).unwrap_or(name);
        let (ret, ty) = match ret {
            Void => (RtRet::Void, ty),
            OS | OJ | OL => (RtRet::OptPtr(ty), ty),
            OI => {
                let ty = self.table.opt(ty);
                (RtRet::OptIndex(ty), ty)
            }
            _ => (RtRet::Val(ty), ty),
        };
        let op = Op::Rt { name, args, ret, loc };
        if name == "exit" {
            fx.effect(op);
            fx.end_dead(Term::Unreachable);
            return (Val::Unit, Ty::Never);
        }
        if ty == Ty::Unit {
            fx.effect(op);
            return NOTHING;
        }
        fx.emit_owned(op, ty)
    }

    /// Operations on lists, maps and json that need the element type.
    fn builtin(&mut self, fx: &mut Fx<'a>, name: &str, vals: &[ArgV<'a>], span: Span) -> Option<Typed> {
        let loc = self.loc(span);
        let ty = |cx: &Self, v: &ArgV<'a>| match v {
            ArgV::Val(_, t, _) | ArgV::Place(Place { ty: t, .. }, _) => cx.table.get(*t),
            ArgV::Func(..) => Ty::Error,
        };
        let t = vals.first().map(|v| ty(self, v)).unwrap_or(Ty::Error);
        let parts = self.table.parts(t);
        Some(match (name, vals, parts) {
            ("panic", [ArgV::Val(v, vt, s)], _) => {
                let msg = self.coerce(fx, (*v, *vt), Ty::Str, *s);
                fx.effect(Op::Panic { msg, loc });
                fx.end_dead(Term::Unreachable);
                (Val::Unit, Ty::Never)
            }
            ("push", [ArgV::Place(p, _), ArgV::Val(v, vt, s)], Some(Comp::List(a))) => {
                let v = self.coerce(fx, (*v, *vt), a, *s);
                let val = fx.own((v, a));
                let ptr = self.addr(fx, p, true);
                fx.effect(Op::Push { ptr, ty: t, val, loc });
                NOTHING
            }
            ("push", [ArgV::Place(p, _), ArgV::Val(v, vt, s)], None) if t == Ty::Json => {
                let v = self.coerce(fx, (*v, *vt), Ty::Json, *s);
                let val = fx.own((v, Ty::Json));
                let ptr = self.addr(fx, p, true);
                fx.effect(Op::Push { ptr, ty: t, val, loc });
                NOTHING
            }
            ("pop", [ArgV::Place(p, _)], Some(Comp::List(a))) => {
                let ptr = self.addr(fx, p, false);
                fx.emit_owned(Op::Pop { ptr, ty: t, loc }, a)
            }
            ("get", [ArgV::Val(m, ..), ArgV::Val(k, kt, s)], Some(Comp::Map(key, v))) => {
                let key = self.key(fx, (*k, *kt), key, *s);
                let opt = self.table.opt(v);
                (fx.emit(Op::MapGet { ty: t, opt, val: *m, key }), opt)
            }
            ("contains", [ArgV::Val(m, ..), ArgV::Val(k, kt, s)], Some(Comp::Map(key, _))) => {
                let key = self.key(fx, (*k, *kt), key, *s);
                (fx.emit(Op::MapHas { ty: t, val: *m, key }), Ty::Bool)
            }
            ("remove", [ArgV::Place(p, _), ArgV::Val(k, kt, s)], Some(Comp::Map(key, _))) => {
                let key = self.key(fx, (*k, *kt), key, *s);
                let ptr = self.addr(fx, p, false);
                (fx.emit(Op::MapRemove { ptr, ty: t, key }), Ty::Bool)
            }
            ("contains", [ArgV::Val(j, _, at), ArgV::Val(x, xt, s)], None) if t == Ty::Json => {
                let x = self.coerce(fx, (*x, *xt), t, *s);
                let op = self.json_op("json_contains", vec![(t, *j), (t, x)], Ty::Bool, *at, span);
                (fx.emit(op), Ty::Bool)
            }
            ("to_i64" | "to_f64", [ArgV::Val(val, ..)], _) if matches!(t, Ty::Str | Ty::Json) => {
                let val = if t == Ty::Json { &self.text_of(fx, *val, t) } else { val };
                let to = if name == "to_i64" { I64 } else { Ty::F64 };
                let ty = self.table.opt(to);
                (fx.emit(Op::Parse { to, ty, val: *val, part: None }), ty)
            }
            // For `sum` in the library: the zero of the element type.
            ("zero_of", [_], Some(Comp::List(a))) if self.table.get(a) != Ty::Json => (Val::Zero, a),
            ("zero_of", [_], _) if t == Ty::Json || matches!(parts, Some(Comp::List(_))) => {
                (self.coerce(fx, (Val::Int(0), I64), Ty::Json, span), Ty::Json)
            }
            _ => return None,
        })
    }

    fn wrong_count(&mut self, decl: &Name, want: usize, got: usize, span: Span) -> Typed {
        let msg = format!("`{}` takes {}, but {got} were given", decl.text, count(want, "argument"));
        let mut d = Diag::error("E0306", span, msg);
        d.related.push((decl.span, "defined here".into()));
        self.report(d);
        FAILED
    }

    fn construct(&mut self, fx: &mut Fx<'a>, s: u32, args: &'a [ast::Arg], span: Span) -> Typed {
        let decl = &self.module.structs[s as usize];
        let count = decl.fields.len();
        let mut vals = vec![None; count];
        if args.len() != count {
            return self.wrong_count(&decl.name, count, args.len(), span);
        }
        for (i, a) in args.iter().enumerate() {
            let at = match &a.name {
                Some(n) => self.field(Ty::Struct(s), n).map(|f| f.0 as usize),
                None => Some(i),
            };
            if a.name.is_some() != args[0].name.is_some() {
                return self.fail("E0306", a.value.span, "name every field or none");
            }
            let Some(at) = at else { return FAILED };
            let ty = self.structs[s as usize].fields[at].1;
            let r = self.value(fx, &a.value, Some(ty));
            let v = self.coerce(fx, r, ty, a.value.span);
            if vals[at].replace((v, ty)).is_some() {
                return self.fail("E0306", a.value.span, "this field is given twice");
            }
        }
        // Counts match and nothing repeats, so every field is present.
        let vals = vals.into_iter().flatten().map(|v| fx.own(v)).collect();
        let ty = Ty::Struct(s);
        fx.emit_owned(Op::New { ty, vals }, ty)
    }

    /// `T(x)`
    fn convert(&mut self, fx: &mut Fx<'a>, to: Ty, args: &'a [ast::Arg], span: Span) -> Typed {
        let [a] = args else {
            return self.fail("E0306", span, "a conversion takes one value");
        };
        // `u8(10)` types the literal directly.
        let literal = matches!(a.value.kind, ExprKind::Int(_) | ExprKind::Float(_)) && to.is_numeric();
        let hint = (literal || to == Ty::Json).then_some(to);
        let (val, from) = self.value(fx, &a.value, hint);
        if literal && self.table.unify(to, from) {
            return (val, to);
        }
        let Some(from) = self.known(from, a.value.span) else { return FAILED };
        let loc = self.loc(span);
        if from == to {
            return (val, to);
        }
        match (from, to) {
            (_, Ty::Json) => (self.coerce(fx, (val, from), to, a.value.span), to),
            (_, Ty::Str) => {
                self.need(Need::HasValue, from, a.value.span);
                (self.text_of(fx, val, from), to)
            }
            (Ty::Str, _) if to.is_numeric() => {
                let wide = if to.is_int() { I64 } else { Ty::F64 };
                let ty = self.table.opt(wide);
                let r = fx.emit(Op::Parse { to: wide, ty, val, part: None });
                let (ok, bad) = (fx.block(), fx.block());
                let is = fx.emit(Op::IsSome { ty, val: r });
                fx.end(Term::CondBr(is, ok, bad));
                fx.go_to(bad);
                fx.effect(Op::PanicNone { loc });
                fx.end(Term::Unreachable);
                fx.go_to(ok);
                let v = fx.emit(Op::Get { ty, val: r });
                if to == wide {
                    return (v, to);
                }
                (fx.emit(Op::Cast { from: wide, to, val: v, loc }), to)
            }
            (Ty::Json, _) if to.is_numeric() || to == Ty::Bool => {
                (self.convert_json(fx, val, to, a.value.span, span), to)
            }
            _ => {
                self.need(Need::CastTo(to), from, a.value.span);
                (fx.emit(Op::Cast { from, to, val, loc }), to)
            }
        }
    }

    /// `str(x)`
    fn text_of(&mut self, fx: &mut Fx<'a>, val: Val, ty: Ty) -> Val {
        fx.effect(Op::FmtBegin);
        fx.effect(Op::Show { ty, val, quote: false });
        fx.emit_owned(Op::FmtEnd, Ty::Str).0
    }

    // ---- Output and tests ----

    /// `print(a, b)` writes its arguments separated by spaces, then a newline.
    /// All arguments are evaluated before anything is written.
    fn print(&mut self, fx: &mut Fx<'a>, args: &'a [ast::Arg]) -> Typed {
        let mut out = Vec::new();
        for (i, a) in args.iter().enumerate() {
            if i > 0 {
                out.push(Err(" ".to_string()));
            }
            if let ExprKind::Str(pieces) = &a.value.kind {
                self.pieces(fx, pieces, &mut out);
            } else {
                out.push(Ok(self.value(fx, &a.value, None)));
            }
        }
        self.put_all(fx, out);
        fx.effect(Op::EndLine);
        NOTHING
    }

    fn pieces(&mut self, fx: &mut Fx<'a>, pieces: &'a [StrPiece], out: &mut Vec<Result<Typed, String>>) {
        for p in pieces {
            out.push(match p {
                StrPiece::Text(t) => Err(t.clone()),
                StrPiece::Expr(e, None) => Ok(self.value(fx, e, None)),
                StrPiece::Expr(e, Some(f)) => {
                    let r = self.value(fx, e, None);
                    Ok(self.format(fx, r, *f, e.span))
                }
            });
        }
    }

    /// `{x:.2f}` and `{x:8}` in text
    fn format(&mut self, fx: &mut Fx<'a>, (val, ty): Typed, f: Format, span: Span) -> Typed {
        let Some(ty) = self.known(ty, span) else { return FAILED };
        let ty = self.table.settle(ty);
        let call = |name, args, ret| Op::Rt { name, args, ret: RtRet::Val(ret), loc: None };
        if !(ty.is_numeric() || ty == Ty::Json || ty == Ty::Str) {
            let msg = format!("a format works on numbers and text, found {}", self.show(ty));
            return self.fail("E0307", span, msg);
        }
        let (width, how) = match f {
            Format::Width(n) => (n, 0),
            Format::Left(n) => (n, b'<'),
            Format::Right(n) => (n, b'>'),
            Format::Zeros(n) => (n, b'0'),
            Format::Digits(n) => (n, b'.'),
        };
        if ty == Ty::Str && matches!(how, b'.' | b'0') {
            return self.fail("E0307", span, "this format works on numbers, found `str`");
        }
        let width = (I64, Val::Int(width.into()));
        if how == b'.' {
            let val = match ty {
                Ty::F64 => val,
                Ty::Json => self.convert_json(fx, val, Ty::F64, span, span),
                _ => fx.emit(Op::Cast { from: ty, to: Ty::F64, val, loc: self.loc(span) }),
            };
            return fx.emit_owned(call("fixed", vec![(Ty::F64, val), width], Ty::Str), Ty::Str);
        }
        if ty == Ty::Json {
            let args = vec![(ty, val), width, (I64, Val::Int(how.into()))];
            let op = self.json_op("json_pad", args, Ty::Str, span, span);
            return fx.emit_owned(op, Ty::Str);
        }
        let how = match how {
            0 if ty == Ty::Str => b'<',
            0 => b'>',
            how => how,
        };
        let text = if ty == Ty::Str { val } else { self.text_of(fx, val, ty) };
        let args = vec![(Ty::Str, text), width, (I64, Val::Int(how.into()))];
        fx.emit_owned(call("pad", args, Ty::Str), Ty::Str)
    }

    /// Writes values and constant text.
    fn put_all(&mut self, fx: &mut Fx<'a>, parts: Vec<Result<Typed, String>>) {
        let mut text = String::new();
        for p in parts {
            match p {
                Err(t) => text.push_str(&t),
                Ok((val, ty)) => {
                    self.put_text(fx, &std::mem::take(&mut text));
                    fx.effect(Op::Show { ty, val, quote: false });
                }
            }
        }
        self.put_text(fx, &text);
    }

    fn put_text(&mut self, fx: &mut Fx<'a>, text: &str) {
        if !text.is_empty() {
            let i = self.string_id(text);
            fx.effect(Op::PutText(i));
        }
    }

    /// `assert(condition)` or `assert(condition, message)`. A failed
    /// comparison shows both sides.
    fn assert(&mut self, fx: &mut Fx<'a>, args: &'a [ast::Arg], span: Span) -> Typed {
        let (cond, note) = match args {
            [c] => (&c.value, None),
            [c, n] => (&c.value, Some(&n.value)),
            _ => return self.fail("E0306", span, "`assert` takes a condition and an optional message"),
        };
        let mut sides = None;
        let ok = match &cond.kind {
            ExprKind::Binary(op, op_span, a, b) if op.is_compare() => {
                let [l, r] = self.pair(fx, a, b, None);
                let ok = self.arith(fx, *op, l, r, None, cond.span, b.span, *op_span).0;
                sides = Some((l, r));
                ok
            }
            _ => self.condition(fx, cond),
        };
        let (good, bad) = (fx.block(), fx.block());
        fx.end(Term::CondBr(ok, good, bad));
        fx.go_to(bad);
        let mark = fx.cleanups.len();
        let note = note.map(|n| {
            let r = self.value(fx, n, Some(Ty::Str));
            self.coerce(fx, r, Ty::Str, n.span)
        });
        let source = self.text(cond.span).split_whitespace().collect::<Vec<_>>().join(" ");
        fx.effect(Op::FmtBegin);
        self.put_text(fx, &format!("assertion failed: {source}"));
        if let Some((l, r)) = sides {
            for (side, before) in [(l, "\n  left:  "), (r, "\n  right: ")] {
                self.put_text(fx, before);
                fx.effect(Op::Show { ty: side.1, val: side.0, quote: true });
            }
        }
        if let Some(val) = note {
            self.put_text(fx, "\n  note:  ");
            fx.effect(Op::Show { ty: Ty::Str, val, quote: false });
        }
        let msg = fx.emit(Op::FmtEnd);
        fx.effect(Op::Panic { msg, loc: self.loc(span) });
        fx.cleanups.truncate(mark);
        fx.end(Term::Unreachable);
        fx.go_to(good);
        NOTHING
    }

    // ---- Finishing ----

    fn finish(&mut self) {
        // Solve literal types first; the checks below need final answers.
        for i in 0..self.checks.len() {
            let ty = self.checks[i].1;
            self.table.settle(ty);
        }
        for i in 0..self.rets.len() {
            let (ret, span) = self.rets[i];
            if self.table.is_open(ret) && !self.diags.iter().any(Diag::is_error) {
                self.diags.push(
                    Diag::error("E0303", span, "cannot infer what this function returns")
                        .help("write the return type, as in `fn f(): i64 => ...`"),
                );
            }
        }
        for (need, ty, span, origin) in std::mem::take(&mut self.checks) {
            self.origin = origin;
            let ty = self.table.settle(ty);
            if matches!(ty, Ty::Error | Ty::Never) {
                continue;
            }
            if self.table.is_open(ty) {
                let has_error = self.diags.iter().any(Diag::is_error);
                if !has_error && matches!(need, Need::HasValue) {
                    let d = Diag::error(
                        "E0303",
                        span,
                        format!("cannot infer the full type of this value: {}", self.show(ty)),
                    );
                    self.report(d.help("write a type where it is created, as in `let xs: [i64] = []`"));
                }
                continue;
            }
            self.settle(need, ty, span);
        }
        self.origin = None;
        if self.diags.iter().any(Diag::is_error) {
            return;
        }
        self.table.close();
        let structs = &self.structs;
        let table = &mut self.table;
        let mut heap: HashMap<Ty, bool> = HashMap::new();
        for f in self.funcs.iter_mut().flatten() {
            f.ret = table.settle(f.ret);
            for t in &mut f.locals {
                *t = table.settle(*t);
            }
            for b in &mut f.blocks {
                b.insts.retain_mut(|inst| {
                    resolve(table, &mut inst.op);
                    match inst.op {
                        Op::Retain { ty, .. } | Op::Release { ty, .. } => {
                            has_heap(table, structs, &mut heap, ty)
                        }
                        _ => true,
                    }
                });
            }
        }
    }

    fn settle(&mut self, need: Need, ty: Ty, span: Span) {
        let shown = self.show(ty);
        let problem = match need {
            Need::HasValue if ty == Ty::Unit => ("E0305", "this has no value".into()),
            // Reported by `HasValue`.
            _ if ty == Ty::Unit => return,
            Need::Numeric(op) if !(ty.is_numeric() || (op == BinOp::Add && ty == Ty::Str)) => {
                ("E0307", format!("arithmetic needs numbers, found {shown}"))
            }
            Need::Integer(what) if !ty.is_int() => ("E0307", format!("{what} needs integers, found {shown}")),
            Need::Negatable if !(ty.is_float() || matches!(ty, Ty::Int(i) if i.signed())) => {
                ("E0307", format!("`-` needs a signed number, found {shown}"))
            }
            Need::Ordered if !(ty.is_numeric() || matches!(ty, Ty::Char | Ty::Str)) => {
                ("E0307", format!("{shown} values have no order"))
            }
            Need::Key if !(ty.is_int() || matches!(ty, Ty::Str | Ty::Char | Ty::Bool)) => {
                ("E0307", format!("{shown} cannot be a map key; use text, an integer, `char` or `bool`"))
            }
            Need::Json => {
                if self.jsonable(ty, &mut Vec::new()) {
                    return;
                }
                ("E0308", format!("cannot convert {shown} to `json`: object keys must be text"))
            }
            Need::CastTo(to) => {
                let ok = (ty.is_numeric() && to.is_numeric())
                    || (ty == Ty::Char && to.is_int())
                    || (ty.is_int() && to == Ty::Char);
                if ok {
                    return;
                }
                ("E0308", format!("cannot convert {shown} to {}", self.show(to)))
            }
            Need::Fits(v) => match ty {
                Ty::Int(i) if v < i.min() || v > i.max() => {
                    ("E0304", format!("{v} does not fit in {shown} ({} to {})", i.min(), i.max()))
                }
                _ => return,
            },
            _ => return,
        };
        self.report(Diag::error(problem.0, span, problem.1));
    }

    fn jsonable(&self, ty: Ty, seen: &mut Vec<u32>) -> bool {
        match (ty, self.table.parts(ty)) {
            (Ty::Struct(s), _) => {
                if seen.contains(&s) {
                    return true;
                }
                seen.push(s);
                self.structs[s as usize].fields.iter().all(|f| self.jsonable(f.1, seen))
            }
            (_, Some(Comp::List(a) | Comp::Opt(a))) => self.jsonable(a, seen),
            (_, Some(Comp::Map(k, v))) => k == Ty::Str && self.jsonable(v, seen),
            _ => true,
        }
    }
}

impl ArgV<'_> {
    fn span(&self) -> Span {
        match self {
            ArgV::Val(_, _, s) | ArgV::Place(_, s) | ArgV::Func(_, s) => *s,
        }
    }
}

fn rt_entries(name: &str) -> impl Iterator<Item = (&'static str, &'static [Sig], Sig)> + '_ {
    RT.iter().filter(move |r| r.0.split(':').next() == Some(name)).copied()
}

/// A borrowed member of a json value.
fn rt_json(name: &'static str, j: Val, key_ty: Ty, key: Val) -> Op {
    Op::Rt { name, args: vec![(Ty::Json, j), (key_ty, key)], ret: RtRet::Val(Ty::Json), loc: None }
}

/// Does a value of this type hold heap memory that is counted?
fn has_heap(t: &Table, structs: &[ir::Struct], known: &mut HashMap<Ty, bool>, ty: Ty) -> bool {
    match (ty, t.parts(ty)) {
        (Ty::Str | Ty::Json | Ty::List(_) | Ty::Map(_), _) => true,
        (_, Some(Comp::Opt(a))) => has_heap(t, structs, known, a),
        (Ty::Struct(s), _) => {
            if let Some(&k) = known.get(&ty) {
                return k;
            }
            let k = structs[s as usize].fields.iter().any(|f| has_heap(t, structs, known, f.1));
            known.insert(ty, k);
            k
        }
        _ => false,
    }
}

/// Replaces the inference variables in an operation.
fn resolve(t: &mut Table, op: &mut Op) {
    match op {
        Op::Load { ty, .. }
        | Op::Store { ty, .. }
        | Op::Own { ty, .. }
        | Op::LoadAt { ty, .. }
        | Op::StoreAt { ty, .. }
        | Op::Retain { ty, .. }
        | Op::Release { ty, .. }
        | Op::Bin { ty, .. }
        | Op::Cmp { ty, .. }
        | Op::Neg { ty, .. }
        | Op::BitNot { ty, .. }
        | Op::New { ty, .. }
        | Op::Field { ty, .. }
        | Op::Some { ty, .. }
        | Op::IsSome { ty, .. }
        | Op::Get { ty, .. }
        | Op::Parse { ty, .. }
        | Op::List { ty, .. }
        | Op::Index { ty, .. }
        | Op::Slice { ty, .. }
        | Op::Push { ty, .. }
        | Op::Pop { ty, .. }
        | Op::MapIndex { ty, .. }
        | Op::MapHas { ty, .. }
        | Op::MapRemove { ty, .. }
        | Op::MapKey { ty, .. }
        | Op::MapVal { ty, .. }
        | Op::ToJson { from: ty, .. }
        | Op::FromJson { to: ty, .. }
        | Op::Cast { from: ty, .. }
        | Op::Show { ty, .. } => *ty = t.settle(*ty),
        Op::MapGet { ty, opt, .. } => {
            *ty = t.settle(*ty);
            *opt = t.settle(*opt);
        }
        Op::Addr { path, .. } => {
            for p in path {
                p.1 = t.settle(p.1);
            }
        }
        Op::Call { args, ret, .. } => {
            *ret = t.settle(*ret);
            for a in args {
                if let ir::Arg::Val(ty, _) = a {
                    *ty = t.settle(*ty);
                }
            }
        }
        Op::Rt { args, ret, .. } => {
            for a in args {
                a.0 = t.settle(a.0);
            }
            if let RtRet::Val(ty) | RtRet::OptPtr(ty) | RtRet::OptIndex(ty) = ret {
                *ty = t.settle(*ty);
            }
        }
        Op::Not(_)
        | Op::Len(_)
        | Op::Append { .. }
        | Op::MapUsed(_)
        | Op::MapLive { .. }
        | Op::PutText(_)
        | Op::EndLine
        | Op::FmtBegin
        | Op::FmtEnd
        | Op::Panic { .. }
        | Op::PanicNone { .. } => {}
    }
}

fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// Is `test` true for the expression or a part of it? Does not look into
/// blocks.
fn any_part(e: &Expr, test: &mut dyn FnMut(&Expr) -> bool) -> bool {
    if test(e) {
        return true;
    }
    match &e.kind {
        ExprKind::Call { args, .. } => args.iter().any(|a| any_part(&a.value, test)),
        ExprKind::Unary(_, a) | ExprKind::Field(a, _) | ExprKind::Try(a) | ExprKind::Force(a) => {
            any_part(a, test)
        }
        ExprKind::Binary(_, _, a, b) | ExprKind::Index(a, b) => any_part(a, test) || any_part(b, test),
        ExprKind::Slice(a, b, c) => {
            any_part(a, test) || [b, c].into_iter().flatten().any(|e| any_part(e, test))
        }
        ExprKind::List(v) => v.iter().any(|e| any_part(e, test)),
        ExprKind::Map(v) => v.iter().any(|(a, b)| any_part(a, test) || any_part(b, test)),
        ExprKind::Str(p) => p.iter().any(|p| matches!(p, StrPiece::Expr(e, _) if any_part(e, test))),
        _ => false,
    }
}

/// Is the value the same whenever it is evaluated?
fn is_constant(e: &Expr) -> bool {
    !any_part(e, &mut |e| {
        !matches!(
            e.kind,
            ExprKind::Int(_)
                | ExprKind::Float(_)
                | ExprKind::Bool(_)
                | ExprKind::Char(_)
                | ExprKind::Str(_)
                | ExprKind::None
                | ExprKind::List(_)
                | ExprKind::Map(_)
        )
    })
}

/// The character in a literal such as `"a"`.
fn one_char(text: &str) -> Option<&str> {
    let inner = text.strip_prefix('"')?.strip_suffix('"')?;
    (inner.chars().count() == 1 && !matches!(inner, "'" | "\\")).then_some(inner)
}

/// Where a block's value comes from, for error messages.
fn tail_span(b: &Block) -> Span {
    b.stmts.last().map_or(b.span, |s| s.span)
}

/// The known name most like an unknown one, and whether it is surely meant.
fn closest<'k>(name: &str, known: &[&'k str]) -> Option<(&'k str, bool)> {
    let plain = |s: &str| s.replace('_', "").to_lowercase();
    let len = name.chars().count();
    if len < 3 {
        return None;
    }
    let mut near: Vec<(usize, &str)> = known.iter().map(|k| (distance(k, name), *k)).collect();
    near.sort_unstable();
    near.dedup();
    // `sortBy` for `sort_by`
    if let Some(&(_, k)) = near.iter().find(|n| plain(n.1) == plain(name)) {
        return Some((k, true));
    }
    let &(n, k) = near.first().filter(|n| n.0 <= len / 3)?;
    // `item1` and `item2`, or `user` and `users`, may both be right.
    let vague = |s: &str| s.trim_end_matches(|c: char| c == 's' || c.is_ascii_digit()).to_string();
    let only = near.get(1).is_none_or(|next| next.0 > n);
    Some((k, n == 1 && len > 3 && only && vague(k) != vague(name)))
}

/// Edit distance, for "did you mean" suggestions. Two swapped letters are one edit.
fn distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut rows = vec![(0..=b.len()).collect::<Vec<usize>>()];
    for i in 1..=a.len() {
        let mut row = vec![i];
        for j in 1..=b.len() {
            let mut n = (rows[i - 1][j - 1] + usize::from(a[i - 1] != b[j - 1])).min(row[j - 1] + 1);
            n = n.min(rows[i - 1][j] + 1);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                n = n.min(rows[i - 2][j - 2] + 1);
            }
            row.push(n);
        }
        rows.push(row);
    }
    rows[a.len()][b.len()]
}
