//! Types and the inference table.

use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IntTy {
    I8,
    I16,
    I32,
    I64,
    U8,
    U16,
    U32,
    U64,
}

impl IntTy {
    pub fn bits(self) -> u32 {
        match self {
            IntTy::I8 | IntTy::U8 => 8,
            IntTy::I16 | IntTy::U16 => 16,
            IntTy::I32 | IntTy::U32 => 32,
            IntTy::I64 | IntTy::U64 => 64,
        }
    }
    pub fn signed(self) -> bool {
        matches!(self, IntTy::I8 | IntTy::I16 | IntTy::I32 | IntTy::I64)
    }
    pub fn min(self) -> i128 {
        if self.signed() {
            -(1 << (self.bits() - 1))
        } else {
            0
        }
    }
    pub fn max(self) -> i128 {
        (1 << (self.bits() - u32::from(self.signed()))) - 1
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Ty {
    Int(IntTy),
    F32,
    F64,
    Bool,
    Char,
    Str,
    /// Index into `ir::Program::structs`.
    Struct(u32),
    /// Compound types; the numbers index the list of `Comp`s.
    List(u32),
    Map(u32),
    Opt(u32),
    Json,
    /// The type of statements and of functions that return nothing.
    Unit,
    /// The type of code that never finishes, such as `ret`.
    Never,
    /// Produced after an error; compatible with everything.
    Error,
    /// An inference variable. None are left in a finished program.
    Var(u32),
}

/// The parts of a compound type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Comp {
    List(Ty),
    Map(Ty, Ty),
    Opt(Ty),
}

pub const I64: Ty = Ty::Int(IntTy::I64);

impl Ty {
    pub fn builtin(name: &str) -> Option<Ty> {
        Some(match name {
            "i8" => Ty::Int(IntTy::I8),
            "i16" => Ty::Int(IntTy::I16),
            "i32" => Ty::Int(IntTy::I32),
            "i64" => Ty::Int(IntTy::I64),
            "u8" => Ty::Int(IntTy::U8),
            "u16" => Ty::Int(IntTy::U16),
            "u32" => Ty::Int(IntTy::U32),
            "u64" => Ty::Int(IntTy::U64),
            "f32" => Ty::F32,
            "f64" => Ty::F64,
            "bool" => Ty::Bool,
            "char" => Ty::Char,
            "str" => Ty::Str,
            "json" => Ty::Json,
            _ => return None,
        })
    }
    pub fn is_int(self) -> bool {
        matches!(self, Ty::Int(_))
    }
    pub fn is_float(self) -> bool {
        matches!(self, Ty::F32 | Ty::F64)
    }
    pub fn is_numeric(self) -> bool {
        self.is_int() || self.is_float()
    }
}

/// What an unbound variable may still become.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Any,
    /// From an integer literal; defaults to `i64`.
    Int,
    /// From a float literal; defaults to `f64`.
    Float,
}

#[derive(Clone, Copy)]
enum Slot {
    /// With the number of variables that are bound to it.
    Free(Kind, u32),
    Bound(Ty),
}

#[derive(Default)]
pub struct Table {
    slots: Vec<Slot>,
    pub comps: Vec<Comp>,
    /// Compound types without variables exist once, so that equal types have
    /// equal numbers.
    known: HashMap<Comp, Ty>,
}

impl Table {
    pub fn fresh(&mut self, kind: Kind) -> Ty {
        self.slots.push(Slot::Free(kind, 1));
        Ty::Var(self.slots.len() as u32 - 1)
    }

    fn has_vars(&self, ty: Ty) -> bool {
        match self.get(ty) {
            Ty::Var(_) => true,
            t => self.parts(t).is_some_and(|c| match c {
                Comp::List(a) | Comp::Opt(a) => self.has_vars(a),
                Comp::Map(a, b) => self.has_vars(a) || self.has_vars(b),
            }),
        }
    }

    pub fn make(&mut self, c: Comp) -> Ty {
        let c = match c {
            Comp::List(a) => Comp::List(self.get(a)),
            Comp::Opt(a) => Comp::Opt(self.get(a)),
            Comp::Map(a, b) => Comp::Map(self.get(a), self.get(b)),
        };
        if let Some(&t) = self.known.get(&c) {
            return t;
        }
        let i = self.comps.len() as u32;
        self.comps.push(c);
        let (ty, open) = match c {
            Comp::List(a) => (Ty::List(i), self.has_vars(a)),
            Comp::Opt(a) => (Ty::Opt(i), self.has_vars(a)),
            Comp::Map(a, b) => (Ty::Map(i), self.has_vars(a) || self.has_vars(b)),
        };
        if !open {
            self.known.insert(c, ty);
        }
        ty
    }
    pub fn list(&mut self, elem: Ty) -> Ty {
        self.make(Comp::List(elem))
    }
    pub fn opt(&mut self, inner: Ty) -> Ty {
        self.make(Comp::Opt(inner))
    }

    pub fn parts(&self, ty: Ty) -> Option<Comp> {
        match self.get(ty) {
            Ty::List(i) | Ty::Map(i) | Ty::Opt(i) => Some(self.comps[i as usize]),
            _ => None,
        }
    }

    /// Follows bindings. The result is a `Var` only if it is still unbound.
    pub fn get(&self, mut ty: Ty) -> Ty {
        while let Ty::Var(v) = ty {
            match self.slots[v as usize] {
                Slot::Bound(t) => ty = t,
                Slot::Free(..) => break,
            }
        }
        ty
    }

    pub fn kind(&self, ty: Ty) -> Option<Kind> {
        match self.get(ty) {
            Ty::Var(v) => match self.slots[v as usize] {
                Slot::Free(k, _) => Some(k),
                Slot::Bound(_) => None,
            },
            _ => None,
        }
    }

    /// Is this known to be a floating-point type already?
    pub fn floaty(&self, ty: Ty) -> bool {
        self.get(ty).is_float() || self.kind(ty) == Some(Kind::Float)
    }

    fn contains(&self, ty: Ty, var: u32) -> bool {
        match self.get(ty) {
            Ty::Var(v) => v == var,
            t => self.parts(t).is_some_and(|c| match c {
                Comp::List(a) | Comp::Opt(a) => self.contains(a, var),
                Comp::Map(a, b) => self.contains(a, var) || self.contains(b, var),
            }),
        }
    }

    /// Makes two types equal; returns false if they cannot be.
    pub fn unify(&mut self, a: Ty, b: Ty) -> bool {
        let (a, b) = (self.get(a), self.get(b));
        if a == b {
            return true;
        }
        // An error spreads, so that one mistake is reported once.
        if a == Ty::Error || b == Ty::Error {
            for t in [a, b] {
                if let Ty::Var(v) = t {
                    self.slots[v as usize] = Slot::Bound(Ty::Error);
                }
            }
            return true;
        }
        let fits = |k: Kind, t: Ty| match k {
            Kind::Any => true,
            Kind::Int => t.is_int(),
            Kind::Float => t.is_float(),
        };
        match (a, b) {
            (Ty::Var(x), Ty::Var(y)) => {
                let (x, y) = (x as usize, y as usize);
                let (Slot::Free(kx, nx), Slot::Free(ky, ny)) = (self.slots[x], self.slots[y]) else {
                    unreachable!()
                };
                if kx != ky && kx != Kind::Any && ky != Kind::Any {
                    return false;
                }
                // The smaller group joins the larger, which keeps chains short.
                let (root, other) = if nx >= ny { (x, y) } else { (y, x) };
                self.slots[root] = Slot::Free(if kx == Kind::Any { ky } else { kx }, nx + ny);
                self.slots[other] = Slot::Bound(Ty::Var(root as u32));
                true
            }
            (Ty::Var(v), t) | (t, Ty::Var(v)) => {
                let ok = fits(self.kind(Ty::Var(v)).unwrap(), t) && !self.contains(t, v);
                if ok {
                    self.slots[v as usize] = Slot::Bound(t);
                }
                ok
            }
            _ => match (self.parts(a), self.parts(b)) {
                (Some(Comp::List(x)), Some(Comp::List(y))) | (Some(Comp::Opt(x)), Some(Comp::Opt(y))) => {
                    self.unify(x, y)
                }
                (Some(Comp::Map(k, v)), Some(Comp::Map(l, w))) => self.unify(k, l) && self.unify(v, w),
                _ => false,
            },
        }
    }

    /// Resolves literal variables to `i64`/`f64`, also inside compound types.
    pub fn settle(&mut self, ty: Ty) -> Ty {
        let t = self.get(ty);
        match self.kind(t) {
            Some(Kind::Int) => {
                self.unify(t, I64);
                return I64;
            }
            Some(Kind::Float) => {
                self.unify(t, Ty::F64);
                return Ty::F64;
            }
            _ => {}
        }
        match self.parts(t) {
            None => t,
            Some(c) => {
                let c = match c {
                    Comp::List(a) => Comp::List(self.settle(a)),
                    Comp::Opt(a) => Comp::Opt(self.settle(a)),
                    Comp::Map(a, b) => Comp::Map(self.settle(a), self.settle(b)),
                };
                self.make(c)
            }
        }
    }

    /// Decides what is still open inside compound types. No such value is
    /// used, as in `xs.each(x => none)`, so any type will do.
    pub fn close(&mut self) {
        for i in 0..self.comps.len() {
            let (a, b) = match self.comps[i] {
                Comp::List(a) | Comp::Opt(a) => (a, a),
                Comp::Map(a, b) => (a, b),
            };
            for t in [a, b] {
                let t = self.settle(t);
                if self.kind(t).is_some() {
                    self.unify(t, Ty::Bool);
                }
            }
        }
    }

    /// Is some part of the type still undecided (not just a literal)?
    pub fn is_open(&mut self, ty: Ty) -> bool {
        let t = self.settle(ty);
        self.has_vars(t)
    }
}
