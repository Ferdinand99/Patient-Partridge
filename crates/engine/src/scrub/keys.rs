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

use std::collections::{BTreeMap, HashMap, HashSet};

use partridge_pdftext::pdfobj::{Obj, NULL};
use partridge_protocol::{ScrubReport, ScrubSet};

use super::read::{Loaded, Source};
use super::ScrubError;

/// Object numbers from here on name the merged content of a page (see [`Scrubber::merged`]).
pub const SYNTHETIC: u32 = 0x8000_0000;

/// How deep the walks into the page tree, the field tree, name trees and nested values go.
const MAX_DEPTH: usize = 64;

/// The most entries of the trees of named destinations that are read.
const MAX_NAMES: usize = 1_000_000;

/// The subtypes of annotations.
const ANNOT_SUBTYPES: [&str; 28] = [
    "Text",
    "Link",
    "FreeText",
    "Line",
    "Square",
    "Circle",
    "Polygon",
    "PolyLine",
    "Highlight",
    "Underline",
    "Squiggly",
    "StrikeOut",
    "Stamp",
    "Caret",
    "Ink",
    "Popup",
    "FileAttachment",
    "Sound",
    "Movie",
    "Widget",
    "Screen",
    "PrinterMark",
    "TrapNet",
    "Watermark",
    "3D",
    "Redact",
    "RichMedia",
    "Projection",
];

/// The types of actions (`/S`).
const ACTION_TYPES: [&str; 21] = [
    "GoTo",
    "GoToR",
    "GoToE",
    "GoToDp",
    "Launch",
    "Thread",
    "URI",
    "Sound",
    "Movie",
    "Hide",
    "Named",
    "SubmitForm",
    "ResetForm",
    "ImportData",
    "SetOCGState",
    "Rendition",
    "Trans",
    "GoTo3DView",
    "JavaScript",
    "RichMediaExecute",
    "ECMAScript",
];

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

    fn walk_pages(&self, n: u32, depth: usize, seen: &mut HashSet<u32>, out: &mut Vec<u32>) {
        if depth > MAX_DEPTH || !seen.insert(n) {
            return;
        }
        let Some(l) = self.objs.get(&n) else { return };
        let d = &l.value;
        let is_node = d.get("Type").and_then(Obj::name) == Some("Pages")
            || (d.get("Type").is_none() && d.get("Kids").is_some());
        if is_node {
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

/// A dictionary of an annotation.
fn is_annot(d: &Obj) -> bool {
    let sub = d.get("Subtype").and_then(Obj::name).unwrap_or("");
    ANNOT_SUBTYPES.contains(&sub)
        && (d.get("Rect").is_some() || name_is(d, "Type", "Annot"))
        && d.get("Type")
            .and_then(Obj::name)
            .is_none_or(|t| t == "Annot")
}

fn is_widget(d: &Obj) -> bool {
    is_annot(d) && name_is(d, "Subtype", "Widget")
}

/// A dictionary of a form field (or a widget, which may be its field too). An annotation that is
/// not a widget is none, whatever keys it has (a pop-up has a `/Parent`), and so is any dictionary
/// with a type other than an annotation's (a bead has `/T` and `/V`).
fn is_field(d: &Obj) -> bool {
    if !d.is_dict()
        || d.get("Type")
            .and_then(Obj::name)
            .is_some_and(|t| t != "Annot")
    {
        return false;
    }
    if is_annot(d) {
        return is_widget(d);
    }
    let has = |k: &str| d.get(k).is_some();
    has("FT") || (has("T") && (has("Kids") || has("V") || has("DV") || has("Parent")))
}

/// An action dictionary: a type of action, no subtype, and no type or the type of an action.
fn action_type(d: &Obj) -> Option<&str> {
    let s = d.get("S").and_then(Obj::name)?;
    (ACTION_TYPES.contains(&s)
        && d.get("Subtype").is_none()
        && d.get("Type")
            .and_then(Obj::name)
            .is_none_or(|t| t == "Action"))
    .then_some(s)
}

/// The place of the scrub that an action of type `s` belongs to, for the kinds that are taken out.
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
    /// Named destinations: by name (the `/Dests` dictionary of the catalog) and by string (the
    /// `/Dests` tree of `/Names`), each the explicit destination it names.
    dests: Option<Dests>,
}

impl<'g> Scrubber<'g> {
    pub fn new(g: &'g Graph, set: ScrubSet) -> Scrubber<'g> {
        Scrubber {
            g,
            set,
            report: ScrubReport::default(),
            dropped: HashSet::new(),
            content: HashSet::new(),
            merged: Vec::new(),
            out: BTreeMap::new(),
            pages: g.pages().into_iter().collect(),
            dests: None,
        }
    }

    /// Whether the scrub takes out `place`; counts one when it does.
    fn takes(&mut self, place: ScrubSet) -> bool {
        if self.set.contains(place) {
            self.report.add(place, 1);
            true
        } else {
            false
        }
    }

    /// The type of the field of a field or widget, from itself or its parents.
    fn field_type(&self, d: &Obj) -> Option<String> {
        let mut cur = d;
        for _ in 0..MAX_DEPTH {
            if let Some(ft) = cur.get("FT").map(|v| self.g.resolve(v)).and_then(Obj::name) {
                return Some(ft.to_owned());
            }
            match cur.get("Parent").map(|p| self.g.resolve(p)) {
                Some(p @ Obj::Dict(_)) => cur = p,
                _ => return None,
            }
        }
        None
    }

    /// The flags of a field, from itself or its parents.
    fn field_flags(&self, d: &Obj) -> i64 {
        let mut cur = d;
        for _ in 0..MAX_DEPTH {
            if let Some(f) = cur.get("Ff").map(|v| self.g.resolve(v)).and_then(Obj::int) {
                return f;
            }
            match cur.get("Parent").map(|p| self.g.resolve(p)) {
                Some(p @ Obj::Dict(_)) => cur = p,
                _ => return 0,
            }
        }
        0
    }

    /// Whether a dictionary goes as a whole, the place it belongs to, and whether it is counted
    /// there (a field of a signature is not: its widget is).
    fn drop_kind(&mut self, d: &Obj) -> Option<(ScrubSet, bool)> {
        if !d.is_dict() {
            return None;
        }
        if is_annot(d) {
            let sub = d.get("Subtype").and_then(Obj::name).unwrap_or("");
            let place = match sub {
                "FileAttachment" => ScrubSet::ATTACHMENTS,
                "Sound" | "Movie" | "Screen" | "RichMedia" | "3D" => ScrubSet::MEDIA,
                "Popup" => ScrubSet::POPUPS,
                // A signature counts as a signature, also when the whole form goes.
                "Widget"
                    if self.set.contains(ScrubSet::SIGNATURES)
                        && self.field_type(d).as_deref() == Some("Sig") =>
                {
                    ScrubSet::SIGNATURES
                }
                "Widget" => ScrubSet::FORM,
                _ => return None,
            };
            return self.set.contains(place).then_some((place, true));
        }
        if is_field(d) && self.field_type(d).as_deref() == Some("Sig") {
            return self
                .set
                .contains(ScrubSet::SIGNATURES)
                .then_some((ScrubSet::SIGNATURES, false));
        }
        if let Some(s) = action_type(d) {
            if let Some(place) = action_place(s) {
                return self.set.contains(place).then_some((place, true));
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
        // What goes as a whole, first, so that the lists that name it can leave it out.
        for (&n, l) in &g.objs {
            if l.data.is_some() || n == g.root || self.pages.contains(&n) {
                continue;
            }
            if let Some((place, counted)) = self.drop_kind(&l.value) {
                self.dropped.insert(n);
                if counted {
                    self.report.add(place, 1);
                }
            }
        }
        for (&n, l) in &g.objs {
            let value = self.tx(&l.value, Some(n), 0)?;
            self.out.insert(n, value);
        }
        Ok(())
    }

    fn tx(&mut self, v: &Obj, owner: Option<u32>, depth: usize) -> Result<Obj, ScrubError> {
        if depth > MAX_DEPTH * 4 {
            return Err(ScrubError::Unreadable("values nested too deep"));
        }
        Ok(match v {
            Obj::Dict(d) => Obj::Dict(self.tx_dict(v, d, owner, depth)?),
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
                Obj::Dict(_) => {
                    if let Some((place, counted)) = self.drop_kind(x) {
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
            Obj::Dict(_) => match self.drop_kind(v) {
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
        let mut todo = vec![(tree, 0usize)];
        let mut seen = 0usize;
        while let Some((node, depth)) = todo.pop() {
            seen += 1;
            if depth > MAX_DEPTH || seen > MAX_NAMES {
                break;
            }
            if let Obj::Array(pairs) = g.get(&node, "Names") {
                for pair in pairs.chunks(2) {
                    if let [k, v] = pair {
                        if let (Obj::Str(k), Some(e)) = (g.resolve(k), explicit(v)) {
                            by_string.insert(k.clone(), e);
                        }
                    }
                }
            }
            if let Obj::Array(kids) = g.get(&node, "Kids") {
                for k in kids {
                    todo.push((g.resolve(k).clone(), depth + 1));
                }
            }
        }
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
                self.report.add(ScrubSet::STRUCTURE, 1);
            }
        }
        Ok(Obj::Dict(keep))
    }

    /// The name dictionary without the trees that go.
    fn names(&mut self, v: &Obj, depth: usize) -> Result<Obj, ScrubError> {
        let Obj::Dict(entries) = self.g.resolve(v) else {
            return self.tx(v, None, depth + 1);
        };
        let mut keep = Vec::new();
        for (k, x) in entries.clone() {
            if self.takes(names_place(&k)) {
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
        let g = self.g;
        let catalog = owner == Some(g.root);
        let page = owner.is_some_and(|n| self.pages.contains(&n));
        let stream = owner.is_some_and(|n| g.is_stream(n));
        let annot = is_annot(whole);
        let widget = is_widget(whole);
        let field = is_field(whole);
        let action = action_type(whole).map(str::to_owned);
        let type3 = name_is(whole, "Subtype", "Type3");
        let pages_node = name_is(whole, "Type", "Pages");
        let ft = if field { self.field_type(whole) } else { None };
        let push_button = ft.as_deref() == Some("Btn") && self.field_flags(whole) & (1 << 16) != 0;
        let mut out = Vec::with_capacity(entries.len());
        for (k, v) in entries {
            let gone = match k.as_str() {
                "Metadata" => self.takes(ScrubSet::METADATA),
                "PieceInfo" | "SeparationInfo" | "OPI" | "Alternates" => {
                    self.takes(ScrubSet::PIECE_INFO)
                }
                "SpiderInfo" if catalog => self.takes(ScrubSet::PIECE_INFO),
                "Thumb" => self.takes(ScrubSet::THUMBNAILS),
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
                "RC" => self.takes(ScrubSet::RICH_TEXT),
                "RV" if field => {
                    self.takes(ScrubSet::RICH_TEXT) | self.takes(ScrubSet::FIELD_VALUES)
                }
                "V" | "DV" | "I" if field => self.takes(ScrubSet::FIELD_VALUES),
                "Opt" if field && ft.as_deref() == Some("Btn") => {
                    self.takes(ScrubSet::FIELD_VALUES)
                }
                // The appearance of a text or choice field shows its value.
                "AP" if widget
                    && self.set.contains(ScrubSet::FIELD_VALUES)
                    && matches!(ft.as_deref(), Some("Tx" | "Ch")) =>
                {
                    true
                }
                "SigFlags" => self.takes(ScrubSet::SIGNATURES),
                "T" | "CreationDate" if annot && !widget => self.takes(ScrubSet::ANNOT_AUTHORS),
                "M" if annot => self.takes(ScrubSet::ANNOT_AUTHORS),
                "Contents" if annot => self.takes(ScrubSet::ANNOT_CONTENTS),
                "Subj" if annot && !widget => self.takes(ScrubSet::ANNOT_CONTENTS),
                "Popup" if annot => self.takes(ScrubSet::POPUPS),
                "B" if page => self.takes(ScrubSet::THREADS),
                "Threads" if catalog => self.takes(ScrubSet::THREADS),
                "Outlines" if catalog => self.takes(ScrubSet::OUTLINES),
                "Dests" if catalog => self.takes(ScrubSet::DESTINATIONS),
                "PageLabels" if catalog => self.takes(ScrubSet::PAGE_LABELS),
                "AcroForm" if catalog => self.takes(ScrubSet::FORM),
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
                    && ft.as_deref() == Some("Btn")
                    && !push_button =>
                {
                    // The state that shows the value: off, when the appearance has one.
                    let off = matches!(
                        g.get(g.get(whole, "AP"), "N"),
                        Obj::Dict(states) if states.iter().any(|(s, _)| s == "Off")
                    );
                    if !off {
                        continue;
                    }
                    Obj::Name("Off".to_owned())
                }
                "Contents" if page => self.page_contents(v)?,
                "AP" if annot => {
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
                "Properties" if self.set.contains(ScrubSet::STRUCTURE) => {
                    self.properties(v, depth)?
                }
                "Annots" | "Fields" | "CO" => self.pruned(v, depth)?,
                "Kids" if !pages_node && field => self.pruned(v, depth)?,
                "A" | "Next" => match self.action_value(v, depth)? {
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
                _ => self.tx(v, None, depth + 1)?,
            };
            out.push((k.clone(), value));
        }
        Ok(out)
    }
}

/// The optional content groups that are off when the document opens, and the pages (from 0) that
/// use one of them: in a property of their content or of a form they draw, on an XObject they
/// draw, or on one of their annotations. A page is named when its resources name such a group,
/// whether or not its content draws with it (a page named too many costs a flattening; one left
/// out would keep the hidden content).
pub fn hidden_layers(g: &Graph) -> (u32, Vec<u32>) {
    let cat = &g.objs[&g.root].value;
    let ocp = g.get(cat, "OCProperties");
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
    let hidden: HashSet<u32> = if g.get(d, "BaseState").name() == Some("OFF") {
        let on = list("ON");
        groups.iter().copied().filter(|n| !on.contains(n)).collect()
    } else {
        list("OFF")
    };
    if hidden.is_empty() {
        return (0, Vec::new());
    }
    // Whether a value names a hidden group, itself or through a membership dictionary.
    let names_hidden = |v: &Obj| -> bool {
        if let Obj::Ref(n) = v {
            if hidden.contains(n) {
                return true;
            }
        }
        let m = g.resolve(v);
        if name_is(m, "Type", "OCMD") {
            let mut members = Vec::new();
            refs(g.get(m, "OCGs"), &mut members);
            if let Obj::Ref(n) = m.get("OCGs").unwrap_or(&NULL) {
                members.push(*n);
            }
            return members.iter().any(|n| hidden.contains(n));
        }
        false
    };
    let mut pages = Vec::new();
    for (i, p) in g.pages().into_iter().enumerate() {
        let page = &g.objs[&p].value;
        let mut uses = false;
        if let Obj::Array(annots) = g.get(page, "Annots") {
            uses |= annots
                .iter()
                .any(|a| g.resolve(a).get("OC").is_some_and(names_hidden));
        }
        // The resources of the page and of the forms they hold, a few levels down.
        let mut todo = vec![(g.get(page, "Resources").clone(), 0usize)];
        let mut seen = 0;
        while let Some((res, depth)) = todo.pop() {
            seen += 1;
            if uses || depth > 8 || seen > 10_000 {
                break;
            }
            if let Obj::Dict(props) = g.get(&res, "Properties") {
                uses |= props.iter().any(|(_, v)| names_hidden(v));
            }
            if let Obj::Dict(xobjects) = g.get(&res, "XObject") {
                for (_, x) in xobjects {
                    let xo = g.resolve(x);
                    uses |= xo.get("OC").is_some_and(names_hidden);
                    if let Some(r) = xo.get("Resources") {
                        todo.push((g.resolve(r).clone(), depth + 1));
                    }
                }
            }
        }
        if uses {
            pages.push(i as u32);
        }
    }
    (hidden.len() as u32, pages)
}
