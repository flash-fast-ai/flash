//! Finds integer operations that cannot overflow, so that they need no check.
//!
//! A check that never fails costs little by itself, but it keeps LLVM from
//! reordering a loop. Every integer gets a range: from its type, from
//! lengths, from conditions such as `if n > 1000 => ret`, and from how often
//! a loop can run. Ranges go from calls to functions and back. Nothing is
//! assumed: where the range is not known, the check stays.
//! See `docs/adr/0011-less-work.md`.

use crate::ast::BinOp;
use crate::ir::*;
use crate::types::{IntTy, Ty};
use crate::unique::{loops, Loop};
use std::collections::{HashMap, HashSet};

/// No list or text has more elements: an address has 47 bits.
pub const MAX_LEN: i128 = 1 << 47;

/// Both ends belong to it. `lo > hi` if there is no value.
type Range = (i128, i128);
const NOTHING: Range = (i128::MAX, i128::MIN);
const ANY: Range = (i128::MIN / 4, i128::MAX / 4);

fn all(t: Ty) -> Range {
    if let Ty::Int(i) = t {
        (i.min(), i.max())
    } else {
        ANY
    }
}
fn join(a: Range, b: Range) -> Range {
    (a.0.min(b.0), a.1.max(b.1))
}
fn meet(a: Range, b: Range) -> Range {
    (a.0.max(b.0), a.1.min(b.1))
}
fn as_tmp(v: Val) -> Option<Tmp> {
    if let Val::Tmp(t) = v {
        Some(t)
    } else {
        None
    }
}

/// What the functions tell each other.
#[derive(Clone, PartialEq)]
struct Calls {
    params: Vec<Vec<Range>>,
    results: Vec<Range>,
    called: Vec<bool>,
}

/// Fills in `Func::sure`.
pub fn prove(p: &mut Program) {
    p.funcs.iter_mut().for_each(straighten);
    let mut calls = Calls {
        params: p.funcs.iter().map(|f| vec![NOTHING; f.params.len()]).collect(),
        results: vec![NOTHING; p.funcs.len()],
        called: vec![false; p.funcs.len()],
    };
    for r in p.main.into_iter().chain(p.tests.iter().map(|t| t.1)) {
        calls.called[r as usize] = true;
    }
    let mut sure = vec![HashSet::new(); p.funcs.len()];
    for round in 0.. {
        let before = calls.clone();
        for (i, f) in p.funcs.iter().enumerate() {
            if calls.called[i] {
                sure[i] = Function::new(f, i, &calls).run(i, &mut calls);
            }
        }
        if calls == before {
            break;
        }
        // What still grows after some rounds may be anything.
        if round > 3 {
            for (i, f) in p.funcs.iter().enumerate() {
                for (k, r) in calls.params[i].iter_mut().enumerate() {
                    if *r != before.params[i][k] {
                        *r = all(f.locals[k]);
                    }
                }
                if calls.results[i] != before.results[i] {
                    calls.results[i] = all(f.ret);
                }
            }
        }
    }
    for (f, sure) in p.funcs.iter_mut().zip(sure) {
        f.sure = sure;
    }
}

/// `a && b` and `a || b` store their result and ask for it in a block of its
/// own. Lets the blocks before go directly to where that would lead, so that
/// what `a` and `b` say is still known there.
fn straighten(f: &mut Func) {
    let mut uses: HashMap<Tmp, usize> = HashMap::new();
    for i in f.blocks.iter().flat_map(|b| &b.insts) {
        i.op.each_val(&mut |v| {
            if let Val::Tmp(t) = v {
                *uses.entry(t).or_default() += 1;
            }
        });
    }
    // Later conditions first: they are the outer ones.
    for at in (0..f.blocks.len()).rev() {
        let block = &f.blocks[at];
        let [Inst { dst: Some(t), op: Op::Load { local, ty: Ty::Bool } }] = block.insts[..] else { continue };
        let Term::CondBr(Val::Tmp(c), yes, no) = block.term else { continue };
        if c != t || uses.contains_key(&t) || yes as usize == at || no as usize == at {
            continue;
        }
        let at = at as BlockId;
        for from in &mut f.blocks {
            let stored = from.insts.iter().rev().find_map(|i| match i.op {
                Op::Store { local: l, val, .. } if l == local => Some(val),
                _ => None,
            });
            let Some(Val::Tmp(v)) = stored else { continue };
            from.term = match from.term {
                Term::Br(to) if to == at => Term::CondBr(Val::Tmp(v), yes, no),
                Term::CondBr(Val::Tmp(c), a, b) if c == v && a != b => {
                    let (a, b) = (if a == at { yes } else { a }, if b == at { no } else { b });
                    Term::CondBr(Val::Tmp(c), a, b)
                }
                other => other,
            };
        }
    }
}

/// What is known at one place: the ranges of the variables, and of values
/// that were compared on the way here.
#[derive(Clone, PartialEq)]
struct State {
    locals: Vec<Range>,
    tmps: HashMap<Tmp, Range>,
}

struct Function<'a> {
    f: &'a Func,
    params: Vec<Range>,
    tmps: Vec<Range>,
    /// The block and place of each definition.
    defs: Vec<Option<(usize, usize)>>,
    /// The variable whose address a value is.
    address: HashMap<Tmp, LocalId>,
    /// Variables that something else can change.
    open: Vec<bool>,
    order: Vec<usize>,
    before: Vec<Vec<usize>>,
    loops: Vec<(usize, Loop)>,
    /// For the head of a loop: the variables that it changes.
    changes: Vec<Option<Vec<bool>>>,
    entry: Vec<Option<State>>,
    exit: Vec<Option<State>>,
    /// Limits of variables at the head of a loop that ends.
    limits: HashMap<(usize, LocalId), Range>,
}

impl<'a> Function<'a> {
    fn new(f: &'a Func, number: usize, calls: &Calls) -> Self {
        let insts = || f.blocks.iter().flat_map(|b| &b.insts);
        let count = insts().filter_map(|i| i.dst).max().map_or(0, |t| t as usize + 1);
        let mut defs = vec![None; count];
        let mut address = HashMap::new();
        for (b, block) in f.blocks.iter().enumerate() {
            for (at, i) in block.insts.iter().enumerate() {
                let Some(t) = i.dst else { continue };
                defs[t as usize] = Some((b, at));
                if let Op::Addr { local, path } = &i.op {
                    if path.is_empty() {
                        address.insert(t, *local);
                    }
                }
            }
        }
        let mut open: Vec<bool> = f.locals.iter().map(|t| !matches!(t, Ty::Int(_))).collect();
        for (l, by_address) in f.params.iter().enumerate() {
            open[l] |= by_address;
        }
        for i in insts() {
            // Reading or writing through an address is seen; all else is not.
            let seen = if let Op::LoadAt { .. } | Op::StoreAt { .. } = i.op { 1 } else { 0 };
            let mut k = 0;
            i.op.each_val(&mut |v| {
                k += 1;
                if let Some(&l) = as_tmp(v).and_then(|t| address.get(&t)).filter(|_| k > seen) {
                    open[l as usize] = true;
                }
            });
        }
        let (order, before) = order(f);
        let loops = loops(f)
            .into_iter()
            .filter_map(|l| match f.blocks[l.before as usize].term {
                Term::Br(head) => Some((head as usize, l)),
                _ => None,
            })
            .collect();
        let mut place = vec![0; f.blocks.len()];
        order.iter().enumerate().for_each(|(i, b)| place[*b] = i);
        let heads = |b: usize| before[b].iter().any(|p| place[*p] >= place[b]);
        let changes = (0..f.blocks.len()).map(|b| heads(b).then(|| vec![true; f.locals.len()])).collect();
        let mut me = Function {
            f,
            params: calls.params[number].clone(),
            tmps: vec![NOTHING; count],
            defs,
            address,
            open,
            order,
            before,
            loops,
            entry: vec![None; f.blocks.len()],
            exit: vec![None; f.blocks.len()],
            limits: HashMap::new(),
            changes,
        };
        for (head, lp) in &me.loops {
            let mut changed = vec![false; f.locals.len()];
            for i in lp.body.iter().flat_map(|b| &f.blocks[*b as usize].insts) {
                me.writes(&i.op).into_iter().for_each(|l| changed[l as usize] = true);
            }
            me.changes[*head] = Some(changed);
        }
        me
    }

    /// Returns the results of operations that cannot overflow.
    fn run(mut self, number: usize, calls: &mut Calls) -> HashSet<Tmp> {
        self.flow(calls);
        for _ in 0..3 {
            if !self.find_limits() {
                break;
            }
            self.tmps.fill(NOTHING);
            self.entry.fill(None);
            self.exit.fill(None);
            self.flow(calls);
        }
        let mut sure = HashSet::new();
        for (b, block) in self.f.blocks.iter().enumerate() {
            let Some(mut s) = self.entry[b].clone() else { continue };
            for i in &block.insts {
                match &i.op {
                    Op::Bin { op, ty: Ty::Int(ty), l, r, .. } => {
                        let (l, r) = (self.get(&s, *l, Ty::Int(*ty)), self.get(&s, *r, Ty::Int(*ty)));
                        if let (Some((lo, hi)), Some(dst)) = (exact(*op, l, r), i.dst) {
                            if lo >= ty.min() && hi <= ty.max() {
                                sure.insert(dst);
                            }
                        }
                    }
                    Op::Call { func, args, .. } => {
                        calls.called[*func as usize] = true;
                        for (k, a) in args.iter().enumerate() {
                            let to = &mut calls.params[*func as usize][k];
                            *to = join(*to, if let Arg::Val(t, v) = a { self.get(&s, *v, *t) } else { ANY });
                        }
                    }
                    _ => {}
                }
                self.step(i, &mut s, calls);
            }
            if let Term::Ret(v) = block.term {
                calls.results[number] = join(calls.results[number], self.get(&s, v, self.f.ret));
            }
        }
        sure
    }

    fn get(&self, s: &State, v: Val, ty: Ty) -> Range {
        match v {
            Val::Int(n) => (n, n),
            Val::Zero => (0, 0),
            Val::Tmp(t) => {
                let known = self.tmps[t as usize];
                meet(s.tmps.get(&t).map_or(known, |r| meet(*r, known)), all(ty))
            }
            _ => all(ty),
        }
    }

    /// Ranges at the start of every block, until nothing changes.
    fn flow(&mut self, calls: &Calls) {
        for pass in 0.. {
            if !self.pass(calls, Some(pass)) {
                break;
            }
        }
        // What was guessed too large on the way gets smaller again.
        for _ in 0..3 {
            self.pass(calls, None);
        }
    }

    /// Goes through all blocks once. With `growing`, ranges only grow, and jump
    /// to the end of their type after some passes.
    fn pass(&mut self, calls: &Calls, growing: Option<usize>) -> bool {
        let mut changed = false;
        for k in 0..self.order.len() {
            let b = self.order[k];
            let mut new = (b == 0).then(|| State {
                locals: (0..self.f.locals.len())
                    .map(|l| {
                        let own = self.params.get(l).copied().unwrap_or(ANY);
                        if self.open[l] {
                            ANY
                        } else {
                            own
                        }
                    })
                    .collect(),
                tmps: HashMap::new(),
            });
            for p in &self.before[b] {
                let Some(from) = self.edge(*p, b) else { continue };
                new = Some(match new {
                    None => from,
                    Some(mut to) => {
                        for (a, b) in to.locals.iter_mut().zip(&from.locals) {
                            *a = join(*a, *b);
                        }
                        to.tmps.retain(|t, r| {
                            from.tmps.get(t).is_some_and(|o| {
                                *r = join(*r, *o);
                                true
                            })
                        });
                        to
                    }
                });
            }
            let Some(mut new) = new else { continue };
            if let (Some(pass), Some(old)) = (growing, &self.entry[b]) {
                let grow = |new: &mut Range, old: Range, end: Range, jump: bool| {
                    *new = join(*new, old);
                    if jump && new.0 < old.0 {
                        new.0 = if new.0 >= 0 { 0 } else { end.0 };
                    }
                    if jump && new.1 > old.1 {
                        new.1 = end.1;
                    }
                };
                // Only at the head of the loop that changes the variable: an
                // inner loop would keep what the outer one takes back.
                let changes = self.changes[b].as_ref().filter(|_| pass > 3);
                for (l, r) in new.locals.iter_mut().enumerate() {
                    let jump = pass > 60 || changes.is_some_and(|c| c[l]);
                    grow(r, old.locals[l], all(self.f.locals[l]), jump);
                }
                new.tmps.retain(|t, r| {
                    old.tmps.get(t).is_some_and(|o| {
                        grow(r, *o, ANY, pass > 20);
                        true
                    })
                });
            }
            for (l, r) in new.locals.iter_mut().enumerate() {
                if let Some(limit) = self.limits.get(&(b, l as LocalId)) {
                    *r = meet(*r, *limit);
                }
            }
            changed |= self.entry[b].as_ref() != Some(&new);
            self.entry[b] = Some(new.clone());
            for i in &self.f.blocks[b].insts {
                if let Some((t, r)) = self.step(i, &mut new, calls) {
                    let old = &mut self.tmps[t as usize];
                    let r = match growing {
                        Some(pass) => {
                            let r = join(*old, r);
                            // Values follow variables, which have an end.
                            if pass > 60 && r != *old {
                                ANY
                            } else {
                                r
                            }
                        }
                        None => r,
                    };
                    changed |= *old != r;
                    *old = r;
                }
            }
            self.exit[b] = Some(new);
        }
        changed
    }

    /// The effect of an operation, and the range of its result.
    fn step(&self, i: &Inst, s: &mut State, calls: &Calls) -> Option<(Tmp, Range)> {
        let write = |s: &mut State, l: LocalId, r: Range| {
            if !self.open[l as usize] {
                s.locals[l as usize] = r;
            }
        };
        let read = |s: &State, l: LocalId| if self.open[l as usize] { ANY } else { s.locals[l as usize] };
        let r = match &i.op {
            Op::Load { local, .. } => read(s, *local),
            Op::LoadAt { ptr, .. } => {
                as_tmp(*ptr).and_then(|t| self.address.get(&t)).map_or(ANY, |l| read(s, *l))
            }
            Op::Store { local, ty, val } => {
                let r = self.get(s, *val, *ty);
                write(s, *local, r);
                return None;
            }
            Op::StoreAt { ptr, ty, val } => {
                if let Some(&l) = as_tmp(*ptr).and_then(|t| self.address.get(&t)) {
                    let r = self.get(s, *val, *ty);
                    write(s, l, r);
                }
                return None;
            }
            Op::Len(_) => (0, MAX_LEN),
            Op::Rt { name: "line_end", .. } => (0, MAX_LEN),
            Op::Cast { from: Ty::Int(a), to, val, .. } => meet(self.get(s, *val, Ty::Int(*a)), all(*to)),
            Op::Bin { op, ty: Ty::Int(t), l, r, .. } => {
                let (l, r) = (self.get(s, *l, Ty::Int(*t)), self.get(s, *r, Ty::Int(*t)));
                result(*op, l, r, *t)
            }
            Op::Call { func, .. } => calls.results[*func as usize],
            _ => ANY,
        };
        let t = i.dst?;
        s.tmps.remove(&t);
        Some((t, r))
    }

    /// The state on the way from `b` to `to`, where the condition is known.
    fn edge(&self, b: usize, to: usize) -> Option<State> {
        let mut s = self.exit[b].clone()?;
        let Term::CondBr(Val::Tmp(c), yes, no) = self.f.blocks[b].term else { return Some(s) };
        if yes == no {
            return Some(s);
        }
        let (at, i) = self.defs[c as usize]?;
        let Op::Cmp { op, ty: Ty::Int(t), l, r } = &self.f.blocks[at].insts[i].op else { return Some(s) };
        if at != b {
            return Some(s);
        }
        use BinOp::*;
        let op = match (op, yes as usize == to) {
            (op, true) => *op,
            (Lt, _) => Ge,
            (Le, _) => Gt,
            (Gt, _) => Le,
            (Ge, _) => Lt,
            (Eq, _) => Ne,
            (_, _) => Eq,
        };
        let ty = Ty::Int(*t);
        let (a, b_) = (self.get(&s, *l, ty), self.get(&s, *r, ty));
        if a.0 > a.1 || b_.0 > b_.1 {
            return Some(s);
        }
        let (a, b_) = match op {
            Lt => ((a.0, a.1.min(b_.1 - 1)), (b_.0.max(a.0 + 1), b_.1)),
            Le => ((a.0, a.1.min(b_.1)), (b_.0.max(a.0), b_.1)),
            Gt => ((a.0.max(b_.0 + 1), a.1), (b_.0, b_.1.min(a.1 - 1))),
            Ge => ((a.0.max(b_.0), a.1), (b_.0, b_.1.min(a.1))),
            Eq => (meet(a, b_), meet(a, b_)),
            _ => (a, b_),
        };
        // Nobody can come this way.
        if a.0 > a.1 || b_.0 > b_.1 {
            return None;
        }
        for (v, r) in [(l, a), (r, b_)] {
            let Val::Tmp(t) = v else { continue };
            s.tmps.insert(*t, r);
            if let Some(l) = self.copy_of(*t, b) {
                s.locals[l as usize] = meet(s.locals[l as usize], r);
            }
        }
        Some(s)
    }

    /// The variable that still has the value `t` at the end of block `b`.
    fn copy_of(&self, t: Tmp, b: usize) -> Option<LocalId> {
        let (at, i) = self.defs[t as usize]?;
        let insts = &self.f.blocks[b].insts;
        let l = self.source(t).filter(|_| at == b)?;
        insts[i..].iter().all(|i| self.writes(&i.op) != Some(l)).then_some(l)
    }
    /// The variable that `t` was read from.
    fn source(&self, t: Tmp) -> Option<LocalId> {
        let (b, i) = self.defs[t as usize]?;
        let l = match &self.f.blocks[b].insts[i].op {
            Op::Load { local, .. } => *local,
            Op::LoadAt { ptr, .. } => *self.address.get(&as_tmp(*ptr)?)?,
            _ => return None,
        };
        (!self.open[l as usize]).then_some(l)
    }
    fn writes(&self, op: &Op) -> Option<LocalId> {
        match op {
            Op::Store { local, .. } => Some(*local),
            Op::StoreAt { ptr, .. } => self.address.get(&as_tmp(*ptr)?).copied(),
            _ => None,
        }
    }

    /// If the operation at `(b, at)` adds to variable `l`: how much at a time.
    /// `only` is a loop in which nothing else changes `l`.
    fn adds(&self, b: usize, at: usize, l: LocalId, only: Option<&Loop>) -> Option<Range> {
        let insts = &self.f.blocks[b].insts;
        let (Op::Store { val, .. } | Op::StoreAt { val, .. }) = &insts[at].op else { return None };
        let (db, di) = self.defs[as_tmp(*val)? as usize]?;
        let own = |v: Val| {
            let t = as_tmp(v)?;
            let (b2, i) = self.defs[t as usize]?;
            if only.is_some_and(|lp| lp.body.contains(&(b2 as BlockId))) {
                return (self.source(t) == Some(l)).then_some(());
            }
            let same = b2 == b && i < at && self.source(t) == Some(l);
            (same && insts[i..at].iter().all(|i| self.writes(&i.op) != Some(l))).then_some(())
        };
        if db != b {
            return None;
        }
        let s = self.entry[b].as_ref()?;
        match &insts[di].op {
            Op::Bin { op, ty, l: x, r, .. } => {
                own(*x)?;
                let r = self.get(s, *r, *ty);
                match op {
                    BinOp::Add => Some(r),
                    BinOp::Sub => Some((-r.1, -r.0)),
                    // The counter of a loop, which is below its end.
                    BinOp::AddWrap if self.tmps[as_tmp(*val)? as usize].1 < all(*ty).1 => Some(r),
                    _ => None,
                }
            }
            // A line has at least one byte.
            Op::Rt { name: "line_end", args, .. } => {
                own(args[1].1)?;
                Some((1, MAX_LEN))
            }
            _ => None,
        }
    }

    /// How often a loop can run: it counts up to an end.
    fn trips(&self, head: usize, lp: &Loop) -> Option<i128> {
        let Term::CondBr(Val::Tmp(c), yes, no) = self.f.blocks[head].term else { return None };
        let inside = |b: u32| lp.body.contains(&b);
        let (b, i) = self.defs[c as usize]?;
        let Op::Cmp { op: BinOp::Lt, ty: ty @ Ty::Int(_), l, r } = &self.f.blocks[b].insts[i].op else {
            return None;
        };
        if b != head || !inside(yes) || inside(no) {
            return None;
        }
        let counter = self.copy_of(as_tmp(*l)?, head)?;
        let mut writes = lp.body.iter().flat_map(|b| {
            let insts = self.f.blocks[*b as usize].insts.iter().enumerate();
            insts.filter(|(_, i)| self.writes(&i.op) == Some(counter)).map(|(at, _)| (*b as usize, at))
        });
        let (Some((b, at)), None) = (writes.next(), writes.next()) else { return None };
        // It must happen every time: in the only block that goes back, or in
        // one that the loop cannot avoid.
        let mut back = self.before[head].iter().filter(|b| inside(**b as u32));
        let (Some(&last), None) = (back.next(), back.next()) else { return None };
        if b != last && Term::CondBr(Val::Tmp(c), b as u32, no) != self.f.blocks[head].term {
            return None;
        }
        if self.adds(b, at, counter, Some(lp))?.0 < 1 {
            return None;
        }
        let start = self.exit[lp.before as usize].as_ref()?.locals[counter as usize];
        let end = self.get(self.entry[head].as_ref()?, *r, *ty);
        (start.0 <= start.1).then(|| (end.1 - start.0).max(0))
    }

    /// Limits for variables that a loop only adds to. Returns whether there
    /// are new ones.
    fn find_limits(&mut self) -> bool {
        let trips: Vec<Option<i128>> = self.loops.iter().map(|(h, l)| self.trips(*h, l)).collect();
        let mut found = Vec::new();
        for (k, (head, lp)) in self.loops.iter().enumerate() {
            if trips[k].is_none() {
                continue;
            }
            let mut sums: HashMap<LocalId, Option<Range>> = HashMap::new();
            for &b in &lp.body {
                let b = b as usize;
                // How often this block runs before the loop ends.
                let times = self
                    .loops
                    .iter()
                    .zip(&trips)
                    .filter(|((_, l), _)| l.body.contains(&(b as u32)) && l.body.len() <= lp.body.len())
                    .try_fold(1i128, |n, (_, t)| n.checked_mul((*t)?).filter(|n| *n < 1 << 63));
                for (at, i) in self.f.blocks[b].insts.iter().enumerate() {
                    let Some(l) = self.writes(&i.op).filter(|l| !self.open[*l as usize]) else { continue };
                    let more = times.zip(self.adds(b, at, l, None)).map(|(n, (lo, hi))| {
                        let far = |x: i128| n.saturating_mul(x.clamp(-(1 << 64), 1 << 64));
                        (far(lo.min(0)), far(hi.max(0)))
                    });
                    let sum = sums.entry(l).or_insert(Some((0, 0)));
                    *sum = sum.zip(more).map(|(a, b)| (a.0.saturating_add(b.0), a.1.saturating_add(b.1)));
                }
            }
            let Some(start) = &self.exit[lp.before as usize] else { continue };
            for (l, sum) in sums {
                let (from, Some(sum)) = (start.locals[l as usize], sum) else { continue };
                let limit = (from.0.saturating_add(sum.0), from.1.saturating_add(sum.1));
                let known = self.limits.get(&(*head, l)).copied().unwrap_or(all(self.f.locals[l as usize]));
                if from.0 <= from.1 && meet(limit, known) != known {
                    found.push(((*head, l), meet(limit, known)));
                }
            }
        }
        let any = !found.is_empty();
        self.limits.extend(found);
        any
    }
}

/// The range of a result, if there were no end to numbers.
fn exact(op: BinOp, l: Range, r: Range) -> Option<Range> {
    if l.0 > l.1 || r.0 > r.1 {
        return None;
    }
    match op {
        BinOp::Add | BinOp::AddWrap => Some((l.0 + r.0, l.1 + r.1)),
        BinOp::Sub | BinOp::SubWrap => Some((l.0 - r.1, l.1 - r.0)),
        BinOp::Mul | BinOp::MulWrap => {
            let p =
                [l.0.checked_mul(r.0)?, l.0.checked_mul(r.1)?, l.1.checked_mul(r.0)?, l.1.checked_mul(r.1)?];
            Some((*p.iter().min()?, *p.iter().max()?))
        }
        _ => None,
    }
}

fn result(op: BinOp, l: Range, r: Range, t: IntTy) -> Range {
    let ty = all(Ty::Int(t));
    if l.0 > l.1 || r.0 > r.1 {
        return NOTHING;
    }
    match op {
        // These stop the program if the result is outside.
        BinOp::Add | BinOp::Sub | BinOp::Mul => exact(op, l, r).map_or(ty, |x| meet(x, ty)),
        BinOp::AddWrap | BinOp::SubWrap | BinOp::MulWrap => {
            exact(op, l, r).filter(|x| x.0 >= ty.0 && x.1 <= ty.1).unwrap_or(ty)
        }
        BinOp::Shr if r.0 == r.1 && (0..i128::from(t.bits())).contains(&r.0) => (l.0 >> r.0, l.1 >> r.0),
        BinOp::BitAnd if l.0 >= 0 && r.0 >= 0 => (0, l.1.min(r.1)),
        BinOp::BitAnd if r.0 >= 0 => (0, r.1),
        BinOp::BitAnd if l.0 >= 0 => (0, l.1),
        BinOp::Div if r.0 >= 1 => (l.0.min(0), l.1.max(0)),
        BinOp::Rem if r.0 >= 1 => (if l.0 < 0 { (1 - r.1).max(l.0) } else { 0 }, (r.1 - 1).min(l.1.max(0))),
        _ => ty,
    }
}

/// The blocks that can be reached, each after most of those before it, and
/// where each is entered from.
fn order(f: &Func) -> (Vec<usize>, Vec<Vec<usize>>) {
    let next = |b: usize| match f.blocks[b].term {
        Term::Br(a) => vec![a as usize],
        Term::CondBr(_, a, b) if a == b => vec![a as usize],
        Term::CondBr(_, a, b) => vec![a as usize, b as usize],
        Term::Ret(_) | Term::Unreachable => vec![],
    };
    let n = f.blocks.len();
    let (mut order, mut seen, mut stack) = (Vec::new(), vec![false; n], vec![(0, next(0))]);
    let mut before = vec![Vec::new(); n];
    seen[0] = true;
    while let Some((b, rest)) = stack.last_mut() {
        match rest.pop() {
            Some(to) => {
                before[to].push(*b);
                if !seen[to] {
                    seen[to] = true;
                    stack.push((to, next(to)));
                }
            }
            None => {
                order.push(*b);
                stack.pop();
            }
        }
    }
    order.reverse();
    (order, before)
}
