//! The last check of a flatten before anything is written (see `super::apply_flat`): nothing that
//! only a flat page used is written, by whatever way it is still reached.
//!
//! The rules of the scrub cut what a flat page used out of every place that stays (the resources of
//! each owner cut to what its content uses, the default resources of the form cut to the fonts its
//! default appearances name, the nodes of the page tree without resources). This check does not
//! lean on those rules: it reads the input, and the values that are about to be written, again on
//! its own.
//!
//! 1. What the flat pages reached: every object a chain of references from a flat page leads to in
//!    the input (its content, its own resources and those of every node above it, its annotations
//!    and what they name, every other entry of its dictionary but `/Parent`), never going on through
//!    a page, a node of the page tree or the catalog.
//! 2. What is used by what stays: every object a chain of references from the catalog (and the
//!    document information) leads to in the values to be written, where a dictionary of resources
//!    leads on only through the entries its owner's content names (a page by its content, a form or
//!    a pattern by its stream, a Type 3 font by its glyphs; the resources of any other dictionary by
//!    none), and the default resources of the form only through the fonts that a default appearance
//!    names. A dictionary of resources reached in any other way leads on through none of its
//!    resources. Content that cannot be read for sure names nothing.
//! 3. An object of 1 that is to be written and is not in 2: the write is refused.

use std::collections::{HashMap, HashSet};

use partridge_pdftext::pdfobj::Obj;

use super::keys::{Graph, Scrubber, SYNTHETIC};
use super::read::Source;
use super::usage::{name_bytes, Use, KINDS};
use super::write::{decoded, kept};

/// How deep values written in place are followed (deeper ones lead on to nothing).
const MAX_DEPTH: usize = 512;

/// The objects of the input that only the flat pages used and that are about to be written
/// (`written`: the numbering of the writer), in order. Empty when the write is sound.
pub fn leftovers(
    src: &Source<'_>,
    g: &Graph,
    s: &Scrubber<'_>,
    written: &HashMap<u32, u32>,
    info: Option<u32>,
) -> Vec<u32> {
    let pages = g.pages();
    let flat: HashSet<u32> = s
        .flats
        .iter()
        .filter_map(|f| pages.get(f.index).copied())
        .collect();
    let reached = reached_from_flat(g, &pages, &flat);
    let mut used = Used::new(src, g, s, &pages, &flat);
    used.walk(info);
    let mut out: Vec<u32> = reached
        .into_iter()
        .filter(|n| written.contains_key(n) && !used.seen.contains(n))
        .collect();
    out.sort_unstable();
    out
}

fn refs(v: &Obj, out: &mut Vec<u32>) {
    match v {
        Obj::Ref(n) => out.push(*n),
        Obj::Array(a) => a.iter().for_each(|x| refs(x, out)),
        Obj::Dict(d) => d.iter().for_each(|(_, x)| refs(x, out)),
        _ => {}
    }
}

/// Step 1: every object the flat pages reach in the input.
fn reached_from_flat(g: &Graph, pages: &[u32], flat: &HashSet<u32>) -> HashSet<u32> {
    let (nodes, above) = g.page_nodes();
    let mut stop: HashSet<u32> = pages.iter().copied().collect();
    stop.extend(nodes.iter().copied());
    stop.insert(g.root);
    let mut todo: Vec<u32> = Vec::new();
    for &p in flat {
        let d = &g.objs[&p].value;
        for (k, v) in d.entries() {
            if k != "Parent" {
                refs(v, &mut todo);
            }
        }
        // The resources it may inherit: of every node above it, by the lists of kids and by
        // `/Parent`.
        let mut ups: Vec<u32> = above.get(&p).cloned().unwrap_or_default();
        let mut at = p;
        for _ in 0..pages.len().max(64) {
            match g.objs.get(&at).and_then(|l| l.value.get("Parent")) {
                Some(Obj::Ref(u)) if g.objs.contains_key(u) && !ups.contains(u) => {
                    ups.push(*u);
                    at = *u;
                }
                _ => break,
            }
        }
        for u in ups {
            if let Some(r) = g.objs.get(&u).and_then(|l| l.value.get("Resources")) {
                refs(r, &mut todo);
            }
        }
    }
    let mut seen = HashSet::new();
    while let Some(n) = todo.pop() {
        if stop.contains(&n) || !seen.insert(n) {
            continue;
        }
        if let Some(l) = g.objs.get(&n) {
            refs(&l.value, &mut todo);
        }
    }
    seen
}

/// Step 2: what the document uses of what is to be written.
struct Used<'a> {
    src: &'a Source<'a>,
    g: &'a Graph,
    s: &'a Scrubber<'a>,
    pages: HashSet<u32>,
    flat: &'a HashSet<u32>,
    /// Objects that are dictionaries of resources by where they are named (in the input or in what
    /// is written), and those that hold the resources of one kind.
    res: HashSet<u32>,
    kinds: HashSet<u32>,
    /// The fonts the default appearances name.
    form: Use,
    /// What the content of an owner (by its object) uses; `None` when it cannot be read for sure.
    uses: HashMap<u32, Option<Use>>,
    seen: HashSet<u32>,
    todo: Vec<u32>,
}

impl<'a> Used<'a> {
    fn new(
        src: &'a Source<'a>,
        g: &'a Graph,
        s: &'a Scrubber<'a>,
        pages: &[u32],
        flat: &'a HashSet<u32>,
    ) -> Used<'a> {
        let mut u = Used {
            src,
            g,
            s,
            pages: pages.iter().copied().collect(),
            flat,
            res: HashSet::new(),
            kinds: HashSet::new(),
            form: Use::default(),
            uses: HashMap::new(),
            seen: HashSet::new(),
            todo: Vec::new(),
        };
        let mut res = HashSet::new();
        let mut kinds = HashSet::new();
        for l in g.objs.values() {
            resource_places(&l.value, 0, &|x| g.resolve(x).clone(), &mut res, &mut kinds);
        }
        for v in s.out.values() {
            resource_places(
                v,
                0,
                &|x| u.out(x).cloned().unwrap_or(Obj::Null),
                &mut res,
                &mut kinds,
            );
        }
        let mut form = Use::default();
        for (n, v) in &s.out {
            if !s.dropped.contains(n) {
                u.appearances(v, 0, &mut form);
            }
        }
        u.res = res;
        u.kinds = kinds;
        u.form = form;
        u
    }

    /// The value a reference leads to among what is written (itself when it is no reference).
    fn out<'v>(&'v self, v: &'v Obj) -> Option<&'v Obj> {
        match v {
            Obj::Ref(n) => self.s.out.get(n).filter(|_| kept(self.s, *n)),
            _ => Some(v),
        }
    }

    /// Adds the fonts every default appearance (`/DA`) in `v` names.
    fn appearances(&self, v: &Obj, depth: usize, form: &mut Use) {
        if depth > MAX_DEPTH {
            return;
        }
        match v {
            Obj::Dict(d) => {
                for (k, x) in d {
                    if k == "DA" {
                        if let Some(Obj::Str(text)) = self.out(x) {
                            let _ = form.read(text);
                        }
                    }
                    self.appearances(x, depth + 1, form);
                }
            }
            Obj::Array(a) => a.iter().for_each(|x| self.appearances(x, depth + 1, form)),
            _ => {}
        }
    }

    fn push(&mut self, n: u32) {
        if n < SYNTHETIC && kept(self.s, n) && self.seen.insert(n) {
            self.todo.push(n);
        }
    }

    fn walk(&mut self, info: Option<u32>) {
        self.push(self.g.root);
        if let Some(i) = info {
            self.push(i);
        }
        while let Some(n) = self.todo.pop() {
            let s = self.s;
            let v = &s.out[&n];
            if self.kinds.contains(&n) {
                // Resources of one kind: followed only from their owner.
                continue;
            }
            if self.res.contains(&n) {
                // A dictionary of resources reached by another way than its owner's: what is not a
                // resource only.
                for (k, x) in v.entries() {
                    if !KINDS.contains(&k.as_str()) {
                        self.value(x, None, 1);
                    }
                }
                continue;
            }
            self.value(v, Some(n), 0);
        }
    }

    /// Follows a value; `top` is the object it is the whole value of.
    fn value(&mut self, v: &Obj, top: Option<u32>, depth: usize) {
        if depth > MAX_DEPTH {
            return;
        }
        match v {
            Obj::Ref(n) => self.push(*n),
            Obj::Array(a) => {
                for x in a {
                    self.value(x, None, depth + 1);
                }
            }
            Obj::Dict(d) => {
                for (k, x) in d {
                    match k.as_str() {
                        "Resources" => {
                            let used = self.use_of(top, v);
                            self.resources(x, &used, false, depth);
                        }
                        "DR" => {
                            let used = std::mem::take(&mut self.form);
                            self.resources(x, &used, true, depth);
                            self.form = used;
                        }
                        _ => self.value(x, None, depth + 1),
                    }
                }
            }
            _ => {}
        }
    }

    /// Follows a dictionary of resources through the entries `used` names (only fonts when
    /// `fonts_only`, and nothing but resources then).
    fn resources(&mut self, x: &Obj, used: &Use, fonts_only: bool, depth: usize) {
        let s = self.s;
        let dict = match x {
            Obj::Ref(r) => {
                if *r >= SYNTHETIC || !kept(s, *r) {
                    return;
                }
                self.seen.insert(*r);
                &s.out[r]
            }
            d @ Obj::Dict(_) => d,
            _ => return,
        };
        for (k, sub) in dict.entries() {
            let Some(kind) = KINDS.iter().find(|kind| **kind == k.as_str()) else {
                if !fonts_only {
                    self.value(sub, None, depth + 1);
                }
                continue;
            };
            if fonts_only && *kind != "Font" {
                continue;
            }
            let entries = match sub {
                Obj::Ref(r) => {
                    if *r >= SYNTHETIC || !kept(s, *r) {
                        continue;
                    }
                    self.seen.insert(*r);
                    &s.out[r]
                }
                d @ Obj::Dict(_) => d,
                _ => continue,
            };
            for (name, val) in entries.entries() {
                if used.uses(kind, &name_bytes(name)) {
                    self.value(val, None, depth + 2);
                }
            }
        }
    }

    /// What the content of the owner of resources `d` (the whole value of object `top`, or a
    /// dictionary written in place) uses of them.
    fn use_of(&mut self, top: Option<u32>, d: &Obj) -> Use {
        if let Some(n) = top {
            if self.flat.contains(&n) {
                // Its resources are its image, written anew.
                return Use::default();
            }
            if self.pages.contains(&n) {
                return self.page_use(n).unwrap_or_default();
            }
            if self.g.is_stream(n) {
                return self.stream_use(n).unwrap_or_default();
            }
        }
        if d.get("Subtype").and_then(Obj::name) == Some("Type3") {
            let procs = d.get("CharProcs").and_then(|p| self.out(p)).cloned();
            let mut used = Use::default();
            if let Some(Obj::Dict(procs)) = procs {
                for (_, p) in &procs {
                    match p {
                        Obj::Ref(c) => match self.stream_use(*c) {
                            Some(u) => used.add_all(&u),
                            None => return Use::default(),
                        },
                        _ => return Use::default(),
                    }
                }
            }
            return used;
        }
        Use::default()
    }

    /// What the content of page `n` (as it is in the input) uses.
    fn page_use(&mut self, n: u32) -> Option<Use> {
        if let Some(u) = self.uses.get(&n) {
            return u.clone();
        }
        let g = self.g;
        let parts: Option<Vec<u32>> = match g.objs[&n].value.get("Contents") {
            None => Some(Vec::new()),
            Some(Obj::Ref(c)) if g.is_stream(*c) => Some(vec![*c]),
            Some(c) => match g.resolve(c) {
                Obj::Null => Some(Vec::new()),
                Obj::Array(items) => items
                    .iter()
                    .map(|x| match x {
                        Obj::Ref(c) if g.is_stream(*c) => Some(*c),
                        _ => None,
                    })
                    .collect(),
                _ => None,
            },
        };
        let mut used = Use::default();
        let read = parts.is_some_and(|parts| {
            parts.into_iter().all(|p| {
                self.content(p)
                    .is_some_and(|data| used.read(&data).is_some())
            })
        });
        let u = read.then_some(used);
        self.uses.insert(n, u.clone());
        u
    }

    /// What stream `n` (a form, a pattern, a glyph) uses, read as content.
    fn stream_use(&mut self, n: u32) -> Option<Use> {
        if let Some(u) = self.uses.get(&n) {
            return u.clone();
        }
        let mut used = Use::default();
        let u = self
            .content(n)
            .and_then(|data| used.read(&data))
            .map(|_| used);
        self.uses.insert(n, u.clone());
        u
    }

    fn content(&self, n: u32) -> Option<Vec<u8>> {
        if !self.g.is_stream(n) {
            return None;
        }
        let (data, rest) = decoded(self.src, self.g, n).ok()?;
        rest.is_empty().then_some(data)
    }
}

/// Notes the objects that are named as dictionaries of resources in `v` (as the value of
/// `/Resources` or `/DR`), and those that hold the resources of one kind in them.
fn resource_places(
    v: &Obj,
    depth: usize,
    resolve: &dyn Fn(&Obj) -> Obj,
    res: &mut HashSet<u32>,
    kinds: &mut HashSet<u32>,
) {
    if depth > MAX_DEPTH {
        return;
    }
    match v {
        Obj::Dict(d) => {
            for (k, x) in d {
                if k == "Resources" || k == "DR" {
                    if let Obj::Ref(r) = x {
                        res.insert(*r);
                    }
                    if let Obj::Dict(entries) = resolve(x) {
                        for (kind, sub) in &entries {
                            if let (true, Obj::Ref(r)) = (KINDS.contains(&kind.as_str()), sub) {
                                kinds.insert(*r);
                            }
                        }
                    }
                }
                resource_places(x, depth + 1, resolve, res, kinds);
            }
        }
        Obj::Array(a) => a
            .iter()
            .for_each(|x| resource_places(x, depth + 1, resolve, res, kinds)),
        _ => {}
    }
}
