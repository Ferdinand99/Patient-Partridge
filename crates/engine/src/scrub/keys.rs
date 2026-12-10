//! What the scrub takes out of each object, and what it tells the writer about the rest.
//!
//! Every object that a chain of references from the trailer reaches is read (see [`Graph`]), and
//! each is given a new value: the entries of the places of the scrub taken out of every dictionary,
//! by what the dictionary is (a page, an annotation, a form field, an action, the catalog). A key
//! means one thing in one kind of dictionary and another elsewhere: `/T` is the author of a
//! comment and the name of a form field, `/Contents` is the text of a comment and the content of a
//! page, `/V` is the value of a field and the version of an encryption dictionary. So the scrub
//! looks at what a dictionary is before it takes a key out of it.
//!
//! Some objects go as a whole: an annotation of a kind the scrub takes out (a file attachment, a
//! pop-up, a widget of the form or of a signature, multimedia) and an action of a kind it takes out
//! (JavaScript, launching a program, a thread, multimedia). A reference to such an object is null
//! from then on, and the lists of annotations and form fields are written without it.
//!
//! What the writer is told: which streams are content (pages, forms, appearances, patterns, the
//! glyphs of Type 3 fonts), so that their comments (and, for the structure, their tags) are taken
//! out; and which pages have their content in several streams, which are written as one.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use partridge_pdftext::pdfobj::{Obj, NULL};
use partridge_pdftext::{canon, classify, form, shapes};
use partridge_protocol::{ScrubReport, ScrubSet};

use super::read::{Loaded, Source};
use super::{FlatPage, ScrubError};

/// Object numbers from here on name the merged content of a page (see [`Scrubber::merged`]).
pub const SYNTHETIC: u32 = 0x8000_0000;

/// Object numbers from here on name what a flat page is written with (see [`super::FlatPage`]):
/// `FLAT + 2 * i` the content of the `i`th flat page, `FLAT + 2 * i + 1` its image.
pub const FLAT: u32 = 0xC000_0000;

/// How deep the walks into the page tree, the field tree, name trees and nested values go.
const MAX_DEPTH: usize = 64;

/// The most entries of the trees of named destinations that are read.
const MAX_NAMES: usize = 1_000_000;

/// Every object that the trailer reaches, as it is in the file.
pub struct Graph {
    pub objs: BTreeMap<u32, Loaded>,
    pub trailer: Obj,
    pub root: u32,
    /// The objects that the file has and nothing reaches (left from older revisions, or the
    /// cross-reference stream of an input).
    pub unreached: u32,
}

fn refs(v: &Obj, out: &mut Vec<u32>) {
    match v {
        Obj::Ref(n) => out.push(*n),
        Obj::Array(a) => a.iter().for_each(|x| refs(x, out)),
        Obj::Dict(d) => d.iter().for_each(|(_, x)| refs(x, out)),
        _ => {}
    }
}

impl Graph {
    /// Reads every object that a chain of references from the trailer reaches. One that cannot be
    /// read refuses the whole scrub.
    pub fn load(src: &Source<'_>) -> Result<Graph, ScrubError> {
        let root = match src.trailer.get("Root") {
            Some(Obj::Ref(n)) if src.has(*n) => *n,
            _ => return Err(ScrubError::Unreadable("the trailer names no catalog")),
        };
        let mut objs = BTreeMap::new();
        let mut todo = Vec::new();
        refs(&src.trailer, &mut todo);
        while let Some(n) = todo.pop() {
            if objs.contains_key(&n) {
                continue;
            }
            let Some(l) = src.load(n)? else { continue };
            refs(&l.value, &mut todo);
            objs.insert(n, l);
        }
        direct_kinds(&mut objs);
        let unreached = src.numbers().filter(|n| !objs.contains_key(n)).count() as u32;
        if !matches!(objs.get(&root), Some(l) if l.value.is_dict()) {
            return Err(ScrubError::Unreadable("the catalog is not a dictionary"));
        }
        Ok(Graph {
            objs,
            trailer: src.trailer.clone(),
            root,
            unreached,
        })
    }

    /// A value with its references followed.
    pub fn resolve<'s>(&'s self, v: &'s Obj) -> &'s Obj {
        let mut cur = v;
        for _ in 0..16 {
            match cur {
                Obj::Ref(n) => match self.objs.get(n) {
                    Some(l) => cur = &l.value,
                    None => return &NULL,
                },
                _ => return cur,
            }
        }
        &NULL
    }

    pub fn get<'s>(&'s self, d: &'s Obj, key: &str) -> &'s Obj {
        d.get(key).map_or(&NULL, |v| self.resolve(v))
    }

    pub fn is_stream(&self, n: u32) -> bool {
        self.objs.get(&n).is_some_and(|l| l.data.is_some())
    }

    /// The pages in their order, each once (a node seen twice is not walked again).
    pub fn pages(&self) -> Vec<u32> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        if let Some(Obj::Ref(p)) = self.objs[&self.root].value.get("Pages") {
            self.walk_pages(*p, 0, &mut seen, &mut out);
        }
        out
    }

    /// The nodes of the page tree that the catalog's `/Pages` reaches through `/Kids` (the pages
    /// not counted), and for each page the nodes above it on that way, the nearest last. A node
    /// that names no `/Parent` is found this way too.
    pub fn page_nodes(&self) -> (HashSet<u32>, HashMap<u32, Vec<u32>>) {
        let mut nodes = HashSet::new();
        let mut above = HashMap::new();
        let mut seen = HashSet::new();
        let mut path = Vec::new();
        if let Some(Obj::Ref(p)) = self.objs[&self.root].value.get("Pages") {
            self.walk_nodes(*p, &mut seen, &mut path, &mut nodes, &mut above);
        }
        (nodes, above)
    }

    fn walk_nodes(
        &self,
        n: u32,
        seen: &mut HashSet<u32>,
        path: &mut Vec<u32>,
        nodes: &mut HashSet<u32>,
        above: &mut HashMap<u32, Vec<u32>>,
    ) {
        if path.len() > MAX_DEPTH || !seen.insert(n) {
            return;
        }
        let Some(l) = self.objs.get(&n) else { return };
        let d = &l.value;
        if is_page_node(d) {
            nodes.insert(n);
            path.push(n);
            if let Obj::Array(kids) = self.get(d, "Kids") {
                for k in kids {
                    if let Obj::Ref(k) = k {
                        self.walk_nodes(*k, seen, path, nodes, above);
                    }
                }
            }
            path.pop();
        } else if d.is_dict() {
            above.insert(n, path.clone());
        }
    }

    fn walk_pages(&self, n: u32, depth: usize, seen: &mut HashSet<u32>, out: &mut Vec<u32>) {
        if depth > MAX_DEPTH || !seen.insert(n) {
            return;
        }
        let Some(l) = self.objs.get(&n) else { return };
        let d = &l.value;
        if is_page_node(d) {
            if let Obj::Array(kids) = self.get(d, "Kids") {
                for k in kids {
                    if let Obj::Ref(k) = k {
                        self.walk_pages(*k, depth + 1, seen, out);
                    }
                }
            }
        } else if d.is_dict() {
            out.push(n);
        }
    }
}

fn name_is(d: &Obj, key: &str, value: &str) -> bool {
    d.get(key).and_then(Obj::name) == Some(value)
}

/// Whether a dictionary is a node of the page tree (not a page), as the walk of the pages reads it.
pub fn is_page_node(d: &Obj) -> bool {
    d.get("Type").and_then(Obj::name) == Some("Pages")
        || (d.get("Type").is_none() && d.get("Kids").is_some())
}

/// The place of the scrub that an action of type `s` belongs to, for the kinds that are always
/// taken out. The actions that name form fields go with the whole form (see `drop_kind`).
fn action_place(s: &str) -> Option<ScrubSet> {
    match s {
        "GoTo" | "GoToR" | "URI" | "Named" | "SubmitForm" | "ResetForm" | "Hide"
        | "SetOCGState" => None,
        "GoToE" => Some(ScrubSet::ATTACHMENTS),
        "Sound" | "Movie" | "Rendition" | "GoTo3DView" | "RichMediaExecute" => {
            Some(ScrubSet::MEDIA)
        }
        "Thread" => Some(ScrubSet::THREADS),
        // JavaScript, launching a program, importing data, and the kinds outside the profile.
        _ => Some(ScrubSet::SCRIPTS),
    }
}

/// The place of the scrub that an entry of the name dictionary belongs to.
fn names_place(key: &str) -> ScrubSet {
    match key {
        "Dests" => ScrubSet::DESTINATIONS,
        "EmbeddedFiles" => ScrubSet::ATTACHMENTS,
        "IDS" | "URLS" => ScrubSet::PIECE_INFO,
        "AlternatePresentations" | "Renditions" => ScrubSet::MEDIA,
        // JavaScript, named appearances, templates, and what else a name tree may hold.
        _ => ScrubSet::SCRIPTS,
    }
}

/// Explicit destinations by the name (`/Dests` of the catalog) and by the string (the `/Dests` tree
/// of `/Names`) that names them.
type Dests = (HashMap<Vec<u8>, Obj>, HashMap<Vec<u8>, Obj>);

fn refs_of(g: &Graph, v: &Obj) -> Vec<u32> {
    let list = match v {
        Obj::Ref(n) => match g.objs.get(n).map(|l| &l.value) {
            Some(Obj::Array(a)) => a.as_slice(),
            _ => return vec![*n],
        },
        Obj::Array(a) => a.as_slice(),
        _ => return Vec::new(),
    };
    list.iter()
        .filter_map(|x| match x {
            Obj::Ref(n) => Some(*n),
            _ => None,
        })
        .collect()
}

/// The document as the shared reading of the form sees it.
impl form::FormGraph for Graph {
    type D = Obj;

    fn dicts(&self, n: u32) -> Vec<&Obj> {
        self.objs
            .get(&n)
            .map(|l| &l.value)
            .filter(|o| o.is_dict())
            .into_iter()
            .collect()
    }

    fn refs(&self, d: &Obj, key: &str) -> Vec<u32> {
        d.get(key).map(|v| refs_of(self, v)).unwrap_or_default()
    }

    fn dicts_at<'a>(&'a self, d: &'a Obj, key: &str) -> Vec<&'a Obj> {
        match self.get(d, key) {
            o @ Obj::Dict(_) => vec![o],
            _ => Vec::new(),
        }
    }

    fn int(&self, d: &Obj, key: &str) -> Option<i64> {
        self.get(d, key).int()
    }

    fn each_dict(&self, f: &mut dyn FnMut(Option<u32>, &Obj)) {
        fn walk(o: &Obj, depth: usize, f: &mut dyn FnMut(Option<u32>, &Obj)) {
            if depth > MAX_DEPTH {
                return;
            }
            match o {
                Obj::Dict(d) => {
                    f(None, o);
                    for (_, v) in d {
                        walk(v, depth + 1, f);
                    }
                }
                Obj::Array(a) => a.iter().for_each(|x| walk(x, depth + 1, f)),
                _ => {}
            }
        }
        for (n, l) in &self.objs {
            match &l.value {
                o @ Obj::Dict(d) => {
                    f(Some(*n), o);
                    for (_, v) in d {
                        walk(v, 1, f);
                    }
                }
                o => walk(o, 1, f),
            }
        }
    }

    fn catalogs(&self) -> Vec<&Obj> {
        self.dicts(self.root)
    }
}

/// The objects that readers take for layer dictionaries by where they are named: the groups and
/// membership dictionaries that `/OCProperties` names (its groups, the states and order of its
/// configurations), that a membership dictionary names, and the value of every `/OC`, whatever
/// their `/Type` says (a dictionary of no type there is a group to PDFium and pdf.js).
fn layer_objects(g: &Graph) -> HashSet<u32> {
    let resolve = |x: &Obj| g.resolve(x).clone();
    let mut todo = Vec::new();
    if let Some(v) = g.objs[&g.root].value.get("OCProperties") {
        shapes::layer_refs(
            v,
            &shapes::Shape::Dict(&shapes::OC_PROPERTIES),
            &resolve,
            &mut todo,
        );
    }
    fn oc_values(o: &Obj, depth: usize, f: &mut dyn FnMut(&Obj)) {
        if depth > MAX_DEPTH * 4 {
            return;
        }
        match o {
            Obj::Dict(d) => {
                for (k, x) in d {
                    if k == "OC" {
                        f(x);
                    }
                    oc_values(x, depth + 1, f);
                }
            }
            Obj::Array(a) => a.iter().for_each(|x| oc_values(x, depth + 1, f)),
            _ => {}
        }
    }
    for l in g.objs.values() {
        oc_values(&l.value, 0, &mut |x| {
            shapes::layer_refs(x, &shapes::Shape::Layer, &resolve, &mut todo)
        });
    }
    let mut seen = HashSet::new();
    while let Some(n) = todo.pop() {
        if seen.len() > MAX_NAMES || !seen.insert(n) {
            continue;
        }
        if let Some(l) = g.objs.get(&n) {
            if l.value.is_dict() {
                let schema = shapes::layer_schema(&l.value);
                shapes::layer_refs(&l.value, &shapes::Shape::Dict(schema), &resolve, &mut todo);
            }
        }
    }
    seen
}

/// The objects that hold no drawing and that a reader finds by where they are named (outline
/// items, threads and beads, page labels, named destinations, the structure, navigation nodes, the
/// document information, marked-content properties), each with the shape its place gives it (see
/// [`shapes::objects`]): cut to that shape wherever they are written.
fn positioned_objects(g: &Graph) -> HashMap<u32, &'static shapes::Shape> {
    let resolve = |x: &Obj| g.resolve(x).clone();
    let mut roots = Vec::new();
    shapes::trailer_roots(&g.trailer, &mut roots);
    shapes::catalog_roots(&g.objs[&g.root].value, &|x| g.resolve(x), &mut roots);
    for p in g.pages() {
        shapes::page_roots(&g.objs[&p].value, &mut roots);
    }
    for l in g.objs.values() {
        shapes::keyed_roots(&l.value, &mut roots);
    }
    let mut out = HashMap::new();
    for (n, shape) in shapes::objects(&roots, &resolve) {
        out.entry(n).or_insert(shape);
    }
    out
}

/// Writes the kind of every dictionary (`/Type`, `/Subtype`, `/FT`, `/S`) as a name in place
/// when it was given by a reference to a name, before anything is classified: the classifier, the
/// profile and readers then read the same kind. A kind given by a reference to anything else stays
/// (the profile refuses it).
fn direct_kinds(objs: &mut BTreeMap<u32, Loaded>) {
    let names: HashMap<u32, Obj> = objs
        .iter()
        .filter(|(_, l)| matches!(l.value, Obj::Name(_)))
        .map(|(&n, l)| (n, l.value.clone()))
        .collect();
    fn walk(o: &mut Obj, names: &HashMap<u32, Obj>, depth: usize) {
        if depth > MAX_DEPTH * 4 {
            return;
        }
        match o {
            Obj::Dict(d) => {
                for (k, x) in d.iter_mut() {
                    if let Obj::Ref(n) = x {
                        if canon::KIND_KEYS.contains(&k.as_str()) {
                            if let Some(name) = names.get(n) {
                                *x = name.clone();
                            }
                            continue;
                        }
                    }
                    walk(x, names, depth + 1);
                }
            }
            Obj::Array(a) => a.iter_mut().for_each(|x| walk(x, names, depth + 1)),
            _ => {}
        }
    }
    for l in objs.values_mut() {
        walk(&mut l.value, &names, 0);
    }
}

/// The streams an appearance dictionary draws with: its normal, rollover and down appearances,
/// each a stream or a dictionary of states.
fn appearance_streams(g: &Graph, ap: &Obj) -> Vec<u32> {
    let mut out = Vec::new();
    let Obj::Dict(entries) = g.resolve(ap) else {
        return out;
    };
    for (_, x) in entries {
        match x {
            Obj::Ref(n) if g.is_stream(*n) => out.push(*n),
            _ => {
                if let Obj::Dict(states) = g.resolve(x) {
                    for (_, st) in states {
                        if let Obj::Ref(n) = st {
                            out.push(*n);
                        }
                    }
                }
            }
        }
    }
    out
}

/// The scrub of one file: the new value of each object, and what the writer needs to know.
pub struct Scrubber<'g> {
    g: &'g Graph,
    set: ScrubSet,
    pub report: ScrubReport,
    /// Objects that go as a whole.
    pub dropped: HashSet<u32>,
    /// Streams that are content.
    pub content: HashSet<u32>,
    /// The content streams of a page, written as one stream (`SYNTHETIC + index`).
    pub merged: Vec<Vec<u32>>,
    /// The new value of each object.
    pub out: BTreeMap<u32, Obj>,
    pages: HashSet<u32>,
    /// The appearance streams of the free text comments that go: an annotation that kept drawing
    /// with one of them would still show the comment's text.
    free_looks: HashSet<u32>,
    /// The objects that are layer dictionaries by where they are named (see
    /// [`layer_objects`]): cut to the schema of a group or a membership dictionary.
    layers: HashSet<u32>,
    /// The objects held to a shape by where they are named (see [`positioned_objects`]).
    positioned: HashMap<u32, &'static shapes::Shape>,
    /// The field tree of the form, as every reader may build it (see [`form::Form`]).
    form: form::Form,
    /// Named destinations: by name (the `/Dests` dictionary of the catalog) and by string (the
    /// `/Dests` tree of `/Names`), each the explicit destination it names.
    dests: Option<Dests>,
    /// The places the dictionary being written lost something of: each counts once for it (a
    /// field, a comment, a page), not once per key.
    pending: BTreeSet<u32>,
    /// True while the list of article threads of the catalog is written: a dictionary written in
    /// place there is a thread.
    in_threads: bool,
    /// The list of article threads, when it is an object of its own.
    threads_list: Option<u32>,
    /// The pages written as an image (see [`super::FlatPage`]), and each page object's place in it.
    pub flats: &'g [FlatPage],
    flat: HashMap<u32, usize>,
    /// With pages made flat: the nodes of the page tree above the pages, whose resources go (a
    /// form they name would otherwise stay in the file through them), and the resources each other
    /// page inherits from them, written onto that page instead.
    tree_nodes: HashSet<u32>,
    inherited_resources: HashMap<u32, Obj>,
    /// With pages made flat: what the content of each other owner of resources (a page, a form, a
    /// tiling pattern, an appearance, a Type 3 font) uses of them; its resources are cut to that.
    resource_use: HashMap<u32, super::usage::Use>,
    /// The owners whose content could not be read for sure: a file that keeps one is refused.
    pub unknown_use: HashSet<u32>,
    /// With pages made flat: what each glyph of a Type 3 font uses of the font's resources (by
    /// the stream of the glyph), `None` when it cannot be read; for the fonts written in place.
    glyph_use: HashMap<u32, Option<super::usage::Use>>,
    /// With pages made flat: the fonts the default appearances (`/DA`) of the form, of its fields
    /// and of the annotations that stay name; the default resources of the form (`/DR`) keep only
    /// those.
    form_use: super::usage::Use,
    /// Annotations of pages that stay that go with the flat pages (they draw what those drew), or,
    /// without flat pages, the annotations a redaction takes out (see [`Scrubber::also_drop`]).
    also: Vec<u32>,
    /// A redaction: every owner of resources keeps only what its own content uses of them, also
    /// without flat pages (the objects a redaction took off a page leave their resources behind).
    pub prune: bool,
    /// A redaction: the fields (and their widgets) whose value is emptied everywhere, by object.
    clear: HashSet<u32>,
    /// A redaction: the redaction marks of other programs written in place in a list of
    /// annotations go (see `super::Redaction::redact_marks_in_place`).
    pub redact_marks_in_place: bool,
    /// What went with the flat pages: links, other annotations, and widgets.
    pub flat_links: u32,
    pub flat_annots: u32,
    pub flat_widgets: u32,
}

impl<'g> Scrubber<'g> {
    pub fn new(g: &'g Graph, set: ScrubSet) -> Scrubber<'g> {
        Scrubber::with_flats(g, set, &[])
    }

    /// A scrub that also writes the pages of `flats` as an image and nothing else.
    pub fn with_flats(g: &'g Graph, set: ScrubSet, flats: &'g [FlatPage]) -> Scrubber<'g> {
        Scrubber {
            g,
            set,
            report: ScrubReport::default(),
            dropped: HashSet::new(),
            content: HashSet::new(),
            merged: Vec::new(),
            out: BTreeMap::new(),
            pages: g.pages().into_iter().collect(),
            form: form::Form::read(g),
            free_looks: HashSet::new(),
            layers: layer_objects(g),
            positioned: positioned_objects(g),
            dests: None,
            pending: BTreeSet::new(),
            in_threads: false,
            threads_list: match g.objs[&g.root].value.get("Threads") {
                Some(Obj::Ref(n)) => Some(*n),
                _ => None,
            },
            flats,
            flat: HashMap::new(),
            tree_nodes: HashSet::new(),
            inherited_resources: HashMap::new(),
            resource_use: HashMap::new(),
            unknown_use: HashSet::new(),
            glyph_use: HashMap::new(),
            form_use: super::usage::Use::default(),
            also: Vec::new(),
            prune: false,
            clear: HashSet::new(),
            redact_marks_in_place: false,
            flat_links: 0,
            flat_annots: 0,
            flat_widgets: 0,
        }
    }

    /// How many of the annotations of [`Scrubber::also_drop`] went.
    pub fn also_dropped(&self) -> u32 {
        self.also
            .iter()
            .filter(|n| self.dropped.contains(n))
            .count() as u32
    }

    /// Annotations (objects) of pages that stay that go with the flat pages: they draw what the
    /// flat pages drew. Without flat pages: the annotations a redaction takes out (each with the
    /// nodes of the form above it that are left with no widget). Set before [`Scrubber::run`].
    pub fn also_drop(&mut self, annotations: &[u32]) {
        self.also = annotations.to_vec();
    }

    /// The fields (and widgets) whose value a redaction empties everywhere: their `/V`, `/DV`,
    /// `/RV` and `/I`, and the appearances of their widgets, go. Set before [`Scrubber::run`].
    pub fn clear_values(&mut self, objects: &[u32]) {
        self.clear = objects.iter().copied().collect();
    }

    /// Whether resources are cut to what content uses: with pages made flat, or for a redaction.
    fn cuts(&self) -> bool {
        !self.flats.is_empty() || self.prune
    }

    /// Whether the value of this field or widget is emptied by a redaction.
    fn clears(&self, owner: Option<u32>) -> bool {
        owner.is_some_and(|n| self.clear.contains(&n))
    }

    /// Whether the scrub takes out `place`; the dictionary being written counts once for it.
    fn takes(&mut self, place: ScrubSet) -> bool {
        if self.set.contains(place) {
            self.pending.insert(place.bits());
            true
        } else {
            false
        }
    }

    /// Whether the scrub takes out `place`, without counting (the count is made elsewhere).
    fn takes_silently(&self, place: ScrubSet) -> bool {
        self.set.contains(place)
    }

    /// The node of the form a dictionary is (by its object, or by its own keys), if any.
    fn node(&self, owner: Option<u32>, d: &Obj) -> Option<form::Node> {
        self.form.node_of(owner, d)
    }

    /// Whether a dictionary is a field or a widget: by itself, or by where it sits in the form.
    fn is_field(&self, owner: Option<u32>, d: &Obj) -> bool {
        classify::is_field(d) || owner.is_some_and(|n| self.form.is_node(n))
    }

    /// Whether a dictionary goes as a whole, the place it belongs to, and whether it is counted
    /// there (a field of a signature is not: its widget is).
    fn drop_kind(&mut self, owner: Option<u32>, d: &Obj) -> Option<(ScrubSet, bool)> {
        if !d.is_dict() {
            return None;
        }
        if let Some(sub) = classify::annotation_subtype(d) {
            let place = match sub {
                "FileAttachment" => ScrubSet::ATTACHMENTS,
                "Sound" | "Movie" | "Screen" | "RichMedia" | "3D" => ScrubSet::MEDIA,
                "Popup" => ScrubSet::POPUPS,
                // A free text comment draws its text: it goes with the text of comments.
                "FreeText" => ScrubSet::ANNOT_CONTENTS,
                // A signature counts as a signature, also when the whole form goes: when any
                // reading of the form makes it one.
                "Widget"
                    if self.set.contains(ScrubSet::SIGNATURES)
                        && self.node(owner, d).is_some_and(|n| n.is_signature()) =>
                {
                    ScrubSet::SIGNATURES
                }
                "Widget" => ScrubSet::FORM,
                _ => return None,
            };
            // A widget is counted as a field when it is its own field (it names no parent);
            // otherwise its field counts.
            let counted = sub != "Widget" || self.g.get(d, "Parent") == &NULL;
            return self.set.contains(place).then_some((place, counted));
        }
        if self.is_field(owner, d) {
            // A field counts once: a field whose kids are all widgets, or one with no kids (a
            // node with fields below it is counted through them).
            let terminal = form::FormGraph::refs(self.g, d, "Kids").iter().all(|k| {
                self.g
                    .objs
                    .get(k)
                    .is_some_and(|l| classify::is_widget(&l.value))
            });
            if self.set.contains(ScrubSet::SIGNATURES)
                && self.node(owner, d).is_some_and(|n| n.is_signature())
            {
                return Some((ScrubSet::SIGNATURES, terminal));
            }
            if self.set.contains(ScrubSet::FORM) {
                return Some((ScrubSet::FORM, terminal));
            }
        }
        if let Some(s) = classify::action_type(d) {
            if let Some(place) = action_place(s) {
                return self.set.contains(place).then_some((place, true));
            }
            // An action that names fields (by reference or by name) goes with the whole form.
            if self.set.contains(ScrubSet::FORM) && classify::FIELD_ACTIONS.contains(&s) {
                return Some((ScrubSet::FORM, true));
            }
            // A go-to whose named destination is not there goes with the named destinations.
            if s == "GoTo"
                && self.set.contains(ScrubSet::DESTINATIONS)
                && matches!(self.g.get(d, "D"), Obj::Name(_) | Obj::Str(_))
                && self.named(self.g.get(d, "D").clone()).is_none()
            {
                return Some((ScrubSet::DESTINATIONS, false));
            }
        }
        None
    }

    /// Runs the scrub over every object.
    pub fn run(&mut self) -> Result<(), ScrubError> {
        let g = self.g;
        let pages: Vec<u32> = g.pages();
        if pages.is_empty() {
            return Err(ScrubError::Unreadable("the document has no pages"));
        }
        if !self.flats.is_empty() {
            self.flat_drops(&pages)?;
        } else if !self.also.is_empty() {
            let gone: BTreeSet<u32> = self
                .also
                .iter()
                .copied()
                .filter(|n| g.objs.contains_key(n))
                .collect();
            self.drop_annotations(gone);
        }
        // What goes as a whole, first, so that the lists that name it can leave it out.
        let mut gone_as: HashMap<u32, ScrubSet> = HashMap::new();
        for (&n, l) in &g.objs {
            if l.data.is_some() || n == g.root || self.pages.contains(&n) {
                continue;
            }
            if let Some((place, counted)) = self.drop_kind(Some(n), &l.value) {
                self.dropped.insert(n);
                gone_as.insert(n, place);
                if counted {
                    self.report.add(place, 1);
                }
            }
        }
        for (&n, &place) in &gone_as {
            let d = &g.objs[&n].value;
            if place == ScrubSet::ANNOT_CONTENTS && name_is(d, "Subtype", "FreeText") {
                self.free_looks
                    .extend(appearance_streams(g, g.get(d, "AP")));
            }
        }
        if !self.flats.is_empty() {
            self.form_use = self.form_fonts();
        }
        for (&n, l) in &g.objs {
            // What goes was counted as a whole above: its own keys do not count again for the
            // place it went with (they still count for the others, such as the value of a field
            // that goes with the whole form).
            let before = gone_as.get(&n).map(|&p| (p, self.report.count(p)));
            self.in_threads = self.threads_list == Some(n);
            let value = self.tx(&l.value, Some(n), 0);
            self.in_threads = false;
            let value = value?;
            if let Some((place, count)) = before {
                self.report.counts.retain(|(p, _)| *p != place);
                if count > 0 {
                    self.report.add(place, count);
                }
            }
            self.out.insert(n, value);
        }
        Ok(())
    }

    /// What goes with the pages made flat: every annotation they list that no other page lists
    /// (a link, a comment, a widget), and every node of the form whose widgets all go that way (a
    /// field shown only on those pages, with its value; a field with no widget at all is shown on
    /// no page and stays). A field that a page which stays shows keeps its value there.
    fn flat_drops(&mut self, pages: &[u32]) -> Result<(), ScrubError> {
        let g = self.g;
        for (i, f) in self.flats.iter().enumerate() {
            let n = *pages.get(f.index).ok_or(ScrubError::Unreadable(
                "a page to make flat is not in the page tree",
            ))?;
            if self.flat.insert(n, i).is_some() {
                return Err(ScrubError::Unreadable(
                    "a page is named twice to be made flat",
                ));
            }
        }
        // The nodes above every page, and what each page inherits of their resources.
        for &p in pages {
            let mut at = p;
            let mut inherited = g.objs[&p].value.get("Resources").is_some();
            for _ in 0..MAX_DEPTH {
                let Some(Obj::Ref(up)) = g.objs.get(&at).and_then(|l| l.value.get("Parent")) else {
                    break;
                };
                let up = *up;
                if !g.objs.contains_key(&up) {
                    break;
                }
                let new_node = self.tree_nodes.insert(up);
                if !inherited {
                    if let Some(r) = g.objs[&up].value.get("Resources") {
                        if !self.flat.contains_key(&p) {
                            self.inherited_resources.insert(p, r.clone());
                        }
                        inherited = true;
                    }
                }
                if !new_node && inherited {
                    break;
                }
                at = up;
            }
        }
        // And every node the catalog reaches through the lists of kids: a node whose pages do not
        // name it as their parent loses its resources too (pages inherit only through `/Parent`,
        // so what such a node holds is drawn by none of them).
        self.tree_nodes.extend(g.page_nodes().0);
        let listed = |p: u32| -> Vec<u32> {
            match g.get(&g.objs[&p].value, "Annots") {
                Obj::Array(a) => a
                    .iter()
                    .filter_map(|x| match x {
                        Obj::Ref(n) => Some(*n),
                        _ => None,
                    })
                    .collect(),
                _ => Vec::new(),
            }
        };
        let mut kept: HashSet<u32> = HashSet::new();
        let mut on_flat: BTreeSet<u32> = BTreeSet::new();
        for &p in pages {
            if self.flat.contains_key(&p) {
                on_flat.extend(listed(p));
            } else {
                kept.extend(listed(p));
            }
        }
        let mut gone: BTreeSet<u32> = on_flat
            .into_iter()
            .filter(|n| !kept.contains(n) && g.objs.contains_key(n))
            .collect();
        // And the annotations of pages that stay that draw what the flat pages drew, when they
        // are to go with them (see `super::apply_flat_with`).
        gone.extend(self.also.iter().copied().filter(|n| g.objs.contains_key(n)));
        self.drop_annotations(gone);
        Ok(())
    }

    /// Takes the annotations `gone` out (counted by kind), and every node of the form above them
    /// that has widgets below it and is left with none.
    fn drop_annotations(&mut self, gone: BTreeSet<u32>) {
        let g = self.g;
        for &n in &gone {
            let d = &g.objs[&n].value;
            match classify::annotation_subtype(d) {
                Some("Link") => self.flat_links += 1,
                Some("Widget") => self.flat_widgets += 1,
                _ if self.form.is_node(n) => self.flat_widgets += 1,
                _ => self.flat_annots += 1,
            }
            self.dropped.insert(n);
        }
        // The nodes above: one goes when it has widgets below it and every one of them went.
        let nodes: Vec<u32> = self.form.numbers().collect();
        for n in nodes {
            if gone.contains(&n) {
                continue;
            }
            let mut widgets = 0usize;
            let mut all_gone = true;
            let mut seen = HashSet::new();
            let mut todo = vec![n];
            while let Some(m) = todo.pop() {
                if !seen.insert(m) || seen.len() > 100_000 {
                    continue;
                }
                let is_widget = g
                    .objs
                    .get(&m)
                    .is_some_and(|l| classify::is_widget(&l.value));
                if is_widget || gone.contains(&m) {
                    widgets += 1;
                    all_gone &= gone.contains(&m);
                }
                todo.extend(self.form.kids(m));
            }
            if widgets > 0 && all_gone {
                self.dropped.insert(n);
            }
        }
    }

    fn tx(&mut self, v: &Obj, owner: Option<u32>, depth: usize) -> Result<Obj, ScrubError> {
        if depth > MAX_DEPTH * 4 {
            return Err(ScrubError::Unreadable("values nested too deep"));
        }
        if let (Obj::Dict(d), Some(shape)) = (
            v,
            owner
                .filter(|n| !self.layers.contains(n))
                .and_then(|n| self.positioned.get(&n).copied()),
        ) {
            // A dictionary that a reader finds by its place: the keys of its list, at every level.
            let g = self.g;
            let mut dropped = 0;
            let fitted = shapes::fit(v, shape, &|x| g.resolve(x).clone(), &mut dropped);
            if dropped > 0 {
                self.report.add(ScrubSet::PIECE_INFO, 1);
            }
            return Ok(match &fitted {
                Some(f @ Obj::Dict(fd)) => Obj::Dict(self.tx_dict(f, fd, owner, depth)?),
                _ => Obj::Dict(self.tx_dict(v, d, owner, depth)?),
            });
        }
        Ok(match v {
            Obj::Dict(d) => match owner
                .filter(|n| self.layers.contains(n))
                .map(|_| shapes::layer_schema(v))
                .or_else(|| shapes::schema_of_type(v))
            {
                // Optional content groups and membership dictionaries: the keys of the
                // specification, at every level.
                Some(schema) => {
                    let g = self.g;
                    let mut dropped = 0;
                    let fitted =
                        shapes::fit_dictionary(v, schema, &|x| g.resolve(x).clone(), &mut dropped);
                    if dropped > 0 {
                        self.report.add(ScrubSet::PIECE_INFO, 1);
                    }
                    match &fitted {
                        Obj::Dict(fd) => Obj::Dict(self.tx_dict(&fitted, fd, owner, depth)?),
                        _ => Obj::Dict(self.tx_dict(v, d, owner, depth)?),
                    }
                }
                None => Obj::Dict(self.tx_dict(v, d, owner, depth)?),
            },
            Obj::Array(a) => Obj::Array(
                a.iter()
                    .map(|x| self.tx(x, None, depth + 1))
                    .collect::<Result<_, _>>()?,
            ),
            Obj::Real(r) if !r.is_finite() => {
                return Err(ScrubError::Unreadable("a number that is not finite"))
            }
            other => other.clone(),
        })
    }

    /// A list of annotations, fields or actions without what goes: references to dropped objects
    /// or to nothing, and dictionaries that go. A reference to an array is read in its place.
    fn pruned(&mut self, v: &Obj, depth: usize) -> Result<Obj, ScrubError> {
        let items: Vec<Obj> = match self.g.resolve(v) {
            Obj::Array(a) => a.clone(),
            _ => return self.tx(v, None, depth + 1),
        };
        let mut keep = Vec::with_capacity(items.len());
        for x in &items {
            match x {
                Obj::Ref(n) if self.dropped.contains(n) || !self.g.objs.contains_key(n) => {}
                Obj::Null => {}
                Obj::Dict(_)
                    if self.redact_marks_in_place
                        && classify::annotation_subtype(x) == Some("Redact") => {}
                Obj::Dict(_) => {
                    if let Some((place, counted)) = self.drop_kind(None, x) {
                        if counted {
                            self.report.add(place, 1);
                        }
                    } else {
                        keep.push(self.tx(x, None, depth + 1)?);
                    }
                }
                other => keep.push(self.tx(other, None, depth + 1)?),
            }
        }
        Ok(Obj::Array(keep))
    }

    /// An action value (`/A`, `/Next`): `None` when it goes.
    fn action_value(&mut self, v: &Obj, depth: usize) -> Result<Option<Obj>, ScrubError> {
        match v {
            Obj::Ref(n) if self.dropped.contains(n) => Ok(None),
            Obj::Dict(_) => match self.drop_kind(None, v) {
                Some((place, counted)) => {
                    if counted {
                        self.report.add(place, 1);
                    }
                    Ok(None)
                }
                None => Ok(Some(self.tx(v, None, depth + 1)?)),
            },
            Obj::Array(_) => Ok(Some(self.pruned(v, depth)?)),
            other => Ok(Some(self.tx(other, None, depth + 1)?)),
        }
    }

    /// The explicit destination that a named destination (a name or a string) names.
    fn named(&mut self, key: Obj) -> Option<Obj> {
        if self.dests.is_none() {
            self.dests = Some(self.read_dests());
        }
        let (by_name, by_string) = self.dests.as_ref()?;
        match key {
            Obj::Name(n) => by_name
                .get(&n.chars().map(|c| c as u8).collect::<Vec<u8>>())
                .or_else(|| by_string.get(&n.chars().map(|c| c as u8).collect::<Vec<u8>>()))
                .cloned(),
            Obj::Str(s) => by_string.get(&s).or_else(|| by_name.get(&s)).cloned(),
            _ => None,
        }
    }

    fn read_dests(&self) -> Dests {
        let g = self.g;
        let cat = &g.objs[&g.root].value;
        let explicit = |v: &Obj| -> Option<Obj> {
            match g.resolve(v) {
                a @ Obj::Array(_) => Some(a.clone()),
                d @ Obj::Dict(_) => match g.get(d, "D") {
                    a @ Obj::Array(_) => Some(a.clone()),
                    _ => None,
                },
                _ => None,
            }
        };
        let mut by_name = HashMap::new();
        if let Obj::Dict(d) = g.get(cat, "Dests") {
            for (k, v) in d {
                if let Some(e) = explicit(v) {
                    by_name.insert(k.chars().map(|c| c as u8).collect(), e);
                }
            }
        }
        let mut by_string = HashMap::new();
        let tree = g.get(g.get(cat, "Names"), "Dests").clone();
        for_each_name(g, &tree, &mut |k, v| {
            if let (Obj::Str(k), Some(e)) = (g.resolve(k), explicit(v)) {
                by_string.insert(k.clone(), e);
            }
        });
        (by_name, by_string)
    }

    /// Marks the streams of an appearance dictionary (or of a dictionary of its states) as
    /// content.
    fn mark_forms(&mut self, v: &Obj, depth: usize) {
        if depth > 2 {
            return;
        }
        match v {
            Obj::Ref(n) if self.g.is_stream(*n) => {
                self.content.insert(*n);
            }
            _ => {
                if let Obj::Dict(d) = self.g.resolve(v) {
                    for (_, x) in d.clone() {
                        self.mark_forms(&x, depth + 1);
                    }
                }
            }
        }
    }

    /// The content of a page: one stream as it is, several merged into one.
    fn page_contents(&mut self, v: &Obj) -> Result<Obj, ScrubError> {
        match v {
            Obj::Ref(n) if self.g.is_stream(*n) => {
                self.content.insert(*n);
                Ok(v.clone())
            }
            _ => match self.g.resolve(v) {
                Obj::Array(items) => {
                    let mut streams = Vec::new();
                    for x in items {
                        match x {
                            Obj::Ref(n) if self.g.is_stream(*n) => streams.push(*n),
                            // Not a list of streams: left for the profile to refuse.
                            _ => return self.tx(v, None, 1),
                        }
                    }
                    match streams[..] {
                        [] => Ok(Obj::Array(Vec::new())),
                        [one] => {
                            self.content.insert(one);
                            Ok(Obj::Ref(one))
                        }
                        _ => {
                            self.merged.push(streams);
                            Ok(Obj::Ref(SYNTHETIC + (self.merged.len() - 1) as u32))
                        }
                    }
                }
                _ => self.tx(v, None, 1),
            },
        }
    }

    /// The marked-content properties of resources, without those of the structure: only optional
    /// content groups and membership dictionaries stay.
    fn properties(&mut self, v: &Obj, depth: usize) -> Result<Obj, ScrubError> {
        let Obj::Dict(entries) = self.g.resolve(v) else {
            return self.tx(v, None, depth + 1);
        };
        let mut keep = Vec::new();
        for (k, x) in entries.clone() {
            let t = self
                .g
                .get(self.g.resolve(&x), "Type")
                .name()
                .map(str::to_owned);
            if matches!(t.as_deref(), Some("OCG" | "OCMD")) {
                keep.push((k, self.tx(&x, None, depth + 1)?));
            } else {
                self.pending.insert(ScrubSet::STRUCTURE.bits());
            }
        }
        Ok(Obj::Dict(keep))
    }

    /// A value cut to the shape the specification gives it (see [`shapes::fit`]): what goes is
    /// private data of an application. `None` when nothing of it has the shape.
    fn shaped(
        &mut self,
        v: &Obj,
        shape: &shapes::Shape,
        depth: usize,
    ) -> Result<Option<Obj>, ScrubError> {
        let g = self.g;
        let mut dropped = 0;
        let fitted = shapes::fit(v, shape, &|x| g.resolve(x).clone(), &mut dropped);
        if dropped > 0 {
            self.takes(ScrubSet::PIECE_INFO);
        }
        match fitted {
            Some(x) => Ok(Some(self.tx(&x, None, depth + 1)?)),
            None => Ok(None),
        }
    }

    /// The name dictionary without the trees that go. The named destinations and the attached
    /// files count one for each name.
    fn names(&mut self, v: &Obj, depth: usize) -> Result<Obj, ScrubError> {
        let Obj::Dict(entries) = self.g.resolve(v) else {
            return self.tx(v, None, depth + 1);
        };
        let mut keep = Vec::new();
        for (k, x) in entries.clone() {
            let place = names_place(&k);
            if place == ScrubSet::DESTINATIONS || place == ScrubSet::ATTACHMENTS {
                if self.takes_silently(place) {
                    let mut count = 0u32;
                    for_each_name(self.g, self.g.resolve(&x), &mut |_, _| count += 1);
                    self.report.add(place, count.max(1));
                    continue;
                }
            } else if self.takes(place) {
                continue;
            }
            keep.push((k, self.tx(&x, None, depth + 1)?));
        }
        Ok(Obj::Dict(keep))
    }

    fn tx_dict(
        &mut self,
        whole: &Obj,
        entries: &[(String, Obj)],
        owner: Option<u32>,
        depth: usize,
    ) -> Result<Vec<(String, Obj)>, ScrubError> {
        let outer = std::mem::take(&mut self.pending);
        let result = self.tx_dict_inner(whole, entries, owner, depth);
        for bits in std::mem::replace(&mut self.pending, outer) {
            if let Some(place) = ScrubSet::from_bits(bits) {
                self.report.add(place, 1);
            }
        }
        result
    }

    fn tx_dict_inner(
        &mut self,
        whole: &Obj,
        entries: &[(String, Obj)],
        owner: Option<u32>,
        depth: usize,
    ) -> Result<Vec<(String, Obj)>, ScrubError> {
        let g = self.g;
        if let Some(&i) = owner.and_then(|n| self.flat.get(&n)) {
            return self.flat_page(entries, i, depth);
        }
        let catalog = owner == Some(g.root);
        let page = owner.is_some_and(|n| self.pages.contains(&n));
        let stream = owner.is_some_and(|n| g.is_stream(n));
        let annot = classify::is_annotation(whole);
        let widget = classify::is_widget(whole);
        let field = self.is_field(owner, whole);
        let action = classify::action_type(whole).map(str::to_owned);
        let type3 = name_is(whole, "Subtype", "Type3");
        let pages_node = name_is(whole, "Type", "Pages");
        // An article thread: by its type, by its place (named by the catalog's `/Threads`), or
        // written in place in that list. Its `/I` is the thread's information; no other `/I` is
        // (a button's `/MK /I` is its icon).
        let thread = name_is(whole, "Type", "Thread")
            || owner
                .and_then(|n| self.positioned.get(&n))
                .is_some_and(|s| shapes::is_thread(s))
            || (owner.is_none() && self.in_threads);
        let node = if field || widget {
            self.node(owner, whole)
        } else {
            None
        };
        // A button by every reading of the form (its appearance shows a state, which is set to
        // off). A field of no known type, or of several, is taken for one that shows its value.
        let button = node.as_ref().is_some_and(form::Node::is_button);
        let push_button = node.as_ref().is_some_and(form::Node::is_push_button);
        let shows_value = (widget || field) && !button;
        let mut out = Vec::with_capacity(entries.len());
        for (k, v) in entries {
            let gone = match k.as_str() {
                "Metadata" => self.takes(ScrubSet::METADATA),
                "PieceInfo" | "SeparationInfo" | "OPI" | "Alternates" => {
                    self.takes(ScrubSet::PIECE_INFO)
                }
                "SpiderInfo" if catalog => self.takes(ScrubSet::PIECE_INFO),
                // Optional content: who made a group or a configuration, and keys of no reader.
                // Data of other programs on pages and annotations: geospatial viewports and
                // measures, colours of the boxes for prepress, transitions of a presentation.
                _ if page && shapes::PAGE_PRIVATE.contains(&k.as_str()) => {
                    self.takes(ScrubSet::PIECE_INFO)
                }
                _ if annot && shapes::ANNOT_PRIVATE.contains(&k.as_str()) => {
                    self.takes(ScrubSet::PIECE_INFO)
                }
                "Thumb" => self.takes(ScrubSet::THUMBNAILS),
                // A node of the page tree loses its resources when pages are made flat: each page
                // that inherited them has them written onto it (below).
                "Resources" if owner.is_some_and(|n| self.tree_nodes.contains(&n)) => true,
                "AF" | "EF" | "RF" | "EmbeddedFiles" | "Collection" => {
                    self.takes(ScrubSet::ATTACHMENTS)
                }
                "JavaScript" | "JS" | "AA" | "XFA" => self.takes(ScrubSet::SCRIPTS),
                "OpenAction" if catalog => self.takes(ScrubSet::SCRIPTS),
                "3DD" | "3DA" | "RichMediaContent" | "RichMediaSettings" => {
                    self.takes(ScrubSet::MEDIA)
                }
                "StructTreeRoot" | "StructParents" | "StructParent" => {
                    self.takes(ScrubSet::STRUCTURE)
                }
                "MarkInfo" if catalog => self.takes(ScrubSet::STRUCTURE),
                // The rich text of a comment is the text of the comment.
                "RC" if annot && !widget && self.set.contains(ScrubSet::ANNOT_CONTENTS) => {
                    self.takes(ScrubSet::ANNOT_CONTENTS)
                }
                "RC" => self.takes(ScrubSet::RICH_TEXT),
                "RV" if field => {
                    self.takes(ScrubSet::RICH_TEXT)
                        | self.takes(ScrubSet::FIELD_VALUES)
                        | self.clears(owner)
                }
                "V" | "DV" | "I" if field => {
                    self.takes(ScrubSet::FIELD_VALUES) | self.clears(owner)
                }
                // A widget of a field whose value a redaction empties: its look showed the value,
                // and its state (`/AS`, the name of the look it shows: `/Yes` of a check box, the
                // chosen button of a radio group) still says it. With no look and no state left the
                // widget is off, as its field has no value.
                "AP" | "AS" if widget && self.clears(owner) => true,
                // The information of an article thread (its title, author, dates, producer): the
                // document's properties for that thread.
                "I" if thread && g.resolve(v).is_dict() => self.takes(ScrubSet::INFO),
                // The seed value (`/SV`) and the lock (`/Lock`) of a signature field are not what
                // was typed or chosen: they are what the author of the form asks of a signature
                // made in it. They stay, cut to their lists (below), and go with the field when
                // the signature fields go.
                "Opt" if field && button => self.takes(ScrubSet::FIELD_VALUES),
                // An appearance that a free text comment that goes drew with as well.
                "AP" if annot
                    && !self.free_looks.is_empty()
                    && !owner.is_some_and(|n| self.dropped.contains(&n))
                    && appearance_streams(g, v)
                        .iter()
                        .any(|n| self.free_looks.contains(n)) =>
                {
                    self.takes(ScrubSet::ANNOT_CONTENTS)
                }
                // Counted with the value it shows (on the field), or by itself when neither the
                // widget nor its parent holds one (the appearance is then all there is of it).
                "AP" if shows_value => {
                    let parent = g.get(whole, "Parent");
                    let valued = |d: &Obj| ["V", "DV"].iter().any(|k| *g.get(d, k) != Obj::Null);
                    if valued(whole) || valued(parent) {
                        self.takes_silently(ScrubSet::FIELD_VALUES)
                    } else {
                        self.takes(ScrubSet::FIELD_VALUES)
                    }
                }
                "SigFlags" => self.takes_silently(ScrubSet::SIGNATURES),
                "T" | "CreationDate" if annot && !widget => self.takes(ScrubSet::ANNOT_AUTHORS),
                "M" if annot => self.takes(ScrubSet::ANNOT_AUTHORS),
                "Contents" if annot => self.takes(ScrubSet::ANNOT_CONTENTS),
                "Subj" if annot && !widget => self.takes(ScrubSet::ANNOT_CONTENTS),
                "Popup" if annot => self.takes(ScrubSet::POPUPS),
                "B" if page => self.takes_silently(ScrubSet::THREADS),
                "Threads" if catalog => {
                    let gone = self.takes_silently(ScrubSet::THREADS);
                    if gone {
                        let n = g.resolve(v).array().map_or(1, |a| a.len().max(1));
                        self.report.add(ScrubSet::THREADS, n as u32);
                    }
                    gone
                }
                "Outlines" if catalog => {
                    let gone = self.takes_silently(ScrubSet::OUTLINES);
                    if gone {
                        self.report
                            .add(ScrubSet::OUTLINES, outline_items(g, v).max(1));
                    }
                    gone
                }
                "Dests" if catalog => {
                    let gone = self.takes_silently(ScrubSet::DESTINATIONS);
                    if gone {
                        let n = g.resolve(v).entries().len().max(1);
                        self.report.add(ScrubSet::DESTINATIONS, n as u32);
                    }
                    gone
                }
                "PageLabels" if catalog => self.takes(ScrubSet::PAGE_LABELS),
                "AcroForm" if catalog => {
                    self.takes_silently(ScrubSet::FORM) || self.form_left_empty(v)
                }
                // Void after any rewrite: the permissions and the validation data of signatures,
                // and a legal attestation. Always taken out (outside the profile).
                "Perms" | "Legal" | "DSS" if catalog => {
                    self.report.add(ScrubSet::ONE_REVISION, 1);
                    true
                }
                "CIDToGIDMap" if type3 => true,
                // PDFium's own mark on an annotation whose appearance it made: outside the
                // profile, and of no use to any reader.
                "PDFIUM_HasGeneratedAP" if annot => true,
                "Type" if stream && matches!(v, Obj::Name(t) if t == "Stream") => true,
                _ => false,
            };
            if gone {
                continue;
            }
            let value = match k.as_str() {
                "AS" if widget
                    && self.set.contains(ScrubSet::FIELD_VALUES)
                    && button
                    && !push_button =>
                {
                    // The state that shows the value: off, when the appearance has one that the
                    // rewrite keeps (an entry that names nothing is null, and goes).
                    let kept = |v: &Obj| {
                        !matches!(g.resolve(v), Obj::Null)
                            && !matches!(v, Obj::Ref(n) if self.dropped.contains(n))
                    };
                    let off = matches!(
                        g.get(g.get(whole, "AP"), "N"),
                        Obj::Dict(states) if states.iter().any(|(s, v)| s == "Off" && kept(v))
                    );
                    if !off {
                        continue;
                    }
                    Obj::Name("Off".to_owned())
                }
                "Contents" if page => self.page_contents(v)?,
                // With pages made flat, every owner of resources keeps only what its own content
                // uses of them (see `cut_resources`).
                "Resources" if self.cuts() => {
                    let cut = self.cut_resources(owner, whole, v)?;
                    self.tx(&cut, None, depth + 1)?
                }
                // The default resources of the form (of the form, or of a field that has its own):
                // the fonts its default appearances name, nothing else.
                "DR" if !self.flats.is_empty() => match self.form_resources(v) {
                    Some(x) => self.tx(&x, None, depth + 1)?,
                    None => continue,
                },
                "AP" if annot || field => {
                    self.mark_forms(v, 0);
                    self.tx(v, None, depth + 1)?
                }
                "MK" => {
                    // The icons of a button are forms.
                    for key in ["I", "RI", "IX"] {
                        if let Some(Obj::Ref(n)) = g.resolve(v).get(key) {
                            if g.is_stream(*n) {
                                self.content.insert(*n);
                            }
                        }
                    }
                    self.tx(v, None, depth + 1)?
                }
                "CharProcs" if type3 => {
                    if let Obj::Dict(procs) = g.resolve(v) {
                        for (_, p) in procs {
                            if let Obj::Ref(n) = p {
                                if g.is_stream(*n) {
                                    self.content.insert(*n);
                                }
                            }
                        }
                    }
                    self.tx(v, None, depth + 1)?
                }
                "Names" if catalog => self.names(v, depth)?,
                "ViewerPreferences" if catalog => {
                    match self.shaped(
                        v,
                        &shapes::Shape::Dict(&shapes::VIEWER_PREFERENCES),
                        depth,
                    )? {
                        Some(x) => x,
                        None => continue,
                    }
                }
                "OCProperties" if catalog => {
                    match self.shaped(v, &shapes::Shape::Dict(&shapes::OC_PROPERTIES), depth)? {
                        Some(x) => x,
                        None => continue,
                    }
                }
                "MarkInfo" if catalog => {
                    match self.shaped(v, &shapes::Shape::Dict(&shapes::MARK_INFO), depth)? {
                        Some(x) => x,
                        None => continue,
                    }
                }
                // An inline layer dictionary (one by a reference is cut where it is written).
                "OC" => match self.shaped(v, &shapes::Shape::Layer, depth)? {
                    Some(x) => x,
                    None => continue,
                },
                "BS" if annot => {
                    match self.shaped(v, &shapes::Shape::Dict(&shapes::BORDER_STYLE), depth)? {
                        Some(x) => x,
                        None => continue,
                    }
                }
                "BE" if annot => {
                    match self.shaped(v, &shapes::Shape::Dict(&shapes::BORDER_EFFECT), depth)? {
                        Some(x) => x,
                        None => continue,
                    }
                }
                "Properties" if self.set.contains(ScrubSet::STRUCTURE) => {
                    let kept = self.properties(v, depth)?;
                    match self.shaped(&kept, &shapes::PROPERTIES, depth)? {
                        Some(x) => x,
                        None => continue,
                    }
                }
                // Dictionaries that a reader finds by their place, written in place here (those
                // that a reference names are cut where they are written).
                _ if catalog && shapes::CATALOG_PARTS.iter().any(|(p, _)| p == k) => {
                    let shape = shapes::CATALOG_PARTS
                        .iter()
                        .find(|(p, _)| p == k)
                        .unwrap()
                        .1;
                    let outer = self.in_threads;
                    self.in_threads = k == "Threads";
                    let shaped = self.shaped(v, shape, depth);
                    self.in_threads = outer;
                    match shaped? {
                        Some(x) => x,
                        None => continue,
                    }
                }
                _ if page && shapes::PAGE_PARTS.iter().any(|(p, _)| p == k) => {
                    let shape = shapes::PAGE_PARTS.iter().find(|(p, _)| p == k).unwrap().1;
                    match self.shaped(v, shape, depth)? {
                        Some(x) => x,
                        None => continue,
                    }
                }
                _ if shapes::keyed_shape(k, whole).is_some() => {
                    let shape = shapes::keyed_shape(k, whole).unwrap();
                    match self.shaped(v, shape, depth)? {
                        Some(x) => x,
                        None => continue,
                    }
                }
                "Annots" | "Fields" | "CO" => self.pruned(v, depth)?,
                "Kids" if !pages_node && field => self.pruned(v, depth)?,
                "A" | "Next" | "NA" | "PA" => match self.action_value(v, depth)? {
                    Some(a) => a,
                    None => continue,
                },
                "Dest" | "D"
                    if self.set.contains(ScrubSet::DESTINATIONS)
                        && (k == "Dest" || action.as_deref() == Some("GoTo"))
                        && matches!(g.resolve(v), Obj::Name(_) | Obj::Str(_)) =>
                {
                    match self.named(g.resolve(v).clone()) {
                        Some(e) => self.tx(&e, None, depth + 1)?,
                        None => continue,
                    }
                }
                // Plain values of pages, annotations and fields: cut to their shapes (a string
                // where a reader takes a name or numbers is no value of the key).
                _ if plain_shape(k, page, annot, field).is_some() => {
                    let shape = plain_shape(k, page, annot, field).unwrap();
                    match self.shaped(v, shape, depth)? {
                        Some(x) => x,
                        None => continue,
                    }
                }
                _ => self.tx(v, None, depth + 1)?,
            };
            out.push((k.clone(), value));
        }
        // The resources a page inherited from a node of the page tree that loses them (pages were
        // made flat), written onto the page.
        if let Some(r) = owner
            .and_then(|n| self.inherited_resources.get(&n))
            .cloned()
        {
            if !entries.iter().any(|(k, _)| k == "Resources") {
                let r = self.pruned_resources(owner, &r).unwrap_or(r);
                out.push(("Resources".to_owned(), self.tx(&r, None, depth + 1)?));
            }
        }
        Ok(out)
    }
}

impl Scrubber<'_> {
    /// With pages made flat: reads what the content of every other owner of resources uses of
    /// them (see [`super::usage`]): the pages that stay, and every stream with resources (forms,
    /// tiling patterns, appearances) and Type 3 font. An owner whose content cannot be read for sure
    /// is noted: a file that keeps it is refused.
    pub fn read_usage(&mut self, src: &super::read::Source<'_>) {
        let g = self.g;
        let flat_pages: HashSet<u32> = {
            let pages = g.pages();
            self.flats
                .iter()
                .filter_map(|f| pages.get(f.index).copied())
                .collect()
        };
        let decode = |n: u32| -> Option<Vec<u8>> {
            let (data, rest) = super::write::decoded(src, g, n).ok()?;
            rest.is_empty().then_some(data)
        };
        let pages: HashSet<u32> = g.pages().into_iter().collect();
        for (&n, l) in &g.objs {
            let d = &l.value;
            let mut parts: Vec<u32> = Vec::new();
            if pages.contains(&n) {
                if flat_pages.contains(&n) {
                    continue;
                }
                match d.get("Contents") {
                    Some(Obj::Ref(c)) if g.is_stream(*c) => parts.push(*c),
                    Some(c) => {
                        if let Obj::Array(items) = g.resolve(c) {
                            for x in items {
                                match x {
                                    Obj::Ref(c) if g.is_stream(*c) => parts.push(*c),
                                    _ => {
                                        self.unknown_use.insert(n);
                                    }
                                }
                            }
                        } else if !matches!(g.resolve(c), Obj::Null) {
                            self.unknown_use.insert(n);
                        }
                    }
                    None => {}
                }
            } else if l.data.is_some() && d.get("Resources").is_some() {
                parts.push(n);
            } else if name_is(d, "Subtype", "Type3") {
                if let Obj::Dict(procs) = g.get(d, "CharProcs") {
                    for (_, p) in procs {
                        match p {
                            Obj::Ref(c) if g.is_stream(*c) => parts.push(*c),
                            _ => {
                                self.unknown_use.insert(n);
                            }
                        }
                    }
                }
            } else {
                continue;
            }
            let mut used = super::usage::Use::default();
            for p in parts {
                if decode(p).and_then(|data| used.read(&data)).is_none() {
                    self.unknown_use.insert(n);
                }
            }
            if !self.unknown_use.contains(&n) {
                self.resource_use.insert(n, used);
            }
        }
        // The glyphs of every Type 3 font, also of those written in place in another dictionary
        // (a font dictionary of resources), which are owners of their own resources too.
        let mut glyphs: Vec<u32> = Vec::new();
        for l in g.objs.values() {
            type3_glyphs(g, &l.value, 0, &mut glyphs);
        }
        for c in glyphs {
            if self.glyph_use.contains_key(&c) {
                continue;
            }
            let mut used = super::usage::Use::default();
            let read = g.is_stream(c) && decode(c).and_then(|data| used.read(&data)).is_some();
            self.glyph_use.insert(c, read.then_some(used));
        }
    }

    /// What the glyphs of the Type 3 font `font` use of its resources: `None` when a glyph is not a
    /// stream of its own or cannot be read for sure.
    fn type3_use(&self, font: &Obj) -> Option<super::usage::Use> {
        let mut used = super::usage::Use::default();
        if let Obj::Dict(procs) = self.g.get(font, "CharProcs") {
            for (_, p) in procs {
                let Obj::Ref(c) = p else { return None };
                used.add_all(self.glyph_use.get(c)?.as_ref()?);
            }
        }
        Some(used)
    }

    /// With pages made flat: the resources `v` of the dictionary `whole` (object `owner`, or `None`
    /// for one written in place) cut to what its content uses. An owner whose content could not be
    /// read keeps them (a file that keeps it is not written, see `write`); a Type 3 font written in
    /// place is an owner by its glyphs (refused when they cannot be read); resources that no content
    /// is read with (a dictionary that is no page, form, pattern or Type 3 font) keep none of their
    /// kinds: nothing draws with them.
    fn cut_resources(&self, owner: Option<u32>, whole: &Obj, v: &Obj) -> Result<Obj, ScrubError> {
        let g = self.g;
        let resolve = |x: &Obj| g.resolve(x).clone();
        if let Some(n) = owner {
            if let Some(used) = self.resource_use.get(&n) {
                return Ok(super::usage::prune(v, used, &resolve));
            }
            if self.unknown_use.contains(&n) {
                return Ok(v.clone());
            }
        }
        if name_is(whole, "Subtype", "Type3") {
            let used = self.type3_use(whole).ok_or(ScrubError::Unreadable(
                "the glyphs of a Type 3 font written in place cannot be read",
            ))?;
            return Ok(super::usage::prune(v, &used, &resolve));
        }
        Ok(super::usage::prune(
            v,
            &super::usage::Use::default(),
            &resolve,
        ))
    }

    /// What the default appearances (`/DA`) of the form, of the fields and of the annotations that
    /// stay name of fonts (a field or an annotation that goes names nothing).
    fn form_fonts(&self) -> super::usage::Use {
        let g = self.g;
        let mut used = super::usage::Use::default();
        let mut read = |v: &Obj| {
            if let Obj::Str(s) = g.resolve(v) {
                // A string that cannot be read whole names what was read of it.
                let _ = used.read(s);
            }
        };
        if let Some(form) = g.objs[&g.root].value.get("AcroForm") {
            if let Some(da) = g.resolve(form).get("DA") {
                read(da);
            }
        }
        for (&n, l) in &g.objs {
            let d = &l.value;
            if self.dropped.contains(&n)
                || self.flat.contains_key(&n)
                || !(classify::is_annotation(d) || self.is_field(Some(n), d))
            {
                continue;
            }
            if let Some(da) = d.get("DA") {
                read(da);
            }
        }
        used
    }

    /// The default resources of the form cut to the fonts its default appearances name (see
    /// [`Self::form_fonts`]); every other kind goes. `None` when none is left.
    fn form_resources(&self, v: &Obj) -> Option<Obj> {
        let g = self.g;
        let fonts: Vec<(String, Obj)> = match g.get(g.resolve(v), "Font") {
            Obj::Dict(f) => f
                .iter()
                .filter(|(n, _)| self.form_use.uses("Font", &super::usage::name_bytes(n)))
                .cloned()
                .collect(),
            _ => Vec::new(),
        };
        (!fonts.is_empty()).then(|| Obj::Dict(vec![("Font".to_owned(), Obj::Dict(fonts))]))
    }

    /// The resources of `owner` cut to what its content uses (see [`Self::read_usage`]), or `None`
    /// when they are not cut.
    fn pruned_resources(&self, owner: Option<u32>, v: &Obj) -> Option<Obj> {
        let used = self.resource_use.get(&owner?)?;
        let g = self.g;
        Some(super::usage::prune(v, used, &|x| g.resolve(x).clone()))
    }

    /// With pages made flat, or for a redaction: whether the form has no field left (its fields
    /// were all shown on flat pages or taken out with the regions, or it never had any: PDFium adds
    /// a form of fonts alone when it draws a comment without an appearance). Such a form goes: a
    /// reader complains of a form without fields.
    fn form_left_empty(&self, form: &Obj) -> bool {
        if !self.cuts() {
            return false;
        }
        match self.g.get(self.g.resolve(form), "Fields") {
            Obj::Array(items) => !items.iter().any(|x| match x {
                Obj::Ref(n) => self.g.objs.contains_key(n) && !self.dropped.contains(n),
                Obj::Dict(_) => true,
                _ => false,
            }),
            _ => true,
        }
    }

    /// A page made flat: its boxes and its rotation as they were, and an image as all it draws (its
    /// content and resources are written anew, see [`FLAT`]). Nothing else of the page stays: no
    /// annotation, no bead, no tag, no group, no action.
    fn flat_page(
        &mut self,
        entries: &[(String, Obj)],
        i: usize,
        depth: usize,
    ) -> Result<Vec<(String, Obj)>, ScrubError> {
        let mut out = Vec::new();
        for (k, v) in entries {
            if FLAT_PAGE_KEYS.contains(&k.as_str()) {
                let value = match plain_shape(k, true, false, false) {
                    Some(shape) => match self.shaped(v, shape, depth)? {
                        Some(x) => x,
                        None => continue,
                    },
                    None => self.tx(v, None, depth + 1)?,
                };
                out.push((k.clone(), value));
            }
        }
        let i = i as u32;
        out.push((
            "Resources".to_owned(),
            Obj::Dict(vec![(
                "XObject".to_owned(),
                Obj::Dict(vec![("Im0".to_owned(), Obj::Ref(FLAT + 2 * i + 1))]),
            )]),
        ));
        out.push(("Contents".to_owned(), Obj::Ref(FLAT + 2 * i)));
        Ok(out)
    }
}

/// The glyph streams (`/CharProcs`) of every Type 3 font in `v`, at any depth.
fn type3_glyphs(g: &Graph, v: &Obj, depth: usize, out: &mut Vec<u32>) {
    if depth > MAX_DEPTH * 4 {
        return;
    }
    match v {
        Obj::Dict(d) => {
            if name_is(v, "Subtype", "Type3") {
                if let Obj::Dict(procs) = g.get(v, "CharProcs") {
                    out.extend(procs.iter().filter_map(|(_, p)| match p {
                        Obj::Ref(c) => Some(*c),
                        _ => None,
                    }));
                }
            }
            for (_, x) in d {
                type3_glyphs(g, x, depth + 1, out);
            }
        }
        Obj::Array(a) => a.iter().for_each(|x| type3_glyphs(g, x, depth + 1, out)),
        _ => {}
    }
}

/// What a page made flat keeps of its own dictionary.
pub(super) const FLAT_PAGE_KEYS: [&str; 9] = [
    "Type", "Parent", "MediaBox", "CropBox", "BleedBox", "TrimBox", "ArtBox", "Rotate", "UserUnit",
];

/// The shape of the plain value of `key` in a dictionary that is a page, an annotation or a field
/// (see [`shapes::PAGE_VALUES`]).
fn plain_shape(key: &str, page: bool, annot: bool, field: bool) -> Option<&'static shapes::Shape> {
    let of = |on: bool, schema: &'static shapes::Schema| on.then(|| schema.shape(key)).flatten();
    of(page, &shapes::PAGE_VALUES)
        .or_else(|| of(annot, &shapes::ANNOT_VALUES))
        .or_else(|| of(field, &shapes::FIELD_VALUES))
}

/// Calls `f` with each key and value of a name tree (`/Names` pairs, down through `/Kids`).
fn for_each_name(g: &Graph, tree: &Obj, f: &mut dyn FnMut(&Obj, &Obj)) {
    let mut todo = vec![(tree.clone(), 0usize)];
    let mut seen = 0usize;
    while let Some((node, depth)) = todo.pop() {
        seen += 1;
        if depth > MAX_DEPTH || seen > MAX_NAMES {
            break;
        }
        if let Obj::Array(pairs) = g.get(&node, "Names") {
            for pair in pairs.chunks(2) {
                if let [k, v] = pair {
                    f(k, v);
                }
            }
        }
        if let Obj::Array(kids) = g.get(&node, "Kids") {
            for k in kids {
                todo.push((g.resolve(k).clone(), depth + 1));
            }
        }
    }
}

/// How many items an outline has (each once, also when its links run in a circle).
fn outline_items(g: &Graph, root: &Obj) -> u32 {
    let mut seen: HashSet<u32> = HashSet::new();
    let mut count = 0u32;
    let mut todo: Vec<Obj> = g.resolve(root).get("First").cloned().into_iter().collect();
    while let Some(item) = todo.pop() {
        let Obj::Ref(n) = item else { continue };
        if !seen.insert(n) || seen.len() > MAX_NAMES {
            continue;
        }
        count += 1;
        let d = g.resolve(&item);
        for key in ["Next", "First"] {
            if let Some(x) = d.get(key) {
                todo.push(x.clone());
            }
        }
    }
    count
}

/// The most objects the search for hidden layers looks at for one page; a page that needs more is
/// named (a page named too many costs a flattening, one left out would keep hidden content).
const MAX_LAYER_WORK: usize = 100_000;

/// The optional content groups that are off when the document opens, and the pages (from 0) that
/// draw with optional content that is hidden then: in a property of their content (with the
/// resources they inherit from the page tree), of a form, a pattern, a Type 3 font or a soft mask
/// they draw (at any depth), on an XObject, on one of their annotations or in the appearance of
/// one. A group is hidden when the default configuration (`/D`) turns it off; a membership
/// dictionary is evaluated as a reader does (its `/VE` expression, else its policy `/P` over its
/// `/OCGs`: `AllOn`, `AnyOn`, `AnyOff`, `AllOff`), and one that cannot be evaluated (an unknown
/// policy, an expression that is not one, a cycle, a configuration that changes states by use
/// (`/AS`)) counts as hidden. A page is named when its resources name such content, whether or not
/// its content draws with it, and when the search reaches its limits. The count is of the groups
/// that are off (at least one when a page is named).
pub fn hidden_layers(g: &Graph) -> (u32, Vec<u32>) {
    let cat = &g.objs[&g.root].value;
    let ocp = g.get(cat, "OCProperties");
    if !ocp.is_dict() {
        return (0, Vec::new());
    }
    let groups: Vec<u32> = match g.get(ocp, "OCGs") {
        Obj::Array(a) => a
            .iter()
            .filter_map(|x| match x {
                Obj::Ref(n) => Some(*n),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };
    let d = g.get(ocp, "D");
    let list = |key: &str| -> HashSet<u32> {
        match g.get(d, key) {
            Obj::Array(a) => a
                .iter()
                .filter_map(|x| match x {
                    Obj::Ref(n) => Some(*n),
                    _ => None,
                })
                .collect(),
            _ => HashSet::new(),
        }
    };
    let base_off = g.get(d, "BaseState").name() == Some("OFF");
    let (on, off) = (list("ON"), list("OFF"));
    // A configuration that sets states by use (print, view, zoom...) cannot be evaluated here.
    let by_use = matches!(g.get(d, "AS"), Obj::Array(a) if !a.is_empty());
    let group_off = |n: u32| {
        if base_off {
            !on.contains(&n)
        } else {
            off.contains(&n)
        }
    };
    let hidden: HashSet<u32> = groups.iter().copied().filter(|n| group_off(*n)).collect();
    // Whether a value of `/OC` (or a property list of marked content) hides what it marks.
    let hides = |v: &Obj| -> bool {
        match visible(g, v, &group_off, &groups, 0) {
            Some(Visibility::NotOptional) => false,
            Some(Visibility::On) => by_use,
            Some(Visibility::Off) | None => true,
        }
    };
    let mut pages = Vec::new();
    for (i, p) in g.pages().into_iter().enumerate() {
        if page_uses(g, p, &hides) {
            pages.push(i as u32);
        }
    }
    let count = hidden.len() as u32;
    let count = if pages.is_empty() {
        count
    } else {
        count.max(1)
    };
    (count, pages)
}

/// What a value of `/OC` says of what it marks (see [`visible`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Visibility {
    /// It is no optional content group or membership dictionary (a property list of another kind).
    NotOptional,
    On,
    Off,
}

/// How deep a visibility expression (`/VE`) may nest.
const MAX_VE_DEPTH: usize = 32;

/// Whether the optional content `v` names is on in the default configuration: a group by its state
/// (`group_off`), a membership dictionary by its `/VE` expression or its policy over its groups.
/// `None` when it cannot be evaluated (counted as hidden).
fn visible(
    g: &Graph,
    v: &Obj,
    group_off: &dyn Fn(u32) -> bool,
    groups: &[u32],
    depth: usize,
) -> Option<Visibility> {
    if depth > MAX_VE_DEPTH {
        return None;
    }
    let state = |n: u32| {
        if group_off(n) {
            Visibility::Off
        } else {
            Visibility::On
        }
    };
    let d = g.resolve(v);
    let is_group = name_is(d, "Type", "OCG")
        || matches!(v, Obj::Ref(n) if groups.contains(n) && !name_is(d, "Type", "OCMD"));
    if is_group {
        return match v {
            Obj::Ref(n) => Some(state(*n)),
            // A group written in place has no number its state could be given by.
            _ => None,
        };
    }
    let membership = name_is(d, "Type", "OCMD") || d.get("OCGs").is_some() || d.get("VE").is_some();
    if !membership {
        return Some(Visibility::NotOptional);
    }
    if let Some(ve) = d.get("VE") {
        return expression(g, ve, group_off, depth + 1).map(|on| {
            if on {
                Visibility::On
            } else {
                Visibility::Off
            }
        });
    }
    let members: Vec<Visibility> = match d.get("OCGs").map(|x| (x, g.resolve(x))) {
        None | Some((_, Obj::Null)) => return Some(Visibility::On),
        Some((Obj::Ref(n), r)) if !matches!(r, Obj::Array(_)) => vec![state(*n)],
        Some((_, Obj::Array(items))) => {
            let mut out = Vec::with_capacity(items.len());
            for x in items {
                match x {
                    Obj::Ref(n) => out.push(state(*n)),
                    _ => return None,
                }
            }
            out
        }
        _ => return None,
    };
    if members.is_empty() {
        return Some(Visibility::On);
    }
    let on = |m: &Visibility| *m == Visibility::On;
    let shown = match d.get("P").map(|x| g.resolve(x)) {
        None => members.iter().any(on),
        Some(p) => match p.name() {
            Some("AnyOn") => members.iter().any(on),
            Some("AllOn") => members.iter().all(on),
            Some("AnyOff") => !members.iter().all(on),
            Some("AllOff") => !members.iter().any(on),
            _ => return None,
        },
    };
    Some(if shown {
        Visibility::On
    } else {
        Visibility::Off
    })
}

/// The value of a visibility expression: a group (by reference), or an array whose first element
/// is `/And`, `/Or` (one operand or more) or `/Not` (one), and whose operands are expressions.
fn expression(g: &Graph, e: &Obj, group_off: &dyn Fn(u32) -> bool, depth: usize) -> Option<bool> {
    if depth > MAX_VE_DEPTH {
        return None;
    }
    if let Obj::Ref(n) = e {
        match g.resolve(e) {
            Obj::Array(_) => {}
            d if name_is(d, "Type", "OCG") || d.is_dict() => return Some(!group_off(*n)),
            _ => return None,
        }
    }
    let Obj::Array(items) = g.resolve(e) else {
        return None;
    };
    let (op, operands) = items.split_first()?;
    let values = operands
        .iter()
        .map(|x| expression(g, x, group_off, depth + 1))
        .collect::<Option<Vec<bool>>>()?;
    match (op.name()?, values.len()) {
        ("Not", 1) => Some(!values[0]),
        ("And", n) if n >= 1 => Some(values.iter().all(|v| *v)),
        ("Or", n) if n >= 1 => Some(values.iter().any(|v| *v)),
        _ => None,
    }
}

/// Whether page `p` draws in a hidden layer (see [`hidden_layers`]).
fn page_uses(g: &Graph, p: u32, names_hidden: &dyn Fn(&Obj) -> bool) -> bool {
    let page = &g.objs[&p].value;
    // The resources of the page, or the ones it inherits from the page tree.
    let mut res = Obj::Null;
    let mut cur = page;
    let mut seen_nodes = HashSet::new();
    for _ in 0..MAX_DEPTH {
        if let Some(r) = cur.get("Resources") {
            res = g.resolve(r).clone();
            break;
        }
        match cur.get("Parent") {
            Some(Obj::Ref(n)) if seen_nodes.insert(*n) => match g.objs.get(n) {
                Some(l) => cur = &l.value,
                None => break,
            },
            _ => break,
        }
    }
    // Resources and drawn objects to look at: (value, depth).
    let mut todo: Vec<(Obj, usize)> = vec![(res, 0)];
    if let Obj::Array(annots) = g.get(page, "Annots") {
        for a in annots {
            let a = g.resolve(a);
            if a.get("OC").is_some_and(names_hidden) {
                return true;
            }
            if let Some(ap) = a.get("AP") {
                todo.push((ap.clone(), 0));
            }
        }
    }
    let mut visited: HashSet<u32> = HashSet::new();
    let mut work = 0usize;
    while let Some((v, depth)) = todo.pop() {
        work += 1;
        if depth > MAX_DEPTH || work > MAX_LAYER_WORK {
            return true;
        }
        if let Obj::Ref(n) = v {
            if !visited.insert(n) {
                continue;
            }
        }
        let d = g.resolve(&v).clone();
        if let Obj::Array(items) = &d {
            todo.extend(items.iter().map(|x| (x.clone(), depth + 1)));
            continue;
        }
        if !d.is_dict() {
            continue;
        }
        // Something drawn (a form, an image, a pattern, a font, a soft mask, a state of an
        // appearance) that is itself in a layer.
        if d.get("OC").is_some_and(names_hidden) {
            return true;
        }
        if let Obj::Dict(props) = g.get(&d, "Properties") {
            if props.iter().any(|(_, x)| names_hidden(x)) {
                return true;
            }
        }
        // A resource dictionary: every kind of resource that can draw.
        for key in ["XObject", "Pattern", "Font", "ExtGState", "Shading"] {
            if let Obj::Dict(entries) = g.get(&d, key) {
                todo.extend(entries.iter().map(|(_, x)| (x.clone(), depth + 1)));
            }
        }
        // The resources of a form, a tiling pattern or a Type 3 font; the group of a soft mask; the
        // states of an appearance.
        for key in ["Resources", "SMask", "G", "N", "R", "D"] {
            if let Some(x) = d.get(key) {
                todo.push((x.clone(), depth + 1));
            }
        }
        // A dictionary of appearance states: every state.
        if d.get("Type").is_none() && d.get("Subtype").is_none() && d.get("Resources").is_none() {
            for (k, x) in d.entries() {
                if !matches!(k.as_str(), "N" | "R" | "D") && matches!(x, Obj::Ref(_)) {
                    todo.push((x.clone(), depth + 1));
                }
            }
        }
    }
    false
}
