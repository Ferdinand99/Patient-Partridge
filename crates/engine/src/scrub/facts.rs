//! What a redaction of whole objects reads of the document itself, from the bytes PDFium wrote
//! (not through PDFium): the annotations of the marked pages with their boxes, their popups, what
//! they say and, for a widget, its field and the other widgets of that field; the pages that draw
//! in a hidden layer or fill with a tiling pattern that draws an image; and the references that
//! name no object (dangling), which a change that makes new objects must not give a meaning.

use std::collections::{BTreeSet, HashMap, HashSet};

use partridge_pdftext::classify;
use partridge_pdftext::pdfobj::Obj;

use super::keys::{self, Graph};
use super::{read, ScrubError};

/// How deep the search for images in patterns and forms goes.
const MAX_DEPTH: usize = 16;
/// The most objects the search for images in patterns looks at for one page; a page that needs
/// more is named (a flattening too many rather than a pattern left unread).
const MAX_PATTERN_WORK: usize = 100_000;
/// The most widgets of one field that are listed.
const MAX_WIDGETS: usize = 10_000;

/// A widget's field, as a redaction needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WidgetFacts {
    /// The terminal field the widget belongs to (the widget itself when it is its own field).
    pub field: u32,
    /// Every widget of that field (the widget among them).
    pub widgets: Vec<u32>,
    /// The field and every node below it: what an emptying of its value touches.
    pub nodes: Vec<u32>,
    /// The value and the default value of a text or choice field, as text (nothing for a button:
    /// its value is a state name such as `Yes`, no secret, and a needle of it would be found in
    /// every check box).
    pub values: Vec<String>,
}

/// One annotation of a page.
#[derive(Debug, Clone, PartialEq)]
pub struct AnnotFacts {
    /// Its object.
    pub number: u32,
    /// `/Rect`, ordered `[x0, y0, x1, y1]` in the page's default user space; `None` when it has none
    /// that can be read.
    pub rect: Option<[f32; 4]>,
    pub subtype: Option<String>,
    /// Its popup (`/Popup`), and for a popup the annotation it belongs to (`/Parent`).
    pub popup: Option<u32>,
    pub parent: Option<u32>,
    /// What it says that a reader shows or follows: `/Contents`, the address of a link.
    pub texts: Vec<String>,
    pub widget: Option<WidgetFacts>,
    /// The annotation it replies to, or whose state it gives (`/IRT`).
    pub irt: Option<u32>,
    /// For a redaction mark (`/Redact`): the boxes it marks, `[x0, y0, x1, y1]`, one for each
    /// quadrilateral of `/QuadPoints`, or its `/Rect` when it has none.
    pub quads: Vec<[f32; 4]>,
    /// Written in place in the page's list of annotations, not by reference (`number` is 0): it
    /// cannot be named by its object. Only a redaction mark of another program is read so (the
    /// writer takes such marks out in place, see `Redaction::redact_marks_in_place`); any other one
    /// on a marked page refuses the page.
    pub in_place: bool,
}

/// What a redaction reads of the document.
#[derive(Debug, Clone, Default)]
pub struct Facts {
    /// How many pages the page tree holds.
    pub pages: usize,
    /// The object of each page, in order.
    pub page_objects: Vec<u32>,
    /// A page of the page tree says it is something else than a page (its `/Type` is not
    /// `/Page`): PDFium takes such a tree as it can, and cannot always write it again.
    pub odd_pages: bool,
    /// Pages (from 0) that draw in a layer that is off when the document opens.
    pub hidden_pages: Vec<u32>,
    /// Pages (from 0) whose resources hold a tiling pattern that draws an image (or one whose
    /// content cannot be read).
    pub pattern_pages: Vec<u32>,
    /// Marked pages (from 0) that can draw with a Type 3 font whose glyphs paint outside the boxes
    /// they declare, or cannot be measured (see [`super::type3`]): their bounds cannot be trusted.
    pub type3_pages: Vec<u32>,
    /// For each page asked about: how many annotations it lists, and those it lists by reference
    /// (an annotation written in place in the list cannot be named, and refuses the page).
    pub annots: HashMap<u32, (usize, Vec<AnnotFacts>)>,
    /// Numbers that references name but no object has.
    pub dangling: BTreeSet<u32>,
    /// Every annotation of every page that is listed by reference, with its page (from 0),
    /// read without the fields of widgets: the replies and states (`/IRT`) of what goes, and the
    /// redaction marks other programs left (`/Redact`); and the redaction marks written in place
    /// ([`AnnotFacts::in_place`]).
    pub all: Vec<(u32, AnnotFacts)>,
    /// Every image stream of the document, by the SHA-256 of its data as stored (as PDFium hands
    /// it out): what a redaction of pixels must know of the image that PDFium does not say.
    pub images: HashMap<[u8; 32], ImageFacts>,
}

/// What the dictionary of an image stream says, as far as a redaction of its pixels needs it.
/// Images whose data is the same are one entry, with every flag that any of them has.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImageFacts {
    /// A stencil mask (`/ImageMask true`): it paints the colour of the moment through its shape.
    pub stencil: bool,
    /// It has a mask: `/SMask`, `/Mask` (a stencil or a colour key) or `/SMaskInData`.
    pub masked: bool,
    /// It belongs to optional content (`/OC`), has alternates (`/Alternates`) or a `/Decode`
    /// array: what it draws is more than its samples say.
    pub special: bool,
    /// The SHA-256 of the data of its `/SMask` and `/Mask` streams, each as stored and with its
    /// filters undone (as far as the check undoes them: up to a picture codec): a mask is part of
    /// the picture, and the needles of a picture that goes hold these too (see
    /// `redact::objects::Found::image_hashes`).
    pub masks: Vec<[u8; 32]>,
}

/// The most annotations of a whole document that are read (see [`Facts::all`]); a document with
/// more cannot be redacted object by object.
const MAX_DOCUMENT_ANNOTS: usize = 200_000;

impl Facts {
    /// The redaction marks of other programs (`/Redact` annotations), with their pages.
    pub fn foreign_redacts(&self) -> impl Iterator<Item = &(u32, AnnotFacts)> {
        self.all
            .iter()
            .filter(|(_, a)| a.subtype.as_deref() == Some("Redact"))
    }
}

/// Reads `bytes` for a redaction of the pages `marked` (from 0): see [`Facts`]. Annotations are
/// read for those pages only, and not past `max_annots` on one page.
pub fn facts(bytes: &[u8], marked: &[u32], max_annots: usize) -> Result<Facts, ScrubError> {
    let src = read::read(bytes)?;
    let g = Graph::load(&src)?;
    let pages = g.pages();
    let mut out = Facts {
        pages: pages.len(),
        page_objects: pages.clone(),
        hidden_pages: keys::hidden_layers(&g).1,
        odd_pages: pages.iter().any(|n| {
            g.objs[n]
                .value
                .get("Type")
                .is_some_and(|t| t.name() != Some("Page"))
        }),
        dangling: dangling_in(&g),
        images: images_in(&src, &g),
        ..Facts::default()
    };
    let decode = |n: u32| -> Option<Vec<u8>> {
        let (data, rest) = super::write::decoded(&src, &g, n).ok()?;
        rest.is_empty().then_some(data)
    };
    out.type3_pages = super::type3::untrusted_pages(&g, marked, &decode);
    for &p in marked {
        let Some(&n) = pages.get(p as usize) else {
            continue;
        };
        if pattern_image(&g, n, &decode) {
            out.pattern_pages.push(p);
        }
        let listed: Vec<&Obj> = match g.get(&g.objs[&n].value, "Annots") {
            Obj::Array(a) => a.iter().collect(),
            _ => Vec::new(),
        };
        let mut annots = Vec::new();
        if listed.len() <= max_annots {
            for a in &listed {
                match a {
                    Obj::Ref(m) if g.objs.contains_key(m) => annots.push(annot(&g, *m, true)),
                    // A dangling entry names nothing a reader shows.
                    Obj::Ref(_) | Obj::Null => {}
                    // Written in place: it cannot be taken out by its number. A redaction mark is
                    // read (the writer takes it out in place); any other refuses the page.
                    a => annots.push(in_place(&g, a)),
                }
            }
        }
        out.annots.insert(p, (listed.len(), annots));
    }
    for (p, &n) in pages.iter().enumerate() {
        if let Obj::Array(listed) = g.get(&g.objs[&n].value, "Annots") {
            for a in listed {
                let read = match a {
                    Obj::Ref(m) if g.objs.contains_key(m) => annot(&g, *m, false),
                    Obj::Ref(_) | Obj::Null => continue,
                    a => {
                        let a = in_place(&g, a);
                        if !a.in_place {
                            continue;
                        }
                        a
                    }
                };
                if out.all.len() >= MAX_DOCUMENT_ANNOTS {
                    return Err(ScrubError::Unreadable(
                        "the document has more annotations than a redaction reads",
                    ));
                }
                out.all.push((p as u32, read));
            }
        }
    }
    Ok(out)
}

/// The image streams of the document (see [`Facts::images`]).
fn images_in(src: &read::Source<'_>, g: &Graph) -> HashMap<[u8; 32], ImageFacts> {
    let mut out: HashMap<[u8; 32], ImageFacts> = HashMap::new();
    for l in g.objs.values() {
        let Some(range) = l.data.clone() else {
            continue;
        };
        let d = &l.value;
        if g.get(d, "Subtype").name() != Some("Image") {
            continue;
        }
        let Some(data) = src.bytes.get(range) else {
            continue;
        };
        let mut hash = [0u8; 32];
        hash.copy_from_slice(ring::digest::digest(&ring::digest::SHA256, data).as_ref());
        let present = |k: &str| !matches!(g.get(d, k), Obj::Null);
        let soft_in_data = matches!(g.get(d, "SMaskInData"), Obj::Int(v) if *v != 0)
            || matches!(g.get(d, "SMaskInData"), Obj::Real(v) if *v != 0.0);
        let mut masks = Vec::new();
        for key in ["SMask", "Mask"] {
            if let Some(Obj::Ref(n)) = d.get(key) {
                masks.extend(stream_hashes(src, g, *n));
            }
        }
        let found = ImageFacts {
            stencil: !matches!(g.get(d, "ImageMask"), Obj::Bool(false) | Obj::Null),
            masked: present("SMask") || present("Mask") || soft_in_data,
            special: present("OC") || present("Alternates") || present("Decode"),
            masks,
        };
        let e = out.entry(hash).or_default();
        e.stencil |= found.stencil;
        e.masked |= found.masked;
        e.special |= found.special;
        for m in found.masks {
            if !e.masks.contains(&m) {
                e.masks.push(m);
            }
        }
    }
    out
}

/// The SHA-256 of the data of the stream `n`, as stored and with its filters undone up to a
/// picture codec (when that differs); none when `n` is no stream.
fn stream_hashes(src: &read::Source<'_>, g: &Graph, n: u32) -> Vec<[u8; 32]> {
    let sha = |data: &[u8]| {
        let mut out = [0u8; 32];
        out.copy_from_slice(ring::digest::digest(&ring::digest::SHA256, data).as_ref());
        out
    };
    let Some(stored) = g
        .objs
        .get(&n)
        .and_then(|l| l.data.clone())
        .and_then(|r| src.bytes.get(r))
    else {
        return Vec::new();
    };
    let mut out = vec![sha(stored)];
    if let Ok((data, _)) = super::write::decoded(src, g, n) {
        let d = sha(&data);
        if !out.contains(&d) {
            out.push(d);
        }
    }
    out
}

/// The pages (of `pages`, from 0) of the document in `bytes` whose resources name a graphics state
/// that sets overprint (`/OP` or `/op` true): PDFium neither tells it of an object nor writes it
/// for a new one, so a run of text on such a page is not split (it goes whole).
pub fn overprint_pages(bytes: &[u8], pages: &[u32]) -> Result<BTreeSet<u32>, ScrubError> {
    let src = read::read(bytes)?;
    let g = Graph::load(&src)?;
    let all = g.pages();
    let mut out = BTreeSet::new();
    for &p in pages {
        let Some(&n) = all.get(p as usize) else {
            continue;
        };
        let res = inherited(&g, n, "Resources");
        let Obj::Dict(states) = g.get(res, "ExtGState") else {
            continue;
        };
        let sets = states.iter().any(|(_, s)| {
            let s = g.resolve(s);
            ["OP", "op"]
                .iter()
                .any(|k| matches!(g.get(s, k), Obj::Bool(true)))
        });
        if sets {
            out.insert(p);
        }
    }
    Ok(out)
}

/// The pages (of `pages`, from 0) of the document in `bytes` that have no box a reader shows one way
/// (see `partridge_pdftext::canon::page_box`: no media box of four numbers with an area, or a crop
/// box apart from it), or that the page tree read from the bytes does not hold. The redaction
/// refuses them, and the self-check cannot check a region on them, as the verifier cannot.
pub fn unboxed_pages(bytes: &[u8], pages: &[u32]) -> BTreeSet<u32> {
    let doc = partridge_pdftext::pdfobj::Doc::scan(bytes);
    let all = doc.pages();
    pages
        .iter()
        .copied()
        .filter(|p| {
            all.get(*p as usize)
                .is_none_or(|(page, _)| partridge_pdftext::canon::page_box(&doc, page).is_none())
        })
        .collect()
}

/// The hashes of the masks of every image stream of the document in `bytes`, by the SHA-256 of
/// the image's data as stored (see [`ImageFacts::masks`]); images without a mask are left out.
pub fn image_masks(bytes: &[u8]) -> Result<HashMap<[u8; 32], Vec<[u8; 32]>>, ScrubError> {
    let src = read::read(bytes)?;
    let g = Graph::load(&src)?;
    Ok(images_in(&src, &g)
        .into_iter()
        .filter(|(_, f)| !f.masks.is_empty())
        .map(|(h, f)| (h, f.masks))
        .collect())
}

/// The marked pages (from 0, of `pages`) of the document in `bytes` that can draw with a Type 3
/// font whose glyphs cannot be trusted (see [`super::type3`]): for the self-check.
pub fn untrusted_type3(bytes: &[u8], pages: &[u32]) -> Result<Vec<u32>, ScrubError> {
    let src = read::read(bytes)?;
    let g = Graph::load(&src)?;
    let decode = |n: u32| -> Option<Vec<u8>> {
        let (data, rest) = super::write::decoded(&src, &g, n).ok()?;
        rest.is_empty().then_some(data)
    };
    Ok(super::type3::untrusted_pages(&g, pages, &decode))
}

/// An annotation written in place in a list of annotations: a redaction mark of another program
/// with its boxes ([`AnnotFacts::in_place`]), or else one that is not read (no box: it refuses a
/// marked page).
fn in_place(g: &Graph, d: &Obj) -> AnnotFacts {
    let d = g.resolve(d);
    let redact = classify::annotation_subtype(d) == Some("Redact");
    AnnotFacts {
        number: 0,
        rect: if redact { rect_of(g, d) } else { None },
        subtype: redact.then(|| "Redact".to_string()),
        popup: None,
        parent: None,
        texts: Vec::new(),
        widget: None,
        irt: None,
        quads: if redact { quads_of(g, d) } else { Vec::new() },
        in_place: redact,
    }
}

/// The most nodes of a structure tree that are read; a tree with more is taken as one that holds
/// what goes (it goes whole).
const MAX_TREE_NODES: usize = 1_000_000;
/// How deep a structure tree is followed (the same: deeper means it goes whole).
const MAX_TREE_DEPTH: usize = 256;

/// What the structure tree of a document says, as a redaction needs it (see [`tree`]).
#[derive(Debug, Clone, Default)]
pub struct Tree {
    /// The texts of its elements (`/Alt`, `/ActualText`, `/E`, `/T`), as a reader takes them.
    pub texts: Vec<String>,
    /// Marked content of a page (its object, and the MCID) that an element stands for and that
    /// has, or sits under one that has, an alternative, actual or expansion text: text that says
    /// what the content is. `None` for the page when no page can be told for it (any page).
    pub described: HashSet<(Option<u32>, i64)>,
    /// Objects (annotations) that such an element stands for by an object reference.
    pub described_objects: HashSet<u32>,
    /// Whether any element has such a text at all (marked content inside a form object is numbered
    /// for the form, so where it went only this is known).
    pub any_described: bool,
    /// The tree could not be read in full (too big, too deep, a part that is no element): it is
    /// taken as one that holds what goes.
    pub unsure: bool,
}

impl Tree {
    /// Whether the tree holds what a redaction takes out: one of the texts `needles` (folded as the
    /// check folds them) in a text of an element, or an element with a text of what it is that
    /// stands for marked content `mcids` of page `page` (its object), for marked content in a form
    /// object that went (`form_marks`), or for an annotation of `objects`.
    pub fn holds(
        &self,
        needles: &[&str],
        page_marks: &[(u32, Vec<i64>)],
        form_marks: bool,
        objects: &[u32],
    ) -> bool {
        if self.unsure || (form_marks && self.any_described) {
            return true;
        }
        let tied = page_marks.iter().any(|(page, mcids)| {
            mcids.iter().any(|m| {
                self.described.contains(&(Some(*page), *m)) || self.described.contains(&(None, *m))
            })
        });
        if tied || objects.iter().any(|n| self.described_objects.contains(n)) {
            return true;
        }
        let texts: Vec<String> = self
            .texts
            .iter()
            .map(|t| partridge_pdftext::fold::strip_norm(t))
            .collect();
        needles.iter().any(|n| {
            let folded = partridge_pdftext::fold::strip_norm_secret(n);
            let found = !folded.is_empty() && texts.iter().any(|t| t.contains(folded.as_str()));
            partridge_pdftext::fold::wipe_string(folded);
            found
        })
    }
}

/// The structure tree of the document in `bytes` (see [`Tree`]); `None` when it has none.
pub fn tree(bytes: &[u8]) -> Result<Option<Tree>, ScrubError> {
    let src = read::read(bytes)?;
    let g = Graph::load(&src)?;
    let root = g.get(&g.objs[&g.root].value, "StructTreeRoot");
    if !root.is_dict() {
        return Ok(None);
    }
    let mut out = Tree::default();
    let mut seen: HashSet<u32> = HashSet::new();
    // A node, the page it is on (inherited), whether it or one above it says what it is, depth.
    let start = g.objs[&g.root].value.get("StructTreeRoot").cloned();
    let mut todo: Vec<(Obj, Option<u32>, bool, usize)> =
        start.into_iter().map(|r| (r, None, false, 0)).collect();
    let mut work = 0usize;
    while let Some((v, page, described, depth)) = todo.pop() {
        work += 1;
        if work > MAX_TREE_NODES || depth > MAX_TREE_DEPTH {
            out.unsure = true;
            break;
        }
        if let Obj::Ref(n) = v {
            if !seen.insert(n) {
                continue;
            }
        }
        match g.resolve(&v) {
            Obj::Int(mcid) => {
                if described {
                    out.described.insert((page, *mcid));
                }
            }
            Obj::Array(items) => {
                todo.extend(
                    items
                        .iter()
                        .map(|x| (x.clone(), page, described, depth + 1)),
                );
            }
            d @ Obj::Dict(_) => {
                let page = ref_of(d, "Pg").or(page);
                match g.get(d, "Type").name() {
                    Some("MCR") => match g.get(d, "MCID").int() {
                        // Marked content in a form object (`/Stm`) is numbered for the form.
                        Some(m) if d.get("Stm").is_none() => {
                            if described {
                                out.described.insert((page, m));
                            }
                        }
                        Some(_) => {}
                        None => out.unsure = true,
                    },
                    Some("OBJR") => match ref_of(d, "Obj") {
                        Some(n) => {
                            if described {
                                out.described_objects.insert(n);
                            }
                        }
                        None => out.unsure = true,
                    },
                    _ => {
                        let mut says = false;
                        for key in ["Alt", "ActualText", "E", "T"] {
                            match g.get(d, key) {
                                Obj::Str(s) => {
                                    let t = text_of(s);
                                    if key != "T" && !t.trim().is_empty() {
                                        says = true;
                                    }
                                    out.texts.push(t);
                                }
                                Obj::Null => {}
                                _ => out.unsure = true,
                            }
                        }
                        out.any_described |= says;
                        if let Some(k) = d.get("K") {
                            todo.push((k.clone(), page, described || says, depth + 1));
                        }
                    }
                }
            }
            Obj::Null => {}
            _ => out.unsure = true,
        }
    }
    out.texts.retain(|t| !t.trim().is_empty());
    Ok(Some(out))
}

/// The numbers that references of the document name and no object of it has.
pub fn dangling(bytes: &[u8]) -> Result<BTreeSet<u32>, ScrubError> {
    let src = read::read(bytes)?;
    let g = Graph::load(&src)?;
    Ok(dangling_in(&g))
}

fn dangling_in(g: &Graph) -> BTreeSet<u32> {
    let mut found = Vec::new();
    refs(&g.trailer, &mut found);
    for l in g.objs.values() {
        refs(&l.value, &mut found);
    }
    found
        .into_iter()
        .filter(|n| !g.objs.contains_key(n))
        .collect()
}

/// The codes each text object of a page shows, by page (see [`shown_codes`]).
pub type ShownCodes = std::collections::BTreeMap<u32, Vec<Option<Vec<u32>>>>;

/// The codes shown by each text object (`BT` .. `ET`, in the order of the content) of each page
/// of `pages` (from 0) of the document in `bytes`, for the partial redaction of text: the content
/// of a page that PDFium wrote again with every text object changed, so that each text object is
/// one `BT` .. `ET` with one showing operator (see `redact::partial_text::read_codes`). An entry is
/// `None` when its font is not one whose codes are read here: a simple font that is not Type 3
/// (one byte a code), or a composite font with `Identity-H` (two bytes a code). It is `None` too
/// when PDFium wrote no fill colour (`rg`) or no stroke colour (`RG`) of its own for the object (after
/// its `q`, before its `BT`): PDFium writes the colours of DeviceGray and DeviceRGB that way, and
/// nothing for any other colour space (a separation, DeviceN, DeviceCMYK, ICC-based, indexed or a
/// pattern), which a part made again would lose. A page is missing
/// from the answer when its content cannot be read in full or is not in that shape (a text object
/// that shows more than once or not at all, an operand a strict reader refuses, a showing
/// operator outside a text object, an inline image whose end is in doubt).
pub fn shown_codes(bytes: &[u8], pages: &[u32]) -> Result<ShownCodes, ScrubError> {
    use partridge_pdftext::content::{self, ShownItem};
    let src = read::read(bytes)?;
    let g = Graph::load(&src)?;
    let decode = |n: u32| -> Option<Vec<u8>> {
        let (data, rest) = super::write::decoded(&src, &g, n).ok()?;
        rest.is_empty().then_some(data)
    };
    let all = g.pages();
    let mut out = std::collections::BTreeMap::new();
    'pages: for &p in pages {
        let Some(&n) = all.get(p as usize) else {
            continue;
        };
        let mut data = Vec::new();
        match g.objs[&n].value.get("Contents") {
            None | Some(Obj::Null) => {}
            Some(Obj::Ref(c)) if g.is_stream(*c) => match decode(*c) {
                Some(d) => data = d,
                None => continue,
            },
            Some(c) => {
                let Some(parts) = g.resolve(c).array() else {
                    continue;
                };
                for part in parts {
                    let Obj::Ref(c) = part else { continue 'pages };
                    let Some(d) = decode(*c) else { continue 'pages };
                    data.extend_from_slice(&d);
                    data.push(b'\n');
                }
            }
        }
        if content::has_unsure_inline_image(&data) {
            continue;
        }
        let resources = super::type3::page_resources(&g, n);
        let fonts = g.get(&resources, "Font");
        // The width of the codes of a font, by its name in the resources (`None`: not read).
        let width = |name: &[u8]| -> Option<usize> {
            let name = std::str::from_utf8(name).ok()?;
            let font = g.get(fonts, name);
            match g.get(font, "Subtype").name()? {
                "Type1" | "MMType1" | "TrueType" => Some(1),
                "Type0" => (g.get(font, "Encoding").name()? == "Identity-H").then_some(2),
                _ => None,
            }
        };
        let mut objects: Vec<Option<Vec<u32>>> = Vec::new();
        let mut inside = false;
        let mut font: Option<Vec<u8>> = None;
        let mut shown: Option<Vec<u8>> = None;
        let mut shows = 0usize;
        let mut whole = true;
        // Whether the object being written has a fill and a stroke colour of its own in RGB, and
        // whether its text object sets no colour inside.
        let (mut fill, mut stroke, mut plain) = (false, false, false);
        content::for_each_op_while(&data, &mut |op| {
            if op.bad {
                whole = false;
                return false;
            }
            match op.name {
                b"BT" if !inside => {
                    inside = true;
                    shows = 0;
                    shown = None;
                    plain = fill && stroke;
                }
                b"ET" if inside => {
                    inside = false;
                    if shows != 1 {
                        whole = false;
                        return false;
                    }
                    let rgb = std::mem::replace(&mut plain, false);
                    (fill, stroke) = (false, false);
                    let codes = font
                        .as_deref()
                        .filter(|_| rgb)
                        .and_then(width)
                        .and_then(|w| {
                            let s = shown.take()?;
                            (!s.is_empty() && s.len() % w == 0).then(|| {
                                s.chunks(w)
                                    .map(|c| c.iter().fold(0u32, |v, b| (v << 8) | u32::from(*b)))
                                    .collect()
                            })
                        });
                    objects.push(codes);
                }
                b"BT" | b"ET" => {
                    whole = false;
                    return false;
                }
                b"Tf" => font = op.name_arg().map(<[u8]>::to_vec),
                b"q" | b"Q" => (fill, stroke) = (false, false),
                b"rg" if !inside => fill = true,
                b"RG" if !inside => stroke = true,
                b"g" | b"k" | b"cs" | b"sc" | b"scn" | b"rg" => {
                    fill = false;
                    plain = false;
                }
                b"G" | b"K" | b"CS" | b"SC" | b"SCN" | b"RG" => {
                    stroke = false;
                    plain = false;
                }
                _ => {
                    if let Some(items) = content::shown(op) {
                        if !inside {
                            whole = false;
                            return false;
                        }
                        shows += 1;
                        let mut s = Vec::new();
                        for it in items {
                            if let ShownItem::Str(b) = it {
                                s.extend_from_slice(&b);
                            }
                        }
                        shown = Some(s);
                    }
                }
            }
            true
        });
        if whole && !inside {
            out.insert(p, objects);
        }
    }
    Ok(out)
}

fn refs(v: &Obj, out: &mut Vec<u32>) {
    match v {
        Obj::Ref(n) => out.push(*n),
        Obj::Array(a) => a.iter().for_each(|x| refs(x, out)),
        Obj::Dict(d) => d.iter().for_each(|(_, x)| refs(x, out)),
        _ => {}
    }
}

/// The text of a string as a reader takes it (its byte order mark, else PDFDocEncoding).
pub fn text_of(bytes: &[u8]) -> String {
    crate::selfcheck::text_forms(bytes)
        .into_iter()
        .next()
        .unwrap_or_default()
}

fn rect_of(g: &Graph, d: &Obj) -> Option<[f32; 4]> {
    let a = g.get(d, "Rect").array()?;
    if a.len() != 4 {
        return None;
    }
    let mut v = [0f32; 4];
    for (i, x) in a.iter().enumerate() {
        let n = g.resolve(x).num()? as f32;
        if !n.is_finite() {
            return None;
        }
        v[i] = n;
    }
    Some([
        v[0].min(v[2]),
        v[1].min(v[3]),
        v[0].max(v[2]),
        v[1].max(v[3]),
    ])
}

fn ref_of(d: &Obj, key: &str) -> Option<u32> {
    match d.get(key) {
        Some(Obj::Ref(n)) => Some(*n),
        _ => None,
    }
}

/// The boxes of the quadrilaterals of `/QuadPoints` (eight numbers each), or the `/Rect`.
fn quads_of(g: &Graph, d: &Obj) -> Vec<[f32; 4]> {
    let mut out = Vec::new();
    if let Some(q) = g.get(d, "QuadPoints").array() {
        let nums: Option<Vec<f32>> = q
            .iter()
            .map(|x| {
                g.resolve(x)
                    .num()
                    .map(|v| v as f32)
                    .filter(|v| v.is_finite())
            })
            .collect();
        if let Some(nums) = nums.filter(|n| !n.is_empty() && n.len() % 8 == 0) {
            for c in nums.chunks(8) {
                let xs = [c[0], c[2], c[4], c[6]];
                let ys = [c[1], c[3], c[5], c[7]];
                let lo = |v: &[f32; 4]| v.iter().copied().fold(f32::INFINITY, f32::min);
                let hi = |v: &[f32; 4]| v.iter().copied().fold(f32::NEG_INFINITY, f32::max);
                let r = [lo(&xs), lo(&ys), hi(&xs), hi(&ys)];
                if r[0] < r[2] && r[1] < r[3] {
                    out.push(r);
                }
            }
        }
    }
    if out.is_empty() {
        out.extend(rect_of(g, d).filter(|r| r[0] < r[2] && r[1] < r[3]));
    }
    out
}

fn annot(g: &Graph, n: u32, with_widget: bool) -> AnnotFacts {
    let d = &g.objs[&n].value;
    let mut texts = Vec::new();
    if let Obj::Str(s) = g.get(d, "Contents") {
        texts.push(text_of(s));
    }
    if let Obj::Str(s) = g.get(g.get(d, "A"), "URI") {
        texts.push(text_of(s));
    }
    texts.retain(|t| !t.trim().is_empty());
    let subtype = classify::annotation_subtype(d).map(str::to_owned);
    let widget = (with_widget && classify::is_widget(d)).then(|| widget(g, n));
    let quads = if subtype.as_deref() == Some("Redact") {
        quads_of(g, d)
    } else {
        Vec::new()
    };
    AnnotFacts {
        number: n,
        rect: rect_of(g, d),
        subtype,
        popup: ref_of(d, "Popup"),
        parent: ref_of(d, "Parent"),
        texts,
        widget,
        irt: ref_of(d, "IRT"),
        quads,
        in_place: false,
    }
}

/// A key of a field, inherited from the nodes above it.
fn inherited<'g>(g: &'g Graph, n: u32, key: &str) -> &'g Obj {
    let mut at = n;
    let mut seen = HashSet::new();
    for _ in 0..MAX_DEPTH {
        if !seen.insert(at) {
            break;
        }
        let Some(l) = g.objs.get(&at) else { break };
        if let Some(v) = l.value.get(key) {
            return g.resolve(v);
        }
        match ref_of(&l.value, "Parent") {
            Some(p) => at = p,
            None => break,
        }
    }
    &partridge_pdftext::pdfobj::NULL
}

fn widget(g: &Graph, n: u32) -> WidgetFacts {
    let d = &g.objs[&n].value;
    // A widget that has a name of its own, or no parent, is its own field.
    let field = match ref_of(d, "Parent") {
        Some(p) if d.get("T").is_none() && g.objs.contains_key(&p) => p,
        _ => n,
    };
    let mut nodes = Vec::new();
    let mut widgets = Vec::new();
    let mut seen = HashSet::new();
    let mut todo = vec![(field, 0usize)];
    while let Some((m, depth)) = todo.pop() {
        if depth > MAX_DEPTH || !seen.insert(m) || nodes.len() > MAX_WIDGETS {
            continue;
        }
        let Some(l) = g.objs.get(&m) else { continue };
        nodes.push(m);
        if classify::is_widget(&l.value) {
            widgets.push(m);
        }
        if let Obj::Array(kids) = g.get(&l.value, "Kids") {
            for k in kids {
                if let Obj::Ref(k) = k {
                    todo.push((*k, depth + 1));
                }
            }
        }
    }
    let kind = inherited(g, field, "FT").name().unwrap_or("").to_owned();
    let mut values = Vec::new();
    if kind != "Btn" {
        for key in ["V", "DV"] {
            match inherited(g, field, key) {
                Obj::Str(s) => values.push(text_of(s)),
                Obj::Array(a) => {
                    for x in a {
                        if let Obj::Str(s) = g.resolve(x) {
                            values.push(text_of(s));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    values.retain(|t| !t.trim().is_empty());
    WidgetFacts {
        field,
        widgets,
        nodes,
        values,
    }
}

/// Whether page `p` (its object) has, in its resources or in those of what it draws at any depth,
/// a tiling pattern that draws an image: one with an image or a form among its resources, or whose
/// content shows an inline image or cannot be read.
fn pattern_image(g: &Graph, p: u32, decode: &dyn Fn(u32) -> Option<Vec<u8>>) -> bool {
    let page = &g.objs[&p].value;
    let mut res = Obj::Null;
    let mut cur = page;
    let mut seen_nodes = HashSet::new();
    for _ in 0..MAX_DEPTH {
        if let Some(r) = cur.get("Resources") {
            res = r.clone();
            break;
        }
        match ref_of(cur, "Parent") {
            Some(n) if seen_nodes.insert(n) => match g.objs.get(&n) {
                Some(l) => cur = &l.value,
                None => break,
            },
            _ => break,
        }
    }
    let mut todo: Vec<(Obj, usize)> = vec![(res, 0)];
    if let Obj::Array(annots) = g.get(page, "Annots") {
        for a in annots {
            if let Some(ap) = g.resolve(a).get("AP") {
                todo.push((ap.clone(), 0));
            }
        }
    }
    let mut visited: HashSet<u32> = HashSet::new();
    let mut work = 0usize;
    while let Some((v, depth)) = todo.pop() {
        work += 1;
        if depth > MAX_DEPTH || work > MAX_PATTERN_WORK {
            return true;
        }
        let number = match v {
            Obj::Ref(n) => {
                if !visited.insert(n) {
                    continue;
                }
                Some(n)
            }
            _ => None,
        };
        let d = g.resolve(&v);
        match d {
            Obj::Array(items) => {
                todo.extend(items.iter().map(|x| (x.clone(), depth + 1)));
                continue;
            }
            Obj::Dict(_) => {}
            _ => continue,
        }
        if g.get(d, "PatternType").int() == Some(1) {
            let draws = match g.get(g.get(d, "Resources"), "XObject") {
                Obj::Dict(x) => !x.is_empty(),
                _ => false,
            };
            if draws {
                return true;
            }
            match number.and_then(decode) {
                Some(data) => {
                    if inline_image(&data) {
                        return true;
                    }
                }
                None => return true,
            }
        }
        for key in ["XObject", "Pattern", "Font", "ExtGState", "Shading"] {
            if let Obj::Dict(entries) = g.get(d, key) {
                todo.extend(entries.iter().map(|(_, x)| (x.clone(), depth + 1)));
            }
        }
        for key in ["Resources", "SMask", "G", "N", "R", "D"] {
            if let Some(x) = d.get(key) {
                todo.push((x.clone(), depth + 1));
            }
        }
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

/// Whether content shows an inline image (the operator `BI`), or cannot be read for sure.
fn inline_image(data: &[u8]) -> bool {
    let mut found = false;
    partridge_pdftext::content::for_each_op(data, &mut |op| {
        if op.inline.is_some() || op.name == b"BI" || op.bad || op.inline_unsure {
            found = true;
        }
    });
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use partridge_testkit::scrub::{file, v};

    /// A document with one page (object 3) and the structure tree root `root` (object 10) and
    /// `more` objects from 11 on; no tree without a root.
    fn doc(root: Option<&str>, more: &[&str]) -> Vec<u8> {
        let catalog = match root {
            Some(_) => "<< /Type /Catalog /Pages 2 0 R /StructTreeRoot 10 0 R >>",
            None => "<< /Type /Catalog /Pages 2 0 R >>",
        };
        let mut objs = vec![
            (1, v(catalog)),
            (2, v("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")),
            (
                3,
                v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 10 10] >>"),
            ),
        ];
        if let Some(r) = root {
            objs.push((10, v(r)));
        }
        for (i, m) in more.iter().enumerate() {
            objs.push((11 + i as u32, v(m)));
        }
        file(&objs, "", false, &[])
    }

    fn read(root: &str, more: &[&str]) -> Tree {
        tree(&doc(Some(root), more)).unwrap().unwrap()
    }

    #[test]
    fn what_the_dictionary_of_each_image_says_is_known_by_its_data() {
        use partridge_testkit::scrub::s;
        let base = "/Type /XObject /Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8";
        let sha = |data: &[u8]| {
            let mut out = [0u8; 32];
            out.copy_from_slice(ring::digest::digest(&ring::digest::SHA256, data).as_ref());
            out
        };
        let kinds: [(&str, ImageFacts); 10] = [
            ("/ColorSpace /DeviceGray", ImageFacts::default()),
            (
                "/ColorSpace /DeviceGray /SMask 30 0 R",
                ImageFacts {
                    masked: true,
                    // The mask's data is stored without a filter: one hash.
                    masks: vec![sha(&[200])],
                    ..ImageFacts::default()
                },
            ),
            (
                "/ColorSpace /DeviceGray /Mask [0 10]",
                ImageFacts {
                    masked: true,
                    ..ImageFacts::default()
                },
            ),
            (
                "/ColorSpace /DeviceGray /SMaskInData 1",
                ImageFacts {
                    masked: true,
                    ..ImageFacts::default()
                },
            ),
            (
                "/ColorSpace /DeviceGray /SMaskInData 0.5",
                ImageFacts {
                    masked: true,
                    ..ImageFacts::default()
                },
            ),
            (
                "/ColorSpace /DeviceGray /SMaskInData 0",
                ImageFacts::default(),
            ),
            (
                "/ImageMask true",
                ImageFacts {
                    stencil: true,
                    ..ImageFacts::default()
                },
            ),
            (
                "/ColorSpace /DeviceGray /OC 31 0 R",
                ImageFacts {
                    special: true,
                    ..ImageFacts::default()
                },
            ),
            (
                "/ColorSpace /DeviceGray /Alternates []",
                ImageFacts {
                    special: true,
                    ..ImageFacts::default()
                },
            ),
            (
                "/ColorSpace /DeviceGray /Decode [1 0]",
                ImageFacts {
                    special: true,
                    ..ImageFacts::default()
                },
            ),
        ];
        let names: String = (0..kinds.len())
            .map(|i| format!("/I{i} {} 0 R ", 10 + i))
            .collect();
        let mut objs = vec![
            (1, v("<< /Type /Catalog /Pages 2 0 R >>")),
            (2, v("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")),
            (
                3,
                v(&format!(
                    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 10 10] /Resources << /XObject << {names}>> >> >>"
                )),
            ),
            (30, s(&format!("{base} /ColorSpace /DeviceGray"), &[200])),
            (31, v("<< /Type /OCG /Name (L) >>")),
        ];
        for (i, (keys, _)) in kinds.iter().enumerate() {
            objs.push((10 + i as u32, s(&format!("{base} {keys}"), &[i as u8])));
        }
        let f = facts(&file(&objs, "", false, &[]), &[], 10).unwrap();
        for (i, (keys, want)) in kinds.iter().enumerate() {
            let mut hash = [0u8; 32];
            hash.copy_from_slice(ring::digest::digest(&ring::digest::SHA256, &[i as u8]).as_ref());
            assert_eq!(f.images.get(&hash), Some(want), "{keys}");
        }
        // Two images with the same data are one entry with the flags of both.
        let objs = vec![
            (1, v("<< /Type /Catalog /Pages 2 0 R >>")),
            (2, v("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")),
            (
                3,
                v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 10 10] /Resources << /XObject << /A 10 0 R /B 11 0 R >> >> >>"),
            ),
            (10, s(&format!("{base} /ColorSpace /DeviceGray"), &[7])),
            (11, s(&format!("{base} /ColorSpace /DeviceGray /Decode [1 0]"), &[7])),
        ];
        let f = facts(&file(&objs, "", false, &[]), &[], 10).unwrap();
        assert_eq!(f.images.len(), 1);
        assert!(f.images.values().all(|i| i.special && !i.masked));
    }

    #[test]
    fn pages_whose_graphics_states_set_overprint_are_known() {
        let page = |res: &str| {
            v(&format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 10 10] /Resources {res} >>"
            ))
        };
        let objs = vec![
            (1, v("<< /Type /Catalog /Pages 2 0 R >>")),
            (
                2,
                v("<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R 6 0 R 7 0 R] /Count 5 >>"),
            ),
            (3, page("<< /ExtGState << /A << /OP true >> >> >>")),
            (
                4,
                page("<< /ExtGState << /A << /OP false /op false /ca 0.5 >> >> >>"),
            ),
            (5, page("<< /ExtGState << /A 20 0 R >> >>")),
            (6, page("<< >>")),
            (7, page("20 0 R")),
            (20, v("<< /op true >>")),
        ];
        let bytes = file(&objs, "", false, &[]);
        let got = overprint_pages(&bytes, &[0, 1, 2, 3, 4, 9]).unwrap();
        assert_eq!(got.into_iter().collect::<Vec<_>>(), vec![0, 2]);
    }

    #[test]
    fn the_masks_of_an_image_are_known_by_their_data_as_stored_and_decoded() {
        use partridge_testkit::scrub::{s, zlib};
        let sha = |data: &[u8]| {
            let mut out = [0u8; 32];
            out.copy_from_slice(ring::digest::digest(&ring::digest::SHA256, data).as_ref());
            out
        };
        let base = "/Type /XObject /Subtype /Image /Width 2 /Height 1 /BitsPerComponent 8";
        let soft = [10u8, 250];
        let packed = zlib(&soft);
        let objs = vec![
            (1, v("<< /Type /Catalog /Pages 2 0 R >>")),
            (2, v("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")),
            (
                3,
                v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 10 10] /Resources << /XObject << /A 10 0 R /B 11 0 R /C 12 0 R >> >> >>"),
            ),
            // A soft mask stored with Flate, a stencil mask stored as it is, and a colour key.
            (10, s(&format!("{base} /ColorSpace /DeviceGray /SMask 20 0 R"), &[1, 2])),
            (11, s(&format!("{base} /ColorSpace /DeviceGray /Mask 21 0 R"), &[3, 4])),
            (12, s(&format!("{base} /ColorSpace /DeviceGray /Mask [0 10]"), &[5, 6])),
            (
                20,
                s(
                    &format!("{base} /ColorSpace /DeviceGray /Filter /FlateDecode"),
                    &packed,
                ),
            ),
            (
                21,
                s(
                    "/Type /XObject /Subtype /Image /Width 8 /Height 1 /ImageMask true",
                    &[0xA5],
                ),
            ),
        ];
        let bytes = file(&objs, "", false, &[]);
        let f = facts(&bytes, &[], 10).unwrap();
        assert_eq!(
            f.images[&sha(&[1, 2])].masks,
            vec![sha(&packed), sha(&soft)]
        );
        assert_eq!(f.images[&sha(&[3, 4])].masks, vec![sha(&[0xA5])]);
        assert!(f.images[&sha(&[5, 6])].masks.is_empty());
        let masks = image_masks(&bytes).unwrap();
        assert_eq!(masks.len(), 2);
        assert_eq!(masks[&sha(&[1, 2])], vec![sha(&packed), sha(&soft)]);
    }

    /// The boxes of a `/Redact` annotation with these keys, read as a redaction reads them.
    fn redact_boxes(keys: &str) -> Vec<[f32; 4]> {
        redact_boxes_in(" /Rect [10 20 110 60]", keys)
    }

    fn redact_boxes_in(rect: &str, keys: &str) -> Vec<[f32; 4]> {
        let objs = vec![
            (1, v("<< /Type /Catalog /Pages 2 0 R >>")),
            (2, v("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")),
            (
                3,
                v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Annots [4 0 R] >>"),
            ),
            (
                4,
                v(&format!("<< /Type /Annot /Subtype /Redact{rect}{keys} >>")),
            ),
        ];
        let f = facts(&file(&objs, "", false, &[]), &[], 10).unwrap();
        let all: Vec<&(u32, AnnotFacts)> = f.foreign_redacts().collect();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].0, 0);
        all[0].1.quads.clone()
    }

    #[test]
    fn the_boxes_of_a_redaction_mark_are_its_quadrilaterals_or_else_its_rect() {
        // Two quadrilaterals, in any corner order.
        assert_eq!(
            redact_boxes(" /QuadPoints [30 80 90 80 30 70 90 70 200 300 260 300 200 280 260 280]"),
            vec![[30.0, 70.0, 90.0, 80.0], [200.0, 280.0, 260.0, 300.0]]
        );
        // None, an empty list, a list that is not of eight numbers each, or one with something
        // that is no number: the rectangle.
        for keys in [
            "",
            " /QuadPoints []",
            " /QuadPoints [30 80 90 80 30 70 90]",
            " /QuadPoints [30 80 90 80 30 70 90 70 1]",
            " /QuadPoints [30 80 90 80 30 70 90 /X]",
            // A quadrilateral of no size, no width or no height is no box.
            " /QuadPoints [30 80 30 80 30 80 30 80]",
            " /QuadPoints [30 80 90 80 30 80 90 80]",
            " /QuadPoints [30 80 30 80 30 70 30 70]",
        ] {
            assert_eq!(
                redact_boxes(keys),
                vec![[10.0, 20.0, 110.0, 60.0]],
                "{keys}"
            );
        }
        // A rectangle of no height either: no box at all.
        assert!(redact_boxes_in(" /Rect [10 20 110 20]", "").is_empty());
        assert!(redact_boxes_in(" /Rect [10 20 10 60]", "").is_empty());
    }

    #[test]
    fn a_document_without_a_tree_has_none() {
        assert!(tree(&doc(None, &[])).unwrap().is_none());
    }

    #[test]
    fn marked_content_is_tied_to_the_elements_that_say_what_it_is() {
        let t = read(
            "<< /Type /StructTreeRoot /K [11 0 R 12 0 R 13 0 R] >>",
            &[
                // A figure with an alternative text: its MCID 4 on page 3, and the MCR below it.
                "<< /Type /StructElem /S /Figure /Pg 3 0 R /Alt (A face) /K [4 14 0 R] >>",
                // A title says nothing of what the content is.
                "<< /Type /StructElem /S /P /Pg 3 0 R /T (Chapter) /K 5 >>",
                // Expansion text, no page: any page; an object reference.
                "<< /Type /StructElem /S /Span /E (et cetera) /K [6 << /Type /OBJR /Obj 30 0 R >>] >>",
                "<< /Type /MCR /MCID 7 >>",
            ],
        );
        assert!(t.described.contains(&(Some(3), 4)));
        assert!(t.described.contains(&(Some(3), 7)));
        assert!(!t.described.iter().any(|(_, m)| *m == 5));
        assert!(t.described.contains(&(None, 6)));
        assert!(t.described_objects.contains(&30));
        assert!(t.any_described && !t.unsure);
        let mut texts = t.texts.clone();
        texts.sort();
        assert_eq!(texts, vec!["A face", "Chapter", "et cetera"]);
        // Tied: by page and MCID, by an MCID of no page, by an object; not by an MCID that says
        // nothing, nor one of another page.
        assert!(t.holds(&[], &[(3, vec![4])], false, &[]));
        assert!(t.holds(&[], &[(9, vec![6])], false, &[]));
        assert!(t.holds(&[], &[], false, &[30]));
        assert!(!t.holds(&[], &[(3, vec![5])], false, &[]));
        assert!(!t.holds(&[], &[(9, vec![4])], false, &[]));
        assert!(!t.holds(&[], &[], false, &[31]));
        // Marked content in a form: only that some element says what it is.
        assert!(t.holds(&[], &[], true, &[]));
        // A needle in a text of the tree, folded as the check folds it.
        assert!(t.holds(&["CHAP TER"], &[], false, &[]));
        assert!(!t.holds(&["Appendix"], &[], false, &[]));
        assert!(!t.holds(&[""], &[], false, &[]));
    }

    #[test]
    fn marked_content_of_a_form_and_elements_without_text_tie_nothing() {
        let t = read(
            "<< /Type /StructTreeRoot /K 11 0 R >>",
            &["<< /Type /StructElem /S /P /Pg 3 0 R /K [1 << /Type /MCR /MCID 2 /Stm 20 0 R >>] >>"],
        );
        assert!(t.described.is_empty() && !t.any_described && !t.unsure);
        assert!(!t.holds(&["anything"], &[(3, vec![1, 2])], true, &[]));
        // Marked content of a form (`/Stm`) under an element that says what it is: tied to no page.
        let t = read(
            "<< /Type /StructTreeRoot /K 11 0 R >>",
            &["<< /S /Figure /Pg 3 0 R /Alt (x) /K << /Type /MCR /MCID 2 /Stm 20 0 R >> >>"],
        );
        assert!(t.any_described && t.described.is_empty() && !t.unsure);
    }

    #[test]
    fn a_tree_that_cannot_be_read_in_full_holds_everything() {
        for (root, more) in [
            ("<< /Type /StructTreeRoot /K (x) >>", vec![]),
            (
                "<< /Type /StructTreeRoot /K 11 0 R >>",
                vec!["<< /S /P /Alt 5 >>"],
            ),
            (
                "<< /Type /StructTreeRoot /K 11 0 R >>",
                vec!["<< /Type /MCR /Pg 3 0 R >>"],
            ),
            (
                "<< /Type /StructTreeRoot /K 11 0 R >>",
                vec!["<< /Type /OBJR >>"],
            ),
        ] {
            let t = read(root, &more);
            assert!(t.unsure, "{root} {more:?}");
            assert!(t.holds(&[], &[], false, &[]));
        }
        // A chain of elements as deep as is followed (its last kid names no object: nothing), and
        // one deeper.
        let chain = |n: u32| -> Tree {
            let elements: Vec<String> = (0..n)
                .map(|i| format!("<< /S /P /K {} 0 R >>", 12 + i))
                .collect();
            let elements: Vec<&str> = elements.iter().map(String::as_str).collect();
            read("<< /Type /StructTreeRoot /K 11 0 R >>", &elements)
        };
        assert!(!chain(MAX_TREE_DEPTH as u32 - 1).unsure);
        assert!(chain(MAX_TREE_DEPTH as u32).unsure);
        // A loop is read once, and the tree is whole.
        let t = read(
            "<< /Type /StructTreeRoot /K 11 0 R >>",
            &["<< /S /P /K [11 0 R 1] /Alt (x) >>"],
        );
        assert!(!t.unsure && t.described.contains(&(None, 1)));
    }

    #[test]
    fn the_codes_of_a_text_object_are_read_only_with_colours_of_its_own_in_rgb() {
        // As PDFium writes the objects of a page again: `q`, the colours it can write, the text.
        let content = "q .5 .5 .5 rg 0 0 0 RG BT /F1 12 Tf [<4142>] TJ ET Q \
            q 0 0 0 RG BT /F1 12 Tf [<43>] TJ ET Q \
            q 1 0 0 rg BT /F1 12 Tf [<44>] TJ ET Q \
            q 1 0 0 rg 0 0 0 RG BT 0 g /F1 12 Tf [<45>] TJ ET Q \
            q 1 0 0 rg 0 0 0 RG BT 0 G /F1 12 Tf [<46>] TJ ET Q \
            q 1 0 0 rg 0 0 0 RG /CS0 cs BT /F1 12 Tf [<47>] TJ ET Q \
            q 1 0 0 rg 0 0 0 RG /CS0 CS BT /F1 12 Tf [<48>] TJ ET Q \
            q 0 0 0 RG 1 0 0 rg BT /F1 12 Tf [<49>] TJ ET Q \
            q 0 0 0 0 k 0 0 0 RG 1 0 0 rg BT /F1 12 Tf [<4A>] TJ ET Q \
            q 1 0 0 rg 0 0 0 RG BT /F1 12 Tf [<4B>] TJ ET BT /F1 12 Tf [<4C>] TJ ET Q \
            q 1 0 0 rg 0 0 0 RG BT 0 0 1 rg /F1 12 Tf [<4D>] TJ ET Q \
            q 1 0 0 rg 0 0 0 RG BT 0 0 1 RG /F1 12 Tf [<4E>] TJ ET Q \
            q 1 0 0 rg 0 0 0 RG BT /F1 12 Tf [<>] TJ ET Q \
            q 1 0 0 rg 0 0 0 RG BT /F2 12 Tf [<01410142>] TJ ET Q \
            q 1 0 0 rg 0 0 0 RG BT /F2 12 Tf [<004100>] TJ ET Q \
            1 0 0 rg 0 0 0 RG q BT /F1 12 Tf [<4F>] TJ ET Q";
        let bytes = file(
            &[
                (1, v("<< /Type /Catalog /Pages 2 0 R >>")),
                (2, v("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")),
                (
                    3,
                    v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << /Font << /F1 4 0 R /F2 6 0 R >> >> /Contents 5 0 R >>"),
                ),
                (4, v("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>")),
                (5, partridge_testkit::scrub::s("", content.as_bytes())),
                (
                    6,
                    v("<< /Type /Font /Subtype /Type0 /BaseFont /X /Encoding /Identity-H >>"),
                ),
            ],
            "",
            false,
            &[],
        );
        let shown = shown_codes(&bytes, &[0]).unwrap();
        assert_eq!(
            shown[&0],
            vec![
                Some(vec![0x41, 0x42]),
                // No fill, or no stroke, of its own; a colour set inside the text object.
                None,
                None,
                None,
                None,
                // A colour space other than gray or RGB set after the colours.
                None,
                None,
                // Stroke before fill, and another colour before the RGB one.
                Some(vec![0x49]),
                Some(vec![0x4A]),
                // The second text object has no colours of its own after the first one ended.
                Some(vec![0x4B]),
                None,
                // A fill or a stroke colour set inside the text object, even in RGB.
                None,
                None,
                // Nothing shown, and two-byte codes: whole, or not (a byte left over).
                None,
                Some(vec![0x141, 0x142]),
                None,
                // Colours set before the `q` of the object are not its own.
                None,
            ]
        );
    }
}
