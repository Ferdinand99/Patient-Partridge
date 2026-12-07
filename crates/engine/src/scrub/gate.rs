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
    c: Contents<'a>,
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
            g,
            s,
            pages: pages.iter().copied().collect(),
            flat,
            res: HashSet::new(),
            kinds: HashSet::new(),
            form: Use::default(),
            c: Contents::new(src, g),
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

    fn page_use(&mut self, n: u32) -> Option<Use> {
        self.c.page_use(n)
    }

    fn stream_use(&mut self, n: u32) -> Option<Use> {
        self.c.stream_use(n)
    }
}

/// The content streams of page `n` as it is in the input; `None` when they are not a stream or a
/// list of streams.
fn page_parts(g: &Graph, n: u32) -> Option<Vec<u32>> {
    match g.objs.get(&n)?.value.get("Contents") {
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
    }
}

/// What content in the input uses of its resources, read once per page or stream.
struct Contents<'a> {
    src: &'a Source<'a>,
    g: &'a Graph,
    /// `None` when the content cannot be read for sure.
    uses: HashMap<u32, Option<Use>>,
}

impl<'a> Contents<'a> {
    fn new(src: &'a Source<'a>, g: &'a Graph) -> Contents<'a> {
        Contents {
            src,
            g,
            uses: HashMap::new(),
        }
    }

    /// What the content of page `n` (as it is in the input) uses.
    fn page_use(&mut self, n: u32) -> Option<Use> {
        if let Some(u) = self.uses.get(&n) {
            return u.clone();
        }
        let mut used = Use::default();
        let read = page_parts(self.g, n).is_some_and(|parts| {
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

/// Pages that stay, and annotations that stay, which draw what the flat pages drew (see
/// [`shared`]): their pages (from 0, in order), and the annotations by their objects.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Shared {
    pub pages: Vec<u32>,
    pub annotation_pages: Vec<u32>,
    /// The annotations (objects of their own) whose appearance draws it.
    pub annotations: Vec<u32>,
}

impl Shared {
    pub fn is_empty(&self) -> bool {
        self.pages.is_empty() && self.annotation_pages.is_empty()
    }
}

/// What pages that stay, and annotations that stay, draw of what the flat pages drew: their content
/// streams, the forms, images and tiling patterns their content draws (by the names it uses, at
/// any depth), and the appearances of their annotations that go with them. A page that stays and
/// draws any of it (shown or not: out of its crop box, clipped away) would keep it in the file,
/// and so would an annotation that stays (hidden or not) whose appearance draws it; such a flatten
/// is refused, naming them, so that they can be made flat too or taken out. Fonts are not counted:
/// a font is shared by every page that writes in it.
pub fn shared(src: &Source<'_>, g: &Graph, s: &Scrubber<'_>) -> Shared {
    let pages = g.pages();
    let flat: HashSet<u32> = s
        .flats
        .iter()
        .filter_map(|f| pages.get(f.index).copied())
        .collect();
    let mut d = Draws {
        g,
        c: Contents::new(src, g),
    };
    let listed = |p: u32| -> Vec<&Obj> {
        match g.get(&g.objs[&p].value, "Annots") {
            Obj::Array(a) => a.iter().collect(),
            _ => Vec::new(),
        }
    };
    // What the flat pages drew: their content and what it draws, and the appearances of their
    // annotations that go.
    let mut flat_drawn = HashSet::new();
    for &p in &flat {
        flat_drawn.extend(d.drawn(Some(p), &[]));
        for a in listed(p) {
            if matches!(a, Obj::Ref(n) if s.dropped.contains(n)) {
                flat_drawn.extend(d.drawn(None, &appearances(g, g.resolve(a))));
            }
        }
    }
    let mut out = Shared::default();
    if flat_drawn.is_empty() {
        return out;
    }
    for (i, &p) in pages.iter().enumerate() {
        if flat.contains(&p) {
            continue;
        }
        if !d.drawn(Some(p), &[]).is_disjoint(&flat_drawn) {
            out.pages.push(i as u32);
        }
        let mut on_page = false;
        for a in listed(p) {
            if matches!(a, Obj::Ref(n) if s.dropped.contains(n) || !g.objs.contains_key(n)) {
                continue;
            }
            if !d
                .drawn(None, &appearances(g, g.resolve(a)))
                .is_disjoint(&flat_drawn)
            {
                on_page = true;
                if let Obj::Ref(n) = a {
                    out.annotations.push(*n);
                }
            }
        }
        if on_page {
            out.annotation_pages.push(i as u32);
        }
    }
    out.annotations.sort_unstable();
    out.annotations.dedup();
    out
}

/// The streams of an appearance dictionary (`/AP` of `annot`): each appearance, or each state of
/// one.
fn appearances(g: &Graph, annot: &Obj) -> Vec<u32> {
    let mut out = Vec::new();
    if let Obj::Dict(ap) = g.get(annot, "AP") {
        for (_, x) in ap {
            match x {
                Obj::Ref(n) if g.is_stream(*n) => out.push(*n),
                _ => {
                    if let Obj::Dict(states) = g.resolve(x) {
                        out.extend(states.iter().filter_map(|(_, st)| match st {
                            Obj::Ref(n) if g.is_stream(*n) => Some(*n),
                            _ => None,
                        }));
                    }
                }
            }
        }
    }
    out
}

/// What content draws, in the input.
struct Draws<'a> {
    g: &'a Graph,
    c: Contents<'a>,
}

impl Draws<'_> {
    /// The streams that page `page` (its content streams) and the streams `streams` (appearances)
    /// draw: themselves, and every form, image and tiling pattern their content names, at any
    /// depth. Content that cannot be read names nothing (its file is refused anyway).
    fn drawn(&mut self, page: Option<u32>, streams: &[u32]) -> HashSet<u32> {
        let g = self.g;
        let mut out: HashSet<u32> = HashSet::new();
        // (resources, what the content uses of them)
        let mut todo: Vec<(Obj, Use)> = Vec::new();
        if let Some(p) = page {
            out.extend(page_parts(g, p).unwrap_or_default());
            if let (Some(res), Some(used)) = (page_resources(g, p), self.c.page_use(p)) {
                todo.push((res, used));
            }
        }
        let mut holders: Vec<u32> = streams.to_vec();
        let mut guard = 0usize;
        loop {
            for h in holders.drain(..) {
                if !out.insert(h) {
                    continue;
                }
                if let (Some(res), Some(used)) = (
                    g.objs[&h]
                        .value
                        .get("Resources")
                        .map(|r| g.resolve(r).clone()),
                    self.c.stream_use(h),
                ) {
                    todo.push((res, used));
                }
            }
            let Some((res, used)) = todo.pop() else { break };
            guard += 1;
            if guard > 1_000_000 {
                break;
            }
            for kind in ["XObject", "Pattern"] {
                if let Obj::Dict(entries) = g.get(&res, kind) {
                    for (name, x) in entries {
                        if !used.uses(kind, &name_bytes(name)) {
                            continue;
                        }
                        if let Obj::Ref(n) = x {
                            if g.is_stream(*n) && !out.contains(n) {
                                holders.push(*n);
                            }
                        }
                    }
                }
            }
        }
        out
    }
}

/// The resources of page `p` in the input: its own, or those it inherits through `/Parent`.
fn page_resources(g: &Graph, p: u32) -> Option<Obj> {
    let mut at = p;
    for _ in 0..64 {
        let d = &g.objs.get(&at)?.value;
        if let Some(r) = d.get("Resources") {
            return Some(g.resolve(r).clone());
        }
        match d.get("Parent") {
            Some(Obj::Ref(up)) if *up != at => at = *up,
            _ => return None,
        }
    }
    None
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
