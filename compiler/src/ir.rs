//! FIR, the typed intermediate representation.
//!
//! A function is a graph of basic blocks. Temporaries are assigned once
//! (SSA); variables are typed memory slots, which the backend promotes to
//! registers. Every operation that can fail carries its source position.
//! FIR knows nothing about LLVM.
//!
//! Reference counts are explicit. An operation that produces a heap value
//! gives the caller one count, unless it is marked *borrowed*. `Retain` and
//! `Release` on types without heap parts are removed before the backend.

use crate::ast::BinOp;
use crate::types::{Comp, Ty};

pub type Tmp = u32;
pub type BlockId = u32;
pub type LocalId = u32;

/// Line and column, for runtime failure messages.
pub type Loc = (u32, u32);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Val {
    Tmp(Tmp),
    Int(i128),
    Float(f64),
    Bool(bool),
    Char(char),
    /// Index into `Program::strings`.
    Str(u32),
    /// The zero value of its type: 0, false, empty or none.
    Zero,
    Unit,
}

/// One step from a variable to a part of its value.
#[derive(Clone, Copy, Debug)]
pub enum Proj {
    Field(u32),
    Index(Val, Loc),
    /// The same for a list that is known to have one owner.
    Unique(Val, Loc),
    /// A map entry. With `create`, a missing key is added with a zero value.
    Key {
        key: Val,
        create: bool,
        loc: Loc,
    },
    JsonKey(Val, Loc),
    JsonAt(Val, Loc),
}

/// What a runtime function returns.
#[derive(Clone, Copy, Debug)]
pub enum RtRet {
    Void,
    Val(Ty),
    /// A null pointer means none. The type is the whole optional.
    OptPtr(Ty),
    /// A negative number means none.
    OptIndex(Ty),
}

#[derive(Debug)]
pub enum Arg {
    Val(Ty, Val),
    /// The address of a variable, for a `mut` parameter.
    Ref(Val),
}

#[derive(Debug)]
pub enum Op {
    /// Reads a variable (borrowed).
    Load {
        local: LocalId,
        ty: Ty,
    },
    Store {
        local: LocalId,
        ty: Ty,
        val: Val,
    },
    /// The address of a part of a variable. Lists and maps on the way are
    /// made unique first. Valid until the variable is used again.
    /// Each step carries the type of the value it is applied to.
    Addr {
        local: LocalId,
        path: Vec<(Proj, Ty)>,
    },
    /// Makes the list in a variable unique, or its row with this number, if
    /// there is one; then the list must be unique already.
    Own {
        local: LocalId,
        ty: Ty,
        row: Option<(Val, Ty)>,
        /// Other lists in variables that are read afterwards; they keep their
        /// lengths, which LLVM cannot know.
        others: Vec<LocalId>,
        /// For `Func::apart`.
        scope: u32,
    },
    LoadAt {
        ptr: Val,
        ty: Ty,
    },
    StoreAt {
        ptr: Val,
        ty: Ty,
        val: Val,
    },
    Retain {
        ty: Ty,
        val: Val,
    },
    Release {
        ty: Ty,
        val: Val,
    },

    /// `+ - * / %`, wrapping and bit operators. All but the wrapping and bit
    /// operators stop the program on integer overflow or a zero divisor.
    /// `+` on `str` makes a new string.
    Bin {
        op: BinOp,
        ty: Ty,
        l: Val,
        r: Val,
        loc: Loc,
    },
    Cmp {
        op: BinOp,
        ty: Ty,
        l: Val,
        r: Val,
    },
    Neg {
        ty: Ty,
        val: Val,
        loc: Loc,
    },
    Not(Val),
    BitNot {
        ty: Ty,
        val: Val,
    },
    /// Stops the program if the value does not fit in `to`.
    Cast {
        from: Ty,
        to: Ty,
        val: Val,
        loc: Loc,
    },
    Call {
        func: u32,
        args: Vec<Arg>,
        ret: Ty,
    },
    Rt {
        name: &'static str,
        args: Vec<(Ty, Val)>,
        ret: RtRet,
        loc: Option<Loc>,
    },

    /// Structs. `New` takes over the values; `Field` borrows.
    New {
        ty: Ty,
        vals: Vec<Val>,
    },
    Field {
        ty: Ty,
        val: Val,
        index: u32,
    },

    /// Optionals. `Some` takes over the value; `Get` borrows. A json value
    /// counts as an optional that is none if it is null.
    Some {
        ty: Ty,
        val: Val,
    },
    IsSome {
        ty: Ty,
        val: Val,
    },
    Get {
        ty: Ty,
        val: Val,
    },
    /// Parses text into a number; the result is an optional. `part` is the
    /// start and end of a line of the text, which then is the number.
    Parse {
        to: Ty,
        ty: Ty,
        val: Val,
        part: Option<(Val, Val)>,
    },

    /// The length of a `str`, list or map.
    Len(Val),
    /// Takes over the values.
    List {
        ty: Ty,
        vals: Vec<Val>,
    },
    /// Borrowed. Checks the index if there is a position.
    Index {
        ty: Ty,
        val: Val,
        index: Val,
        loc: Option<Loc>,
    },
    Slice {
        ty: Ty,
        val: Val,
        lo: Val,
        hi: Option<Val>,
        loc: Loc,
    },
    /// Takes over the value. `ty` is a list or json.
    Push {
        ptr: Val,
        ty: Ty,
        val: Val,
        loc: Loc,
    },
    Pop {
        ptr: Val,
        ty: Ty,
        loc: Loc,
    },
    /// Appends to the string at `ptr`.
    Append {
        ptr: Val,
        val: Val,
    },

    /// Borrowed.
    MapIndex {
        ty: Ty,
        val: Val,
        key: Val,
        loc: Loc,
    },
    /// Borrowed; `opt` is the type of the result.
    MapGet {
        ty: Ty,
        opt: Ty,
        val: Val,
        key: Val,
    },
    MapHas {
        ty: Ty,
        val: Val,
        key: Val,
    },
    MapRemove {
        ptr: Val,
        ty: Ty,
        key: Val,
    },
    /// Iteration over entry numbers; some entries are not live.
    MapUsed(Val),
    MapLive {
        val: Val,
        index: Val,
    },
    /// Borrowed.
    MapKey {
        ty: Ty,
        val: Val,
        index: Val,
    },
    MapVal {
        ty: Ty,
        val: Val,
        index: Val,
    },

    ToJson {
        from: Ty,
        val: Val,
    },
    /// A new value. Stops the program if the json value is of another kind;
    /// `what` is its source, for the message.
    FromJson {
        to: Ty,
        val: Val,
        what: Val,
        loc: Loc,
    },

    /// Writes to standard output, or to the text between `FmtBegin` and `FmtEnd`.
    Show {
        ty: Ty,
        val: Val,
        quote: bool,
    },
    PutText(u32),
    EndLine,
    FmtBegin,
    FmtEnd,
    Panic {
        msg: Val,
        loc: Loc,
    },
    PanicNone {
        loc: Loc,
    },
}

impl Op {
    /// Calls `f` for every operand. Every operation is named, so that a new one
    /// has to be thought about.
    pub fn each_val(&self, f: &mut dyn FnMut(Val)) {
        match self {
            Op::Load { .. }
            | Op::PutText(_)
            | Op::EndLine
            | Op::FmtBegin
            | Op::FmtEnd
            | Op::PanicNone { .. } => {}
            Op::Addr { path, .. } => {
                for (p, _) in path {
                    match p {
                        Proj::Field(_) => {}
                        Proj::Index(v, _) | Proj::Unique(v, _) | Proj::JsonKey(v, _) | Proj::JsonAt(v, _) => {
                            f(*v)
                        }
                        Proj::Key { key, .. } => f(*key),
                    }
                }
            }
            Op::Own { row, .. } => {
                if let Some((v, _)) = row {
                    f(*v);
                }
            }
            Op::LoadAt { ptr, .. } | Op::Pop { ptr, .. } => f(*ptr),
            Op::StoreAt { ptr, val, .. } | Op::Push { ptr, val, .. } | Op::Append { ptr, val } => {
                f(*ptr);
                f(*val);
            }
            Op::MapRemove { ptr, key, .. } => {
                f(*ptr);
                f(*key);
            }
            Op::Store { val, .. }
            | Op::Retain { val, .. }
            | Op::Release { val, .. }
            | Op::Neg { val, .. }
            | Op::Not(val)
            | Op::BitNot { val, .. }
            | Op::Cast { val, .. }
            | Op::Field { val, .. }
            | Op::Some { val, .. }
            | Op::IsSome { val, .. }
            | Op::Get { val, .. }
            | Op::Len(val)
            | Op::MapUsed(val)
            | Op::ToJson { val, .. }
            | Op::Show { val, .. }
            | Op::Panic { msg: val, .. } => f(*val),
            Op::Parse { val, part, .. } => {
                f(*val);
                if let Some((a, b)) = part {
                    f(*a);
                    f(*b);
                }
            }
            Op::Bin { l, r, .. } | Op::Cmp { l, r, .. } => {
                f(*l);
                f(*r);
            }
            Op::Call { args, .. } => args.iter().for_each(|a| {
                let (Arg::Val(_, v) | Arg::Ref(v)) = a;
                f(*v);
            }),
            Op::Rt { args, .. } => args.iter().for_each(|a| f(a.1)),
            Op::New { vals, .. } | Op::List { vals, .. } => vals.iter().for_each(|v| f(*v)),
            Op::Slice { val, lo, hi, .. } => {
                f(*val);
                f(*lo);
                hi.iter().for_each(|v| f(*v));
            }
            Op::Index { val, index: other, .. }
            | Op::MapIndex { val, key: other, .. }
            | Op::MapGet { val, key: other, .. }
            | Op::MapHas { val, key: other, .. }
            | Op::MapLive { val, index: other }
            | Op::MapKey { val, index: other, .. }
            | Op::MapVal { val, index: other, .. }
            | Op::FromJson { val, what: other, .. } => {
                f(*val);
                f(*other);
            }
        }
    }
}

#[derive(Debug)]
pub struct Inst {
    pub dst: Option<Tmp>,
    pub op: Op,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Term {
    Ret(Val),
    Br(BlockId),
    CondBr(Val, BlockId, BlockId),
    Unreachable,
}

#[derive(Debug)]
pub struct Block {
    pub insts: Vec<Inst>,
    pub term: Term,
}

#[derive(Debug)]
pub struct Func {
    pub name: String,
    /// The first locals are the parameters; true for `mut` ones, which are
    /// passed by address.
    pub params: Vec<bool>,
    pub locals: Vec<Ty>,
    pub ret: Ty,
    pub blocks: Vec<Block>,
    /// Results of integer operations that cannot overflow; see `ranges`.
    pub sure: std::collections::HashSet<Tmp>,
    /// Elements that share no memory: after `Op::Own` with this scope, those of
    /// its list and those of the other lists. True for the list itself. The
    /// keys are addresses, and values that were read.
    pub apart: std::collections::HashMap<Tmp, Vec<(u32, bool)>>,
    /// Not to be inlined: LLVM uses `apart` for loops in loops only if there is
    /// no other loop around them.
    pub separate: bool,
}

#[derive(Debug)]
pub struct Struct {
    pub name: String,
    pub fields: Vec<(String, Ty)>,
}

#[derive(Debug)]
pub struct Program {
    pub file: String,
    pub funcs: Vec<Func>,
    pub structs: Vec<Struct>,
    pub comps: Vec<Comp>,
    pub strings: Vec<String>,
    pub main: Option<u32>,
    pub tests: Vec<(String, u32)>,
    /// LLVM will optimize: write more code where that makes it faster.
    pub optimized: bool,
}
