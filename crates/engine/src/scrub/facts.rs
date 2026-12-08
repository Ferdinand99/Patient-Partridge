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
}

/// What a redaction reads of the document.
#[derive(Debug, Clone, Default)]
pub struct Facts {
    /// How many pages the page tree holds.
    pub pages: usize,
    /// Pages (from 0) that draw in a layer that is off when the document opens.
    pub hidden_pages: Vec<u32>,
    /// Pages (from 0) whose resources hold a tiling pattern that draws an image (or one whose
    /// content cannot be read).
    pub pattern_pages: Vec<u32>,
    /// For each page asked about: how many annotations it lists, and those it lists by reference
    /// (an annotation written in place in the list cannot be named, and refuses the page).
    pub annots: HashMap<u32, (usize, Vec<AnnotFacts>)>,
    /// Numbers that references name but no object has.
    pub dangling: BTreeSet<u32>,
}

/// Reads `bytes` for a redaction of the pages `marked` (from 0): see [`Facts`]. Annotations are
/// read for those pages only, and not past `max_annots` on one page.
pub fn facts(bytes: &[u8], marked: &[u32], max_annots: usize) -> Result<Facts, ScrubError> {
    let src = read::read(bytes)?;
    let g = Graph::load(&src)?;
    let pages = g.pages();
    let mut out = Facts {
        pages: pages.len(),
        hidden_pages: keys::hidden_layers(&g).1,
        dangling: dangling_in(&g),
        ..Facts::default()
    };
    let decode = |n: u32| -> Option<Vec<u8>> {
        let (data, rest) = super::write::decoded(&src, &g, n).ok()?;
        rest.is_empty().then_some(data)
    };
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
                    Obj::Ref(m) if g.objs.contains_key(m) => annots.push(annot(&g, *m)),
                    // A dangling entry names nothing a reader shows.
                    Obj::Ref(_) | Obj::Null => {}
                    // Written in place: it cannot be taken out by its number. A box that cannot be
                    // read refuses the page.
                    _ => annots.push(AnnotFacts {
                        number: 0,
                        rect: None,
                        subtype: None,
                        popup: None,
                        parent: None,
                        texts: Vec::new(),
                        widget: None,
                    }),
                }
            }
        }
        out.annots.insert(p, (listed.len(), annots));
    }
    Ok(out)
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

fn annot(g: &Graph, n: u32) -> AnnotFacts {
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
    let widget = classify::is_widget(d).then(|| widget(g, n));
    AnnotFacts {
        number: n,
        rect: rect_of(g, d),
        subtype,
        popup: ref_of(d, "Popup"),
        parent: ref_of(d, "Parent"),
        texts,
        widget,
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
