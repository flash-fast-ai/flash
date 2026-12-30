//! Finds out how much of a value a program uses, and asks only for that.
//!
//! Two library functions give less if less is enough. `json.parse` checks
//! all of the text, but does not build the members that nothing in the
//! program can look at. A line of text that is only read as a number is read
//! where it is, without a copy. What a program does stays the same.
//! See `docs/adr/0011-less-work.md`.

use crate::ir::*;
use crate::types::{Comp, Ty};
use std::collections::{BTreeMap, HashMap, HashSet};

pub fn reduce(p: &mut Program) {
    let Program { funcs, strings, comps, .. } = p;
    for f in funcs {
        lines(f);
        json(f, comps, strings);
    }
}

fn is_rt(op: &Op, wanted: &str) -> bool {
    matches!(op, Op::Rt { name, .. } if *name == wanted)
}

fn insts(f: &Func) -> impl Iterator<Item = &Inst> {
    f.blocks.iter().flat_map(|b| &b.insts)
}

// ---- Lines that are numbers ----

fn lines(f: &mut Func) {
    // Where a line comes from: the text, its start and its end.
    let mut made = HashMap::new();
    for i in insts(f) {
        if let (Some(dst), true, Op::Rt { args, .. }) = (i.dst, is_rt(&i.op, "line_at"), &i.op) {
            made.insert(dst, (args[0].1, args[1].1, args[2].1));
        }
    }
    if made.is_empty() {
        return;
    }
    // The variable of each line, if it is never anything else.
    let (mut holds, mut spoiled, mut lost) = (HashMap::new(), HashSet::new(), Vec::new());
    for i in insts(f) {
        match &i.op {
            Op::Store { local, val: Val::Tmp(t), .. } if made.contains_key(t) => {
                if let Some(before) = holds.insert(*local, *t) {
                    lost.extend([before, *t]);
                }
            }
            Op::Store { local, .. } | Op::Addr { local, .. } | Op::Own { local, .. } => {
                spoiled.insert(*local);
            }
            _ => {}
        }
    }
    let mut line_of: HashMap<Tmp, Tmp> = made.keys().map(|t| (*t, *t)).collect();
    for i in insts(f) {
        if let (Some(dst), Op::Load { local, .. }) = (i.dst, &i.op) {
            if let Some(t) = holds.get(local) {
                line_of.insert(dst, *t);
            }
        }
    }
    lost.extend(holds.iter().filter(|(local, _)| spoiled.contains(local)).map(|(_, t)| *t));
    for t in lost {
        made.remove(&t);
    }
    for i in insts(f) {
        if !matches!(i.op, Op::Parse { .. } | Op::Release { .. } | Op::Store { .. }) {
            i.op.each_val(&mut |v| {
                if let Some(t) = as_tmp(v).and_then(|t| line_of.get(&t)) {
                    made.remove(t);
                }
            });
        }
    }
    for b in &f.blocks {
        if let Term::Ret(Val::Tmp(t)) = b.term {
            line_of.get(&t).map(|t| made.remove(t));
        }
    }
    let line = |v: Val| made.get(line_of.get(&as_tmp(v)?)?).copied();
    for b in &mut f.blocks {
        b.insts.retain_mut(|i| match &mut i.op {
            Op::Parse { val, part, .. } => {
                if let Some((text, start, end)) = line(*val) {
                    *val = text;
                    *part = Some((start, end));
                }
                true
            }
            Op::Store { val, .. } | Op::Release { val, .. } => line(*val).is_none(),
            Op::Load { .. } => i.dst.is_none_or(|t| line(Val::Tmp(t)).is_none()),
            op => !is_rt(op, "line_at") || i.dst.is_none_or(|t| line(Val::Tmp(t)).is_none()),
        });
    }
}

fn as_tmp(v: Val) -> Option<Tmp> {
    if let Val::Tmp(t) = v {
        Some(t)
    } else {
        None
    }
}

// ---- Members of json ----

/// What is used of a json value, or of a list of json values.
#[derive(Default, Clone)]
struct Use {
    whole: bool,
    /// Every member may be looked at, in the same way.
    each: Option<usize>,
    /// Members that are looked at by name.
    keys: BTreeMap<u32, usize>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Place {
    Tmp(Tmp),
    Local(LocalId),
}

/// Values that may be the same one share a `Use`.
#[derive(Default)]
struct Uses {
    all: Vec<Use>,
    same: Vec<usize>,
    of: HashMap<Place, usize>,
}

impl Uses {
    fn new_use(&mut self) -> usize {
        self.all.push(Use::default());
        self.same.push(self.same.len());
        self.same.len() - 1
    }
    fn at(&mut self, p: Place) -> usize {
        if let Some(&u) = self.of.get(&p) {
            return self.find(u);
        }
        let u = self.new_use();
        self.of.insert(p, u);
        u
    }
    fn find(&self, mut u: usize) -> usize {
        while self.same[u] != u {
            u = self.same[u];
        }
        u
    }
    fn join(&mut self, a: usize, b: usize) {
        let mut todo = vec![(a, b)];
        while let Some((a, b)) = todo.pop() {
            let (a, b) = (self.find(a), self.find(b));
            if a == b {
                continue;
            }
            self.same[b] = a;
            let other = std::mem::take(&mut self.all[b]);
            let to = &mut self.all[a];
            to.whole |= other.whole;
            match (to.each, other.each) {
                (Some(x), Some(y)) => todo.push((x, y)),
                (x, y) => to.each = x.or(y),
            }
            for (k, u) in other.keys {
                match to.keys.get(&k) {
                    Some(&v) => todo.push((u, v)),
                    None => drop(to.keys.insert(k, u)),
                }
            }
        }
    }
    fn each(&mut self, u: usize) -> usize {
        let u = self.find(u);
        if let Some(e) = self.all[u].each {
            return self.find(e);
        }
        let e = self.new_use();
        self.all[u].each = Some(e);
        e
    }
    fn key(&mut self, u: usize, key: u32) -> usize {
        let u = self.find(u);
        if let Some(&k) = self.all[u].keys.get(&key) {
            return self.find(k);
        }
        let k = self.new_use();
        self.all[u].keys.insert(key, k);
        k
    }
}

fn json(f: &mut Func, comps: &[Comp], strings: &mut Vec<String>) {
    if !insts(f).any(|i| is_rt(&i.op, "json_parse")) {
        return;
    }
    let maybe =
        |t: Ty| t == Ty::Json || matches!(t, Ty::Opt(i) if matches!(comps[i as usize], Comp::Opt(Ty::Json)));
    let list = |t: Ty| matches!(t, Ty::List(i) if matches!(comps[i as usize], Comp::List(Ty::Json)));
    let mut uses = Uses::default();
    for i in insts(f) {
        let known = follow(i, &mut uses, &maybe, &list);
        if known.is_none() {
            i.op.each_val(&mut |v| {
                if let Val::Tmp(t) = v {
                    let u = uses.at(Place::Tmp(t));
                    uses.all[u].whole = true;
                }
            });
        }
    }
    for b in &f.blocks {
        if let Term::Ret(Val::Tmp(t)) = b.term {
            let u = uses.at(Place::Tmp(t));
            uses.all[u].whole = true;
        }
    }
    for b in &mut f.blocks {
        for i in &mut b.insts {
            let (Some(dst), true) = (i.dst, is_rt(&i.op, "json_parse")) else { continue };
            let u = uses.at(Place::Tmp(dst));
            let mut wanted = String::new();
            describe(&uses, u, 0, strings, &mut wanted);
            if wanted == "*" {
                continue;
            }
            let Op::Rt { name, args, .. } = &mut i.op else { unreachable!() };
            *name = "json_parse_some";
            args.push((Ty::Str, Val::Str(strings.len() as u32)));
            strings.push(wanted);
        }
    }
}

/// Notes what an operation does with json values. None if it can look at all
/// of its operands or keep them.
fn follow(i: &Inst, uses: &mut Uses, maybe: &dyn Fn(Ty) -> bool, list: &dyn Fn(Ty) -> bool) -> Option<()> {
    let mut same = |a: Place, v: Val| {
        if let Val::Tmp(t) = v {
            let (a, b) = (uses.at(a), uses.at(Place::Tmp(t)));
            uses.join(a, b);
        }
    };
    let dst = i.dst.map(Place::Tmp);
    match &i.op {
        Op::Load { local, .. } => {
            let (a, b) = (uses.at(dst?), uses.at(Place::Local(*local)));
            uses.join(a, b);
        }
        Op::Store { local, val, .. } => same(Place::Local(*local), *val),
        Op::Addr { local, path } => {
            let u = uses.at(Place::Local(*local));
            uses.all[u].whole = true;
            for (p, _) in path {
                if let Proj::Key { key: v, .. } | Proj::JsonKey(v, _) = p {
                    if let Val::Tmp(t) = v {
                        let u = uses.at(Place::Tmp(*t));
                        uses.all[u].whole = true;
                    }
                }
            }
        }
        Op::Own { local, .. } => {
            let u = uses.at(Place::Local(*local));
            uses.all[u].whole = true;
        }
        Op::Retain { .. } | Op::Release { .. } => {}
        // Whether there was a value at all, not whether it is null.
        Op::IsSome { ty, .. } if *ty != Ty::Json && maybe(*ty) => {}
        Op::Some { ty, val } | Op::Get { ty, val } if maybe(*ty) => same(dst?, *val),
        Op::Len(Val::Tmp(t)) => {
            let u = uses.at(Place::Tmp(*t));
            uses.each(u);
        }
        Op::Index { ty, val: Val::Tmp(t), .. } if list(*ty) => {
            let u = uses.at(Place::Tmp(*t));
            let (e, d) = (uses.each(u), uses.at(dst?));
            uses.join(e, d);
        }
        Op::Rt { name, args, .. } => {
            let Some((Ty::Json, Val::Tmp(t))) = args.first().copied() else { return None };
            let u = uses.at(Place::Tmp(t));
            match (*name, args.get(1)) {
                ("items", None) => {
                    uses.each(u);
                    let d = uses.at(dst?);
                    uses.join(u, d);
                }
                ("keys" | "json_len", None) => drop(uses.each(u)),
                ("json_key", Some((_, Val::Str(k)))) => {
                    let (k, d) = (uses.key(u, *k), uses.at(dst?));
                    uses.join(k, d);
                }
                ("json_at", Some(_)) => {
                    let (e, d) = (uses.each(u), uses.at(dst?));
                    uses.join(e, d);
                }
                _ => return None,
            }
        }
        _ => return None,
    }
    Some(())
}

/// Writes what is wanted for the runtime: `*` for all of a value, `[` and what
/// is wanted of each member, or `{`, for each name its length, `:`, the name
/// and what is wanted of it, and `}`.
fn describe(uses: &Uses, u: usize, depth: u32, strings: &[String], out: &mut String) {
    let u = &uses.all[uses.find(u)];
    if u.whole || depth > 8 {
        out.push('*');
        return;
    }
    let Some(each) = u.each else {
        out.push('{');
        for (k, u) in &u.keys {
            let key = &strings[*k as usize];
            out.push_str(&format!("{}:{key}", key.len()));
            describe(uses, *u, depth + 1, strings, out);
        }
        out.push('}');
        return;
    };
    if u.keys.is_empty() {
        out.push('[');
        describe(uses, each, depth + 1, strings, out);
    } else {
        // Members by name and by number: rare, not worth a rule of its own.
        out.push('*');
    }
}
