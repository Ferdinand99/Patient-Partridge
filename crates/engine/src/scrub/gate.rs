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
//!
//! Before that, [`shared`] holds the flatten to a closed world: anything the flat pages drew that
//! is still to be written (but for fonts that are not Type 3) must be held by pages or annotations
//! that stay, which are named so that they can be made flat too or taken out; anything else that
//! holds it refuses the flatten.

use std::collections::{HashMap, HashSet};

use partridge_pdftext::classify;
use partridge_pdftext::pdfobj::Obj;

use super::keys::{Graph, Scrubber, FLAT, SYNTHETIC};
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
        for u in nodes_above(g, pages.len(), &above, p) {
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

/// What stays of what the flat pages drew (see [`shared`]).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Shared {
    /// The pages that stay and hold it (from 0, in order).
    pub pages: Vec<u32>,
    /// The pages of the annotations that stay and hold it (from 0, in order).
    pub annotation_pages: Vec<u32>,
    /// Those annotations (objects of their own).
    pub annotations: Vec<u32>,
    /// Something that is neither a page nor an annotation that stays holds it (the catalog, an
    /// outline, a node of the form or of the page tree, the document information): it can be
    /// neither made flat nor taken out with the annotations, so the flatten is refused plainly.
    pub document: bool,
}

impl Shared {
    pub fn is_empty(&self) -> bool {
        self.pages.is_empty() && self.annotation_pages.is_empty() && !self.document
    }
}

/// The subtypes of the fonts that are not Type 3. A page that writes in one of them shares it with
/// every other page that does, so such a font (with what only it names: its descriptor, its
/// program, its encoding, its character maps) is the one thing a flat page drew that may stay. A
/// Type 3 font draws its glyphs with content of its own: only its dictionary is left out, its
/// glyphs and what they draw count.
const PLAIN_FONTS: [&str; 6] = [
    "Type1",
    "MMType1",
    "TrueType",
    "Type0",
    "CIDFontType0",
    "CIDFontType2",
];

fn subtype(d: &Obj) -> Option<&str> {
    d.get("Subtype").and_then(Obj::name)
}

/// Whether `d` (a dictionary, not a stream) is a font that is not Type 3.
fn is_plain_font(d: &Obj) -> bool {
    d.is_dict() && subtype(d).is_some_and(|s| PLAIN_FONTS.contains(&s))
}

/// Keys that lead up or back, never to what a dictionary draws: the parent (of a page, a node, a
/// field, a pop-up), the page of an annotation or the parent of a structure element (`/P`), and the
/// annotation a reply answers (`/IRT`).
const UP: [&str; 3] = ["Parent", "P", "IRT"];

/// What stays of what the flat pages drew, closed world: every object the flat pages reach in the
/// input (their content, the resources it names and everything those lead to, at any depth and by
/// any key, their annotations and everything those lead to) that is to be written, but for the
/// fonts that are not Type 3 (see [`PLAIN_FONTS`]), is held to who keeps it in the file. Each must
/// be kept by pages that stay or annotations that stay alone (they are named, so that they can be
/// made flat too or taken out); one that anything else keeps refuses the flatten plainly.
///
/// Not followed, because they are no drawing of the page: the boxes, turn and unit a flat page
/// keeps, the beads of article threads (`/B`, the threads' own), the keys that lead up or back
/// ([`UP`]), colour spaces (they say how a colour is made, never what is drawn), the obsolete
/// `/ProcSet` names, and the layers a drawing belongs to (`/OC`, and the groups and membership
/// dictionaries of `/Properties`: the document lists them). A graphics state, a soft mask or a
/// group is a dictionary of parameters: it is not counted, what it leads to (the group of a soft
/// mask, a transfer function) is. Resources are followed by the names their owner's content uses
/// (all of them when it cannot be read for sure).
pub fn shared(src: &Source<'_>, g: &Graph, s: &Scrubber<'_>, info: Option<u32>) -> Shared {
    let pages = g.pages();
    let flat: HashSet<u32> = s
        .flats
        .iter()
        .filter_map(|f| pages.get(f.index).copied())
        .collect();
    let mut d = Drawn::new(src, g, &pages);
    let mut order: Vec<u32> = flat.iter().copied().collect();
    order.sort_unstable();
    for p in order {
        d.page(p);
    }
    if d.out.is_empty() {
        return Shared::default();
    }
    let out = Output::of(g, s, info);
    let mut kept: Vec<u32> = d
        .out
        .into_iter()
        .filter(|n| out.written.contains(n))
        .collect();
    if kept.is_empty() {
        return Shared::default();
    }
    kept.sort_unstable();
    out.holders_of(g, s, &pages, &flat, info, kept)
}

/// The nodes of the page tree above page `p` whose resources it may inherit: by the lists of kids
/// (`above`) and by `/Parent`.
fn nodes_above(g: &Graph, pages: usize, above: &HashMap<u32, Vec<u32>>, p: u32) -> Vec<u32> {
    let mut ups: Vec<u32> = above.get(&p).cloned().unwrap_or_default();
    let mut at = p;
    for _ in 0..pages.max(64) {
        match g.objs.get(&at).and_then(|l| l.value.get("Parent")) {
            Some(Obj::Ref(u)) if g.objs.contains_key(u) && !ups.contains(u) => {
                ups.push(*u);
                at = *u;
            }
            _ => break,
        }
    }
    ups
}

/// What the flat pages drew, in the input.
struct Drawn<'a> {
    g: &'a Graph,
    c: Contents<'a>,
    /// Pages, the nodes of the page tree and the catalog: never gone through.
    stop: HashSet<u32>,
    above: HashMap<u32, Vec<u32>>,
    pages: usize,
    followed: HashSet<u32>,
    todo: Vec<u32>,
    /// The objects drawn.
    out: HashSet<u32>,
}

impl<'a> Drawn<'a> {
    fn new(src: &'a Source<'a>, g: &'a Graph, pages: &[u32]) -> Drawn<'a> {
        let (nodes, above) = g.page_nodes();
        let mut stop: HashSet<u32> = pages.iter().copied().collect();
        stop.extend(nodes);
        stop.insert(g.root);
        Drawn {
            g,
            c: Contents::new(src, g),
            stop,
            above,
            pages: pages.len(),
            followed: HashSet::new(),
            todo: Vec::new(),
            out: HashSet::new(),
        }
    }

    /// Everything flat page `p` drew.
    fn page(&mut self, p: u32) {
        let g = self.g;
        let d = &g.objs[&p].value;
        for (k, x) in d.entries() {
            if super::keys::FLAT_PAGE_KEYS.contains(&k.as_str()) || k == "B" || k == "Resources" {
                continue;
            }
            self.entry(k, x, None, 1);
        }
        // Its resources, and those of every node above it that it may inherit, by the names its
        // content uses.
        let used = self.c.page_use(p);
        let mut holders = vec![p];
        holders.extend(nodes_above(g, self.pages, &self.above, p));
        for h in holders {
            if let Some(r) = g.objs.get(&h).and_then(|l| l.value.get("Resources")) {
                self.resources(r, used.as_ref(), 1);
            }
        }
        while let Some(n) = self.todo.pop() {
            let v = &g.objs[&n].value;
            self.value(v, Some(n), 0);
        }
    }

    /// Object `n`, reached from what a flat page drew: counted (unless `count` is false, or it is a
    /// Type 3 font's dictionary), and followed; a font that is not Type 3 is neither.
    fn object(&mut self, n: u32, count: bool) {
        let g = self.g;
        if self.stop.contains(&n) {
            return;
        }
        let Some(l) = g.objs.get(&n) else { return };
        let stream = l.data.is_some();
        if !stream && is_plain_font(&l.value) {
            return;
        }
        if count && (stream || subtype(&l.value) != Some("Type3")) {
            self.out.insert(n);
        }
        if self.followed.insert(n) {
            self.todo.push(n);
        }
    }

    /// An object that holds resources (a dictionary of them, or of one kind): counted, but followed
    /// only by the names its owner uses (see [`Self::resources`]).
    fn holder(&mut self, n: u32) {
        if !self.stop.contains(&n) && self.g.objs.contains_key(&n) {
            self.out.insert(n);
        }
    }

    /// A value reached from what a flat page drew; `owner` is the object it is the whole value of.
    fn value(&mut self, v: &Obj, owner: Option<u32>, depth: usize) {
        if depth > MAX_DEPTH {
            return;
        }
        match v {
            Obj::Ref(n) => self.object(*n, true),
            Obj::Array(a) => {
                for x in a {
                    self.value(x, None, depth + 1);
                }
            }
            Obj::Dict(d) => {
                if owner.is_none() && is_plain_font(v) {
                    return;
                }
                for (k, x) in d {
                    self.entry(k, x, owner, depth);
                }
            }
            _ => {}
        }
    }

    /// The entry `k` (value `x`) of a dictionary (the whole value of `owner`, if any).
    fn entry(&mut self, k: &str, x: &Obj, owner: Option<u32>, depth: usize) {
        match k {
            k if UP.contains(&k) => {}
            "ColorSpace" | "CS" | "ProcSet" | "OC" => {}
            "Resources" => {
                let used = self.use_of(owner);
                self.resources(x, used.as_ref(), depth + 1);
            }
            "SMask" | "Group" => self.parameters(x, depth + 1),
            _ => self.value(x, None, depth + 1),
        }
    }

    /// A dictionary of parameters (a graphics state, a soft mask, a group): not counted itself,
    /// what it leads to is. A stream there (the soft mask of an image) is drawn.
    fn parameters(&mut self, x: &Obj, depth: usize) {
        match x {
            Obj::Ref(n) if !self.g.is_stream(*n) => self.object(*n, false),
            _ => self.value(x, None, depth),
        }
    }

    /// A dictionary of resources, followed through the entries `used` names (every entry when
    /// `None`), but for colour spaces and layers.
    fn resources(&mut self, x: &Obj, used: Option<&Use>, depth: usize) {
        if depth > MAX_DEPTH {
            return;
        }
        let g = self.g;
        let entries = match x {
            Obj::Ref(r) if !g.is_stream(*r) => {
                self.holder(*r);
                g.resolve(x)
            }
            Obj::Dict(_) => x,
            _ => return self.value(x, None, depth),
        };
        let Obj::Dict(entries) = entries else { return };
        for (k, sub) in entries {
            let Some(kind) = KINDS.iter().find(|kind| **kind == k.as_str()) else {
                if k != "ProcSet" {
                    self.value(sub, None, depth + 1);
                }
                continue;
            };
            if *kind == "ColorSpace" {
                continue;
            }
            let items = match sub {
                Obj::Ref(r) if !g.is_stream(*r) => {
                    self.holder(*r);
                    g.resolve(sub)
                }
                Obj::Dict(_) => sub,
                _ => {
                    self.value(sub, None, depth + 1);
                    continue;
                }
            };
            let Obj::Dict(items) = items else { continue };
            for (name, item) in items {
                if used.is_some_and(|u| !u.uses(kind, &name_bytes(name))) {
                    continue;
                }
                match *kind {
                    "ExtGState" => self.parameters(item, depth + 2),
                    "Properties" if is_layer(g, item) => {}
                    _ => self.value(item, None, depth + 2),
                }
            }
        }
    }

    /// What the content of the owner of resources (object `owner`, when it is a stream: a form, a
    /// tiling pattern, an appearance) uses of them; `None` when that is not known, and for any
    /// other owner (every resource is then followed). The resources of a Type 3 font are followed
    /// whole: its glyphs are counted themselves, so a page that stays and writes in the font is
    /// named whatever its glyphs draw.
    fn use_of(&mut self, owner: Option<u32>) -> Option<Use> {
        let n = owner.filter(|n| self.g.is_stream(*n))?;
        self.c.stream_use(n)
    }
}

/// Whether a value of `/Properties` is a layer: an optional content group or membership dictionary
/// (not a stream).
fn is_layer(g: &Graph, x: &Obj) -> bool {
    if matches!(x, Obj::Ref(n) if g.is_stream(*n)) {
        return false;
    }
    matches!(
        g.get(g.resolve(x), "Type").name(),
        Some("OCG") | Some("OCMD")
    )
}

/// The references of `v` that hold what they name: all but those of the keys that lead up or back
/// ([`UP`]).
fn held(v: &Obj, out: &mut Vec<u32>) {
    match v {
        Obj::Ref(n) => out.push(*n),
        Obj::Array(a) => a.iter().for_each(|x| held(x, out)),
        Obj::Dict(d) => d
            .iter()
            .filter(|(k, _)| !UP.contains(&k.as_str()))
            .for_each(|(_, x)| held(x, out)),
        _ => {}
    }
}

/// What is to be written, as the writer reaches it from the catalog and the document information,
/// and for each object what holds it there.
struct Output {
    /// Objects of the input that are written: as themselves, or as part of the merged content of a
    /// page.
    written: HashSet<u32>,
    holders: HashMap<u32, Vec<u32>>,
}

impl Output {
    fn of(g: &Graph, s: &Scrubber<'_>, info: Option<u32>) -> Output {
        let mut written = HashSet::new();
        let mut holders: HashMap<u32, Vec<u32>> = HashMap::new();
        let mut done = HashSet::new();
        let mut todo = vec![g.root];
        todo.extend(info);
        while let Some(n) = todo.pop() {
            if !kept(s, n) || !done.insert(n) {
                continue;
            }
            written.insert(n);
            if n >= FLAT {
                continue;
            }
            if n >= SYNTHETIC {
                for &p in &s.merged[(n - SYNTHETIC) as usize] {
                    written.insert(p);
                    holders.entry(p).or_default().push(n);
                }
                continue;
            }
            let v = &s.out[&n];
            let mut all = Vec::new();
            refs(v, &mut all);
            todo.extend(all.into_iter().filter(|m| kept(s, *m)));
            let mut by = Vec::new();
            held(v, &mut by);
            for m in by {
                if kept(s, m) {
                    holders.entry(m).or_default().push(n);
                }
            }
        }
        Output { written, holders }
    }

    /// Who keeps `kept` (objects the flat pages drew) in the file: the pages that stay and the
    /// annotations that stay that hold them, by any chain of references; anything else that does
    /// (or nothing at all) is the document's.
    fn holders_of(
        &self,
        g: &Graph,
        s: &Scrubber<'_>,
        pages: &[u32],
        flat: &HashSet<u32>,
        info: Option<u32>,
        kept: Vec<u32>,
    ) -> Shared {
        let index: HashMap<u32, u32> = pages
            .iter()
            .enumerate()
            .map(|(i, &p)| (p, i as u32))
            .collect();
        // The page of an annotation: the first page that stays and lists it, else its `/P`.
        let mut listed: HashMap<u32, u32> = HashMap::new();
        for (i, &p) in pages.iter().enumerate() {
            if flat.contains(&p) {
                continue;
            }
            if let Obj::Array(a) = g.get(&g.objs[&p].value, "Annots") {
                for x in a {
                    if let Obj::Ref(n) = x {
                        listed.entry(*n).or_insert(i as u32);
                    }
                }
            }
        }
        let mut out = Shared::default();
        let mut seen = HashSet::new();
        let mut todo = kept;
        while let Some(n) = todo.pop() {
            if !seen.insert(n) {
                continue;
            }
            if let Some(&i) = index.get(&n) {
                if flat.contains(&n) {
                    out.document = true;
                } else {
                    out.pages.push(i);
                }
                continue;
            }
            if n == g.root || Some(n) == info {
                out.document = true;
                continue;
            }
            if let Some(v) = s.out.get(&n).filter(|_| n < SYNTHETIC) {
                if classify::is_annotation(v) {
                    let page = listed.get(&n).copied().or_else(|| match v.get("P") {
                        Some(Obj::Ref(p)) => index.get(p).copied(),
                        _ => None,
                    });
                    match page {
                        Some(i) => {
                            out.annotations.push(n);
                            out.annotation_pages.push(i);
                        }
                        None => out.document = true,
                    }
                    continue;
                }
            }
            match self.holders.get(&n) {
                Some(h) => todo.extend(h.iter().copied()),
                None => out.document = true,
            }
        }
        for list in [
            &mut out.pages,
            &mut out.annotation_pages,
            &mut out.annotations,
        ] {
            list.sort_unstable();
            list.dedup();
        }
        out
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
