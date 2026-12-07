//! The form of a document as readers build it: which dictionaries are nodes of the field tree, and
//! the types and flags each node can have. One answer for the scrub of the engine, the self-check
//! and the verifier, so that the three cannot disagree on a field.
//!
//! Readers do not agree on where a field gets its type: PDFium builds the tree from
//! `/AcroForm /Fields` down through `/Kids` and gives a widget to the first field that names it,
//! while its attribute lookup and pdf.js read the type up through `/Parent`. A dictionary is taken
//! here for a node of the tree by its shape ([`classify::is_field`], or a widget) and by where it
//! sits: in `/Fields`, `/CO` or `/Kids`, on the `/Parent` chain of a node, or named by the
//! `/Fields` of an action. Its types are every type any of those ways gives it: its own `/FT` and
//! that of every node above it, whichever way it is reached. A node keeps what a button shows only
//! when every type is `Btn`; it is a signature when any is `Sig`; a node of no type, or of several,
//! is taken for one that shows what was typed.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

use crate::classify::{self, DictView};
use crate::pdfobj::Obj;

/// The most nodes the tree is read to. A form that holds more is refused (see [`Form::complete`]).
pub const MAX_NODES: usize = 1_000_000;

/// A document as the form reads it.
pub trait FormGraph {
    type D: DictView;
    /// The dictionaries object `n` is (a reader of every revision may hold more than one).
    fn dicts(&self, n: u32) -> Vec<&Self::D>;
    /// The object numbers an entry of `d` names: a reference, or an array of references (written
    /// in place or by a reference).
    fn refs(&self, d: &Self::D, key: &str) -> Vec<u32>;
    /// The dictionaries an entry of `d` is: written in place, or by a reference.
    fn dicts_at<'a>(&'a self, d: &'a Self::D, key: &str) -> Vec<&'a Self::D>;
    /// The integer an entry of `d` is.
    fn int(&self, d: &Self::D, key: &str) -> Option<i64>;
    /// Every dictionary of the document, nested ones included, with the number of the object it
    /// is (`None` for one inside another).
    fn each_dict(&self, f: &mut dyn FnMut(Option<u32>, &Self::D));
    /// The catalogs of the document (one per revision a reader may see).
    fn catalogs(&self) -> Vec<&Self::D>;
}

/// Whether `d` is a dictionary the field tree never takes for a node: a page, the page tree or the
/// catalog (by its `/Type`), unless it is a widget (by its `/Subtype`, which is what readers draw).
fn not_a_node(d: &impl DictView) -> bool {
    d.name_of("Subtype") != Some(&b"Widget"[..])
        && d.name_of("Type")
            .is_some_and(|t| matches!(t, b"Page" | b"Pages" | b"Catalog"))
}

/// What the form knows of one node.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Node {
    /// Every field type the node has or inherits, whichever way it is reached.
    pub types: BTreeSet<Vec<u8>>,
    /// Every value of `/Ff` it has or inherits.
    pub flags: BTreeSet<i64>,
}

impl Node {
    /// Whether every way of reading the node makes it a button (whose appearance shows its state,
    /// not what was typed).
    pub fn is_button(&self) -> bool {
        !self.types.is_empty() && self.types.iter().all(|t| t == b"Btn")
    }

    /// Whether any way of reading the node makes it a signature field.
    pub fn is_signature(&self) -> bool {
        self.types.contains(&b"Sig"[..])
    }

    /// Whether the node is a push button by every flag it has (a push button has no state).
    pub fn is_push_button(&self) -> bool {
        self.is_button() && !self.flags.is_empty() && self.flags.iter().all(|f| f & (1 << 16) != 0)
    }
}

/// The field tree of a document.
#[derive(Debug, Default)]
pub struct Form {
    nodes: HashMap<u32, Node>,
    /// Kids by parent: the edges `/Kids` and `/Parent` give, from the node above to the one below.
    below: HashMap<u32, BTreeSet<u32>>,
    complete: bool,
}

impl Form {
    /// Reads the form of `g`.
    pub fn read<G: FormGraph>(g: &G) -> Form {
        let mut start: Vec<u32> = Vec::new();
        for cat in g.catalogs() {
            for form in g.dicts_at(cat, "AcroForm") {
                start.extend(g.refs(form, "Fields"));
                start.extend(g.refs(form, "CO"));
            }
        }
        g.each_dict(&mut |n, d| {
            if let Some(n) = n {
                if classify::is_field(d) || classify::is_widget(d) {
                    start.push(n);
                }
            }
            if classify::action_type(d).is_some_and(|s| classify::FIELD_ACTIONS.contains(&s)) {
                start.extend(g.refs(d, "Fields"));
            }
        });
        let mut form = Form {
            complete: true,
            ..Form::default()
        };
        // Every node, by position: what the start names, and everything above and below it.
        let mut seen: HashSet<u32> = HashSet::new();
        let mut todo: VecDeque<u32> = start.into_iter().collect();
        while let Some(n) = todo.pop_front() {
            if !seen.insert(n) {
                continue;
            }
            if seen.len() > MAX_NODES {
                form.complete = false;
                break;
            }
            let dicts = g.dicts(n);
            // A page, the page tree or the catalog is no node, and its edges are not followed,
            // whatever names it (an action's `/Fields` may). A widget is a node whatever its
            // `/Type` says: readers draw an annotation by its subtype, so a widget written
            // `/Type /Annotation` still shows what its field holds.
            if dicts.is_empty() || dicts.iter().any(|d| not_a_node(*d)) {
                continue;
            }
            let mut node = Node::default();
            for d in &dicts {
                if let Some(t) = d.name_of("FT") {
                    node.types.insert(t.to_vec());
                }
                if let Some(f) = g.int(d, "Ff") {
                    node.flags.insert(f);
                }
                for k in g.refs(d, "Kids") {
                    form.below.entry(n).or_default().insert(k);
                    todo.push_back(k);
                }
                for p in g.refs(d, "Parent") {
                    form.below.entry(p).or_default().insert(n);
                    todo.push_back(p);
                }
            }
            form.nodes.insert(n, node);
        }
        // What a node has, its kids have too: the union over every way down, to a fixed point.
        let mut work: VecDeque<u32> = form.nodes.keys().copied().collect();
        let mut rounds = 0usize;
        while let Some(p) = work.pop_front() {
            rounds += 1;
            if rounds > 64 * MAX_NODES {
                form.complete = false;
                break;
            }
            let Some(from) = form.nodes.get(&p).cloned() else {
                continue;
            };
            let Some(kids) = form.below.get(&p).cloned() else {
                continue;
            };
            for k in kids {
                let Some(node) = form.nodes.get_mut(&k) else {
                    continue;
                };
                let before = (node.types.len(), node.flags.len());
                node.types.extend(from.types.iter().cloned());
                node.flags.extend(from.flags.iter().copied());
                if (node.types.len(), node.flags.len()) != before {
                    work.push_back(k);
                }
            }
        }
        form
    }

    /// Whether the whole tree was read (a form larger than [`MAX_NODES`] is not).
    pub fn complete(&self) -> bool {
        self.complete
    }

    /// The node object `n` is, when it is one.
    pub fn node(&self, n: u32) -> Option<&Node> {
        self.nodes.get(&n)
    }

    /// Whether object `n` is a node of the tree (a field or a widget).
    pub fn is_node(&self, n: u32) -> bool {
        self.nodes.contains_key(&n)
    }

    /// Whether object `n` has kids in the tree.
    pub fn has_kids(&self, n: u32) -> bool {
        self.below.get(&n).is_some_and(|k| !k.is_empty())
    }

    /// The node a dictionary is: the one of its object, or (for a dictionary written in place) the
    /// one its own keys give.
    pub fn node_of(&self, n: Option<u32>, d: &impl DictView) -> Option<Node> {
        if let Some(node) = n.and_then(|n| self.nodes.get(&n)) {
            return Some(node.clone());
        }
        if classify::is_field(d) || classify::is_widget(d) {
            let mut node = Node::default();
            if let Some(t) = d.name_of("FT") {
                node.types.insert(t.to_vec());
            }
            return Some(node);
        }
        None
    }

    /// The nodes right below node `n` (by `/Kids`, and those that name it as their `/Parent`).
    pub fn kids(&self, n: u32) -> impl Iterator<Item = u32> + '_ {
        self.below.get(&n).into_iter().flatten().copied()
    }

    /// The nodes of the tree.
    pub fn numbers(&self) -> impl Iterator<Item = u32> + '_ {
        self.nodes.keys().copied()
    }
}

/// A document as a map of objects (each a value of [`Obj`]) and the numbers of its catalogs: for a
/// reader that does not hold the objects as [`Obj`] values of its own (the verifier reads them
/// from qpdf's JSON).
#[derive(Debug, Default)]
pub struct Objects {
    pub objs: HashMap<u32, Obj>,
    pub catalogs: Vec<u32>,
}

fn refs_of(o: &Obj) -> Vec<u32> {
    match o {
        Obj::Ref(n) => vec![*n],
        Obj::Array(a) => a
            .iter()
            .filter_map(|x| match x {
                Obj::Ref(n) => Some(*n),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

impl FormGraph for Objects {
    type D = Obj;
    fn dicts(&self, n: u32) -> Vec<&Obj> {
        self.objs
            .get(&n)
            .filter(|o| o.is_dict())
            .into_iter()
            .collect()
    }
    fn refs(&self, d: &Obj, key: &str) -> Vec<u32> {
        match d.get(key) {
            Some(Obj::Ref(n)) => match self.objs.get(n) {
                Some(a @ Obj::Array(_)) => refs_of(a),
                _ => vec![*n],
            },
            Some(o) => refs_of(o),
            None => Vec::new(),
        }
    }
    fn dicts_at<'a>(&'a self, d: &'a Obj, key: &str) -> Vec<&'a Obj> {
        match d.get(key) {
            Some(o @ Obj::Dict(_)) => vec![o],
            Some(Obj::Ref(n)) => self.dicts(*n),
            _ => Vec::new(),
        }
    }
    fn int(&self, d: &Obj, key: &str) -> Option<i64> {
        match d.get(key) {
            Some(Obj::Ref(n)) => self.objs.get(n).and_then(Obj::int),
            Some(o) => o.int(),
            None => None,
        }
    }
    fn each_dict(&self, f: &mut dyn FnMut(Option<u32>, &Obj)) {
        fn walk(o: &Obj, depth: usize, f: &mut dyn FnMut(Option<u32>, &Obj)) {
            if depth > 64 {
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
        for (n, o) in &self.objs {
            match o {
                Obj::Dict(d) => {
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
        self.catalogs.iter().flat_map(|n| self.dicts(*n)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdfobj::parse;

    fn doc(objs: &[(u32, &str)]) -> Objects {
        Objects {
            objs: objs
                .iter()
                .map(|(n, t)| (*n, parse(t.as_bytes(), 0).unwrap().0))
                .collect(),
            catalogs: vec![1],
        }
    }

    #[test]
    fn a_widget_has_every_type_any_way_of_reading_gives_it() {
        // Under a text field (its parent) and a check box (a kid of it).
        let d = doc(&[
            (1, "<< /AcroForm << /Fields [6 0 R 7 0 R] >> >>"),
            (6, "<< /FT /Tx /T (a) /Kids [8 0 R] >>"),
            (7, "<< /FT /Btn /T (b) /Kids [8 0 R] >>"),
            (8, "<< /Subtype /Widget /Parent 6 0 R /Rect [0 0 1 1] >>"),
        ]);
        let f = Form::read(&d);
        let w = f.node(8).unwrap();
        assert!(!w.is_button());
        assert_eq!(w.types.len(), 2);
        // Reached from the top only through the check box: the parent still counts.
        let d = doc(&[
            (1, "<< /AcroForm << /Fields [7 0 R] >> >>"),
            (6, "<< /FT /Sig /T (a) >>"),
            (7, "<< /FT /Btn /T (b) /Kids [8 0 R] >>"),
            (8, "<< /Subtype /Widget /Parent 6 0 R /Rect [0 0 1 1] >>"),
        ]);
        let f = Form::read(&d);
        assert!(f.node(8).unwrap().is_signature());
        // A button only: it stays one; a node of no type is none.
        let d = doc(&[
            (1, "<< /AcroForm << /Fields [7 0 R] >> >>"),
            (7, "<< /FT /Btn /Ff 65536 /T (b) /Kids [8 0 R] >>"),
            (8, "<< /Subtype /Widget /Parent 7 0 R /Rect [0 0 1 1] >>"),
            (9, "<< /Subtype /Widget /Rect [0 0 1 1] >>"),
        ]);
        let f = Form::read(&d);
        assert!(f.node(8).unwrap().is_button());
        assert!(f.node(8).unwrap().is_push_button());
        assert!(!f.node(9).unwrap().is_button());
    }

    #[test]
    fn nodes_are_found_by_where_they_sit() {
        let d = doc(&[
            (
                1,
                "<< /AcroForm << /Fields [6 0 R] /CO [9 0 R] >> /OpenAction << /S /ResetForm /Fields [10 0 R] >> >>",
            ),
            (6, "<< /Subtype /Widget /FT /Tx /T (n) /Parent 7 0 R /Rect [0 0 1 1] >>"),
            (7, "<< /V (inherited) >>"),
            (9, "<< /V (calc) >>"),
            (10, "<< /V (named) >>"),
            (11, "<< /V (nothing) >>"),
        ]);
        let f = Form::read(&d);
        for n in [6, 7, 9, 10] {
            assert!(f.is_node(n), "{n}");
        }
        assert!(!f.is_node(11));
    }

    #[test]
    fn a_widget_is_a_node_whatever_its_type_and_a_page_never_is() {
        for ty in ["/Type /Annotation", "/Type /Widget", "/Type /Page"] {
            let d = doc(&[
                (1, "<< /AcroForm << /Fields [6 0 R] >> >>"),
                (6, "<< /FT /Sig /T (s) /Kids [7 0 R] >>"),
                (
                    7,
                    &format!("<< {ty} /Subtype /Widget /Parent 6 0 R /Rect [0 0 1 1] >>"),
                ),
            ]);
            let f = Form::read(&d);
            assert!(f.node(7).is_some_and(Node::is_signature), "{ty}");
        }
        // A field with a /Type of its own is still a node: only pages, the page tree and the
        // catalog are kept out.
        let d = doc(&[
            (1, "<< /AcroForm << /Fields [6 0 R] >> >>"),
            (6, "<< /Type /Field /FT /Sig /T (s) /Kids [7 0 R] >>"),
            (7, "<< /Subtype /Widget /Parent 6 0 R /Rect [0 0 1 1] >>"),
        ]);
        assert!(Form::read(&d).node(7).is_some_and(Node::is_signature));
        // A page, the page tree and the catalog that an action names as fields are no nodes, and
        // the tree is not followed through them.
        for ty in ["Page", "Pages", "Catalog"] {
            let d = doc(&[
                (1, "<< /OpenAction << /S /ResetForm /Fields [6 0 R] >> >>"),
                (6, &format!("<< /Type /{ty} /Kids [7 0 R] /Parent 8 0 R >>")),
                (7, "<< /Type /Page /Parent 6 0 R >>"),
                (8, "<< /Type /Pages /Kids [6 0 R] >>"),
            ]);
            let f = Form::read(&d);
            assert!(!f.is_node(6) && !f.is_node(7) && !f.is_node(8), "{ty}");
        }
    }

    #[test]
    fn cycles_end() {
        let d = doc(&[
            (1, "<< /AcroForm << /Fields [6 0 R] >> >>"),
            (6, "<< /FT /Tx /T (a) /Kids [7 0 R] /Parent 7 0 R >>"),
            (7, "<< /T (b) /Kids [6 0 R 8 0 R] /Parent 6 0 R >>"),
            (8, "<< /Subtype /Widget /Parent 7 0 R /Rect [0 0 1 1] >>"),
        ]);
        let f = Form::read(&d);
        assert!(f.complete());
        assert_eq!(f.node(8).unwrap().types, BTreeSet::from([b"Tx".to_vec()]));
    }
}
