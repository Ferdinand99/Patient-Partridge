//! A check that a change of a document did what it was asked to do and nothing else.
//!
//! The engine changes a document through PDFium, and PDFium can do more than it is asked: filling
//! in a field runs the actions of the form, which can clear or hide other fields, and a file can be
//! made so that the engine's own reading of those actions misses one (see `form_actions`). So a
//! change is checked by its result, not by what it was meant to do:
//!
//! 1. Before the change, [`snapshot`] describes the pages it may touch.
//! 2. After it, a second snapshot describes them again.
//! 3. [`diff`] compares the two against what was expected ([`Expect`]). Anything else that differs
//!    is a [`Deviation`], and the caller takes the change back (or, when it cannot, refuses to go
//!    on with the document and says why).
//!
//! # What a snapshot holds
//!
//! For every page in the scope: its size and turn, the page objects (kind, bounds rounded to a
//! hundredth of a point, and a digest of the matrix, the colours, whether it is drawn with transparency
//! (alpha, a blend mode or a soft mask) and the content: the text of a
//! text object, the stored bytes and pixel size of an image, the segments of a path, and the
//! summaries of the objects inside a form object), and the annotations (subtype, box, flags, a
//! digest of the text they hold, a digest of their appearance, and for a widget the name and the
//! value of its field). The page objects can be left out when a change cannot reach them (filling
//! in a form changes annotations and fields, never the content of a page), which makes the snapshot
//! cheap.
//!
//! The digests are SHA-256: a file chooses both the values a change replaces and the values that
//! replace them, so a digest that can be made to collide would let a change hide.
//!
//! # Failing closed
//!
//! A snapshot that cannot be taken whole (a page that does not load, more objects, annotations or
//! bytes than the limits allow, a form object nested too deep) is [`Unreadable`]: the caller must
//! not make the change, because it could not tell afterwards what the change did. An expectation
//! that names something the snapshot does not have is a deviation too.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::os::raw::{c_float, c_int, c_uint, c_ulong};
use std::ptr;

use pdfium_render::prelude::*;

/// A SHA-256 digest.
pub type Digest = [u8; 32];

/// Most annotations of one page that a snapshot reads.
pub const MAX_ANNOTS: usize = 20_000;
/// Most page objects (with the ones inside form objects) that one snapshot reads.
pub const MAX_OBJECTS: usize = 2_000_000;
/// Deepest nesting of form objects that a snapshot follows.
pub const MAX_DEPTH: usize = 32;
/// Most bytes of one string, image or appearance that a snapshot reads.
pub const MAX_ITEM_BYTES: usize = 128 * 1024 * 1024;
/// Most bytes that one snapshot reads in all.
pub const MAX_TOTAL_BYTES: usize = 1024 * 1024 * 1024;

// `FPDF_ANNOT_APPEARANCEMODE_*`.
const AP_MODES: [c_int; 3] = [0, 1, 2];

// `FPDF_PAGEOBJ_*`.
const OBJ_TEXT: c_int = 1;
const OBJ_PATH: c_int = 2;
const OBJ_IMAGE: c_int = 3;
const OBJ_FORM: c_int = 5;

/// The pages a snapshot describes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pages {
    All,
    These(Vec<u32>),
}

/// What a snapshot describes: which pages, and whether their page objects too.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    pub pages: Pages,
    pub objects: bool,
}

impl Scope {
    /// The annotations and fields of the pages, not their objects.
    pub fn annotations(pages: Pages) -> Scope {
        Scope {
            pages,
            objects: false,
        }
    }

    /// The annotations, the fields and the page objects of the pages.
    pub fn everything(pages: Pages) -> Scope {
        Scope {
            pages,
            objects: true,
        }
    }
}

/// What a document looked like at one time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub page_count: u32,
    pub pages: Vec<PageSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageSummary {
    pub index: u32,
    /// Width and height in hundredths of a point.
    pub size: [i64; 2],
    pub rotation: i32,
    /// `None` when the scope left the page objects out.
    pub objects: Option<Vec<ObjectSummary>>,
    pub annots: Vec<AnnotSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectSummary {
    /// `FPDF_PAGEOBJ_*`.
    pub kind: i32,
    /// `[left, bottom, right, top]` in hundredths of a point.
    pub bounds: [i64; 4],
    /// The matrix, the colours and the content (see the module comment).
    pub content: Digest,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnnotSummary {
    /// `FPDF_ANNOT_*`.
    pub subtype: i32,
    /// `[left, bottom, right, top]` in hundredths of a point.
    pub rect: [i64; 4],
    /// The annotation flags (`/F`).
    pub flags: i32,
    /// The text the annotation holds (`/Contents`, `/NM`, `/RC`, `/Subj`) and, for a widget, the
    /// flags of its field.
    pub contents: Digest,
    /// The appearance streams (normal, rollover, down) and the appearance state.
    pub look: Digest,
    /// The field of a widget.
    pub field: Option<FieldSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldSummary {
    /// The full name of the field, as the UTF-16 code units PDFium hands out, without its
    /// terminator and without any decoding: two names that differ in any unit (an embedded zero,
    /// two different lone surrogates) are two names. Empty when the name cannot be read.
    pub name: Vec<u16>,
    /// The value, the checked state and the choices that are picked.
    pub value: Digest,
}

/// A snapshot could not be taken whole: the change must not be made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unreadable(pub &'static str);

impl fmt::Display for Unreadable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

/// A page object or an annotation of a page, by its place in the list of the page before the
/// change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Item {
    Object { page: u32, index: u32 },
    Annot { page: u32, index: u32 },
}

/// What a change is allowed to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Expect {
    /// Nothing may differ.
    Nothing,
    /// The widgets of the field with this full name may get another value and another appearance
    /// (not another box, flags or text). The name is the full name in raw UTF-16 code units (see
    /// [`FieldSummary::name`]); an empty name allows nothing. Nothing else may differ.
    OnlyField(Vec<u16>),
    /// These items are gone, and the others are as they were, in the same order.
    Removed(BTreeSet<Item>),
    /// This item may be anything now; it is still in its place.
    Replaced(Item),
    /// This page object is gone, and `into` new ones (anything) stand in its place, in its turn
    /// of the list (`into` 0 is a removal; 1 is a replacement).
    Split { item: Item, into: u32 },
    /// New page objects and annotations at the end of the lists of a page.
    Added {
        page: u32,
        objects: u32,
        annots: u32,
    },
    /// All of these at once.
    All(Vec<Expect>),
}

/// Something that differs and was not expected to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deviation {
    /// The page, when the deviation is on one.
    pub page: Option<u32>,
    pub kind: DeviationKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviationKind {
    /// The document has another number of pages.
    PageCount,
    /// The two snapshots do not describe the same pages, or not to the same depth.
    PagesCompared,
    /// A page has another size or turn.
    PageSize,
    /// A page has another number of page objects than expected.
    ObjectCount,
    /// The page object at this place (before the change) differs.
    Object(u32),
    /// A page has another number of annotations than expected.
    AnnotCount,
    /// The annotation at this place (before the change) differs.
    Annot(u32),
    /// The expectation names something the snapshot before the change does not have.
    Expectation,
}

impl fmt::Display for Deviation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let what = match self.kind {
            DeviationKind::PageCount => "the number of pages changed".to_string(),
            DeviationKind::PagesCompared => "the pages could not be compared".to_string(),
            DeviationKind::PageSize => "the size of a page changed".to_string(),
            DeviationKind::ObjectCount => "the number of objects on a page changed".to_string(),
            DeviationKind::Object(i) => format!("object {} of a page changed", i + 1),
            DeviationKind::AnnotCount => "the number of annotations on a page changed".to_string(),
            DeviationKind::Annot(i) => {
                format!("annotation or field {} of a page changed", i + 1)
            }
            DeviationKind::Expectation => {
                "the change names something the document does not have".to_string()
            }
        };
        match self.page {
            Some(page) => write!(f, "{what} (page {})", page + 1),
            None => f.write_str(&what),
        }
    }
}

// ---- comparing two snapshots -------------------------------------------------------------------

#[derive(Default)]
struct Allowed {
    fields: Vec<Vec<u16>>,
    removed: BTreeSet<Item>,
    replaced: BTreeSet<Item>,
    /// Page objects that are gone with new ones in their place, and how many.
    split: BTreeMap<Item, u32>,
    /// Page: new objects and new annotations.
    added: BTreeMap<u32, (u32, u32)>,
}

fn gather(expect: &Expect, into: &mut Allowed) {
    match expect {
        Expect::Nothing => {}
        Expect::OnlyField(name) => {
            if !name.is_empty() {
                into.fields.push(name.clone());
            }
        }
        Expect::Removed(items) => into.removed.extend(items.iter().copied()),
        Expect::Replaced(item) => {
            into.replaced.insert(*item);
        }
        Expect::Split { item, into: n } => {
            into.split.insert(*item, *n);
        }
        Expect::Added {
            page,
            objects,
            annots,
        } => {
            let slot = into.added.entry(*page).or_insert((0, 0));
            slot.0 = slot.0.saturating_add(*objects);
            slot.1 = slot.1.saturating_add(*annots);
        }
        Expect::All(list) => list.iter().for_each(|e| gather(e, into)),
    }
}

/// Everything in which `after` differs from `before` beyond what `expect` allows. Empty when the
/// change did only what was expected.
pub fn diff(before: &Snapshot, after: &Snapshot, expect: &Expect) -> Vec<Deviation> {
    let mut allowed = Allowed::default();
    gather(expect, &mut allowed);
    let mut out = Vec::new();
    let deviation = |page: Option<u32>, kind| Deviation { page, kind };
    // An item that is both removed and replaced (or split) is a wrong expectation; so is a split
    // of an annotation.
    if allowed
        .removed
        .intersection(&allowed.replaced)
        .next()
        .is_some()
        || allowed
            .split
            .keys()
            .any(|i| allowed.removed.contains(i) || allowed.replaced.contains(i))
        || allowed
            .split
            .keys()
            .any(|i| matches!(i, Item::Annot { .. }))
    {
        out.push(deviation(None, DeviationKind::Expectation));
    }
    // Everything the expectation names must be in the snapshot before the change.
    let page_of = |index: u32| before.pages.iter().find(|p| p.index == index);
    for item in allowed
        .removed
        .iter()
        .chain(allowed.replaced.iter())
        .chain(allowed.split.keys())
    {
        let named = match *item {
            Item::Object { page, index } => page_of(page)
                .and_then(|p| p.objects.as_ref())
                .is_some_and(|o| (index as usize) < o.len()),
            Item::Annot { page, index } => {
                page_of(page).is_some_and(|p| (index as usize) < p.annots.len())
            }
        };
        if !named {
            out.push(deviation(None, DeviationKind::Expectation));
        }
    }
    for page in allowed.added.keys() {
        if page_of(*page).is_none() {
            out.push(deviation(Some(*page), DeviationKind::Expectation));
        }
    }
    if before.page_count != after.page_count {
        out.push(deviation(None, DeviationKind::PageCount));
    }
    let same_pages = before.pages.len() == after.pages.len()
        && before
            .pages
            .iter()
            .zip(&after.pages)
            .all(|(b, a)| b.index == a.index && b.objects.is_some() == a.objects.is_some());
    if !same_pages {
        out.push(deviation(None, DeviationKind::PagesCompared));
        return out;
    }
    for (b, a) in before.pages.iter().zip(&after.pages) {
        let page = b.index;
        if b.size != a.size || b.rotation != a.rotation {
            out.push(deviation(Some(page), DeviationKind::PageSize));
        }
        let (added_objects, added_annots) = allowed.added.get(&page).copied().unwrap_or((0, 0));
        if let (Some(bo), Some(ao)) = (&b.objects, &a.objects) {
            let removed = indices(&allowed.removed, page, true);
            let replaced = indices(&allowed.replaced, page, true);
            let split: BTreeMap<usize, u32> = allowed
                .split
                .iter()
                .filter_map(|(i, n)| match *i {
                    Item::Object { page: p, index } if p == page => Some((index as usize, *n)),
                    _ => None,
                })
                .collect();
            align(
                bo,
                ao,
                &removed,
                &replaced,
                &split,
                added_objects,
                |x, y| x == y,
                &mut |kind| out.push(deviation(Some(page), kind)),
                DeviationKind::ObjectCount,
                DeviationKind::Object,
            );
        } else if added_objects > 0
            || allowed
                .removed
                .iter()
                .chain(&allowed.replaced)
                .chain(allowed.split.keys())
                .any(|i| matches!(i, Item::Object { page: p, .. } if *p == page))
        {
            // Objects were expected to change on a page whose objects were not described.
            out.push(deviation(Some(page), DeviationKind::Expectation));
        }
        let removed = indices(&allowed.removed, page, false);
        let replaced = indices(&allowed.replaced, page, false);
        align(
            &b.annots,
            &a.annots,
            &removed,
            &replaced,
            &BTreeMap::new(),
            added_annots,
            |x, y| same_annot(x, y, &allowed.fields),
            &mut |kind| out.push(deviation(Some(page), kind)),
            DeviationKind::AnnotCount,
            DeviationKind::Annot,
        );
    }
    out
}

/// As [`diff`], with only the first deviation.
pub fn check(before: &Snapshot, after: &Snapshot, expect: &Expect) -> Result<(), Deviation> {
    match diff(before, after, expect).into_iter().next() {
        Some(first) => Err(first),
        None => Ok(()),
    }
}

/// True when two snapshots of the same pages differ, if at all, only in the appearances of
/// annotations (`look`): the same pages, objects and annotations, with the same boxes, flags,
/// texts and field values.
pub fn differ_only_in_looks(a: &Snapshot, b: &Snapshot) -> bool {
    a.page_count == b.page_count
        && a.pages.len() == b.pages.len()
        && a.pages.iter().zip(&b.pages).all(|(p, q)| {
            p.index == q.index
                && p.size == q.size
                && p.rotation == q.rotation
                && p.objects == q.objects
                && p.annots.len() == q.annots.len()
                && p.annots.iter().zip(&q.annots).all(|(x, y)| {
                    x.subtype == y.subtype
                        && x.rect == y.rect
                        && x.flags == y.flags
                        && x.contents == y.contents
                        && x.field == y.field
                })
        })
}

/// The places on `page` of the items in `set` that are page objects (`objects`) or annotations.
fn indices(set: &BTreeSet<Item>, page: u32, objects: bool) -> BTreeSet<usize> {
    set.iter()
        .filter_map(|item| match (*item, objects) {
            (Item::Object { page: p, index }, true) | (Item::Annot { page: p, index }, false)
                if p == page =>
            {
                Some(index as usize)
            }
            _ => None,
        })
        .collect()
}

/// Lines up the list after a change with the list before it: the removed items are gone, a split
/// one has as many new ones (anything) in its place as it says, the others are in the same order
/// (a replaced one may be anything), and `added` new ones follow.
#[allow(clippy::too_many_arguments)]
fn align<T>(
    before: &[T],
    after: &[T],
    removed: &BTreeSet<usize>,
    replaced: &BTreeSet<usize>,
    split: &BTreeMap<usize, u32>,
    added: u32,
    same: impl Fn(&T, &T) -> bool,
    report: &mut dyn FnMut(DeviationKind),
    count: DeviationKind,
    item: fn(u32) -> DeviationKind,
) {
    // Each place of the list after the change: the item before it that must be there, or `None`
    // for a new one.
    let mut expected: Vec<Option<usize>> = Vec::with_capacity(before.len());
    for i in 0..before.len() {
        if removed.contains(&i) {
            continue;
        }
        match split.get(&i) {
            Some(n) => expected.extend(std::iter::repeat_n(None, *n as usize)),
            None if replaced.contains(&i) => expected.push(None),
            None => expected.push(Some(i)),
        }
    }
    if after.len() != expected.len() + added as usize {
        report(count);
        return;
    }
    for (j, want) in expected.iter().enumerate() {
        if let Some(i) = want {
            if !same(&before[*i], &after[j]) {
                report(item(*i as u32));
            }
        }
    }
}

/// The same annotation, or a widget of one of the `fields` that only got another value and
/// appearance.
fn same_annot(before: &AnnotSummary, after: &AnnotSummary, fields: &[Vec<u16>]) -> bool {
    if before == after {
        return true;
    }
    let fixed = before.subtype == after.subtype
        && before.rect == after.rect
        && before.flags == after.flags
        && before.contents == after.contents;
    match (&before.field, &after.field) {
        (Some(b), Some(a)) => {
            fixed && !b.name.is_empty() && b.name == a.name && fields.contains(&b.name)
        }
        _ => false,
    }
}

// ---- taking a snapshot ---------------------------------------------------------------------------

/// Describes the pages of `document` in `scope` (see the module comment). The fields of widgets
/// are read from the widgets themselves (`/T`, `/V`, `/AS`); the form code reads them through its
/// own environment (see `forms::FormEnv::snapshot`).
pub fn snapshot(document: &PdfDocument<'_>, scope: &Scope) -> Result<Snapshot, Unreadable> {
    let handle = crate::annots::raw_document(document)
        .ok_or(Unreadable("the document cannot be reached"))?;
    snapshot_raw(document.bindings(), handle, None, scope, &mut |_| {})
}

/// The units of a string PDFium handed out, without the one terminator it always adds. Nothing
/// else is cut or decoded: a zero inside the string stays a unit of it.
pub fn without_terminator(mut units: Vec<u16>) -> Vec<u16> {
    if units.last() == Some(&0) {
        units.pop();
    }
    units
}

/// As [`snapshot`], on the handles themselves. With `form`, the fields of widgets are read through
/// that form environment, the way PDFium's form code sees them (with values a field inherits).
/// `progress` is told how many pages are done, now and then.
pub(crate) fn snapshot_raw(
    bindings: &dyn PdfiumLibraryBindings,
    document: FPDF_DOCUMENT,
    form: Option<FPDF_FORMHANDLE>,
    scope: &Scope,
    progress: &mut dyn FnMut(u32),
) -> Result<Snapshot, Unreadable> {
    // SAFETY: a read of a valid document handle.
    let count = unsafe { bindings.FPDF_GetPageCount(document) };
    let count = u32::try_from(count).map_err(|_| Unreadable("the pages cannot be counted"))?;
    let indices: Vec<u32> = match &scope.pages {
        Pages::All => (0..count).collect(),
        Pages::These(list) => {
            if list.iter().any(|p| *p >= count) {
                return Err(Unreadable("a page to compare is not in the document"));
            }
            list.clone()
        }
    };
    let mut reader = Reader {
        b: bindings,
        form,
        bytes: 0,
        objects: 0,
    };
    let mut pages = Vec::with_capacity(indices.len());
    for (done, index) in indices.into_iter().enumerate() {
        pages.push(reader.page(document, index, scope.objects)?);
        if done % 16 == 15 {
            progress(done as u32 + 1);
        }
    }
    Ok(Snapshot {
        page_count: count,
        pages,
    })
}

struct Reader<'b> {
    b: &'b dyn PdfiumLibraryBindings,
    form: Option<FPDF_FORMHANDLE>,
    bytes: usize,
    objects: usize,
}

/// A page loaded for a snapshot, closed again when dropped.
struct Loaded<'b> {
    b: &'b dyn PdfiumLibraryBindings,
    form: Option<FPDF_FORMHANDLE>,
    page: FPDF_PAGE,
    text: FPDF_TEXTPAGE,
}

impl Drop for Loaded<'_> {
    fn drop(&mut self) {
        // SAFETY: the handles were made by `Reader::page` and are closed once, the text page first.
        unsafe {
            if !self.text.is_null() {
                self.b.FPDFText_ClosePage(self.text);
            }
            if let Some(form) = self.form {
                self.b.FORM_OnBeforeClosePage(self.page, form);
            }
            self.b.FPDF_ClosePage(self.page);
        }
    }
}

/// An annotation handle, closed again when dropped.
struct Annot<'b> {
    b: &'b dyn PdfiumLibraryBindings,
    handle: FPDF_ANNOTATION,
}

impl Drop for Annot<'_> {
    fn drop(&mut self) {
        // SAFETY: the handle came from `FPDFPage_GetAnnot` and is closed once.
        unsafe { self.b.FPDFPage_CloseAnnot(self.handle) };
    }
}

/// A digest built from parts, each with its length in front, so that two lists of parts never give
/// the same bytes.
struct Sum(ring::digest::Context);

impl Sum {
    fn new(tag: &[u8]) -> Sum {
        let mut sum = Sum(ring::digest::Context::new(&ring::digest::SHA256));
        sum.put(tag);
        sum
    }

    fn put(&mut self, bytes: &[u8]) {
        self.0.update(&(bytes.len() as u64).to_le_bytes());
        self.0.update(bytes);
    }

    fn num(&mut self, v: i64) {
        self.put(&v.to_le_bytes());
    }

    fn finish(self) -> Digest {
        let mut out = [0u8; 32];
        out.copy_from_slice(self.0.finish().as_ref());
        out
    }
}

/// A coordinate in hundredths of a point; one that is not a number has a value of its own.
fn hundredths(v: f32) -> i64 {
    if v.is_finite() {
        (f64::from(v) * 100.0).round() as i64
    } else {
        i64::MIN
    }
}

impl<'b> Reader<'b> {
    fn spend(&mut self, bytes: usize) -> Result<(), Unreadable> {
        if bytes > MAX_ITEM_BYTES {
            return Err(Unreadable("a part of a page is too big to compare"));
        }
        self.bytes = self.bytes.saturating_add(bytes);
        if self.bytes > MAX_TOTAL_BYTES {
            return Err(Unreadable("the pages hold too much to compare"));
        }
        Ok(())
    }

    fn count_object(&mut self) -> Result<(), Unreadable> {
        self.objects += 1;
        if self.objects > MAX_OBJECTS {
            return Err(Unreadable("the pages hold too many objects to compare"));
        }
        Ok(())
    }

    /// A string PDFium hands out in UTF-16, as its bytes. `read(buffer, length)` returns the
    /// length it needs, in bytes.
    fn wide(
        &mut self,
        read: impl Fn(*mut FPDF_WCHAR, c_ulong) -> c_ulong,
    ) -> Result<Vec<u8>, Unreadable> {
        let len = read(ptr::null_mut(), 0) as usize;
        if len == 0 {
            return Ok(Vec::new());
        }
        self.spend(len)?;
        let mut buffer = vec![0u16; len.div_ceil(2)];
        let got = read(buffer.as_mut_ptr(), (buffer.len() * 2) as c_ulong) as usize;
        if got != len {
            return Err(Unreadable("a string of a page changed while it was read"));
        }
        Ok(buffer.iter().flat_map(|c| c.to_le_bytes()).collect())
    }

    fn page(
        &mut self,
        document: FPDF_DOCUMENT,
        index: u32,
        objects: bool,
    ) -> Result<PageSummary, Unreadable> {
        let b = self.b;
        // SAFETY: the index is below the page count; the page is closed by `Loaded`.
        let page = unsafe { b.FPDF_LoadPage(document, index as c_int) };
        if page.is_null() {
            return Err(Unreadable("a page could not be loaded"));
        }
        if let Some(form) = self.form {
            // SAFETY: the page was just loaded, the form belongs to the document.
            unsafe { b.FORM_OnAfterLoadPage(page, form) };
        }
        let mut loaded = Loaded {
            b,
            form: self.form,
            page,
            text: ptr::null_mut(),
        };
        // SAFETY (the reads below): the page is loaded.
        let size = unsafe {
            [
                hundredths(b.FPDF_GetPageWidthF(page)),
                hundredths(b.FPDF_GetPageHeightF(page)),
            ]
        };
        let rotation = unsafe { b.FPDFPage_GetRotation(page) };
        let objects = if objects {
            // SAFETY: the page is loaded; the text page is closed by `Loaded`.
            loaded.text = unsafe { b.FPDFText_LoadPage(page) };
            if loaded.text.is_null() {
                return Err(Unreadable("the text of a page could not be read"));
            }
            let count = unsafe { b.FPDFPage_CountObjects(page) };
            let count =
                usize::try_from(count).map_err(|_| Unreadable("the objects cannot be counted"))?;
            let mut list = Vec::with_capacity(count.min(4096));
            for i in 0..count {
                let object = unsafe { b.FPDFPage_GetObject(page, i as c_int) };
                list.push(self.object(object, loaded.text, 0)?);
            }
            Some(list)
        } else {
            None
        };
        let count = unsafe { b.FPDFPage_GetAnnotCount(page) };
        let count =
            usize::try_from(count).map_err(|_| Unreadable("the annotations cannot be counted"))?;
        if count > MAX_ANNOTS {
            return Err(Unreadable("a page has too many annotations to compare"));
        }
        let mut annots = Vec::with_capacity(count);
        for i in 0..count {
            let handle = unsafe { b.FPDFPage_GetAnnot(page, i as c_int) };
            if handle.is_null() {
                // An entry of the list that PDFium does not take for an annotation (a stream, a
                // number): nothing of PDFium's can change it, so it has a summary of its own. If it
                // becomes an annotation, the summaries differ.
                annots.push(AnnotSummary {
                    subtype: -1,
                    rect: [i64::MIN; 4],
                    flags: 0,
                    contents: [0; 32],
                    look: [0; 32],
                    field: None,
                });
                continue;
            }
            annots.push(self.annot(&Annot { b, handle })?);
        }
        drop(loaded);
        Ok(PageSummary {
            index,
            size,
            rotation,
            objects,
            annots,
        })
    }

    fn object(
        &mut self,
        object: FPDF_PAGEOBJECT,
        text: FPDF_TEXTPAGE,
        depth: usize,
    ) -> Result<ObjectSummary, Unreadable> {
        let b = self.b;
        if object.is_null() {
            return Err(Unreadable("an object of a page could not be read"));
        }
        self.count_object()?;
        // SAFETY (all the reads below): the object belongs to a loaded page.
        let kind = unsafe { b.FPDFPageObj_GetType(object) };
        let (mut l, mut bo, mut r, mut t) = (0.0 as c_float, 0.0, 0.0, 0.0);
        let bounds =
            if unsafe { b.FPDFPageObj_GetBounds(object, &mut l, &mut bo, &mut r, &mut t) } != 0 {
                [hundredths(l), hundredths(bo), hundredths(r), hundredths(t)]
            } else {
                [i64::MIN; 4]
            };
        let mut sum = Sum::new(b"object");
        sum.num(i64::from(kind));
        let mut m = FS_MATRIX {
            a: 0.0,
            b: 0.0,
            c: 0.0,
            d: 0.0,
            e: 0.0,
            f: 0.0,
        };
        if unsafe { b.FPDFPageObj_GetMatrix(object, &mut m) } != 0 {
            for v in [m.a, m.b, m.c, m.d, m.e, m.f] {
                sum.put(&v.to_bits().to_le_bytes());
            }
        } else {
            sum.put(b"no matrix");
        }
        for stroke in [false, true] {
            let (mut cr, mut cg, mut cb, mut ca) = (0 as c_uint, 0 as c_uint, 0 as c_uint, 0);
            // SAFETY: a read into four integers.
            let ok = unsafe {
                if stroke {
                    b.FPDFPageObj_GetStrokeColor(object, &mut cr, &mut cg, &mut cb, &mut ca)
                } else {
                    b.FPDFPageObj_GetFillColor(object, &mut cr, &mut cg, &mut cb, &mut ca)
                }
            };
            let colour = if ok != 0 {
                [cr, cg, cb, ca]
            } else {
                [u32::MAX; 4]
            };
            for c in colour {
                sum.num(i64::from(c));
            }
        }
        // Whether the object is drawn with transparency: a fill or stroke alpha, a blend mode or a
        // soft mask. PDFium writes the first two when it writes a page again, and loses a soft mask
        // (and some other keys of a graphics state); that shows here.
        // SAFETY: a read of the object's graphics state.
        sum.num(i64::from(unsafe { b.FPDFPageObj_HasTransparency(object) }));
        match kind {
            OBJ_TEXT => {
                let words = self.wide(|buffer, len| unsafe {
                    b.FPDFTextObj_GetText(object, text, buffer, len)
                })?;
                sum.put(&words);
                let mut size = 0.0 as c_float;
                if unsafe { b.FPDFTextObj_GetFontSize(object, &mut size) } != 0 {
                    sum.put(&size.to_bits().to_le_bytes());
                }
                sum.num(i64::from(unsafe {
                    b.FPDFTextObj_GetTextRenderMode(object)
                }));
            }
            OBJ_PATH => {
                let (mut fill, mut stroke) = (0 as c_int, 0 as FPDF_BOOL);
                if unsafe { b.FPDFPath_GetDrawMode(object, &mut fill, &mut stroke) } != 0 {
                    sum.num(i64::from(fill));
                    sum.num(i64::from(stroke));
                }
                let segments = unsafe { b.FPDFPath_CountSegments(object) };
                let segments =
                    usize::try_from(segments).map_err(|_| Unreadable("a path cannot be read"))?;
                self.spend(segments.saturating_mul(16))?;
                for i in 0..segments {
                    let segment = unsafe { b.FPDFPath_GetPathSegment(object, i as c_int) };
                    if segment.is_null() {
                        return Err(Unreadable("a path cannot be read"));
                    }
                    let (mut x, mut y) = (0.0 as c_float, 0.0 as c_float);
                    unsafe { b.FPDFPathSegment_GetPoint(segment, &mut x, &mut y) };
                    sum.put(&x.to_bits().to_le_bytes());
                    sum.put(&y.to_bits().to_le_bytes());
                    sum.num(i64::from(unsafe { b.FPDFPathSegment_GetType(segment) }));
                    sum.num(i64::from(unsafe { b.FPDFPathSegment_GetClose(segment) }));
                }
            }
            OBJ_IMAGE => {
                let (mut w, mut h) = (0 as c_uint, 0 as c_uint);
                if unsafe { b.FPDFImageObj_GetImagePixelSize(object, &mut w, &mut h) } != 0 {
                    sum.num(i64::from(w));
                    sum.num(i64::from(h));
                }
                let len =
                    unsafe { b.FPDFImageObj_GetImageDataRaw(object, ptr::null_mut(), 0) } as usize;
                self.spend(len)?;
                let mut data = vec![0u8; len];
                if len > 0 {
                    let got = unsafe {
                        b.FPDFImageObj_GetImageDataRaw(
                            object,
                            data.as_mut_ptr().cast(),
                            len as c_ulong,
                        )
                    } as usize;
                    if got != len {
                        return Err(Unreadable("an image changed while it was read"));
                    }
                }
                sum.put(&data);
            }
            OBJ_FORM => {
                if depth >= MAX_DEPTH {
                    return Err(Unreadable("form objects are nested too deep to compare"));
                }
                let count = unsafe { b.FPDFFormObj_CountObjects(object) };
                let count = usize::try_from(count)
                    .map_err(|_| Unreadable("a form object cannot be read"))?;
                for i in 0..count {
                    let inner = unsafe { b.FPDFFormObj_GetObject(object, i as c_ulong) };
                    let summary = self.object(inner, text, depth + 1)?;
                    sum.num(i64::from(summary.kind));
                    for v in summary.bounds {
                        sum.num(v);
                    }
                    sum.put(&summary.content);
                }
            }
            _ => {}
        }
        Ok(ObjectSummary {
            kind,
            bounds,
            content: sum.finish(),
        })
    }

    fn annot(&mut self, annot: &Annot<'_>) -> Result<AnnotSummary, Unreadable> {
        let b = self.b;
        let a = annot.handle;
        // SAFETY (all the reads below): the handle is open.
        let subtype = unsafe { b.FPDFAnnot_GetSubtype(a) };
        let mut raw = FS_RECTF {
            left: 0.0,
            top: 0.0,
            right: 0.0,
            bottom: 0.0,
        };
        let rect = if unsafe { b.FPDFAnnot_GetRect(a, &mut raw) } != 0 {
            [
                hundredths(raw.left),
                hundredths(raw.bottom),
                hundredths(raw.right),
                hundredths(raw.top),
            ]
        } else {
            [i64::MIN; 4]
        };
        let flags = unsafe { b.FPDFAnnot_GetFlags(a) };
        let mut contents = Sum::new(b"contents");
        for key in ["Contents", "NM", "RC", "Subj"] {
            let text = self
                .wide(|buffer, len| unsafe { b.FPDFAnnot_GetStringValue(a, key, buffer, len) })?;
            contents.put(&text);
        }
        let mut look = Sum::new(b"look");
        for mode in AP_MODES {
            let ap = self.wide(|buffer, len| unsafe { b.FPDFAnnot_GetAP(a, mode, buffer, len) })?;
            look.put(&ap);
        }
        let state =
            self.wide(|buffer, len| unsafe { b.FPDFAnnot_GetStringValue(a, "AS", buffer, len) })?;
        look.put(&state);
        // ANNOT_WIDGET
        let field = if subtype == 20 {
            Some(self.field(a, &mut contents)?)
        } else {
            None
        };
        Ok(AnnotSummary {
            subtype,
            rect,
            flags,
            contents: contents.finish(),
            look: look.finish(),
            field,
        })
    }

    fn field(
        &mut self,
        a: FPDF_ANNOTATION,
        contents: &mut Sum,
    ) -> Result<FieldSummary, Unreadable> {
        let b = self.b;
        let mut value = Sum::new(b"value");
        let name = match self.form {
            Some(form) => {
                // SAFETY (all the reads below): the form belongs to the document of the widget.
                let name = self.wide(|buffer, len| unsafe {
                    b.FPDFAnnot_GetFormFieldName(form, a, buffer, len)
                })?;
                contents.num(i64::from(unsafe { b.FPDFAnnot_GetFormFieldFlags(form, a) }));
                contents.num(i64::from(unsafe { b.FPDFAnnot_GetFormFieldType(form, a) }));
                let v = self.wide(|buffer, len| unsafe {
                    b.FPDFAnnot_GetFormFieldValue(form, a, buffer, len)
                })?;
                value.put(&v);
                value.num(i64::from(unsafe { b.FPDFAnnot_IsChecked(form, a) }));
                let options = unsafe { b.FPDFAnnot_GetOptionCount(form, a) };
                let options = usize::try_from(options).unwrap_or(0);
                if options > MAX_ANNOTS * 10 {
                    return Err(Unreadable("a field has too many choices to compare"));
                }
                for i in 0..options {
                    value.num(i64::from(unsafe {
                        b.FPDFAnnot_IsOptionSelected(form, a, i as c_int)
                    }));
                }
                name
            }
            None => {
                let name = self.wide(|buffer, len| unsafe {
                    b.FPDFAnnot_GetStringValue(a, "T", buffer, len)
                })?;
                let v = self.wide(|buffer, len| unsafe {
                    b.FPDFAnnot_GetStringValue(a, "V", buffer, len)
                })?;
                value.put(&v);
                name
            }
        };
        let units: Vec<u16> = name
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        Ok(FieldSummary {
            name: without_terminator(units),
            value: value.finish(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(name: &str) -> Vec<u16> {
        name.encode_utf16().collect()
    }

    #[test]
    fn names_that_decode_alike_are_still_two_names() {
        let before = base();
        // `name` and `name` followed by a zero; two different lone surrogates.
        let pairs: [(Vec<u16>, Vec<u16>); 2] = [
            (u("name"), [u("name"), vec![0]].concat()),
            (vec![u16::from(b't'), 0xD800], vec![u16::from(b't'), 0xD801]),
        ];
        for (filled, other) in pairs {
            assert_eq!(
                String::from_utf16_lossy(&filled),
                String::from_utf16_lossy(&other).trim_end_matches('\0')
            );
            let mut b = before.clone();
            b.pages[0].annots[0].field.as_mut().unwrap().name = filled.clone();
            b.pages[0].annots[1].field.as_mut().unwrap().name = other.clone();
            // The other field is cleared by the fill of the first.
            let mut a = b.clone();
            a.pages[0].annots[1].field.as_mut().unwrap().value[0] ^= 1;
            a.pages[0].annots[1].look[0] ^= 1;
            assert_eq!(
                kinds(&diff(&b, &a, &Expect::OnlyField(filled))),
                [(Some(0), DeviationKind::Annot(1))]
            );
        }
    }

    #[test]
    fn an_empty_name_allows_nothing_and_only_the_terminator_is_cut() {
        let mut before = base();
        before.pages[0].annots[0].field.as_mut().unwrap().name = Vec::new();
        let mut after = before.clone();
        after.pages[0].annots[0].look[0] ^= 1;
        assert_eq!(
            kinds(&diff(&before, &after, &Expect::OnlyField(Vec::new()))),
            [(Some(0), DeviationKind::Annot(0))]
        );
        assert_eq!(without_terminator(vec![1, 0, 0]), vec![1, 0]);
        assert_eq!(without_terminator(vec![1, 2]), vec![1, 2]);
        assert_eq!(without_terminator(vec![0]), Vec::<u16>::new());
    }

    fn object(kind: i32, x: i64, content: u8) -> ObjectSummary {
        ObjectSummary {
            kind,
            bounds: [x, 0, x + 10, 10],
            content: [content; 32],
        }
    }

    fn annot(x: i64, field: Option<(&str, u8)>) -> AnnotSummary {
        AnnotSummary {
            subtype: if field.is_some() { 20 } else { 1 },
            rect: [x, 0, x + 10, 10],
            flags: 4,
            contents: [1; 32],
            look: [2; 32],
            field: field.map(|(name, v)| FieldSummary {
                name: u(name),
                value: [v; 32],
            }),
        }
    }

    fn page(index: u32, objects: Vec<ObjectSummary>, annots: Vec<AnnotSummary>) -> PageSummary {
        PageSummary {
            index,
            size: [61200, 79200],
            rotation: 0,
            objects: Some(objects),
            annots,
        }
    }

    fn doc(pages: Vec<PageSummary>) -> Snapshot {
        Snapshot {
            page_count: 3,
            pages,
        }
    }

    fn base() -> Snapshot {
        doc(vec![
            page(
                0,
                vec![object(1, 0, 1), object(3, 20, 2), object(2, 40, 3)],
                vec![
                    annot(0, Some(("name", 1))),
                    annot(20, Some(("keep", 2))),
                    annot(40, None),
                ],
            ),
            page(2, vec![object(1, 0, 9)], vec![annot(0, Some(("other", 3)))]),
        ])
    }

    fn kinds(d: &[Deviation]) -> Vec<(Option<u32>, DeviationKind)> {
        d.iter().map(|d| (d.page, d.kind)).collect()
    }

    #[test]
    fn the_same_snapshot_has_no_deviation_and_any_change_has_one() {
        let before = base();
        assert!(diff(&before, &before.clone(), &Expect::Nothing).is_empty());
        assert_eq!(check(&before, &before, &Expect::Nothing), Ok(()));

        let mut moved = base();
        moved.pages[0].objects.as_mut().unwrap()[1].bounds[0] += 1;
        assert_eq!(
            kinds(&diff(&before, &moved, &Expect::Nothing)),
            [(Some(0), DeviationKind::Object(1))]
        );
        let mut recoloured = base();
        recoloured.pages[1].objects.as_mut().unwrap()[0].content[0] ^= 1;
        assert_eq!(
            kinds(&diff(&before, &recoloured, &Expect::Nothing)),
            [(Some(2), DeviationKind::Object(0))]
        );
        let mut resized = base();
        resized.pages[1].size[0] += 1;
        assert_eq!(
            kinds(&diff(&before, &resized, &Expect::Nothing)),
            [(Some(2), DeviationKind::PageSize)]
        );
        let mut turned = base();
        turned.pages[0].rotation = 1;
        assert_eq!(
            kinds(&diff(&before, &turned, &Expect::Nothing)),
            [(Some(0), DeviationKind::PageSize)]
        );
        let mut more = base();
        more.page_count = 4;
        assert_eq!(
            kinds(&diff(&before, &more, &Expect::Nothing)),
            [(None, DeviationKind::PageCount)]
        );
    }

    #[test]
    fn every_part_of_an_annotation_counts() {
        let before = base();
        let changes: [fn(&mut AnnotSummary); 7] = [
            |a| a.subtype = 3,
            |a| a.rect[3] += 1,
            |a| a.flags |= 2,
            |a| a.contents[5] ^= 1,
            |a| a.look[5] ^= 1,
            |a| a.field.as_mut().unwrap().value[0] ^= 1,
            |a| a.field.as_mut().unwrap().name.push(u16::from(b'x')),
        ];
        for change in changes {
            let mut after = base();
            change(&mut after.pages[0].annots[1]);
            assert_eq!(
                kinds(&diff(&before, &after, &Expect::Nothing)),
                [(Some(0), DeviationKind::Annot(1))]
            );
        }
        let mut gone = base();
        gone.pages[0].annots.remove(2);
        assert_eq!(
            kinds(&diff(&before, &gone, &Expect::Nothing)),
            [(Some(0), DeviationKind::AnnotCount)]
        );
    }

    #[test]
    fn only_the_named_field_may_get_another_value_and_look() {
        let before = base();
        let only = Expect::OnlyField(u("name"));
        let mut filled = base();
        {
            let a = &mut filled.pages[0].annots[0];
            a.look[0] ^= 1;
            a.field.as_mut().unwrap().value[0] ^= 1;
        }
        assert!(diff(&before, &filled, &only).is_empty());
        assert!(!diff(&before, &filled, &Expect::Nothing).is_empty());
        // Cleared by a reset that the fill set off: another field.
        let mut cleared = filled.clone();
        cleared.pages[0].annots[1].field.as_mut().unwrap().value[0] ^= 1;
        assert_eq!(
            kinds(&diff(&before, &cleared, &only)),
            [(Some(0), DeviationKind::Annot(1))]
        );
        // A field on another page counts as much.
        let mut far = filled.clone();
        far.pages[1].annots[0].look[0] ^= 1;
        assert_eq!(
            kinds(&diff(&before, &far, &only)),
            [(Some(2), DeviationKind::Annot(0))]
        );
        // The named field itself may not be hidden, moved or given other text.
        for change in [
            (|a: &mut AnnotSummary| a.flags |= 2) as fn(&mut AnnotSummary),
            |a| a.rect[0] += 1,
            |a| a.contents[0] ^= 1,
            |a| a.subtype = 1,
            |a| a.field = None,
        ] {
            let mut after = filled.clone();
            change(&mut after.pages[0].annots[0]);
            assert_eq!(
                kinds(&diff(&before, &after, &only)),
                [(Some(0), DeviationKind::Annot(0))]
            );
        }
        // Another name is another field.
        assert!(!diff(&before, &filled, &Expect::OnlyField(u("nam"))).is_empty());
    }

    #[test]
    fn removed_items_must_be_gone_and_the_rest_kept_in_order() {
        let before = base();
        let mut after = base();
        after.pages[0].objects.as_mut().unwrap().remove(1);
        after.pages[0].annots.remove(2);
        let expect = Expect::Removed(BTreeSet::from([
            Item::Object { page: 0, index: 1 },
            Item::Annot { page: 0, index: 2 },
        ]));
        assert!(diff(&before, &after, &expect).is_empty());
        // The wrong object went: the first is missing where it should be, and the second, which
        // should be gone, is in its place.
        let mut wrong = base();
        wrong.pages[0].objects.as_mut().unwrap().remove(0);
        wrong.pages[0].annots.remove(2);
        assert_eq!(
            kinds(&diff(&before, &wrong, &expect)),
            [(Some(0), DeviationKind::Object(0))]
        );
        // Another annotation went than the one expected.
        let mut other = after.clone();
        other.pages[0].annots = base().pages[0].annots[1..].to_vec();
        assert_eq!(
            kinds(&diff(&before, &other, &expect)),
            [
                (Some(0), DeviationKind::Annot(0)),
                (Some(0), DeviationKind::Annot(1))
            ]
        );
        // Nothing went.
        assert_eq!(
            kinds(&diff(&before, &before, &expect)),
            [
                (Some(0), DeviationKind::ObjectCount),
                (Some(0), DeviationKind::AnnotCount)
            ]
        );
    }

    #[test]
    fn a_replaced_item_may_be_anything_but_stays_in_its_place() {
        let before = base();
        let mut after = base();
        after.pages[0].objects.as_mut().unwrap()[2] = object(3, 99, 7);
        let expect = Expect::Replaced(Item::Object { page: 0, index: 2 });
        assert!(diff(&before, &after, &expect).is_empty());
        let mut also = after.clone();
        also.pages[0].objects.as_mut().unwrap()[0].bounds[1] = 5;
        assert_eq!(
            kinds(&diff(&before, &also, &expect)),
            [(Some(0), DeviationKind::Object(0))]
        );
        let mut gone = base();
        gone.pages[0].objects.as_mut().unwrap().remove(2);
        assert_eq!(
            kinds(&diff(&before, &gone, &expect)),
            [(Some(0), DeviationKind::ObjectCount)]
        );
    }

    #[test]
    fn a_split_item_has_as_many_new_ones_in_its_place_as_it_says() {
        let before = base();
        let item = Item::Object { page: 0, index: 1 };
        let n = before.pages[0].objects.as_ref().unwrap().len();
        // Object 1 becomes three new ones, in its turn of the list.
        let mut after = base();
        let list = after.pages[0].objects.as_mut().unwrap();
        list.remove(1);
        for k in 0..3 {
            list.insert(1 + k, object(3, 80 + k as i64, 9));
        }
        assert!(diff(&before, &after, &Expect::Split { item, into: 3 }).is_empty());
        // Two or four is another count; three after the others is another order.
        assert_eq!(
            kinds(&diff(&before, &after, &Expect::Split { item, into: 2 })),
            [(Some(0), DeviationKind::ObjectCount)]
        );
        let mut late = base();
        let list = late.pages[0].objects.as_mut().unwrap();
        let moved = list.remove(1);
        let _ = moved;
        for k in 0..3 {
            list.push(object(3, 80 + k as i64, 9));
        }
        assert!(!diff(&before, &late, &Expect::Split { item, into: 3 }).is_empty());
        // Into none is a removal; into one a replacement.
        let mut gone = base();
        gone.pages[0].objects.as_mut().unwrap().remove(1);
        assert!(diff(&before, &gone, &Expect::Split { item, into: 0 }).is_empty());
        let mut one = base();
        one.pages[0].objects.as_mut().unwrap()[1] = object(3, 99, 7);
        assert!(diff(&before, &one, &Expect::Split { item, into: 1 }).is_empty());
        assert_eq!(n, before.pages[0].objects.as_ref().unwrap().len());
        // A split names one page: the same place on another page stays as it was.
        let other = Item::Object { page: 2, index: 0 };
        let mut there = base();
        let list = there.pages[1].objects.as_mut().unwrap();
        list.remove(0);
        list.insert(0, object(3, 81, 9));
        list.insert(0, object(3, 80, 9));
        assert!(diff(
            &before,
            &there,
            &Expect::Split {
                item: other,
                into: 2
            }
        )
        .is_empty());
        // A split item that is also removed or replaced, or an annotation split, is a wrong
        // expectation.
        for expect in [
            Expect::All(vec![
                Expect::Split { item, into: 1 },
                Expect::Removed(BTreeSet::from([item])),
            ]),
            Expect::All(vec![
                Expect::Split { item, into: 1 },
                Expect::Replaced(item),
            ]),
            Expect::Split {
                item: Item::Annot { page: 0, index: 0 },
                into: 1,
            },
            Expect::Split {
                item: Item::Object { page: 0, index: 40 },
                into: 1,
            },
        ] {
            assert!(
                diff(&before, &one, &expect)
                    .iter()
                    .any(|d| d.kind == DeviationKind::Expectation),
                "{expect:?}"
            );
        }
    }

    #[test]
    fn added_items_come_at_the_end_and_combine_with_the_rest() {
        let before = base();
        let mut after = base();
        after.pages[0].objects.as_mut().unwrap().remove(0);
        after.pages[0]
            .objects
            .as_mut()
            .unwrap()
            .push(object(2, 70, 8));
        after.pages[1].annots.push(annot(70, None));
        let expect = Expect::All(vec![
            Expect::Removed(BTreeSet::from([Item::Object { page: 0, index: 0 }])),
            Expect::Added {
                page: 0,
                objects: 1,
                annots: 0,
            },
            Expect::Added {
                page: 2,
                objects: 0,
                annots: 1,
            },
        ]);
        assert!(diff(&before, &after, &expect).is_empty());
        // A new object in front of the old ones is not what was expected.
        let mut front = base();
        front.pages[0].objects.as_mut().unwrap().remove(0);
        front.pages[0]
            .objects
            .as_mut()
            .unwrap()
            .insert(0, object(2, 70, 8));
        front.pages[1].annots.push(annot(70, None));
        assert!(!diff(&before, &front, &expect).is_empty());
    }

    #[test]
    fn an_expectation_that_names_what_is_not_there_is_a_deviation() {
        let before = base();
        for expect in [
            Expect::Removed(BTreeSet::from([Item::Object { page: 0, index: 3 }])),
            Expect::Replaced(Item::Annot { page: 1, index: 0 }),
            Expect::Added {
                page: 1,
                objects: 1,
                annots: 0,
            },
            Expect::All(vec![
                Expect::Removed(BTreeSet::from([Item::Annot { page: 2, index: 0 }])),
                Expect::Replaced(Item::Annot { page: 2, index: 0 }),
            ]),
        ] {
            assert!(
                diff(&before, &before, &expect)
                    .iter()
                    .any(|d| d.kind == DeviationKind::Expectation),
                "{expect:?}"
            );
        }
        // Objects expected to change on a page whose objects were not described.
        let mut shallow = base();
        shallow.pages[1].objects = None;
        let expect = Expect::Replaced(Item::Object { page: 2, index: 0 });
        assert!(diff(&shallow, &shallow, &expect)
            .iter()
            .any(|d| d.kind == DeviationKind::Expectation));
    }

    #[test]
    fn snapshots_of_other_pages_or_depths_cannot_be_compared() {
        let before = base();
        let mut other = base();
        other.pages[1].index = 1;
        assert_eq!(
            kinds(&diff(&before, &other, &Expect::Nothing)),
            [(None, DeviationKind::PagesCompared)]
        );
        let mut shallow = base();
        shallow.pages[0].objects = None;
        assert_eq!(
            kinds(&diff(&before, &shallow, &Expect::Nothing)),
            [(None, DeviationKind::PagesCompared)]
        );
        let mut fewer = base();
        fewer.pages.pop();
        assert_eq!(
            kinds(&diff(&before, &fewer, &Expect::Nothing)),
            [(None, DeviationKind::PagesCompared)]
        );
    }

    #[test]
    fn deviations_are_told_in_words_with_page_numbers_from_one() {
        let d = Deviation {
            page: Some(0),
            kind: DeviationKind::Annot(2),
        };
        assert_eq!(
            d.to_string(),
            "annotation or field 3 of a page changed (page 1)"
        );
        assert_eq!(
            Deviation {
                page: None,
                kind: DeviationKind::PageCount
            }
            .to_string(),
            "the number of pages changed"
        );
    }

    #[test]
    fn coordinates_are_kept_to_a_hundredth_of_a_point() {
        assert_eq!(hundredths(1.004), 100);
        assert_eq!(hundredths(1.006), 101);
        assert_eq!(hundredths(-2.5), -250);
        assert_eq!(hundredths(f32::NAN), i64::MIN);
        assert_eq!(hundredths(f32::INFINITY), i64::MIN);
    }

    #[test]
    fn only_a_difference_in_appearances_is_only_a_difference_in_looks() {
        let before = base();
        assert!(differ_only_in_looks(&before, &before.clone()));
        let mut looks = base();
        looks.pages[0].annots[0].look[0] ^= 1;
        looks.pages[1].annots[0].look[3] ^= 1;
        assert!(differ_only_in_looks(&before, &looks));
        // Anything else is more than an appearance, alone or next to one.
        let changes: Vec<fn(&mut Snapshot)> = vec![
            |s| s.pages[0].annots[1].rect[0] += 1,
            |s| s.pages[0].annots[1].flags |= 2,
            |s| s.pages[0].annots[1].contents[0] ^= 1,
            |s| s.pages[0].annots[1].subtype = 3,
            |s| s.pages[0].annots[1].field.as_mut().unwrap().value[0] ^= 1,
            |s| s.pages[0].annots[1].field.as_mut().unwrap().name.push(0),
            |s| s.pages[0].annots[1].field = None,
            |s| {
                s.pages[0].annots.pop();
            },
            |s| s.pages[0].objects.as_mut().unwrap()[0].bounds[0] += 1,
            |s| s.pages[1].size[0] += 1,
            |s| s.pages[1].rotation = 1,
            |s| s.pages[1].index = 1,
            |s| {
                s.pages.pop();
            },
            |s| s.page_count += 1,
        ];
        for (n, change) in changes.into_iter().enumerate() {
            let mut after = looks.clone();
            change(&mut after);
            assert!(!differ_only_in_looks(&before, &after), "change {n}");
        }
    }

    #[test]
    fn parts_of_a_digest_cannot_be_shifted_into_each_other() {
        let mut one = Sum::new(b"t");
        one.put(b"ab");
        one.put(b"c");
        let mut two = Sum::new(b"t");
        two.put(b"a");
        two.put(b"bc");
        assert_ne!(one.finish(), two.finish());
    }
}
