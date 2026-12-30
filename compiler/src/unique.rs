//! Moves the "is this list shared?" question out of loops.
//!
//! Before a list is changed it must have one owner, or it is copied (see
//! `specs/memory-model.md`). Asked at every `xs[i] = x`, this keeps LLVM from
//! improving the loop. If nothing in a loop can share the list again, one
//! `Op::Own` before the loop is enough. The same is done for a row, as in
//! `m[i][j] = x`, where `i` does not change in the loop.

use crate::ir::*;
use crate::types::{Comp, Ty};
use std::collections::{HashMap, HashSet};

pub fn hoist(p: &mut Program) {
    let types = Types { comps: &p.comps, structs: &p.structs };
    for f in &mut p.funcs {
        let writes = |i: &Inst| matches!(&i.op, Op::Addr { path, .. } if matches!(path.first(), Some((Proj::Index(..), _))));
        if f.blocks.iter().any(|b| b.insts.iter().any(writes)) {
            function(f, &types);
        }
    }
}

struct Types<'a> {
    comps: &'a [Comp],
    structs: &'a [Struct],
}

impl Types<'_> {
    fn has_heap(&self, t: Ty) -> bool {
        match t {
            Ty::Str | Ty::Json | Ty::List(_) | Ty::Map(_) => true,
            Ty::Opt(i) => matches!(self.comps[i as usize], Comp::Opt(a) if self.has_heap(a)),
            Ty::Struct(s) => self.structs[s as usize].fields.iter().any(|f| self.has_heap(f.1)),
            _ => false,
        }
    }
}

pub(crate) struct Loop {
    pub before: BlockId,
    pub body: Vec<BlockId>,
}

/// What a loop does to lists and variables.
#[derive(Default)]
struct Facts {
    /// Variables that get a new value.
    set: HashSet<LocalId>,
    /// Lists that may get a second owner, and lists whose rows may.
    shared: HashSet<LocalId>,
    rows_shared: HashSet<LocalId>,
    /// Where elements are changed.
    writes: Vec<(LocalId, usize, usize)>,
}

fn function(f: &mut Func, types: &Types) {
    // Values that are a list variable, or a row of one, without a count.
    let (mut lists, mut rows) = (HashMap::new(), HashMap::new());
    let mut defs: HashMap<Tmp, (usize, Option<LocalId>)> = HashMap::new();
    for (at, b) in f.blocks.iter().enumerate() {
        for i in &b.insts {
            let Some(dst) = i.dst else { continue };
            defs.insert(dst, (at, if let Op::Load { local, .. } = i.op { Some(local) } else { None }));
            match i.op {
                Op::Load { local, ty: Ty::List(_) } => drop(lists.insert(dst, local)),
                Op::Index { val: Val::Tmp(t), .. } => {
                    if let Some(&l) = lists.get(&t) {
                        rows.insert(dst, l);
                    }
                }
                _ => {}
            }
        }
    }
    let mut next = defs.keys().max().map_or(0, |t| t + 1);
    let mut scope = 0;
    let all = loops(f);
    for lp in &all {
        let facts = facts(f, lp, types, &lists, &rows);
        let inside: HashSet<usize> = lp.body.iter().map(|b| *b as usize).collect();
        let mut asked = HashSet::new();
        for &(list, block, at) in &facts.writes {
            if facts.set.contains(&list) || facts.shared.contains(&list) {
                continue;
            }
            let others = others(f, lp, &facts, list);
            let Op::Addr { path, .. } = &mut f.blocks[block].insts[at].op else { unreachable!() };
            let ty = path[0].1;
            let (mut new, mut fresh) = (Vec::new(), false);
            if let Proj::Index(i, loc) = path[0].0 {
                path[0].0 = Proj::Unique(i, loc);
                if asked.insert((list, None)) {
                    new.push(Inst {
                        dst: None,
                        op: Op::Own { local: list, ty, row: None, others: others.clone(), scope },
                    });
                    fresh = true;
                }
            }
            let row = path[0].0;
            if let (Proj::Unique(i, _), Some((Proj::Index(j, loc), row_ty))) = (row, path.get(1).copied()) {
                // The number of the row, as it is known before the loop.
                let known = match i {
                    Val::Tmp(t) => match defs[&t] {
                        (b, _) if !inside.contains(&b) => Some((i, None)),
                        (_, Some(l)) if !facts.set.contains(&l) => Some((i, Some(l))),
                        _ => None,
                    },
                    _ => Some((i, None)),
                };
                if let Some((i, from)) = known.filter(|_| !facts.rows_shared.contains(&list)) {
                    path[1].0 = Proj::Unique(j, loc);
                    let name = from.map_or(format!("{i:?}"), |l| format!("v{l}"));
                    if asked.insert((list, Some(name))) {
                        let i = match from {
                            Some(local) => {
                                new.push(Inst {
                                    dst: Some(next),
                                    op: Op::Load { local, ty: f.locals[local as usize] },
                                });
                                next += 1;
                                Val::Tmp(next - 1)
                            }
                            None => i,
                        };
                        new.push(Inst {
                            dst: None,
                            op: Op::Own {
                                local: list,
                                ty,
                                row: Some((i, row_ty)),
                                others: Vec::new(),
                                scope: 0,
                            },
                        });
                    }
                }
            }
            f.blocks[lp.before as usize].insts.extend(new);
            if fresh {
                apart(f, lp, list, &others, scope);
                let within = |l: &Loop| l.body.len() < lp.body.len() && lp.body.contains(&l.body[0]);
                f.separate |= !others.is_empty() && all.iter().any(within);
                scope += 1;
            }
        }
    }
}

/// Notes which elements in a loop belong to the list with one owner, and which
/// to other lists. The first cannot be among the second.
fn apart(f: &mut Func, lp: &Loop, own: LocalId, others: &[LocalId], scope: u32) {
    let mut lists = HashMap::new();
    for i in lp.body.iter().flat_map(|b| &f.blocks[*b as usize].insts) {
        let Some(dst) = i.dst else { continue };
        let mine = match &i.op {
            Op::Load { local, ty: Ty::List(_) } => {
                lists.insert(dst, *local);
                continue;
            }
            Op::Addr { local, path } if path.len() == 1 && *local == own => true,
            Op::Index { val: Val::Tmp(t), .. } if lists.get(t).is_some_and(|l| others.contains(l)) => false,
            _ => continue,
        };
        f.apart.entry(dst).or_default().push((scope, mine));
    }
}

/// The lists that a loop reads and does not change.
fn others(f: &Func, lp: &Loop, facts: &Facts, own: LocalId) -> Vec<LocalId> {
    let written = |l: LocalId| l == own || facts.set.contains(&l) || facts.writes.iter().any(|w| w.0 == l);
    let mut found = Vec::new();
    for i in lp.body.iter().flat_map(|b| &f.blocks[*b as usize].insts) {
        if let Op::Load { local, ty: Ty::List(_) } = i.op {
            if !written(local) && !found.contains(&local) {
                found.push(local);
            }
        }
    }
    found
}

fn facts(
    f: &Func,
    lp: &Loop,
    types: &Types,
    lists: &HashMap<Tmp, LocalId>,
    rows: &HashMap<Tmp, LocalId>,
) -> Facts {
    let mut facts = Facts::default();
    for &b in &lp.body {
        for (at, inst) in f.blocks[b as usize].insts.iter().enumerate() {
            match &inst.op {
                Op::Store { local, .. } => drop(facts.set.insert(*local)),
                Op::Addr { local, path } => match path[..] {
                    [(Proj::Index(..) | Proj::Unique(..), _), ref rest @ ..] => {
                        facts.writes.push((*local, b as usize, at));
                        if !matches!(rest.first(), Some((Proj::Index(..) | Proj::Unique(..), _))) {
                            facts.rows_shared.insert(*local);
                        }
                    }
                    _ => drop(facts.set.insert(*local)),
                },
                // Shares the elements, but not the list.
                Op::Slice { val: Val::Tmp(t), .. } => {
                    if let Some(l) = lists.get(t) {
                        facts.rows_shared.insert(*l);
                    }
                }
                _ => {}
            }
            kept(&inst.op, types, &mut |v| {
                let Val::Tmp(t) = v else { return };
                if let Some(l) = lists.get(&t) {
                    facts.shared.insert(*l);
                }
                if let Some(l) = rows.get(&t) {
                    facts.rows_shared.insert(*l);
                }
            });
        }
    }
    facts
}

/// The values that an operation may give another owner. Every operation is
/// named, so that a new one has to be thought about.
fn kept(op: &Op, types: &Types, f: &mut dyn FnMut(Val)) {
    match op {
        Op::Store { val, .. }
        | Op::StoreAt { val, .. }
        | Op::Retain { val, .. }
        | Op::Release { val, .. }
        | Op::Push { val, .. }
        | Op::Some { val, .. }
        | Op::Get { val, .. }
        | Op::Field { val, .. } => f(*val),
        Op::New { vals, .. } | Op::List { vals, .. } => vals.iter().for_each(|v| f(*v)),
        // A function can keep an argument only in its result or in a `mut` one.
        Op::Call { args, ret, .. } => {
            if types.has_heap(*ret) || args.iter().any(|a| matches!(a, Arg::Ref(_))) {
                args.iter().for_each(|a| f(if let Arg::Val(_, v) = a { *v } else { Val::Unit }));
            }
        }
        Op::Rt { args, ret, .. } => {
            let plain = match ret {
                RtRet::Void => true,
                RtRet::Val(t) | RtRet::OptPtr(t) | RtRet::OptIndex(t) => !types.has_heap(*t),
            };
            if !plain {
                args.iter().for_each(|a| f(a.1));
            }
        }
        Op::Load { .. }
        | Op::Addr { .. }
        | Op::Own { .. }
        | Op::LoadAt { .. }
        | Op::Bin { .. }
        | Op::Cmp { .. }
        | Op::Neg { .. }
        | Op::Not(_)
        | Op::BitNot { .. }
        | Op::Cast { .. }
        | Op::IsSome { .. }
        | Op::Parse { .. }
        | Op::Len(_)
        | Op::Index { .. }
        | Op::Slice { .. }
        | Op::Pop { .. }
        | Op::Append { .. }
        | Op::MapIndex { .. }
        | Op::MapGet { .. }
        | Op::MapHas { .. }
        | Op::MapRemove { .. }
        | Op::MapUsed(_)
        | Op::MapLive { .. }
        | Op::MapKey { .. }
        | Op::MapVal { .. }
        | Op::ToJson { .. }
        | Op::FromJson { .. }
        | Op::Show { .. }
        | Op::PutText(_)
        | Op::EndLine
        | Op::FmtBegin
        | Op::FmtEnd
        | Op::Panic { .. }
        | Op::PanicNone { .. } => {}
    }
}

/// The loops that are entered from one place, outer ones first.
pub(crate) fn loops(f: &Func) -> Vec<Loop> {
    let next = |b: usize| match f.blocks[b].term {
        Term::Br(a) => vec![a as usize],
        Term::CondBr(_, a, b) => vec![a as usize, b as usize],
        Term::Ret(_) | Term::Unreachable => vec![],
    };
    // Reverse postorder.
    let n = f.blocks.len();
    let (mut order, mut seen, mut stack) = (Vec::new(), vec![false; n], vec![(0, next(0))]);
    seen[0] = true;
    while let Some((b, rest)) = stack.last_mut() {
        match rest.pop() {
            Some(to) if !seen[to] => {
                seen[to] = true;
                stack.push((to, next(to)));
            }
            Some(_) => {}
            None => {
                order.push(*b);
                stack.pop();
            }
        }
    }
    order.reverse();
    let mut place = vec![usize::MAX; n];
    let mut before = vec![Vec::new(); n];
    for (i, &b) in order.iter().enumerate() {
        place[b] = i;
        next(b).into_iter().for_each(|to| before[to].push(b));
    }
    // The immediate dominator of each block.
    let mut dom = vec![usize::MAX; n];
    dom[0] = 0;
    let mut changed = true;
    while changed {
        changed = false;
        for &b in &order[1..] {
            let mut new = usize::MAX;
            for &p in before[b].iter().filter(|p| dom[**p] != usize::MAX) {
                let (mut x, mut y) = (p, if new == usize::MAX { p } else { new });
                while x != y {
                    if place[x] > place[y] {
                        x = dom[x];
                    } else {
                        y = dom[y];
                    }
                }
                new = x;
            }
            changed |= dom[b] != new;
            dom[b] = new;
        }
    }
    let inside = |head: usize, mut b: usize| {
        while place[b] > place[head] {
            b = dom[b];
        }
        b == head
    };
    let mut found = Vec::new();
    for &head in &order {
        let back: Vec<usize> = before[head].iter().copied().filter(|b| inside(head, *b)).collect();
        let mut enter = before[head].iter().filter(|b| !inside(head, **b));
        let (Some(&from), None) = (enter.next(), enter.next()) else { continue };
        if back.is_empty() || !matches!(f.blocks[from].term, Term::Br(_)) {
            continue;
        }
        let (mut body, mut todo) = (HashSet::from([head]), back);
        while let Some(b) = todo.pop() {
            if body.insert(b) {
                todo.extend(&before[b]);
            }
        }
        let mut body: Vec<BlockId> = body.into_iter().map(|b| b as BlockId).collect();
        body.sort_unstable();
        found.push(Loop { before: from as BlockId, body });
    }
    // A loop comes before the loops in it.
    found.sort_by_key(|l| std::cmp::Reverse(l.body.len()));
    found
}
