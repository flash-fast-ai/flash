//! FIR to textual LLVM IR.
//! Why text and not the LLVM C++ API: docs/adr/0002-llvm-ir-as-text.md.
//!
//! `str`, lists, maps and json are pointers to objects of the runtime (see
//! `flash_rt.c` for their layout). What depends on a type, such as releasing
//! a list of structs, is a small function generated the first time it is
//! needed ("glue"). Glue and the fast paths in it are inlined by LLVM.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write;

use crate::ast::BinOp;
use crate::ir::{Arg, Func, Loc, Op, Program, Proj, RtRet, Term, Tmp, Val};
use crate::types::{Comp, IntTy, Ty, I64};

/// Failure kinds; the numbers match `flash_rt_panic` in the runtime.
#[derive(Clone, Copy)]
enum Trap {
    Overflow = 0,
    DivideByZero = 1,
    Shift = 2,
    Cast = 3,
    EmptyList = 4,
    NoKey = 5,
}

/// Functions generated per type.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Glue {
    /// `(T)`: add or drop one reference.
    Retain,
    Release,
    /// `(ptr)`: the same for a value in memory; passed to the runtime.
    RetainAt,
    ReleaseAt,
    /// `(T, i32 quote)`
    Show,
    /// `(T, T) -> i1`
    Equal,
    /// `(T) -> ptr`, a new json value.
    ToJson,
    /// `(ptr json, what, position) -> T`
    FromJson,
    /// `(ptr json, ptr out, what, position)`: the same, passed to the runtime.
    FromJsonAt,
    /// `(ptr slot) -> ptr`: makes the list in the slot unique.
    Own,
    /// The same, with room for one more element.
    Room,
    /// `(ptr map, K) -> ptr`: the value, or null.
    Find,
    /// `(ptr slot, K) -> ptr`: the value in a map that was made unique, or null.
    Place,
    /// `(ptr slot, K) -> ptr`: the same, but adds a missing key.
    Create,
    /// `(ptr slot, K) -> i1`
    Remove,
}

/// Where a map stores its parts; matches `Map` in the runtime.
const MAP_KEYS: u32 = 32;
const MAP_VALS: u32 = 40;
const MAP_HASHES: u32 = 48;

/// Metadata for LLVM's alias analysis: object headers never overlap with
/// elements, nor elements of one scalar type with those of another.
const HEADER: &str = ", !tbaa !1";
const LENGTH: &str = ", !tbaa !100";
/// Scalar types with their own number, starting at 5. Others, such as structs,
/// use the parent of all elements, number 2.
const SCALARS: [&str; 7] = ["ptr", "double", "float", "i64", "i32", "i16", "i8"];

/// Writes the module. With `tests`, the executable runs the test whose number
/// is its first argument.
pub fn emit(p: &Program, tests: bool) -> String {
    let mut g = Gen {
        p,
        out: String::new(),
        names: Vec::new(),
        sure: false,
        dst: None,
        index: 0,
        scopes: HashMap::new(),
        metadata: String::new(),
        nodes: 1000,
        regs: 0,
        labels: 0,
        label: String::new(),
        glue: HashMap::new(),
        todo: Vec::new(),
        zeros: Vec::new(),
        externs: BTreeMap::new(),
    };
    g.program(tests);
    g.out
}

struct Gen<'a> {
    p: &'a Program,
    out: String,
    /// The operand for each FIR temporary of the current function.
    names: Vec<String>,
    /// The instruction cannot overflow.
    sure: bool,
    /// Its result.
    dst: Option<Tmp>,
    /// The function that is written.
    index: usize,
    scopes: HashMap<u32, usize>,
    metadata: String,
    /// The next number for metadata.
    nodes: usize,
    regs: u32,
    labels: u32,
    /// The current block.
    label: String,
    glue: HashMap<(Glue, Ty), String>,
    /// Glue that is used but not written yet.
    todo: Vec<(Glue, Ty)>,
    /// Types that need a zero value in memory.
    zeros: Vec<Ty>,
    externs: BTreeMap<String, String>,
}

macro_rules! line {
    ($g:expr, $($t:tt)*) => {{ let _ = writeln!($g.out, $($t)*); }};
}

/// Has no representation. Variables of undecided type hold the result of code
/// that never finishes.
fn is_nothing(t: Ty) -> bool {
    matches!(t, Ty::Unit | Ty::Never | Ty::Var(_))
}

/// `float` constants are written with the bits of the equal `double`.
fn float(v: f64, t: Ty) -> String {
    let v = if t == Ty::F32 { f64::from(v as f32) } else { v };
    format!("0x{:016X}", v.to_bits())
}

impl Gen<'_> {
    // ---- Types ----

    fn ty(&self, t: Ty) -> String {
        match t {
            Ty::Int(i) => format!("i{}", i.bits()),
            Ty::F32 => "float".into(),
            Ty::F64 => "double".into(),
            Ty::Bool => "i1".into(),
            Ty::Char => "i32".into(),
            Ty::Str | Ty::List(_) | Ty::Map(_) | Ty::Json => "ptr".into(),
            Ty::Opt(_) => format!("{{ i1, {} }}", self.ty(self.inner(t))),
            Ty::Struct(i) => format!("%s{i}"),
            Ty::Unit | Ty::Never | Ty::Var(_) => "void".into(),
            Ty::Error => unreachable!("an error type reached the backend"),
        }
    }
    /// The element of a list or the value inside an optional.
    fn inner(&self, t: Ty) -> Ty {
        match self.parts(t) {
            Comp::List(a) | Comp::Opt(a) => a,
            Comp::Map(..) => unreachable!(),
        }
    }
    fn parts(&self, t: Ty) -> Comp {
        let (Ty::List(i) | Ty::Map(i) | Ty::Opt(i)) = t else { unreachable!("{t:?}") };
        self.p.comps[i as usize]
    }
    fn key_val(&self, t: Ty) -> (Ty, Ty) {
        let Comp::Map(k, v) = self.parts(t) else { unreachable!() };
        (k, v)
    }
    /// A name for the type, for symbols.
    fn tag(t: Ty) -> String {
        match t {
            Ty::Struct(i) => format!("s{i}"),
            Ty::List(i) | Ty::Map(i) | Ty::Opt(i) => format!("c{i}"),
            t => format!("{t:?}").replace(['(', ')'], ""),
        }
    }
    fn size(&self, t: Ty) -> String {
        match t {
            Ty::Str | Ty::List(_) | Ty::Map(_) | Ty::Json | Ty::F64 => "8".into(),
            Ty::Int(i) => (i.bits() / 8).to_string(),
            _ => format!("ptrtoint (ptr getelementptr ({}, ptr null, i32 1) to i64)", self.ty(t)),
        }
    }
    /// How the runtime handles keys of this type: 0 for text, else the size.
    fn key_kind(&self, t: Ty) -> u32 {
        match t {
            Ty::Str => 0,
            Ty::Int(i) => i.bits() / 8,
            Ty::Char => 4,
            Ty::Bool => 1,
            _ => unreachable!(),
        }
    }
    fn is_heap(&self, t: Ty) -> bool {
        match t {
            Ty::Str | Ty::List(_) | Ty::Map(_) | Ty::Json => true,
            Ty::Opt(_) => self.is_heap(self.inner(t)),
            Ty::Struct(i) => self.p.structs[i as usize].fields.iter().any(|f| self.is_heap(f.1)),
            _ => false,
        }
    }
    fn zero(&self, t: Ty) -> String {
        match t {
            Ty::F32 | Ty::F64 => "0.0".into(),
            Ty::Bool => "false".into(),
            Ty::Str | Ty::List(_) | Ty::Map(_) => "@flash_rt_empty".into(),
            Ty::Json => "@flash_rt_null".into(),
            Ty::Opt(_) => {
                let a = self.inner(t);
                if is_nothing(a) {
                    return "zeroinitializer".into();
                }
                format!("{{ i1 false, {} {} }}", self.ty(a), self.zero(a))
            }
            Ty::Struct(i) => {
                let fields = &self.p.structs[i as usize].fields;
                let fields: Vec<String> =
                    fields.iter().map(|f| format!("{} {}", self.ty(f.1), self.zero(f.1))).collect();
                format!("{{ {} }}", fields.join(", "))
            }
            _ => "0".into(),
        }
    }

    // ---- Writing ----

    fn reg(&mut self, expr: impl std::fmt::Display) -> String {
        self.regs += 1;
        let r = format!("%r{}", self.regs);
        line!(self, "  {r} = {expr}");
        r
    }
    fn new_label(&mut self) -> String {
        self.labels += 1;
        format!("l{}", self.labels)
    }
    fn start(&mut self, label: &str) {
        line!(self, "{label}:");
        self.label = label.into();
    }
    fn branch(&mut self, cond: &str, yes: &str, no: &str) {
        line!(self, "  br i1 {cond}, label %{yes}, label %{no}");
    }
    fn jump(&mut self, to: &str) {
        line!(self, "  br label %{to}");
    }
    fn begin(&mut self, head: &str) {
        self.regs = 0;
        self.labels = 0;
        line!(self, "\ndefine {head} nounwind {{");
        self.start("entry");
    }

    /// Calls a runtime function, declaring it on first use.
    fn rt(&mut self, name: &str, ret: &str, args: &[(&str, &str)]) -> String {
        if !self.externs.contains_key(name) {
            let types: Vec<&str> = args.iter().map(|a| a.0).collect();
            let facts = match name {
                "panic" | "panic_index" | "panic_none" | "panic_str" => " cold noreturn nounwind",
                "str_eq" | "str_cmp" => " nounwind memory(argmem: read)",
                _ => " nounwind",
            };
            self.externs
                .insert(name.into(), format!("declare {ret} @flash_rt_{name}({}){facts}", types.join(", ")));
        }
        let args: Vec<String> = args.iter().map(|a| format!("{} {}", a.0, a.1)).collect();
        let call = format!("call {ret} @flash_rt_{name}({})", args.join(", "));
        if ret == "void" {
            line!(self, "  {call}");
            return String::new();
        }
        self.reg(call)
    }

    /// Calls the glue `kind` for type `t`.
    fn glue(&mut self, kind: Glue, t: Ty, args: &str) -> String {
        let name = self.glue_name(kind, t);
        let ret = match kind {
            Glue::Equal | Glue::Remove => "i1".into(),
            Glue::FromJson => self.ty(t),
            Glue::ToJson | Glue::Own | Glue::Room | Glue::Find | Glue::Place | Glue::Create => "ptr".into(),
            _ => {
                line!(self, "  call fastcc void {name}({args})");
                return String::new();
            }
        };
        self.reg(format!("call fastcc {ret} {name}({args})"))
    }
    fn glue_name(&mut self, kind: Glue, t: Ty) -> String {
        if let Some(n) = self.glue.get(&(kind, t)) {
            return n.clone();
        }
        let word = match kind {
            Glue::Retain => "retain",
            Glue::Release => "release",
            Glue::RetainAt => "retain_at",
            Glue::ReleaseAt => "release_at",
            Glue::Show => "show",
            Glue::Equal => "equal",
            Glue::ToJson => "json",
            Glue::FromJson => "from",
            Glue::FromJsonAt => "from_at",
            Glue::Own => "own",
            Glue::Room => "room",
            Glue::Find => "find",
            Glue::Place => "place",
            Glue::Create => "create",
            Glue::Remove => "remove",
        };
        let name = format!("@{word}.{}", Self::tag(t));
        self.glue.insert((kind, t), name.clone());
        self.todo.push((kind, t));
        name
    }
    /// A callback for the runtime, or null if there is nothing to do.
    fn callback(&mut self, kind: Glue, t: Ty) -> String {
        if self.is_heap(t) {
            self.glue_name(kind, t)
        } else {
            "null".into()
        }
    }

    fn loc((line, col): Loc) -> [(&'static str, String); 3] {
        [("ptr", "@file".into()), ("i32", line.to_string()), ("i32", col.to_string())]
    }
    /// A runtime call whose last arguments are a position.
    fn rt_at(&mut self, name: &str, ret: &str, args: &[(&str, &str)], loc: Loc) -> String {
        let at = Self::loc(loc);
        let mut all = args.to_vec();
        all.extend(at.iter().map(|a| (a.0, &a.1[..])));
        self.rt(name, ret, &all)
    }

    /// Stops the program if `bad` is true.
    fn trap_if(&mut self, bad: &str, kind: Trap, loc: Loc) {
        self.guard(bad, |g| {
            g.rt_at("panic", "void", &[("i32", &(kind as i32).to_string())], loc);
        });
    }
    /// Runs `fail`, which does not return, if `bad` is true.
    fn guard(&mut self, bad: &str, fail: impl FnOnce(&mut Self)) {
        let (trap, ok) = (self.new_label(), self.new_label());
        self.branch(bad, &trap, &ok);
        self.start(&trap);
        fail(self);
        line!(self, "  unreachable");
        self.start(&ok);
    }

    /// A loop over `0..n`.
    fn each(&mut self, n: &str, body: impl FnOnce(&mut Self, &str)) {
        let (head, inside, next, done) =
            (self.new_label(), self.new_label(), self.new_label(), self.new_label());
        let before = self.label.clone();
        self.jump(&head);
        self.start(&head);
        line!(self, "  %i.{head} = phi i64 [ 0, %{before} ], [ %n.{head}, %{next} ]");
        let more = self.reg(format!("icmp slt i64 %i.{head}, {n}"));
        self.branch(&more, &inside, &done);
        self.start(&inside);
        body(self, &format!("%i.{head}"));
        self.jump(&next);
        self.start(&next);
        line!(self, "  %n.{head} = add i64 %i.{head}, 1");
        self.jump(&head);
        self.start(&done);
    }

    fn at(&mut self, ptr: &str, bytes: u32) -> String {
        self.reg(format!("getelementptr inbounds i8, ptr {ptr}, i64 {bytes}"))
    }
    fn header(&mut self, ptr: &str, bytes: u32, t: &str) -> String {
        let a = self.at(ptr, bytes);
        self.reg(format!("load {t}, ptr {a}{HEADER}"))
    }
    fn len(&mut self, ptr: &str) -> String {
        let a = self.at(ptr, 8);
        self.reg(format!("load i64, ptr {a}{LENGTH}, !range !102"))
    }
    /// The address of an element.
    fn element(&mut self, list: &str, t: Ty, index: &str) -> String {
        let data = self.at(list, 24);
        let t = self.ty(t);
        self.reg(format!("getelementptr inbounds {t}, ptr {data}, i64 {index}"))
    }
    /// Metadata for reading or writing an element of type `t`.
    fn element_tag(&self, t: Ty) -> String {
        let t = self.ty(t);
        let tag = SCALARS.iter().position(|s| *s == t).map_or(2, |i| 5 + 2 * i);
        format!(", !tbaa !{tag}")
    }
    /// The node for a scope of the current function.
    fn scope(&mut self, scope: u32) -> usize {
        *self.scopes.entry(scope).or_insert_with(|| {
            let n = self.nodes;
            self.nodes += 3;
            let _ = writeln!(
                self.metadata,
                "!{n} = !{{!{}}}\n!{} = distinct !{{!{}, !{}}}\n!{} = distinct !{{!{}}}",
                n + 1,
                n + 1,
                n + 1,
                n + 2,
                n + 2,
                n + 2
            );
            n
        })
    }
    /// Metadata for an access to elements that are apart from others.
    fn apart(&mut self, t: Option<Tmp>) -> String {
        let Some(all) = t.and_then(|t| self.p.funcs[self.index].apart.get(&t)) else { return String::new() };
        let mut tag = String::new();
        for (mine, name) in [(true, "alias.scope"), (false, "noalias")] {
            let lists: Vec<u32> = all.iter().filter(|s| s.1 == mine).map(|s| s.0).collect();
            let lists: Vec<usize> = lists.into_iter().map(|s| self.scope(s)).collect();
            match lists[..] {
                [] => {}
                [one] => tag += &format!(", !{name} !{one}"),
                _ => {
                    let n = self.nodes;
                    self.nodes += 1;
                    let each: Vec<String> = lists.iter().map(|l| format!("!{}", l + 1)).collect();
                    let _ = writeln!(self.metadata, "!{n} = !{{{}}}", each.join(", "));
                    tag += &format!(", !{name} !{n}");
                }
            }
        }
        tag
    }
    fn load(&mut self, ptr: &str, t: Ty) -> String {
        self.load_apart(ptr, t, None)
    }
    fn load_apart(&mut self, ptr: &str, t: Ty, apart: Option<Tmp>) -> String {
        let tag = self.element_tag(t) + &self.apart(apart);
        let t = self.ty(t);
        self.reg(format!("load {t}, ptr {ptr}{tag}"))
    }
    fn check_index(&mut self, index: &str, len: &str, loc: Loc) {
        let bad = self.reg(format!("icmp uge i64 {index}, {len}"));
        self.guard(&bad, |g| {
            g.rt_at("panic_index", "void", &[("i64", index), ("i64", len)], loc);
        });
    }
    /// `{ i1, T }`
    fn pair(&mut self, flag: &str, val: &str, t: Ty) -> String {
        let (o, v) = (format!("{{ i1, {} }}", self.ty(t)), self.ty(t));
        let a = self.reg(format!("insertvalue {o} poison, i1 {flag}, 0"));
        self.reg(format!("insertvalue {o} {a}, {v} {val}, 1"))
    }
    fn part(&mut self, val: &str, t: Ty, index: u32) -> String {
        let t = self.ty(t);
        self.reg(format!("extractvalue {t} {val}, {index}"))
    }

    // ---- The module ----

    fn program(&mut self, tests: bool) {
        for (i, s) in self.p.structs.iter().enumerate() {
            let fields: Vec<String> = s.fields.iter().map(|f| self.ty(f.1)).collect();
            line!(self, "%s{i} = type {{ {} }}", fields.join(", "));
        }
        for (i, s) in self.p.strings.iter().enumerate() {
            let n = s.len();
            line!(self, "@str{i} = private unnamed_addr constant {{ i64, i64, i64, [{n} x i8] }} {{ i64 -1, i64 {n}, i64 {n}, [{n} x i8] c\"{}\" }}", escape(s));
        }
        for (i, s) in self.p.structs.iter().enumerate() {
            for (j, f) in s.fields.iter().enumerate() {
                let n = f.0.len();
                line!(self, "@field{i}.{j} = private unnamed_addr constant {{ i64, i64, i64, [{n} x i8] }} {{ i64 -1, i64 {n}, i64 {n}, [{n} x i8] c\"{}\" }}", escape(&f.0));
            }
        }
        let file = format!("{}\0", self.p.file);
        line!(self, "@file = private unnamed_addr constant [{} x i8] c\"{}\"", file.len(), escape(&file));
        for (i, s) in self.p.structs.iter().enumerate() {
            line!(
                self,
                "@name{i} = private unnamed_addr constant [{} x i8] c\"{}\"",
                s.name.len(),
                escape(&s.name)
            );
        }
        // Scratch space for one constant or one result of the runtime.
        self.out.push_str("@word = internal global i64 0\n@number = internal global i64 0\n");
        self.out.push_str("@flash_rt_empty = external global i64\n@flash_rt_null = external global i64\n");
        for bits in [8, 16, 32, 64] {
            for op in ["sadd", "uadd", "ssub", "usub", "smul", "umul"] {
                line!(self, "declare {{ i{bits}, i1 }} @llvm.{op}.with.overflow.i{bits}(i{bits}, i{bits})");
            }
        }
        line!(self, "declare void @llvm.assume(i1)");
        line!(self, "declare void @llvm.experimental.noalias.scope.decl(metadata)");
        for f in ["trunc", "sqrt", "sin", "cos", "exp", "log", "floor", "ceil", "round"] {
            line!(self, "declare double @llvm.{f}.f64(double)");
        }
        // Not the LLVM operation: that becomes `sqrt` or `exp2` in optimized
        // builds, which round differently.
        line!(self, "declare double @pow(double, double) nobuiltin nounwind memory(none)");
        line!(self, "declare double @tan(double) nounwind memory(none)");
        line!(self, "declare double @atan2(double, double) nounwind memory(none)");
        self.counts();
        if self.p.optimized {
            self.blocks();
        }
        for (i, f) in self.p.funcs.iter().enumerate() {
            self.function(i, f);
        }
        let mut done = 0;
        while let Some(&(kind, t)) = self.todo.get(done) {
            self.write_glue(kind, t);
            done += 1;
        }
        self.main(tests);
        for t in std::mem::take(&mut self.zeros) {
            line!(
                self,
                "@zero.{} = private unnamed_addr constant {} {}",
                Self::tag(t),
                self.ty(t),
                self.zero(t)
            );
        }
        for d in std::mem::take(&mut self.externs).into_values() {
            line!(self, "{d}");
        }
        self.out.push_str(
            "!0 = !{!\"flash\"}\n!1 = !{!3, !3, i64 0}\n!2 = !{!4, !4, i64 0}\n\
             !3 = !{!\"header\", !0}\n!4 = !{!\"element\", !0}\n",
        );
        self.out += &std::mem::take(&mut self.metadata);
        line!(self, "!100 = !{{!101, !101, i64 0}}\n!101 = !{{!\"length\", !0}}");
        line!(self, "!102 = !{{i64 0, i64 {}}}", crate::ranges::MAX_LEN + 1);
        for (i, t) in SCALARS.iter().enumerate() {
            let (tag, name) = (5 + 2 * i, 6 + 2 * i);
            line!(self, "!{tag} = !{{!{name}, !{name}, i64 0}}\n!{name} = !{{!\"{t}\", !4}}");
        }
    }

    /// Reference counting for any object. A negative count never changes.
    fn counts(&mut self) {
        self.begin("internal fastcc void @inc(ptr %o)");
        let n = self.reg(format!("load i64, ptr %o{HEADER}"));
        let counted = self.reg(format!("icmp sge i64 {n}, 0"));
        self.branch(&counted, "yes", "no");
        self.start("yes");
        let n = self.reg(format!("add nsw i64 {n}, 1"));
        line!(self, "  store i64 {n}, ptr %o{HEADER}\n  br label %no\nno:\n  ret void\n}}");
        // True if that was the last reference.
        self.begin("internal fastcc i1 @dec(ptr %o)");
        let n = self.reg(format!("load i64, ptr %o{HEADER}"));
        let counted = self.reg(format!("icmp sge i64 {n}, 0"));
        self.branch(&counted, "yes", "no");
        self.start("yes");
        let n = self.reg(format!("add nsw i64 {n}, -1"));
        line!(self, "  store i64 {n}, ptr %o{HEADER}");
        let dead = self.reg(format!("icmp eq i64 {n}, 0"));
        line!(self, "  ret i1 {dead}\nno:\n  ret i1 false\n}}");
    }

    /// Lists from and to the runtime's lists of unused small blocks, without a
    /// call. The size of an element is a constant, so most of this folds.
    fn blocks(&mut self) {
        self.out.push_str(
            "@flash_rt_unused = external global [33 x ptr]\n@flash_rt_live = external global i64\n",
        );
        self.begin("internal fastcc ptr @new(i64 %n, i64 %size) alwaysinline");
        let slot = self.block("%n", "%size", "slow");
        let b = self.reg(format!("load ptr, ptr {slot}{HEADER}"));
        let none = self.reg(format!("icmp eq ptr {b}, null"));
        self.branch(&none, "slow", "got");
        self.start("got");
        let next = self.reg(format!("load ptr, ptr {b}{HEADER}"));
        line!(self, "  store ptr {next}, ptr {slot}{HEADER}");
        line!(self, "  store i64 1, ptr {b}{HEADER}");
        for (at, tag) in [(8, LENGTH), (16, HEADER)] {
            let a = self.at(&b, at);
            line!(self, "  store i64 %n, ptr {a}{tag}");
        }
        self.live(1);
        line!(self, "  ret ptr {b}");
        self.start("slow");
        let b = self.rt("list_new", "ptr", &[("i64", "%n"), ("i64", "%size")]);
        line!(self, "  ret ptr {b}\n}}");

        self.begin("internal fastcc void @free_list(ptr %o, i64 %size) alwaysinline");
        let cap = self.header("%o", 16, "i64");
        let slot = self.block(&cap, "%size", "slow");
        let next = self.reg(format!("load ptr, ptr {slot}{HEADER}"));
        line!(self, "  store ptr {next}, ptr %o{HEADER}\n  store ptr %o, ptr {slot}{HEADER}");
        self.live(-1);
        line!(self, "  ret void");
        self.start("slow");
        self.rt("list_free", "void", &[("ptr", "%o"), ("i64", "%size"), ("ptr", "null")]);
        line!(self, "  ret void\n}}");
    }

    /// Where unused blocks for a list with room for `cap` elements are.
    /// Goes to `large` if such lists have none.
    fn block(&mut self, cap: &str, size: &str, large: &str) -> String {
        let bytes = self.reg(format!("mul i64 {cap}, {size}"));
        let small = self.reg(format!("icmp ule i64 {bytes}, 232"));
        self.branch(&small, "small", large);
        self.start("small");
        let up = self.reg(format!("add i64 {bytes}, 31"));
        let kind = self.reg(format!("lshr i64 {up}, 3"));
        self.reg(format!("getelementptr inbounds [33 x ptr], ptr @flash_rt_unused, i64 0, i64 {kind}"))
    }

    fn live(&mut self, by: i32) {
        let n = self.reg(format!("load i64, ptr @flash_rt_live{HEADER}"));
        let n = self.reg(format!("add i64 {n}, {by}"));
        line!(self, "  store i64 {n}, ptr @flash_rt_live{HEADER}");
    }

    fn main(&mut self, tests: bool) {
        self.begin("i32 @main(i32 %argc, ptr %argv)");
        self.rt("start", "void", &[("i32", "%argc"), ("ptr", "%argv")]);
        if tests {
            let n = self.rt("test_index", "i64", &[]);
            let cases: String =
                (0..self.p.tests.len()).map(|i| format!(" i64 {i}, label %test{i}")).collect();
            line!(self, "  switch i64 {n}, label %end [{cases} ]");
            for (i, t) in self.p.tests.iter().enumerate() {
                line!(self, "test{i}:\n  call fastcc void @{}()\n  br label %end", self.symbol(t.1));
            }
            self.start("end");
        } else if let Some(m) = self.p.main {
            line!(self, "  call fastcc void @{}()", self.symbol(m));
        }
        let r = self.rt("finish", "i32", &[]);
        line!(self, "  ret i32 {r}\n}}");
    }

    fn symbol(&self, func: u32) -> String {
        format!(
            "fl.{}.{func}",
            self.p.funcs[func as usize].name.replace(|c: char| !c.is_ascii_alphanumeric(), "_")
        )
    }

    fn function(&mut self, index: usize, f: &Func) {
        self.index = index;
        self.scopes.clear();
        let params: Vec<String> = f
            .params
            .iter()
            .enumerate()
            .map(|(i, by_ref)| {
                if *by_ref {
                    format!("ptr noalias nonnull %v{i}")
                } else {
                    format!("{} %p{i}", self.ty(f.locals[i]))
                }
            })
            .collect();
        let name = self.symbol(index as u32);
        let separate = if f.separate { " noinline" } else { "" };
        self.begin(&format!("internal fastcc {} @{name}({}){separate}", self.ty(f.ret), params.join(", ")));
        let by_ref = |i: usize| f.params.get(i) == Some(&true);
        for (i, t) in f.locals.iter().enumerate().filter(|(i, t)| !is_nothing(**t) && !by_ref(*i)) {
            line!(self, "  %v{i} = alloca {}", self.ty(*t));
        }
        for (i, t) in f.locals[..f.params.len()].iter().enumerate().filter(|(i, _)| !by_ref(*i)) {
            line!(self, "  store {} %p{i}, ptr %v{i}", self.ty(*t));
        }
        line!(self, "  br label %b0");
        self.names.clear();
        // Every block comes after the ones that dominate it, so that the
        // operands of its instructions have names.
        for i in block_order(f) {
            let b = &f.blocks[i as usize];
            self.start(&format!("b{i}"));
            for inst in &b.insts {
                self.dst = inst.dst;
                self.sure = inst.dst.is_some_and(|t| f.sure.contains(&t));
                let name = self.inst(&inst.op);
                if let Some(d) = inst.dst {
                    let d = d as usize;
                    if self.names.len() <= d {
                        self.names.resize(d + 1, String::new());
                    }
                    self.names[d] = name;
                }
            }
            match b.term {
                Term::Ret(_) if is_nothing(f.ret) => line!(self, "  ret void"),
                Term::Ret(v) => line!(self, "  ret {} {}", self.ty(f.ret), self.val(v, f.ret)),
                Term::Br(t) => line!(self, "  br label %b{t}"),
                Term::CondBr(v, t, e) => {
                    line!(self, "  br i1 {}, label %b{t}, label %b{e}", self.val(v, Ty::Bool))
                }
                Term::Unreachable => line!(self, "  unreachable"),
            }
        }
        line!(self, "}}");
    }

    fn val(&self, v: Val, t: Ty) -> String {
        match v {
            Val::Tmp(i) => self.names[i as usize].clone(),
            Val::Int(i) => i.to_string(),
            Val::Float(f) => float(f, t),
            Val::Bool(b) => b.to_string(),
            Val::Char(c) => (c as u32).to_string(),
            Val::Str(i) => format!("@str{i}"),
            Val::Zero => self.zero(t),
            Val::Unit => String::new(),
        }
    }
    /// A value with its type, as an argument.
    fn arg(&self, v: Val, t: Ty) -> String {
        format!("{} {}", self.ty(t), self.val(v, t))
    }

    // ---- Instructions ----

    /// Writes an instruction and returns its result.
    fn inst(&mut self, op: &Op) -> String {
        let none = String::new;
        match op {
            Op::Load { ty, .. } | Op::Store { ty, .. } | Op::Release { ty, .. } | Op::Retain { ty, .. }
                if is_nothing(*ty) =>
            {
                none()
            }
            Op::Load { local, ty } => self.reg(format!("load {}, ptr %v{local}", self.ty(*ty))),
            Op::Store { local, ty, val } => {
                line!(self, "  store {}, ptr %v{local}", self.arg(*val, *ty));
                none()
            }
            Op::Addr { local, path } => {
                let mut at = format!("%v{local}");
                for (proj, t) in path {
                    at = self.step(&at, *proj, *t);
                }
                at
            }
            Op::Own { local, ty, row, others, scope } => {
                let Some((i, inner)) = row else {
                    // What is known about the length stays known.
                    let all: Vec<u32> = [*local].iter().chain(others).copied().collect();
                    let lengths = |g: &mut Self| -> Vec<String> {
                        let mut one = |l: &u32| {
                            let list = g.reg(format!("load ptr, ptr %v{l}"));
                            g.len(&list)
                        };
                        all.iter().map(&mut one).collect()
                    };
                    let before = lengths(self);
                    self.glue(Glue::Own, *ty, &format!("ptr %v{local}"));
                    if !others.is_empty() {
                        let list = self.scope(*scope);
                        line!(self, "  call void @llvm.experimental.noalias.scope.decl(metadata !{list})");
                    }
                    for (a, b) in before.iter().zip(lengths(self)) {
                        let same = self.reg(format!("icmp eq i64 {a}, {b}"));
                        line!(self, "  call void @llvm.assume(i1 {same})");
                    }
                    return none();
                };
                let list = self.load(&format!("%v{local}"), *ty);
                let (i, len) = (self.val(*i, I64), self.len(&list));
                let there = self.reg(format!("icmp ult i64 {i}, {len}"));
                let (yes, end) = (self.new_label(), self.new_label());
                self.branch(&there, &yes, &end);
                self.start(&yes);
                let row = self.element(&list, *inner, &i);
                self.glue(Glue::Own, *inner, &format!("ptr {row}"));
                self.jump(&end);
                self.start(&end);
                none()
            }
            Op::LoadAt { ptr, ty } => {
                let p = self.val(*ptr, Ty::Str);
                self.load_apart(&p, *ty, tmp(*ptr))
            }
            Op::StoreAt { ptr, ty, val } => {
                let apart = self.apart(tmp(*ptr));
                line!(
                    self,
                    "  store {}, ptr {}{}{apart}",
                    self.arg(*val, *ty),
                    self.val(*ptr, Ty::Str),
                    self.element_tag(*ty)
                );
                none()
            }
            Op::Retain { ty, val } => self.glue(Glue::Retain, *ty, &self.arg(*val, *ty)),
            Op::Release { ty, val } => self.glue(Glue::Release, *ty, &self.arg(*val, *ty)),
            Op::Bin { op, ty, l, r, loc } => {
                let (l, r) = (self.val(*l, *ty), self.val(*r, *ty));
                let name = match (ty, op) {
                    (Ty::Int(i), _) => return self.int_op(*op, *i, &l, &r, *loc),
                    (Ty::Str, _) => return self.rt("str_concat", "ptr", &[("ptr", &l), ("ptr", &r)]),
                    (_, BinOp::Add) => "fadd",
                    (_, BinOp::Sub) => "fsub",
                    (_, BinOp::Mul) => "fmul",
                    (_, BinOp::Div) => "fdiv",
                    _ => "frem",
                };
                self.reg(format!("{name} {} {l}, {r}", self.ty(*ty)))
            }
            Op::Cmp { op, ty, l, r } => {
                let (l, r) = (self.val(*l, *ty), self.val(*r, *ty));
                self.compare(*op, *ty, &l, &r)
            }
            Op::Neg { ty, val, loc } => {
                let v = self.val(*val, *ty);
                match ty {
                    Ty::Int(i) => self.int_op(BinOp::Sub, *i, "0", &v, *loc),
                    _ => self.reg(format!("fneg {} {v}", self.ty(*ty))),
                }
            }
            Op::Not(v) => self.reg(format!("xor i1 {}, true", self.val(*v, Ty::Bool))),
            Op::BitNot { ty, val } => self.reg(format!("xor {}, -1", self.arg(*val, *ty))),
            Op::Cast { from, to, val, loc } => {
                let v = self.val(*val, *from);
                self.cast(*from, *to, &v, *loc)
            }
            Op::Call { func, args, ret } => {
                let args: Vec<String> = args
                    .iter()
                    .map(|a| match a {
                        Arg::Val(t, v) => self.arg(*v, *t),
                        Arg::Ref(v) => format!("ptr {}", self.val(*v, Ty::Str)),
                    })
                    .collect();
                let call =
                    format!("call fastcc {} @{}({})", self.ty(*ret), self.symbol(*func), args.join(", "));
                if is_nothing(*ret) {
                    line!(self, "  {call}");
                    return none();
                }
                self.reg(call)
            }
            Op::Rt { name, args, ret, loc } => self.runtime(name, args, *ret, *loc),
            Op::New { ty, vals } => {
                let Ty::Struct(s) = ty else { unreachable!() };
                let p = self.p;
                let mut agg = "poison".to_string();
                for (i, (v, field)) in vals.iter().zip(&p.structs[*s as usize].fields).enumerate() {
                    agg = self.reg(format!(
                        "insertvalue {} {agg}, {}, {i}",
                        self.ty(*ty),
                        self.arg(*v, field.1)
                    ));
                }
                agg
            }
            Op::Field { ty, val, index } => {
                let v = self.val(*val, *ty);
                self.part(&v, *ty, *index)
            }
            Op::Some { ty, val } => {
                let a = self.inner(*ty);
                let v = self.val(*val, a);
                self.pair("true", &v, a)
            }
            Op::IsSome { ty: Ty::Json, val } => {
                let j = self.val(*val, Ty::Json);
                // `KIND(J_NULL)` in the runtime; 0, false and "" are values.
                let kind = self.header(&j, 16, "i64");
                self.reg(format!("icmp ne i64 {kind}, -1"))
            }
            Op::Get { ty: Ty::Json, val } => self.val(*val, Ty::Json),
            Op::IsSome { ty, val } => {
                let v = self.val(*val, *ty);
                self.part(&v, *ty, 0)
            }
            Op::Get { ty, .. } if is_nothing(self.inner(*ty)) => none(),
            Op::Get { ty, val } => {
                let v = self.val(*val, *ty);
                self.part(&v, *ty, 1)
            }
            Op::Parse { to, val, part, .. } => {
                let s = self.val(*val, Ty::Str);
                let name = if *to == I64 { "parse_i64" } else { "parse_f64" };
                let t = self.ty(*to);
                line!(self, "  store {t} {}, ptr @number", self.zero(*to));
                let ok = match part {
                    None => self.rt(name, "i32", &[("ptr", &s), ("ptr", "@number")]),
                    Some((a, b)) => {
                        let (a, b) = (self.val(*a, I64), self.val(*b, I64));
                        let args = [("ptr", &s[..]), ("i64", &a), ("i64", &b), ("ptr", "@number")];
                        self.rt(&format!("{name}_line"), "i32", &args)
                    }
                };
                let ok = self.reg(format!("icmp ne i32 {ok}, 0"));
                let v = self.reg(format!("load {t}, ptr @number"));
                self.pair(&ok, &v, *to)
            }
            Op::Len(v) => {
                let v = self.val(*v, Ty::Str);
                self.len(&v)
            }
            Op::List { ty, vals } => {
                let a = self.inner(*ty);
                let size = self.size(a);
                let n = vals.len().to_string();
                let list = if self.p.optimized && (1..=8).contains(&vals.len()) {
                    self.reg(format!("call fastcc ptr @new(i64 {n}, i64 {size})"))
                } else {
                    self.rt("list_new", "ptr", &[("i64", &n), ("i64", &size)])
                };
                for (i, v) in vals.iter().enumerate() {
                    let e = self.element(&list, a, &i.to_string());
                    line!(self, "  store {}, ptr {e}{}", self.arg(*v, a), self.element_tag(a));
                }
                list
            }
            Op::Index { ty, val, index, loc } => {
                let (list, i) = (self.val(*val, *ty), self.val(*index, I64));
                if let Some(loc) = loc {
                    let len = self.len(&list);
                    self.check_index(&i, &len, *loc);
                }
                let a = self.inner(*ty);
                let e = self.element(&list, a, &i);
                self.load_apart(&e, a, self.dst)
            }
            Op::Slice { ty, val, lo, hi, loc } => {
                let (v, lo) = (self.val(*val, *ty), self.val(*lo, I64));
                let hi = hi.map_or(i64::MAX.to_string(), |h| self.val(h, I64));
                if *ty == Ty::Str {
                    return self.rt_at("str_slice", "ptr", &[("ptr", &v), ("i64", &lo), ("i64", &hi)], *loc);
                }
                let a = self.inner(*ty);
                let (size, keep) = (self.size(a), self.callback(Glue::RetainAt, a));
                let args = [("ptr", &v[..]), ("i64", &lo), ("i64", &hi), ("i64", &size), ("ptr", &keep)];
                self.rt_at("list_slice", "ptr", &args, *loc)
            }
            Op::Push { ptr, ty: Ty::Json, val, loc } => {
                let (p, v) = (self.val(*ptr, Ty::Str), self.val(*val, Ty::Json));
                self.rt_at("json_push", "void", &[("ptr", &p), ("ptr", &v)], *loc)
            }
            Op::Push { ptr, ty, val, .. } => {
                let a = self.inner(*ty);
                let list = self.glue(Glue::Room, *ty, &format!("ptr {}", self.val(*ptr, Ty::Str)));
                let len = self.len(&list);
                let e = self.element(&list, a, &len);
                line!(self, "  store {}, ptr {e}{}", self.arg(*val, a), self.element_tag(a));
                self.set_len(&list, &len, 1);
                none()
            }
            Op::Pop { ptr, ty, loc } => {
                let p = self.val(*ptr, Ty::Str);
                let list = self.reg(format!("load ptr, ptr {p}"));
                let len = self.len(&list);
                let empty = self.reg(format!("icmp eq i64 {len}, 0"));
                self.trap_if(&empty, Trap::EmptyList, *loc);
                let list = self.glue(Glue::Own, *ty, &format!("ptr {p}"));
                let a = self.inner(*ty);
                let last = self.set_len(&list, &len, -1);
                let e = self.element(&list, a, &last);
                self.load(&e, a)
            }
            Op::Append { ptr, val } => {
                let (p, t) = (self.val(*ptr, Ty::Str), self.val(*val, Ty::Str));
                let s = self.reg(format!("load ptr, ptr {p}"));
                let s = self.rt("str_append", "ptr", &[("ptr", &s), ("ptr", &t)]);
                line!(self, "  store ptr {s}, ptr {p}");
                none()
            }
            Op::MapIndex { ty, val, key, loc } => {
                let p = self.find(*ty, *val, *key);
                let missing = self.reg(format!("icmp eq ptr {p}, null"));
                self.trap_if(&missing, Trap::NoKey, *loc);
                self.load(&p, self.key_val(*ty).1)
            }
            Op::MapGet { ty, val, key, .. } => {
                let p = self.find(*ty, *val, *key);
                let v = self.key_val(*ty).1;
                let found = self.reg(format!("icmp ne ptr {p}, null"));
                if !self.zeros.contains(&v) {
                    self.zeros.push(v);
                }
                let p = self.reg(format!("select i1 {found}, ptr {p}, ptr @zero.{}", Self::tag(v)));
                let val = self.load(&p, v);
                self.pair(&found, &val, v)
            }
            Op::MapHas { ty, val, key } => {
                let p = self.find(*ty, *val, *key);
                self.reg(format!("icmp ne ptr {p}, null"))
            }
            Op::MapRemove { ptr, ty, key } => {
                let k = self.key_val(*ty).0;
                self.glue(
                    Glue::Remove,
                    *ty,
                    &format!("ptr {}, {}", self.val(*ptr, Ty::Str), self.arg(*key, k)),
                )
            }
            Op::MapUsed(v) => {
                let m = self.val(*v, Ty::Str);
                self.header(&m, 16, "i64")
            }
            Op::MapLive { val, index } => {
                let (m, i) = (self.val(*val, Ty::Str), self.val(*index, I64));
                self.is_live(&m, &i)
            }
            Op::MapKey { ty, val, index } | Op::MapVal { ty, val, index } => {
                let (m, i) = (self.val(*val, *ty), self.val(*index, I64));
                let (k, v) = self.key_val(*ty);
                let (part, t) = if matches!(op, Op::MapKey { .. }) { (MAP_KEYS, k) } else { (MAP_VALS, v) };
                let e = self.entry(&m, part, t, &i);
                self.load(&e, t)
            }
            Op::ToJson { from, val } => {
                let v = self.val(*val, *from);
                self.json_of(*from, &v)
            }
            Op::FromJson { to, val, what, loc } => {
                let (v, what) = (self.val(*val, Ty::Json), self.val(*what, Ty::Str));
                let [file, line, col] = Self::loc(*loc);
                let at = [("ptr", what), file, line, col];
                self.value_of(*to, &v, &at)
            }
            Op::Show { ty, val, quote } => {
                let v = self.val(*val, *ty);
                self.show(*ty, &v, if *quote { "1" } else { "0" });
                none()
            }
            Op::PutText(i) => {
                let len = self.p.strings[*i as usize].len().to_string();
                let text = format!("getelementptr (i8, ptr @str{i}, i64 24)");
                self.rt("put", "void", &[("ptr", &text), ("i64", &len)])
            }
            Op::EndLine => self.rt("end_line", "void", &[]),
            Op::FmtBegin => self.rt("fmt_begin", "void", &[]),
            Op::FmtEnd => self.rt("fmt_end", "ptr", &[]),
            Op::Panic { msg, loc } => {
                let m = self.val(*msg, Ty::Str);
                self.rt_at("panic_str", "void", &[("ptr", &m)], *loc)
            }
            Op::PanicNone { loc } => self.rt_at("panic_none", "void", &[], *loc),
        }
    }

    /// Moves an address one step further into a value that will be changed.
    fn step(&mut self, at: &str, proj: Proj, t: Ty) -> String {
        match proj {
            Proj::Field(i) => {
                self.reg(format!("getelementptr inbounds {}, ptr {at}, i32 0, i32 {i}", self.ty(t)))
            }
            Proj::Index(i, loc) | Proj::Unique(i, loc) => {
                let i = self.val(i, I64);
                let list = match proj {
                    Proj::Unique(..) => self.load(at, t),
                    _ => self.glue(Glue::Own, t, &format!("ptr {at}")),
                };
                let len = self.len(&list);
                self.check_index(&i, &len, loc);
                self.element(&list, self.inner(t), &i)
            }
            Proj::Key { key, create, loc } => {
                let args = format!("ptr {at}, {}", self.arg(key, self.key_val(t).0));
                if create {
                    return self.glue(Glue::Create, t, &args);
                }
                let p = self.glue(Glue::Place, t, &args);
                let missing = self.reg(format!("icmp eq ptr {p}, null"));
                self.trap_if(&missing, Trap::NoKey, loc);
                p
            }
            Proj::JsonKey(k, loc) => {
                let k = self.val(k, Ty::Str);
                self.rt_at("json_key_place", "ptr", &[("ptr", at), ("ptr", &k)], loc)
            }
            Proj::JsonAt(i, loc) => {
                let i = self.val(i, I64);
                self.rt_at("json_at_place", "ptr", &[("ptr", at), ("i64", &i)], loc)
            }
        }
    }

    fn find(&mut self, t: Ty, map: Val, key: Val) -> String {
        let k = self.key_val(t).0;
        self.glue(Glue::Find, t, &format!("ptr {}, {}", self.val(map, t), self.arg(key, k)))
    }
    /// Adds `by` to the length and returns the result.
    fn set_len(&mut self, list: &str, len: &str, by: i32) -> String {
        let n = self.reg(format!("add nsw i64 {len}, {by}"));
        let at = self.at(list, 8);
        line!(self, "  store i64 {n}, ptr {at}{LENGTH}");
        n
    }
    /// The address of a key or value of a map.
    fn entry(&mut self, map: &str, part: u32, t: Ty, index: &str) -> String {
        let base = self.header(map, part, "ptr");
        self.reg(format!("getelementptr inbounds {}, ptr {base}, i64 {index}", self.ty(t)))
    }
    fn is_live(&mut self, map: &str, index: &str) -> String {
        let hashes = self.header(map, MAP_HASHES, "ptr");
        let at = self.reg(format!("getelementptr inbounds i64, ptr {hashes}, i64 {index}"));
        let h = self.reg(format!("load i64, ptr {at}"));
        self.reg(format!("icmp ne i64 {h}, 0"))
    }

    fn runtime(&mut self, name: &str, args: &[(Ty, Val)], ret: RtRet, loc: Option<Loc>) -> String {
        if let Some(f) = name.strip_prefix('=') {
            let args: Vec<String> = args.iter().map(|(t, v)| self.arg(*v, *t)).collect();
            let f =
                if matches!(f, "tan" | "atan2" | "pow") { f.to_string() } else { format!("llvm.{f}.f64") };
            return self.reg(format!("call double @{f}({})", args.join(", ")));
        }
        let args: Vec<(String, String)> = args.iter().map(|(t, v)| (self.ty(*t), self.val(*v, *t))).collect();
        let args: Vec<(&str, &str)> = args.iter().map(|a| (&a.0[..], &a.1[..])).collect();
        let c_type = match ret {
            RtRet::Void => "void".into(),
            RtRet::Val(Ty::Bool) => "i32".into(),
            RtRet::Val(t) => self.ty(t),
            RtRet::OptPtr(_) => "ptr".into(),
            RtRet::OptIndex(_) => "i64".into(),
        };
        let r = match loc {
            Some(l) => self.rt_at(name, &c_type, &args, l),
            None => self.rt(name, &c_type, &args),
        };
        match ret {
            RtRet::Val(Ty::Bool) => self.reg(format!("icmp ne i32 {r}, 0")),
            RtRet::Void | RtRet::Val(_) => r,
            RtRet::OptPtr(t) => {
                let ok = self.reg(format!("icmp ne ptr {r}, null"));
                self.pair(&ok, &r, self.inner(t))
            }
            RtRet::OptIndex(_) => {
                let ok = self.reg(format!("icmp sge i64 {r}, 0"));
                self.pair(&ok, &r, I64)
            }
        }
    }

    fn int_op(&mut self, op: BinOp, i: IntTy, l: &str, r: &str, loc: Loc) -> String {
        use BinOp::*;
        let (t, s) = (format!("i{}", i.bits()), i.signed());
        let simple = match op {
            Add | Sub | Mul => {
                let name = match op {
                    Add => "add",
                    Sub => "sub",
                    _ => "mul",
                };
                if self.sure {
                    return self.reg(format!("{name} n{}w {t} {l}, {r}", if s { 's' } else { 'u' }));
                }
                let sign = if s { 's' } else { 'u' };
                let pair = self.reg(format!(
                    "call {{ {t}, i1 }} @llvm.{sign}{name}.with.overflow.{t}({t} {l}, {t} {r})"
                ));
                let bad = self.reg(format!("extractvalue {{ {t}, i1 }} {pair}, 1"));
                self.trap_if(&bad, Trap::Overflow, loc);
                return self.reg(format!("extractvalue {{ {t}, i1 }} {pair}, 0"));
            }
            Div | Rem => {
                let zero = self.reg(format!("icmp eq {t} {r}, 0"));
                self.trap_if(&zero, Trap::DivideByZero, loc);
                if s {
                    let a = self.reg(format!("icmp eq {t} {l}, {}", i.min()));
                    let b = self.reg(format!("icmp eq {t} {r}, -1"));
                    let bad = self.reg(format!("and i1 {a}, {b}"));
                    self.trap_if(&bad, Trap::Overflow, loc);
                }
                match (op, s) {
                    (Div, true) => "sdiv",
                    (Div, false) => "udiv",
                    (_, true) => "srem",
                    (_, false) => "urem",
                }
            }
            Shl | Shr => {
                let bad = self.reg(format!("icmp uge {t} {r}, {}", i.bits()));
                self.trap_if(&bad, Trap::Shift, loc);
                match (op, s) {
                    (Shl, _) => "shl",
                    (_, true) => "ashr",
                    (_, false) => "lshr",
                }
            }
            AddWrap => "add",
            SubWrap => "sub",
            MulWrap => "mul",
            BitAnd => "and",
            BitOr => "or",
            BitXor => "xor",
            Eq | Ne | Lt | Le | Gt | Ge | And | Or | Else => unreachable!(),
        };
        self.reg(format!("{simple} {t} {l}, {r}"))
    }

    fn compare(&mut self, op: BinOp, t: Ty, l: &str, r: &str) -> String {
        let name = match op {
            BinOp::Eq => "eq",
            BinOp::Ne => "ne",
            BinOp::Lt => "lt",
            BinOp::Le => "le",
            BinOp::Gt => "gt",
            BinOp::Ge => "ge",
            _ => unreachable!(),
        };
        let equality = matches!(op, BinOp::Eq | BinOp::Ne);
        match t {
            // `!=` is true for NaN; every other comparison is false.
            Ty::F32 | Ty::F64 => {
                let order = if op == BinOp::Ne { 'u' } else { 'o' };
                self.reg(format!("fcmp {order}{name} {} {l}, {r}", self.ty(t)))
            }
            Ty::Int(_) | Ty::Bool | Ty::Char => {
                let sign = match t {
                    _ if equality => "",
                    Ty::Int(i) if i.signed() => "s",
                    _ => "u",
                };
                self.reg(format!("icmp {sign}{name} {} {l}, {r}", self.ty(t)))
            }
            Ty::Str if !equality => {
                let c = self.rt("str_cmp", "i32", &[("ptr", l), ("ptr", r)]);
                self.reg(format!("icmp s{name} i32 {c}, 0"))
            }
            _ => {
                let same = self.equal(t, l, r);
                if op == BinOp::Eq {
                    return same;
                }
                self.reg(format!("xor i1 {same}, true"))
            }
        }
    }

    fn equal(&mut self, t: Ty, l: &str, r: &str) -> String {
        match t {
            Ty::Str | Ty::Json => {
                let name = if t == Ty::Str { "str_eq" } else { "json_eq" };
                let same = self.rt(name, "i32", &[("ptr", l), ("ptr", r)]);
                self.reg(format!("icmp ne i32 {same}, 0"))
            }
            Ty::List(_) | Ty::Map(_) | Ty::Opt(_) | Ty::Struct(_) => {
                let ty = self.ty(t);
                self.glue(Glue::Equal, t, &format!("{ty} {l}, {ty} {r}"))
            }
            _ => self.compare(BinOp::Eq, t, l, r),
        }
    }

    fn cast(&mut self, from: Ty, to: Ty, v: &str, loc: Loc) -> String {
        let (ft, tt) = (self.ty(from), self.ty(to));
        // A `char` converts like the `u32` it is stored as.
        let from_int = match from {
            Ty::Int(i) => Some(i),
            Ty::Char => Some(IntTy::U32),
            _ => None,
        };
        match (from_int, to) {
            _ if from == to => v.into(),
            (Some(f), Ty::Int(t)) => {
                let widen = if f.signed() { "sext" } else { "zext" };
                if t.min() > f.min() || t.max() < f.max() {
                    let wide = self.reg(format!("{widen} {ft} {v} to i128"));
                    let low = self.reg(format!("icmp slt i128 {wide}, {}", t.min()));
                    let high = self.reg(format!("icmp sgt i128 {wide}, {}", t.max()));
                    let bad = self.reg(format!("or i1 {low}, {high}"));
                    self.trap_if(&bad, Trap::Cast, loc);
                }
                let conv = match t.bits().cmp(&f.bits()) {
                    std::cmp::Ordering::Less => "trunc",
                    std::cmp::Ordering::Equal => "bitcast",
                    std::cmp::Ordering::Greater => widen,
                };
                self.reg(format!("{conv} {ft} {v} to {tt}"))
            }
            (Some(f), Ty::Char) => {
                let widen = if f.signed() { "sext" } else { "zext" };
                let wide = self.reg(format!("{widen} {ft} {v} to i128"));
                let high = self.reg(format!("icmp ugt i128 {wide}, {}", char::MAX as u32));
                // The surrogates, 0xD800 to 0xDFFF, are not characters.
                let from = self.reg(format!("sub i128 {wide}, {}", 0xD800));
                let half = self.reg(format!("icmp ult i128 {from}, {}", 0x800));
                let bad = self.reg(format!("or i1 {high}, {half}"));
                self.trap_if(&bad, Trap::Cast, loc);
                self.reg(format!("trunc i128 {wide} to i32"))
            }
            (Some(f), _) => {
                let conv = if f.signed() { "sitofp" } else { "uitofp" };
                self.reg(format!("{conv} {ft} {v} to {tt}"))
            }
            (None, Ty::Int(t)) => {
                let wide =
                    if from == Ty::F32 { self.reg(format!("fpext float {v} to double")) } else { v.into() };
                let whole = self.reg(format!("call double @llvm.trunc.f64(double {wide})"));
                // Both bounds are powers of two (or zero), so they are exact.
                // NaN fails both comparisons.
                let low = self.reg(format!("fcmp oge double {whole}, {}", float(t.min() as f64, Ty::F64)));
                let high =
                    self.reg(format!("fcmp olt double {whole}, {}", float((t.max() + 1) as f64, Ty::F64)));
                let good = self.reg(format!("and i1 {low}, {high}"));
                let bad = self.reg(format!("xor i1 {good}, true"));
                self.trap_if(&bad, Trap::Cast, loc);
                let conv = if t.signed() { "fptosi" } else { "fptoui" };
                self.reg(format!("{conv} double {whole} to {tt}"))
            }
            (None, _) => {
                let conv = if to == Ty::F64 { "fpext" } else { "fptrunc" };
                self.reg(format!("{conv} {ft} {v} to {tt}"))
            }
        }
    }

    // ---- Glue ----

    fn write_glue(&mut self, kind: Glue, t: Ty) {
        let name = self.glue_name(kind, t);
        let ty = self.ty(t);
        match kind {
            Glue::Retain => {
                self.begin(&format!("internal fastcc void {name}({ty} %v)"));
                self.retain("%v", t);
                line!(self, "  ret void\n}}");
            }
            Glue::Release => {
                self.begin(&format!("internal fastcc void {name}({ty} %v)"));
                self.release("%v", t);
                line!(self, "  ret void\n}}");
            }
            // Called from C, so these use its calling convention.
            Glue::RetainAt | Glue::ReleaseAt => {
                self.begin(&format!("internal void {name}(ptr %p)"));
                let v = self.reg(format!("load {ty}, ptr %p"));
                let part = if kind == Glue::RetainAt { Glue::Retain } else { Glue::Release };
                self.glue(part, t, &format!("{ty} {v}"));
                line!(self, "  ret void\n}}");
            }
            Glue::Show => self.write_show(&name, t),
            Glue::Equal => self.write_equal(&name, t),
            Glue::ToJson => self.write_json(&name, t),
            Glue::FromJson | Glue::FromJsonAt => self.write_from_json(kind, &name, t),
            Glue::Own | Glue::Room => {
                let a = self.inner(t);
                self.begin(&format!("internal fastcc ptr {name}(ptr %slot)"));
                let list = self.reg("load ptr, ptr %slot");
                let n = self.reg(format!("load i64, ptr {list}{HEADER}"));
                let mut ok = self.reg(format!("icmp eq i64 {n}, 1"));
                if kind == Glue::Room {
                    let (len, cap) = (self.len(&list), self.header(&list, 16, "i64"));
                    let room = self.reg(format!("icmp slt i64 {len}, {cap}"));
                    ok = self.reg(format!("and i1 {ok}, {room}"));
                }
                self.branch(&ok, "yes", "no");
                line!(self, "yes:\n  ret ptr {list}");
                self.start("no");
                let extra = if kind == Glue::Room { "1" } else { "0" };
                let (size, keep, drop) =
                    (self.size(a), self.callback(Glue::RetainAt, a), self.callback(Glue::ReleaseAt, a));
                let args =
                    [("ptr", &list[..]), ("i64", extra), ("i64", &size), ("ptr", &keep), ("ptr", &drop)];
                let new = self.rt("list_own", "ptr", &args);
                line!(self, "  store ptr {new}, ptr %slot\n  ret ptr {new}\n}}");
            }
            Glue::Find | Glue::Place | Glue::Create | Glue::Remove => self.write_map(kind, &name, t),
        }
    }

    fn retain(&mut self, v: &str, t: Ty) {
        match t {
            Ty::Opt(_) => self.if_some(v, t, |g, v, a| {
                let arg = format!("{} {v}", g.ty(a));
                g.glue(Glue::Retain, a, &arg);
            }),
            Ty::Struct(i) => self.heap_fields(v, i, Glue::Retain),
            _ => line!(self, "  call fastcc void @inc(ptr {v})"),
        }
    }

    fn release(&mut self, v: &str, t: Ty) {
        match t {
            Ty::Opt(_) => {
                return self.if_some(v, t, |g, v, a| {
                    let arg = format!("{} {v}", g.ty(a));
                    g.glue(Glue::Release, a, &arg);
                })
            }
            Ty::Struct(i) => return self.heap_fields(v, i, Glue::Release),
            _ => {}
        }
        let dead = self.reg(format!("call fastcc i1 @dec(ptr {v})"));
        self.branch(&dead, "dead", "end");
        self.start("dead");
        match t {
            Ty::List(_) if self.p.optimized => {
                let a = self.inner(t);
                if self.is_heap(a) {
                    let n = self.len(v);
                    let ty = self.ty(a);
                    self.each(&n, |g, i| {
                        let e = g.element(v, a, i);
                        let x = g.reg(format!("load {ty}, ptr {e}{}", g.element_tag(a)));
                        g.glue(Glue::Release, a, &format!("{ty} {x}"));
                    });
                }
                let size = self.size(a);
                line!(self, "  call fastcc void @free_list(ptr {v}, i64 {size})");
            }
            Ty::Str => {
                self.rt("list_free", "void", &[("ptr", v), ("i64", "1"), ("ptr", "null")]);
            }
            Ty::Json => {
                self.rt("json_free", "void", &[("ptr", v)]);
            }
            Ty::List(_) => {
                let a = self.inner(t);
                let (size, drop) = (self.size(a), self.callback(Glue::ReleaseAt, a));
                self.rt("list_free", "void", &[("ptr", v), ("i64", &size), ("ptr", &drop)]);
            }
            _ => {
                let (k, x) = self.key_val(t);
                let (kind, size) = (self.key_kind(k).to_string(), self.size(x));
                let (dk, dx) = (self.callback(Glue::ReleaseAt, k), self.callback(Glue::ReleaseAt, x));
                self.rt(
                    "map_free",
                    "void",
                    &[("ptr", v), ("i64", &kind), ("i64", &size), ("ptr", &dk), ("ptr", &dx)],
                );
            }
        }
        self.jump("end");
        self.start("end");
    }

    fn heap_fields(&mut self, v: &str, s: u32, kind: Glue) {
        let p = self.p;
        for (i, f) in p.structs[s as usize].fields.iter().enumerate() {
            if !self.is_heap(f.1) {
                continue;
            }
            let x = self.part(v, Ty::Struct(s), i as u32);
            self.glue(kind, f.1, &format!("{} {x}", self.ty(f.1)));
        }
    }

    /// Runs `then` with the value inside an optional, if there is one.
    fn if_some(&mut self, v: &str, t: Ty, then: impl FnOnce(&mut Self, &str, Ty)) {
        let is = self.part(v, t, 0);
        let (yes, end) = (self.new_label(), self.new_label());
        self.branch(&is, &yes, &end);
        self.start(&yes);
        let x = self.part(v, t, 1);
        then(self, &x, self.inner(t));
        self.jump(&end);
        self.start(&end);
    }

    /// Prints a value; `quote` is an `i32` that puts quotes around text.
    fn show(&mut self, t: Ty, v: &str, quote: &str) {
        let wide =
            |g: &mut Self, how: &str, from: String, to: &str| g.reg(format!("{how} {from} {v} to {to}"));
        match t {
            Ty::Int(i) => {
                let (name, ext) = if i.signed() { ("print_i64", "sext") } else { ("print_u64", "zext") };
                let w = if i.bits() == 64 { v.to_string() } else { wide(self, ext, self.ty(t), "i64") };
                self.rt(name, "void", &[("i64", &w)]);
            }
            Ty::F32 => drop(self.rt("print_f32", "void", &[("float", v)])),
            Ty::F64 => drop(self.rt("print_f64", "void", &[("double", v)])),
            Ty::Bool => {
                let w = wide(self, "zext", "i1".into(), "i32");
                self.rt("print_bool", "void", &[("i32", &w)]);
            }
            Ty::Char => drop(self.rt("print_char", "void", &[("i32", v), ("i32", quote)])),
            Ty::Str => drop(self.rt("print_str", "void", &[("ptr", v), ("i32", quote)])),
            Ty::Json => drop(self.rt("print_json", "void", &[("ptr", v), ("i32", quote)])),
            _ => {
                let ty = self.ty(t);
                self.glue(Glue::Show, t, &format!("{ty} {v}, i32 {quote}"));
            }
        }
    }

    /// Writes constant text.
    fn put(&mut self, text: &str) {
        // At most 8 bytes, stored as one integer.
        let mut word = [0u8; 8];
        word[..text.len()].copy_from_slice(text.as_bytes());
        line!(self, "  store i64 {}, ptr @word", i64::from_ne_bytes(word));
        self.rt("put", "void", &[("ptr", "@word"), ("i64", &text.len().to_string())]);
    }

    fn write_show(&mut self, name: &str, t: Ty) {
        self.begin(&format!("internal fastcc void {name}({} %v, i32 %quote)", self.ty(t)));
        let separate = |g: &mut Self, first: &str| {
            let (more, go) = (g.new_label(), g.new_label());
            g.branch(first, &go, &more);
            g.start(&more);
            g.put(", ");
            g.jump(&go);
            g.start(&go);
        };
        match t {
            Ty::Opt(_) => {
                let a = self.inner(t);
                let is = self.part("%v", t, 0);
                self.branch(&is, "some", "none");
                self.start("none");
                self.put("none");
                line!(self, "  ret void");
                self.start("some");
                if !is_nothing(a) {
                    let x = self.part("%v", t, 1);
                    self.show(a, &x, "%quote");
                }
            }
            Ty::List(_) => {
                let a = self.inner(t);
                self.put("[");
                let n = self.len("%v");
                self.each(&n, |g, i| {
                    let first = g.reg(format!("icmp eq i64 {i}, 0"));
                    separate(g, &first);
                    let e = g.element("%v", a, i);
                    let x = g.load(&e, a);
                    g.show(a, &x, "1");
                });
                self.put("]");
            }
            Ty::Map(_) => {
                let (k, x) = self.key_val(t);
                let n = self.len("%v");
                let empty = self.reg(format!("icmp eq i64 {n}, 0"));
                self.branch(&empty, "nothing", "something");
                self.start("nothing");
                self.put("[:]");
                line!(self, "  ret void");
                self.start("something");
                self.put("[");
                // Removed entries are skipped, so the first is not always 0.
                let used = self.header("%v", 16, "i64");
                let seen = self.reg("alloca i1");
                line!(self, "  store i1 true, ptr {seen}");
                self.each(&used, |g, i| {
                    let live = g.is_live("%v", i);
                    let (yes, no) = (g.new_label(), g.new_label());
                    g.branch(&live, &yes, &no);
                    g.start(&yes);
                    let first = g.reg(format!("load i1, ptr {seen}"));
                    separate(g, &first);
                    line!(g, "  store i1 false, ptr {seen}");
                    let e = g.entry("%v", MAP_KEYS, k, i);
                    let key = g.load(&e, k);
                    g.show(k, &key, "1");
                    g.put(": ");
                    let e = g.entry("%v", MAP_VALS, x, i);
                    let val = g.load(&e, x);
                    g.show(x, &val, "1");
                    g.jump(&no);
                    g.start(&no);
                });
                self.put("]");
            }
            Ty::Struct(s) => {
                let p = self.p;
                let def = &p.structs[s as usize];
                self.rt(
                    "put",
                    "void",
                    &[("ptr", &format!("@name{s}")), ("i64", &def.name.len().to_string())],
                );
                self.put("(");
                for (i, f) in def.fields.iter().enumerate() {
                    if i > 0 {
                        self.put(", ");
                    }
                    let text = format!("getelementptr (i8, ptr @field{s}.{i}, i64 24)");
                    self.rt("put", "void", &[("ptr", &text), ("i64", &f.0.len().to_string())]);
                    self.put(": ");
                    let x = self.part("%v", t, i as u32);
                    self.show(f.1, &x, "1");
                }
                self.put(")");
            }
            _ => unreachable!(),
        }
        line!(self, "  ret void\n}}");
    }

    fn write_equal(&mut self, name: &str, t: Ty) {
        let ty = self.ty(t);
        self.begin(&format!("internal fastcc i1 {name}({ty} %a, {ty} %b)"));
        // Goes on if `same`, else returns false.
        let require = |g: &mut Self, same: &str| {
            let ok = g.new_label();
            g.branch(same, &ok, "differ");
            g.start(&ok);
        };
        match t {
            Ty::Opt(_) => {
                let (a, b) = (self.part("%a", t, 0), self.part("%b", t, 0));
                let same = self.reg(format!("icmp eq i1 {a}, {b}"));
                require(self, &same);
                let inner = self.inner(t);
                if !is_nothing(inner) {
                    self.branch(&a, "both", "same");
                    self.start("both");
                    let (x, y) = (self.part("%a", t, 1), self.part("%b", t, 1));
                    let same = self.equal(inner, &x, &y);
                    require(self, &same);
                }
            }
            Ty::Struct(s) => {
                let p = self.p;
                for (i, f) in p.structs[s as usize].fields.iter().enumerate() {
                    let (x, y) = (self.part("%a", t, i as u32), self.part("%b", t, i as u32));
                    let same = self.equal(f.1, &x, &y);
                    require(self, &same);
                }
            }
            _ => {
                let (n, m) = (self.len("%a"), self.len("%b"));
                let same = self.reg(format!("icmp eq i64 {n}, {m}"));
                require(self, &same);
                if let Ty::List(_) = t {
                    let e = self.inner(t);
                    self.each(&n, |g, i| {
                        let (p, q) = (g.element("%a", e, i), g.element("%b", e, i));
                        let (x, y) = (g.load(&p, e), g.load(&q, e));
                        let same = g.equal(e, &x, &y);
                        require(g, &same);
                    });
                } else {
                    let (k, v) = self.key_val(t);
                    let used = self.header("%a", 16, "i64");
                    self.each(&used, |g, i| {
                        let live = g.is_live("%a", i);
                        let (yes, no) = (g.new_label(), g.new_label());
                        g.branch(&live, &yes, &no);
                        g.start(&yes);
                        let e = g.entry("%a", MAP_KEYS, k, i);
                        let key = g.load(&e, k);
                        let other = g.glue(Glue::Find, t, &format!("ptr %b, {} {key}", g.ty(k)));
                        let found = g.reg(format!("icmp ne ptr {other}, null"));
                        require(g, &found);
                        let e = g.entry("%a", MAP_VALS, v, i);
                        let (x, y) = (g.load(&e, v), g.load(&other, v));
                        let same = g.equal(v, &x, &y);
                        require(g, &same);
                        g.jump(&no);
                        g.start(&no);
                    });
                }
            }
        }
        self.jump("same");
        line!(self, "same:\n  ret i1 true\ndiffer:\n  ret i1 false\n}}");
    }

    /// A new json value from a borrowed value.
    fn json_of(&mut self, t: Ty, v: &str) -> String {
        match t {
            Ty::Int(i) if i.bits() < 64 || i.signed() => {
                let how = if i.signed() { "sext" } else { "zext" };
                let w = if i.bits() == 64 {
                    v.into()
                } else {
                    self.reg(format!("{how} {} {v} to i64", self.ty(t)))
                };
                self.rt("json_i64", "ptr", &[("i64", &w)])
            }
            Ty::F32 => {
                let w = self.reg(format!("fpext float {v} to double"));
                self.rt("json_f64", "ptr", &[("double", &w)])
            }
            Ty::F64 => self.rt("json_f64", "ptr", &[("double", v)]),
            Ty::Bool => {
                let w = self.reg(format!("zext i1 {v} to i32"));
                self.rt("json_bool", "ptr", &[("i32", &w)])
            }
            Ty::Str => {
                line!(self, "  call fastcc void @inc(ptr {v})");
                self.rt("json_str", "ptr", &[("ptr", v)])
            }
            Ty::Json => {
                line!(self, "  call fastcc void @inc(ptr {v})");
                v.into()
            }
            _ => {
                let ty = self.ty(t);
                self.glue(Glue::ToJson, t, &format!("{ty} {v}"))
            }
        }
    }

    /// A new value of type `t` from a json value. `at` is what the messages
    /// of the runtime need.
    fn value_of(&mut self, t: Ty, v: &str, at: &[(&str, String); 4]) -> String {
        let call = |g: &mut Self, name: &str, ret: &str, args: &[(&str, &str)]| {
            let mut all = vec![("ptr", v)];
            all.extend(args);
            all.extend(at.iter().map(|a| (a.0, &a.1[..])));
            g.rt(name, ret, &all)
        };
        match t {
            Ty::Int(_) if t == I64 => call(self, "json_to_i64", "i64", &[]),
            Ty::Int(i) => {
                let (low, high) = (i.min().to_string(), i.max().min(i64::MAX.into()).to_string());
                let w = call(self, "json_to_int", "i64", &[("i64", &low), ("i64", &high)]);
                match i.bits() {
                    64 => w,
                    _ => self.reg(format!("trunc i64 {w} to {}", self.ty(t))),
                }
            }
            Ty::F64 => call(self, "json_to_f64", "double", &[]),
            Ty::F32 => {
                let w = call(self, "json_to_f64", "double", &[]);
                self.reg(format!("fptrunc double {w} to float"))
            }
            Ty::Bool => {
                let w = call(self, "json_to_bool", "i32", &[]);
                self.reg(format!("icmp ne i32 {w}, 0"))
            }
            Ty::Str => call(self, "json_to_str", "ptr", &[]),
            Ty::Json => {
                line!(self, "  call fastcc void @inc(ptr {v})");
                v.into()
            }
            Ty::List(_) | Ty::Map(_) => {
                let (name, a) = match t {
                    Ty::List(_) => ("json_to_list", self.inner(t)),
                    _ => ("json_to_map", self.key_val(t).1),
                };
                let (size, from) = (self.size(a), self.glue_name(Glue::FromJsonAt, a));
                call(self, name, "ptr", &[("i64", &size), ("ptr", &from)])
            }
            _ => {
                let at: Vec<String> = at.iter().map(|a| format!("{} {}", a.0, a.1)).collect();
                self.glue(Glue::FromJson, t, &format!("ptr {v}, {}", at.join(", ")))
            }
        }
    }

    fn write_from_json(&mut self, kind: Glue, name: &str, t: Ty) {
        let ty = self.ty(t);
        let at = [("ptr", "%what"), ("ptr", "%file"), ("i32", "%line"), ("i32", "%col")];
        let at = at.map(|a| (a.0, a.1.to_string()));
        let last = "ptr %what, ptr %file, i32 %line, i32 %col";
        if kind == Glue::FromJsonAt {
            // Called from C, so this uses its calling convention.
            self.begin(&format!("internal void {name}(ptr %v, ptr %out, {last})"));
            let x = self.value_of(t, "%v", &at);
            line!(self, "  store {ty} {x}, ptr %out\n  ret void\n}}");
            return;
        }
        // An optional: null is none.
        self.begin(&format!("internal fastcc {ty} {name}(ptr %v, {last})"));
        let tag = self.header("%v", 24, "i32");
        let is = self.reg(format!("icmp ne i32 {tag}, 0"));
        self.branch(&is, "some", "none");
        line!(self, "none:\n  ret {ty} {}", self.zero(t));
        self.start("some");
        let x = self.value_of(self.inner(t), "%v", &at);
        let r = self.pair("true", &x, self.inner(t));
        line!(self, "  ret {ty} {r}\n}}");
    }

    fn write_json(&mut self, name: &str, t: Ty) {
        self.begin(&format!("internal fastcc ptr {name}({} %v)", self.ty(t)));
        let j = match t {
            // Larger than any signed integer: the nearest float.
            Ty::Int(_) => {
                let small = self.reg("icmp sge i64 %v, 0");
                self.branch(&small, "small", "large");
                self.start("small");
                let j = self.rt("json_i64", "ptr", &[("i64", "%v")]);
                line!(self, "  ret ptr {j}");
                self.start("large");
                let f = self.reg("uitofp i64 %v to double");
                self.rt("json_f64", "ptr", &[("double", &f)])
            }
            Ty::Char => {
                self.rt("fmt_begin", "void", &[]);
                self.rt("print_char", "void", &[("i32", "%v"), ("i32", "0")]);
                let s = self.rt("fmt_end", "ptr", &[]);
                self.rt("json_str", "ptr", &[("ptr", &s)])
            }
            Ty::Opt(_) => {
                let is = self.part("%v", t, 0);
                self.branch(&is, "some", "none");
                line!(self, "none:\n  ret ptr @flash_rt_null");
                self.start("some");
                let (x, a) = (self.part("%v", t, 1), self.inner(t));
                self.json_of(a, &x)
            }
            Ty::List(_) => {
                let (j, n, a) = (self.rt("json_list", "ptr", &[]), self.len("%v"), self.inner(t));
                self.each(&n, |g, i| {
                    let e = g.element("%v", a, i);
                    let x = g.load(&e, a);
                    let x = g.json_of(a, &x);
                    g.rt("json_put", "void", &[("ptr", &j), ("ptr", "null"), ("ptr", &x)]);
                });
                j
            }
            Ty::Map(_) => {
                let (j, used, v) =
                    (self.rt("json_obj", "ptr", &[]), self.header("%v", 16, "i64"), self.key_val(t).1);
                self.each(&used, |g, i| {
                    let live = g.is_live("%v", i);
                    let (yes, no) = (g.new_label(), g.new_label());
                    g.branch(&live, &yes, &no);
                    g.start(&yes);
                    let e = g.entry("%v", MAP_KEYS, Ty::Str, i);
                    let key = g.load(&e, Ty::Str);
                    line!(g, "  call fastcc void @inc(ptr {key})");
                    let e = g.entry("%v", MAP_VALS, v, i);
                    let x = g.load(&e, v);
                    let x = g.json_of(v, &x);
                    g.rt("json_put", "void", &[("ptr", &j), ("ptr", &key), ("ptr", &x)]);
                    g.jump(&no);
                    g.start(&no);
                });
                j
            }
            Ty::Struct(s) => {
                let j = self.rt("json_obj", "ptr", &[]);
                let p = self.p;
                for (i, f) in p.structs[s as usize].fields.iter().enumerate() {
                    let x = self.part("%v", t, i as u32);
                    let x = self.json_of(f.1, &x);
                    self.rt(
                        "json_put",
                        "void",
                        &[("ptr", &j), ("ptr", &format!("@field{s}.{i}")), ("ptr", &x)],
                    );
                }
                j
            }
            _ => unreachable!(),
        };
        line!(self, "  ret ptr {j}\n}}");
    }

    fn write_map(&mut self, kind: Glue, name: &str, t: Ty) {
        let (k, v) = self.key_val(t);
        let (kt, key_kind, size) = (self.ty(k), self.key_kind(k).to_string(), self.size(v));
        let ret = if kind == Glue::Remove { "i1" } else { "ptr" };
        self.begin(&format!("internal fastcc {ret} {name}(ptr %m, {kt} %k)"));
        line!(self, "  %key = alloca {kt}\n  store {kt} %k, ptr %key");
        let own = |g: &mut Self, map: &str| {
            let (kk, kv) = (g.callback(Glue::RetainAt, k), g.callback(Glue::RetainAt, v));
            let args = [("ptr", map), ("i64", &key_kind[..]), ("i64", &size), ("ptr", &kk), ("ptr", &kv)];
            let m = g.rt("map_own", "ptr", &args);
            line!(g, "  store ptr {m}, ptr %m");
            m
        };
        let find = |g: &mut Self, m: &str| {
            let e = g.rt("map_find", "i64", &[("ptr", m), ("ptr", "%key"), ("i64", &key_kind)]);
            let found = g.reg(format!("icmp sge i64 {e}, 0"));
            g.branch(&found, "found", "missing");
            e
        };
        match kind {
            Glue::Find => {
                let e = find(self, "%m");
                line!(self, "missing:\n  ret ptr null");
                self.start("found");
                let p = self.entry("%m", MAP_VALS, v, &e);
                line!(self, "  ret ptr {p}\n}}");
            }
            Glue::Place | Glue::Create => {
                let m = self.reg("load ptr, ptr %m");
                let m = own(self, &m);
                let e = find(self, &m);
                self.start("missing");
                if kind == Glue::Create {
                    if k == Ty::Str {
                        line!(self, "  call fastcc void @inc(ptr %k)");
                    }
                    let e = self.rt("map_add", "i64", &[("ptr", &m), ("ptr", "%key"), ("i64", &key_kind)]);
                    let p = self.entry(&m, MAP_VALS, v, &e);
                    line!(
                        self,
                        "  store {} {}, ptr {p}{}\n  ret ptr {p}",
                        self.ty(v),
                        self.zero(v),
                        self.element_tag(v)
                    );
                } else {
                    line!(self, "  ret ptr null");
                }
                self.start("found");
                let p = self.entry(&m, MAP_VALS, v, &e);
                line!(self, "  ret ptr {p}\n}}");
            }
            _ => {
                let m = self.reg("load ptr, ptr %m");
                find(self, &m);
                line!(self, "missing:\n  ret i1 false");
                self.start("found");
                let m = own(self, &m);
                let (dk, dv) = (self.callback(Glue::ReleaseAt, k), self.callback(Glue::ReleaseAt, v));
                let args = [
                    ("ptr", &m[..]),
                    ("ptr", "%key"),
                    ("i64", &key_kind),
                    ("i64", &size),
                    ("ptr", &dk),
                    ("ptr", &dv),
                ];
                self.rt("map_remove", "i32", &args);
                line!(self, "  ret i1 true\n}}");
            }
        }
    }
}

/// Reachable blocks, each after all blocks that dominate it.
fn block_order(f: &Func) -> Vec<u32> {
    let mut order = Vec::new();
    let mut seen = vec![false; f.blocks.len()];
    let mut work = vec![(0, false)];
    while let Some((b, done)) = work.pop() {
        if done {
            order.push(b);
            continue;
        }
        if std::mem::replace(&mut seen[b as usize], true) {
            continue;
        }
        work.push((b, true));
        match f.blocks[b as usize].term {
            Term::Br(t) => work.push((t, false)),
            Term::CondBr(_, t, e) => work.extend([(t, false), (e, false)]),
            Term::Ret(_) | Term::Unreachable => {}
        }
    }
    order.reverse();
    order
}

fn escape(s: &str) -> String {
    let mut text = String::new();
    for b in s.bytes() {
        if (b' '..=b'~').contains(&b) && b != b'"' && b != b'\\' {
            text.push(b as char);
        } else {
            let _ = write!(text, "\\{b:02X}");
        }
    }
    text
}

fn tmp(v: Val) -> Option<Tmp> {
    if let Val::Tmp(t) = v {
        Some(t)
    } else {
        None
    }
}
