//! Redaction of whole objects, and of the marked glyphs of runs of text (`Redact(Plan)` and
//! `Redact(Apply)`).
//!
//! A plan is worked out in full on a copy of the document, and its result is what `Apply` puts in
//! place: the plan shows exactly what goes, because the apply does nothing else.
//!
//! 1. The document is written out as a save writes it, and the copy is read from those bytes.
//! 2. What the copy itself holds is read from the same bytes ([`crate::scrub::facts`]): a marked
//!    page that draws in a hidden layer, fills with a tiling pattern that draws an image, has more
//!    than [`MAX_REDACT_ANNOTS`] annotations or one whose box cannot be read is refused (it can be
//!    made flat instead); so are the references that name no object.
//! 3. On each marked page that is not refused, the objects the regions meet go whole and a filled
//!    box is drawn over each region (see [`objects`]). The page is described before and after
//!    (`changecheck`): exactly the objects of the plan may be gone, then exactly the boxes added; and
//!    it is drawn before and after: nothing may look different outside the regions and the boxes of
//!    what went. A page PDFium does not write back as it was is refused (`Collateral`), and the
//!    work starts again on a fresh copy without it. A run of text that only regions of kind
//!    partial meet loses only the glyphs they meet, and what stays of it is made again where it
//!    was (see [`partial_text`]): the new objects must be exactly what was added, read back as they
//!    were and look as they did, else the run is split more finely, or taken whole, on a fresh copy.
//!    Any other check of a page with runs that are split (the x-ray, the descriptions, the look)
//!    that fails does the same to all of them before the page is refused: a page is refused only
//!    when it fails with its runs taken whole too.
//! 4. The copy is written out. A reference that named no object in the document must still name
//!    none: a new object (the new content of a page) that took its number would give it a meaning
//!    nobody wrote, so the plan fails closed.
//! 5. The annotations the regions meet go with their popups, a widget with its field when the field
//!    has no other widget; a field that has other widgets is refused, or (when asked) its value is
//!    emptied everywhere with the looks of its widgets. The refused pages are made flat when that
//!    was asked for, with the regions burned into their images. All of it is one full rewrite by
//!    the scrub's writer ([`crate::scrub::apply_redaction`]), with every resource of every page cut
//!    to what its content uses and the places of the scrub the document is held to. The structure
//!    tree goes whole in that rewrite (with `/MarkInfo` and the marks of the content, as with a
//!    flatten) when it holds what goes: a needle in a text of an element (`/Alt`, `/ActualText`,
//!    `/E`, `/T`), an element with an alternative, actual or expansion text that stands for marked
//!    content (an MCID) or an annotation that goes, or a tree that cannot be read in full. The plan
//!    and the apply say so (`structure`).
//! 6. A needle that a page of the result still shows (a form object or an image drawn elsewhere
//!    too, the same text elsewhere: placements the regions did not meet, which stay) is no needle
//!    of the whole file: the plan names those pages instead, so that the person can mark them too
//!    (see [`reused`]). The result is checked by the self-check with the other needles (the text
//!    read under the regions, the hashes of the images, what the annotations said and the values of
//!    the fields), the regions and the scrub. A result that is not clean does not apply.
//!
//! The plan is kept until the next request that changes the document (any), or the next plan.

pub mod marks;
pub mod objects;
pub mod partial_text;
pub mod pixels;
pub mod reused;

use std::collections::{BTreeMap, BTreeSet, HashMap};

use partridge_protocol::{
    Applied, CheckRegion, CheckSpec, ErrorCode, FlattenSpec, ForeignRedacts, ItemKind, Mark,
    MarkKind, Needle, NeedleKind, PageRefusal, PlanItem, PlanSpec, RedactPlan, RedactResponse,
    Refusal, ResponseBody, ScrubSet, Unchecked, Verdict, FLATTEN_DEFAULT_DPI, MAX_MARKS,
    MAX_NEEDLES, MAX_PLAN_ITEMS, MAX_REDACT_ANNOTS, MAX_REDACT_CHARS,
};
use pdfium_render::prelude::*;

use crate::changecheck::{self, Expect, Item, Pages, Scope};
use crate::edit::image::RawPage;
use crate::edit::{guard, tiles};
use crate::scrub::facts::{self, Facts};
use crate::scrub::{self, FlatPage, Redaction, ScrubError};
use crate::{flatten, pages, save, selfcheck, Engine, Failure};

pub(crate) fn refused(message: &str) -> Failure {
    (ErrorCode::RedactRefused, message.to_string())
}

/// A plan kept for `Apply`: its id, its result and what it did.
pub(crate) struct Stored {
    id: u64,
    /// The change counter of the engine when the plan was made.
    changes: u64,
    result: Vec<u8>,
    scrub: ScrubSet,
    applied: Applied,
}

/// What a plan worked out of the bytes of a document (see [`dry_run`]).
pub struct Outcome {
    pub plan: RedactPlan,
    /// The result, when the plan applies.
    pub result: Option<Vec<u8>>,
    /// The places of the scrub the result is held to.
    pub scrub: ScrubSet,
    pub applied: Applied,
}

/// Works out the plan `spec` on the document in `bytes` (as a save writes it, unencrypted), with
/// the places `set` of the scrub (see the module). Changes nothing; the result is the file `Apply`
/// puts in place. Pure but for PDFium: the fuzz target and the tests call it on any bytes.
///
/// A plan with marks of kind partial that does not apply (what stays of a run is in a font the
/// check cannot read, or holds the text that goes once more, a page was refused, or the plan
/// failed, say), or that makes pages flat, is worked out again with every mark taking whole
/// objects; when that one applies (making no page flat that the first did not, and fewer of them),
/// it is the plan (the preview then shows the whole runs). Splitting a run never makes a redaction
/// fail, or a page flat, that whole objects would have done: only when the plan of whole objects
/// fails too are the pages refused (and offered to be made flat).
pub fn dry_run(
    pdfium: &Pdfium,
    bytes: &[u8],
    spec: &PlanSpec,
    set: ScrubSet,
    progress: &mut dyn FnMut(u32),
) -> Result<Outcome, Failure> {
    let outcome = plan_marks(pdfium, bytes, spec, set, progress);
    if !spec.marks.iter().any(|m| m.kind == MarkKind::Partial) {
        return outcome;
    }
    if let Ok(o) = &outcome {
        if o.plan.applies() && o.plan.flattened.is_empty() {
            return outcome;
        }
    }
    let mut whole = spec.clone();
    for m in &mut whole.marks {
        m.kind = MarkKind::Objects;
    }
    match plan_marks(pdfium, bytes, &whole, set, progress) {
        Ok(w) if w.plan.applies() && better(&w.plan, outcome.as_ref().ok().map(|o| &o.plan)) => {
            Ok(w)
        }
        _ => outcome,
    }
}

/// Whether the plan `whole` (of whole objects, which applies) is to be taken instead of `partial`
/// (the same marks of kind partial; `None` when that plan failed): `partial` does not apply, or
/// `whole` makes fewer pages flat, each of them one that `partial` makes flat too.
fn better(whole: &RedactPlan, partial: Option<&RedactPlan>) -> bool {
    match partial {
        None => true,
        Some(p) if !p.applies() => true,
        Some(p) => {
            whole.flattened.len() < p.flattened.len()
                && whole.flattened.iter().all(|f| p.flattened.contains(f))
        }
    }
}

/// [`dry_run`] with the marks as they are.
fn plan_marks(
    pdfium: &Pdfium,
    bytes: &[u8],
    spec: &PlanSpec,
    set: ScrubSet,
    progress: &mut dyn FnMut(u32),
) -> Result<Outcome, Failure> {
    if !spec.is_valid() {
        return Err((
            ErrorCode::InvalidRequest,
            "the marks of the redaction cannot be used".to_string(),
        ));
    }
    let set = set.union(ScrubSet::REQUIRED);
    let mut by_page: BTreeMap<u32, Vec<Mark>> = BTreeMap::new();
    for m in &spec.marks {
        by_page.entry(m.page).or_default().push(*m);
    }
    let mut marked: Vec<u32> = by_page.keys().copied().collect();
    let unreadable = |e: ScrubError| -> Failure {
        match e {
            ScrubError::Unreadable(_) => (
                ErrorCode::ScrubUnreadable,
                "a part of the document could not be read, so nothing is redacted".to_string(),
            ),
            e => e.into_failure(),
        }
    };
    let mut f: Facts = facts::facts(bytes, &marked, MAX_REDACT_ANNOTS).map_err(unreadable)?;
    // The redaction marks another program left and never applied: what lies under them is still
    // there. They are never applied without the person's choice: kept, the plan is refused on each
    // page that has one; applied, each of their boxes is a mark of this plan; removed, they go.
    let foreign: Vec<(u32, Vec<[f32; 4]>)> = f
        .foreign_redacts()
        .map(|(p, a)| (*p, a.quads.clone()))
        .collect();
    if !foreign.is_empty() {
        match spec.foreign {
            ForeignRedacts::Keep => {
                let pages: BTreeSet<u32> = foreign.iter().map(|(p, _)| *p).collect();
                return Ok(Outcome {
                    plan: RedactPlan {
                        id: 0,
                        items: Vec::new(),
                        flattened: Vec::new(),
                        refusals: pages
                            .into_iter()
                            .map(|page| PageRefusal {
                                page,
                                why: Refusal::ForeignRedact,
                            })
                            .collect(),
                        also_on: Vec::new(),
                        also_marks: Vec::new(),
                        structure: false,
                        verdict: Verdict::CouldNotCheck(Unchecked::Profile),
                        spec: CheckSpec {
                            scrub: set,
                            needles: Vec::new(),
                            regions: Vec::new(),
                        },
                    },
                    result: None,
                    scrub: set,
                    applied: Applied::default(),
                });
            }
            ForeignRedacts::Apply => {
                let mut count = spec.marks.len();
                for (page, quads) in &foreign {
                    for q in quads {
                        count += 1;
                        if count > MAX_MARKS {
                            return Err(refused(
                                "the redaction marks of the document and the new marks are more than one redaction takes; apply fewer at once",
                            ));
                        }
                        by_page.entry(*page).or_default().push(Mark {
                            page: *page,
                            rect: *q,
                            kind: MarkKind::Objects,
                            drawn: false,
                        });
                    }
                }
                let now: Vec<u32> = by_page.keys().copied().collect();
                if now != marked {
                    marked = now;
                    f = facts::facts(bytes, &marked, MAX_REDACT_ANNOTS).map_err(unreadable)?;
                }
            }
            ForeignRedacts::Remove => {}
        }
    }
    // A page that says it is something else: PDFium reads such a tree as it can, but writing a
    // page of it again can stop PDFium (and the check could not vouch for the result either).
    if f.odd_pages {
        return Err(refused(
            "a page of the document says it is something else than a page; nothing is redacted (make a flat copy instead)",
        ));
    }
    if marked.iter().any(|p| *p as usize >= f.pages) {
        return Err((
            ErrorCode::PageOutOfRange,
            "a marked page does not exist".to_string(),
        ));
    }
    // The pages refused before anything is touched.
    let mut refusals: BTreeMap<u32, Refusal> = BTreeMap::new();
    for &p in &marked {
        let (count, annots) = &f.annots[&p];
        let why = if f.hidden_pages.contains(&p) {
            Some(Refusal::HiddenLayer)
        } else if f.pattern_pages.contains(&p) {
            Some(Refusal::PatternImage)
        } else if f.type3_pages.contains(&p) {
            Some(Refusal::Type3Unmeasured)
        } else if *count > MAX_REDACT_ANNOTS {
            Some(Refusal::TooManyAnnotations)
        } else if annots
            .iter()
            .any(|a| (a.number == 0 && !a.in_place) || a.rect.is_none())
        {
            Some(Refusal::Unreadable)
        } else {
            None
        };
        if let Some(why) = why {
            refusals.insert(p, why);
        }
    }
    // Objects, on a copy; again on a fresh copy when a page has to be left out, or a run of text
    // split more finely.
    let mut regions: BTreeMap<u32, Vec<[f32; 4]>> = BTreeMap::new();
    let partial_pages: Vec<u32> = by_page
        .iter()
        .filter(|(_, ms)| ms.iter().any(|m| m.kind == MarkKind::Partial))
        .map(|(p, _)| *p)
        .collect();
    let mut codes: Option<BTreeMap<u32, partial_text::PageCodes>> = None;
    // The marked pages whose box readers show each their own way: refused, as the self-check and
    // the verifier could not check a region on them.
    let unboxed = facts::unboxed_pages(bytes, &marked);
    let mut split = Split::default();
    let (copy, worked) = loop {
        let copy = pdfium
            .load_pdf_from_byte_slice(bytes, None)
            .map_err(|_| refused("the document could not be read again"))?;
        if copy.pages().len() as usize != f.pages {
            return Err(refused(
                "the page tree does not hold the pages PDFium counts",
            ));
        }
        pages::content_writable(&copy, ErrorCode::RedactRefused)?;
        let codes =
            codes.get_or_insert_with(|| partial_text::read_codes(pdfium, bytes, &partial_pages));
        match objects_on(
            &copy,
            &by_page,
            &refusals,
            spec.fill,
            &f.images,
            &unboxed,
            &mut regions,
            codes,
            &split,
            progress,
        )? {
            Ok(worked) => match crowded(&worked) {
                // More different needles than one check looks for: the page that brings the most
                // is refused (it can be made flat), and the work starts again without it.
                Some(page) => {
                    if refusals.insert(page, Refusal::TooManyNeedles).is_some() {
                        return Err(refused("a refused page was worked on again"));
                    }
                }
                None => break (copy, worked),
            },
            // Each round refuses one more page, so the rounds come to an end; a page that is refused
            // already is never named again.
            Err(Retry::Refuse(page, why)) => {
                if refusals.insert(page, why).is_some() {
                    return Err(refused("a refused page was worked on again"));
                }
            }
            // Each round splits a run more finely (or takes it whole), or takes a picture whole, so
            // these rounds come to an end too; past a number of them a page that asks for more has
            // nothing split any more.
            Err(Retry::Split(finer)) => split.again(&finer)?,
        }
    };
    let mut needles: Vec<Needle> = Vec::new();
    let mut items: Vec<PlanItem> = Vec::new();
    for w in worked.values() {
        needles.extend(w.needles.iter().cloned());
        items.extend(w.items.iter().copied());
    }
    let mut applied = Applied {
        objects: items.len() as u32,
        ..Applied::default()
    };
    // The copy as a save writes it; a dangling reference must stay dangling.
    let written = save::serialise_clean_in_engine(pdfium, &copy, None, progress)?;
    let after = facts::dangling(&written).map_err(unreadable)?;
    if !f.dangling.is_subset(&after) {
        return Err(refused(
            "the document has references to objects it does not hold, and a new object of the redaction would take the place of one; nothing is redacted",
        ));
    }
    // Annotations and fields, read from what was written (their numbers are the ones written).
    let g = facts::facts(&written, &marked, MAX_REDACT_ANNOTS).map_err(unreadable)?;
    let mut redaction = Redaction::default();
    for (&p, zones) in &regions {
        if refusals.contains_key(&p) {
            continue;
        }
        let frame = RawPage::load(&copy, p)?.frame;
        let zones: Vec<[f32; 4]> = zones
            .iter()
            .map(|r| marks::grown(*r, marks::GROW))
            .collect();
        let (_, annots) = &g.annots[&p];
        let mut gone: BTreeSet<u32> = BTreeSet::new();
        let mut shared = false;
        let mut page_items = Vec::new();
        let mut page_needles = Vec::new();
        let mut clear = Vec::new();
        for a in annots {
            let Some(rect) = a.rect else { continue };
            // A redaction mark written in place goes by the choice made for such marks (below).
            if a.in_place || !zones.iter().any(|z| marks::meets(rect, *z)) {
                continue;
            }
            gone.insert(a.number);
            gone.extend(a.popup);
            let kind = match a.subtype.as_deref() {
                Some("Link") => ItemKind::Link,
                Some("Widget") => ItemKind::Widget,
                _ => ItemKind::Annotation,
            };
            page_items.push(PlanItem {
                page: p,
                kind,
                rect: frame.drawn_rect(rect),
            });
            for t in &a.texts {
                page_needles.extend(objects::text_needles(NeedleKind::Annotation, t));
            }
            if let Some(w) = &a.widget {
                for t in &w.values {
                    page_needles.extend(objects::text_needles(NeedleKind::Field, t));
                }
                let others = w.widgets.iter().any(|x| {
                    *x != a.number && !annots.iter().any(|b| b.number == *x && gone_met(b, &zones))
                });
                if others {
                    if spec.clear_shared_fields {
                        clear.extend(w.nodes.iter().copied());
                    } else {
                        shared = true;
                    }
                }
            }
        }
        // The popups of what goes, also those that name it only as their parent.
        for a in annots {
            if a.parent.is_some_and(|q| gone.contains(&q)) {
                gone.insert(a.number);
                for t in &a.texts {
                    page_needles.extend(objects::text_needles(NeedleKind::Annotation, t));
                }
            }
        }
        if shared {
            refusals.insert(p, Refusal::SharedField);
            continue;
        }
        applied.annotations += page_items.len() as u32;
        items.extend(page_items);
        needles.extend(page_needles);
        redaction.drop.extend(gone);
        redaction.clear.extend(clear);
    }
    // The redaction marks of other programs go when they were applied or are to be removed.
    if spec.foreign != ForeignRedacts::Keep {
        for (_, a) in g.foreign_redacts() {
            if a.in_place {
                redaction.redact_marks_in_place = true;
                continue;
            }
            redaction.drop.push(a.number);
            redaction.drop.extend(a.popup);
        }
    }
    // The replies to what goes and its states (`/IRT`, on any page) go with it, with their popups,
    // and what they say is looked for: a reply is part of the comment it answers.
    {
        let mut taken: BTreeSet<u32> = redaction.drop.iter().copied().collect();
        loop {
            let mut more = false;
            for (_, a) in &g.all {
                if taken.contains(&a.number) {
                    continue;
                }
                let follows = a.irt.is_some_and(|t| taken.contains(&t))
                    || (a.subtype.as_deref() == Some("Popup")
                        && a.parent.is_some_and(|t| taken.contains(&t)));
                if follows {
                    taken.insert(a.number);
                    taken.extend(a.popup);
                    for t in &a.texts {
                        needles.extend(objects::text_needles(NeedleKind::Annotation, t));
                    }
                    more = true;
                }
            }
            if !more {
                break;
            }
        }
        redaction.drop = taken.into_iter().collect();
    }
    // Every needle is one the protocol carries (long texts are cut into pieces above): one that is
    // not would be left out of the check, so the plan stops instead.
    if needles.iter().any(|n| !n.is_valid()) {
        return Err(refused(
            "a text under the marks cannot be looked for in the result; nothing is redacted",
        ));
    }
    let mut unique: Vec<Needle> = Vec::with_capacity(needles.len());
    for n in needles {
        if !unique.contains(&n) {
            unique.push(n);
        }
    }
    let needles = unique;
    if needles.len() > MAX_NEEDLES {
        return Err(refused(
            "the regions hold more different texts and images than one check looks for; redact fewer regions at once",
        ));
    }
    if items.len() > MAX_PLAN_ITEMS {
        return Err(refused(
            "the regions take out more objects than one redaction lists; redact fewer regions at once, or make the pages flat",
        ));
    }
    // The structure tree: when it holds what goes (a text of an element names it, or an element
    // that says what marked content is stands for content that goes), the whole tree goes, with
    // `/MarkInfo` and the marks of the content, as with a flatten. Taking out a part of it would
    // leave the rest to say what it was.
    let structure = !set.contains(ScrubSet::STRUCTURE)
        && match facts::tree(&written).map_err(unreadable)? {
            None => false,
            Some(tree) => {
                let texts: Vec<&str> = needles.iter().filter_map(Needle::as_text).collect();
                let page_marks: Vec<(u32, Vec<i64>)> = worked
                    .iter()
                    .filter_map(|(p, w)| {
                        g.page_objects
                            .get(*p as usize)
                            .map(|n| (*n, w.mcids.clone()))
                    })
                    .collect();
                let form_marks = worked.values().any(|w| w.form_marks);
                // Marked content that said what goes (its `/Alt`, `/ActualText` or `/E`, taken out
                // of the properties of the page) had an element of the tree to say it too.
                worked.values().any(|w| w.described)
                    || tree.holds(&texts, &page_marks, form_marks, &redaction.drop)
            }
        };
    let set = if structure {
        set.union(ScrubSet::STRUCTURE)
    } else {
        set
    };
    let check_regions: Vec<CheckRegion> = regions
        .iter()
        .flat_map(|(p, rs)| {
            rs.iter().map(move |r| CheckRegion {
                page: *p,
                rect: *r,
                fill: spec.fill,
            })
        })
        .collect();
    // The pages made flat instead, with the regions burned in.
    let flat_pages: Vec<u32> = if spec.flatten_refused {
        refusals
            .iter()
            .filter(|(p, why)| **why != Refusal::SharedField && regions.contains_key(*p))
            .map(|(p, _)| *p)
            .collect()
    } else {
        Vec::new()
    };
    refusals.retain(|p, _| !flat_pages.contains(p));
    let mut plan = RedactPlan {
        id: 0,
        items,
        flattened: flat_pages.clone(),
        refusals: refusals
            .iter()
            .map(|(&page, &why)| PageRefusal { page, why })
            .collect(),
        also_on: Vec::new(),
        also_marks: Vec::new(),
        structure,
        verdict: Verdict::CouldNotCheck(Unchecked::Region),
        spec: CheckSpec {
            scrub: set,
            needles,
            regions: check_regions,
        },
    };
    if !plan.refusals.is_empty() {
        return Ok(Outcome {
            plan,
            result: None,
            scrub: set,
            applied,
        });
    }
    let mut flats = flat_images(&copy, &flat_pages, &plan.spec.regions, written.len())?;
    applied.flattened = flats.len() as u32;
    drop(copy);
    let (out, _, drops) =
        match scrub::apply_redaction(&written, set, &flats, Some(f.pages), &redaction, progress) {
            Ok(done) => done,
            // Outside what the check reads: the pages can be made flat instead.
            Err(ScrubError::Unchecked(_)) => {
                plan.refusals = marked
                    .iter()
                    .filter(|p| !flat_pages.contains(p))
                    .map(|&page| PageRefusal {
                        page,
                        why: Refusal::Unchecked,
                    })
                    .collect();
                plan.verdict = Verdict::CouldNotCheck(Unchecked::Profile);
                return Ok(Outcome {
                    plan,
                    result: None,
                    scrub: set,
                    applied,
                });
            }
            Err(e @ (ScrubError::Shared { .. } | ScrubError::SharedDocument)) => {
                return Err(e.into_failure())
            }
            Err(e) => return Err(unreadable(e)),
        };
    drop(written);
    if drops.structure {
        plan.spec.scrub = plan.spec.scrub.union(ScrubSet::STRUCTURE);
        plan.structure = true;
    }
    applied.structure = plan.structure;
    if !flats.is_empty() {
        for fl in &mut flats {
            fl.data = Vec::new();
        }
        #[cfg(debug_assertions)]
        if SPOIL_FLAT.swap(false, std::sync::atomic::Ordering::SeqCst) {
            flats[0].width += 1;
        }
        flatten::check_flat(pdfium, &out, &flats)?;
    }
    // What placements the regions did not meet still show as a reader sees them (a form or an
    // image drawn elsewhere too, the same text): named with their boxes, so that they can be marked
    // too. Such a text is still looked for everywhere outside the content of the pages (the data
    // of the document, its bookmarks, annotations, fields, names, attached files); an image is no
    // needle of the result.
    {
        let doc = pdfium
            .load_pdf_from_byte_slice(&out, None)
            .map_err(|_| refused("the result could not be read back"))?;
        // The masks of the images of the result, by the data of each image: a mask drawn with
        // another picture shows that picture's page too.
        let masks = facts::image_masks(&out).map_err(unreadable)?;
        let shown = reused::shown(&doc, &plan.spec.needles, &masks);
        plan.also_on = shown.pages;
        plan.also_marks = shown.places;
        let mut k = 0;
        plan.spec.needles.retain_mut(|n| {
            k += 1;
            if !shown.needles[k - 1] {
                return true;
            }
            if n.kind.is_text() {
                n.kind = NeedleKind::Elsewhere;
                return true;
            }
            false
        });
    }
    plan.verdict = selfcheck::check(pdfium, &out, &plan.spec, progress);
    match &plan.verdict {
        Verdict::Clean | Verdict::Found(_) => {}
        Verdict::CouldNotCheck(_) => {
            plan.refusals = marked
                .iter()
                .filter(|p| !flat_pages.contains(p))
                .map(|&page| PageRefusal {
                    page,
                    why: Refusal::Unchecked,
                })
                .collect();
        }
    }
    let scrub = plan.spec.scrub;
    let result = plan.applies().then_some(out);
    Ok(Outcome {
        plan,
        result,
        scrub,
        applied,
    })
}

/// The page of `worked` that brings the most needles, when the pages together bring more different
/// needles than one check looks for ([`MAX_NEEDLES`]); `None` when they fit.
fn crowded(worked: &BTreeMap<u32, Worked>) -> Option<u32> {
    let mut unique: BTreeSet<(NeedleKind, &[u8])> = BTreeSet::new();
    for w in worked.values() {
        unique.extend(w.needles.iter().map(|n| (n.kind, n.bytes.as_slice())));
    }
    if unique.len() <= MAX_NEEDLES {
        return None;
    }
    worked
        .iter()
        .max_by_key(|(p, w)| (w.needles.len(), std::cmp::Reverse(**p)))
        .map(|(p, _)| *p)
}

/// Whether an annotation of the page goes with the regions (its box meets one of them, grown).
fn gone_met(a: &facts::AnnotFacts, zones: &[[f32; 4]]) -> bool {
    a.rect
        .is_some_and(|r| zones.iter().any(|z| marks::meets(r, *z)))
}

/// Why the work on the copy starts again (see [`objects_on`]).
#[derive(Debug)]
enum Retry {
    /// The page is refused, for this reason.
    Refuse(u32, Refusal),
    /// These runs of text and pictures did not pass a check of the partial redaction: the runs are
    /// split more finely the next time, the pictures go whole.
    Split(Finer),
}

/// What the next round of the work on the copy takes more of (see [`Retry::Split`]): runs of text
/// and pictures, each by its page and its place among the objects of the page.
#[derive(Debug, Default)]
struct Finer {
    runs: Vec<(u32, u32)>,
    pictures: Vec<(u32, u32)>,
}

impl Finer {
    fn runs(runs: Vec<(u32, u32)>) -> Finer {
        Finer {
            runs,
            pictures: Vec::new(),
        }
    }
}

/// The pages worked on, or why the work starts again (see [`objects_on`]).
type PageWork = Result<BTreeMap<u32, Worked>, Retry>;

/// After this many rounds of splitting more finely, a page that asks for one more has no run of
/// text split and no picture changed in part any more (everything its regions meet goes whole): the
/// rounds come to an end however many runs and pictures a page has.
const MAX_SPLIT_ROUNDS: usize = 6;

/// How finely the runs of text are split, and which pictures go whole, as the rounds of the work
/// on the copy found it.
#[derive(Debug, Default)]
struct Split {
    levels: partial_text::Levels,
    /// Pictures (page, place among the objects of the page) that go whole although only partial
    /// regions meet them: what was left of them did not pass a check.
    whole_pictures: BTreeSet<(u32, u32)>,
    /// Pages none of whose runs is split, and none of whose pictures is changed in part, any more.
    whole_pages: BTreeSet<u32>,
    rounds: usize,
}

impl Split {
    /// Splits the runs of `finer` more finely and takes its pictures whole (see [`Retry::Split`]).
    fn again(&mut self, finer: &Finer) -> Result<(), Failure> {
        let Finer { runs, pictures } = finer;
        if runs.is_empty() && pictures.is_empty() {
            return Err(refused(
                "a run of text or a picture failed its check and could not be named",
            ));
        }
        self.rounds += 1;
        if self.rounds > MAX_SPLIT_ROUNDS {
            let pages: BTreeSet<u32> = runs.iter().chain(pictures).map(|(p, _)| *p).collect();
            for page in pages {
                if !self.whole_pages.insert(page) {
                    return Err(refused(
                        "a page whose text is no longer split was split again",
                    ));
                }
            }
            return Ok(());
        }
        for &(page, index) in runs {
            let level = self
                .levels
                .entry((page, index))
                .or_insert(partial_text::Level::Runs);
            if *level == partial_text::Level::Whole {
                return Err(refused("a run of text taken whole was split again"));
            }
            *level = level.next();
        }
        for picture in pictures {
            if !self.whole_pictures.insert(*picture) {
                return Err(refused("a picture taken whole was changed in part again"));
            }
        }
        Ok(())
    }
}

/// What one page gave up.
#[derive(Debug, Default)]
struct Worked {
    items: Vec<PlanItem>,
    needles: Vec<Needle>,
    /// What ties what went to the structure tree (see [`objects::Found`]).
    mcids: Vec<i64>,
    form_marks: bool,
    /// See [`objects::Found::described`].
    described: bool,
}

/// Takes the objects the regions meet off every marked page that is not refused, and draws the
/// boxes (see the module). `Ok(Err((page, why)))` names a page that is to be refused: PDFium did
/// not write it back as it was (the copy is spoiled), or what is on it could not be read or placed.
/// The work starts again on a fresh copy without that page.
#[allow(clippy::too_many_arguments)]
fn objects_on(
    copy: &PdfDocument<'_>,
    by_page: &BTreeMap<u32, Vec<Mark>>,
    refusals: &BTreeMap<u32, Refusal>,
    fill: [u8; 3],
    images: &HashMap<[u8; 32], facts::ImageFacts>,
    unboxed: &BTreeSet<u32>,
    regions: &mut BTreeMap<u32, Vec<[f32; 4]>>,
    codes: &BTreeMap<u32, partial_text::PageCodes>,
    split: &Split,
    progress: &mut dyn FnMut(u32),
) -> Result<PageWork, Failure> {
    let mut out = BTreeMap::new();
    regions.clear();
    for (done, (&p, ms)) in by_page.iter().enumerate() {
        progress(done as u32 + 1);
        let refuse = |why: Refusal| -> Result<PageWork, Failure> { Ok(Err(Retry::Refuse(p, why))) };
        // A page that cannot be placed has no regions: it is refused, and cannot be made flat
        // either (there would be nothing to burn in).
        let unplaced = !refusals.contains_key(&p);
        let raw = match RawPage::load(copy, p) {
            Ok(raw) => raw,
            Err(_) if unplaced => return refuse(Refusal::Unreadable),
            Err(_) => continue,
        };
        // Each mark in user space, and whether it is of kind partial (on a page whose runs of text
        // are still split).
        let soft = !split.whole_pages.contains(&p);
        let Some(placed) = ms
            .iter()
            .map(|m| {
                marks::user_rect(&raw.frame, m).map(|r| (r, soft && m.kind == MarkKind::Partial))
            })
            .collect::<Option<Vec<([f32; 4], bool)>>>()
        else {
            if unplaced {
                return refuse(Refusal::Unreadable);
            }
            continue;
        };
        // Regions that overlap become one: the box of one would otherwise lie across the other. A
        // joined region is of kind partial only when all of its marks are.
        let kinds = marks::merged_kinds(placed);
        let rs: Vec<[f32; 4]> = kinds.iter().map(|(r, _)| *r).collect();
        let partial_of: Vec<bool> = kinds.iter().map(|(_, k)| *k).collect();
        // What a reader shows of each region: the part on the page (its crop box within its media
        // box). The boxes, the regions of the check and a flatten's burn are those parts; the
        // objects a region meets go whole wherever they are, also off the page. A page whose box
        // readers show each their own way has no place for a region: it is refused, and cannot be
        // made flat either.
        let Some(page_box) = marks::page_box(raw.b, raw.page).filter(|_| !unboxed.contains(&p))
        else {
            if unplaced {
                return refuse(Refusal::Unreadable);
            }
            continue;
        };
        let shown_kinds: Vec<([f32; 4], bool)> = kinds
            .iter()
            .filter_map(|(r, k)| marks::on_page(*r, page_box).map(|c| (c, *k)))
            .collect();
        let shown: Vec<[f32; 4]> = shown_kinds.iter().map(|(r, _)| *r).collect();
        regions.insert(p, shown.clone());
        if refusals.contains_key(&p) {
            continue;
        }
        // A region too small to look under: the x-ray leaves out [`XRAY_EDGE`] and a pixel at each
        // side, and draws at most [`tiles::FINE_MAX`] pixels a point; less than
        // [`tiles::MIN_SIDE`] pixels left across or up, and there is nothing to look at.
        if shown.iter().any(|r| too_small(*r)) {
            return refuse(Refusal::TooSmall);
        }
        let partial = objects::Partial {
            kinds: &partial_of,
            codes: codes.get(&p),
            levels: &split.levels,
        };
        let mut found = objects::find(&raw, p, &rs, Some(&partial));
        // The masks of every picture that goes, whole or in part, are needles too: a mask the
        // file keeps for another picture still holds the shape of this one under the region.
        for h in std::mem::take(&mut found.image_hashes) {
            for m in images
                .get(&h)
                .map(|f| f.masks.as_slice())
                .unwrap_or_default()
            {
                let n = Needle {
                    kind: NeedleKind::ImageSha256,
                    bytes: m.to_vec(),
                };
                if !found.needles.contains(&n) {
                    found.needles.push(n);
                }
            }
        }
        // The images of the page that only partial regions meet keep what lies outside them,
        // unless what was left of them failed a check before.
        let mut works = if found.unreadable {
            Vec::new()
        } else {
            let whole = |i: u32| split.whole_pictures.contains(&(p, i));
            partial_images(
                &raw,
                copy,
                &mut found,
                &kinds,
                &shown_kinds,
                fill,
                images,
                &whole,
            )
        };
        drop(raw);
        if found.unreadable {
            return refuse(Refusal::Unreadable);
        }
        // More characters than the verifier places on a page: a check could not vouch for it.
        if found.chars > MAX_REDACT_CHARS {
            return refuse(Refusal::TooManyGlyphs);
        }
        // Text a region takes from scattered pieces: other readers may join what stays otherwise.
        if found.scattered {
            return refuse(Refusal::ScatteredText);
        }
        // The runs of text split on this page, to split more finely when they fail a check.
        let all_runs = || -> PageWork {
            Err(Retry::Split(Finer::runs(
                found.rebuild.iter().map(|r| (p, r.index)).collect(),
            )))
        };
        // The pictures of this page that keep a part.
        let pictures: Vec<(u32, u32)> = works
            .iter()
            .filter_map(|w| match w {
                pixels::Work::Partial { index, .. } => Some((p, *index)),
                pixels::Work::Whole => None,
            })
            .collect();
        // A check of the page that fails once runs of it are split or pictures of it keep a part:
        // those runs are split more finely, and in the end taken whole, and those pictures go
        // whole, before the page is refused (a page is refused only when the objects it would lose
        // whole fail too).
        let give_up = |why: Refusal| -> Result<PageWork, Failure> {
            if found.rebuild.is_empty() && pictures.is_empty() {
                refuse(why)
            } else {
                Ok(Err(Retry::Split(Finer {
                    runs: found.rebuild.iter().map(|r| (p, r.index)).collect(),
                    pictures: pictures.clone(),
                })))
            }
        };
        let scope = Scope::everything(Pages::These(vec![p]));
        let describe = |d: &PdfDocument<'_>| changecheck::snapshot(d, &scope).ok();
        // The content of the page alone is drawn: drawing its annotations would make PDFium write
        // an appearance for each that has none into the copy, and so into the result.
        let Ok(look) = guard::look_content(copy, p) else {
            return refuse(Refusal::Collateral);
        };
        let Some(before) = describe(copy) else {
            return refuse(Refusal::Collateral);
        };
        // The objects go, and the images that keep a part are replaced by what they keep. The parts
        // of the runs of text that are split are made first: a new object holds the font of its
        // run, which goes with the run.
        let mut made = None;
        if !found.remove.is_empty() || !works.is_empty() {
            let raw = RawPage::load(copy, p)?;
            if !found.rebuild.is_empty() {
                let Some(document) = crate::annots::raw_document(copy) else {
                    return Err(refused("the document cannot be reached"));
                };
                match partial_text::make(&raw, document, &found.rebuild) {
                    Ok(m) => made = Some(m),
                    Err(runs) => {
                        return Ok(Err(Retry::Split(Finer::runs(
                            runs.into_iter().map(|i| (p, i)).collect(),
                        ))))
                    }
                }
            }
            let changed = if works.is_empty() {
                objects::remove(&raw, &found.remove)
            } else {
                pixels::change(&raw, &found.remove, &mut works)
            };
            if changed.is_err() {
                return give_up(Refusal::Collateral);
            }
        }
        let Some(after) = describe(copy) else {
            return give_up(Refusal::Collateral);
        };
        let gone: BTreeSet<Item> = found
            .remove
            .iter()
            .map(|&index| Item::Object { page: p, index })
            .collect();
        let mut expect = vec![Expect::Removed(gone)];
        for w in &works {
            if let pixels::Work::Partial { index, pieces, .. } = w {
                expect.push(Expect::Split {
                    item: Item::Object {
                        page: p,
                        index: *index,
                    },
                    into: *pieces as u32,
                });
            }
        }
        if !changecheck::diff(&before, &after, &Expect::All(expect)).is_empty() {
            return give_up(Refusal::Collateral);
        }
        // Each place of the page before the change, and how many objects stand in it after: none
        // for an object that goes, the new ones for an image that keeps a part.
        let mut moved: Vec<(u32, usize)> = found.remove.iter().map(|&i| (i, 0)).collect();
        moved.extend(works.iter().filter_map(|w| match w {
            pixels::Work::Partial { index, pieces, .. } => Some((*index, *pieces)),
            pixels::Work::Whole => None,
        }));
        // What stays of the runs that are split comes back where each run was: taking the new
        // objects out again must give the page as it was without the runs.
        let mut placed: Vec<(u32, Vec<u32>)> = Vec::new();
        let mut parted = None;
        if let Some(mut m) = made {
            {
                let raw = RawPage::load(copy, p)?;
                match partial_text::insert(&raw, &mut m, &moved) {
                    Ok(at) => placed = at,
                    Err(_) => return Ok(all_runs()),
                }
            }
            drop(m);
            let Some(now) = describe(copy) else {
                return Ok(all_runs());
            };
            let new: BTreeSet<Item> = placed
                .iter()
                .flat_map(|(_, at)| at.iter().map(|&index| Item::Object { page: p, index }))
                .collect();
            if !changecheck::diff(&now, &after, &Expect::Removed(new)).is_empty() {
                return Ok(all_runs());
            }
            parted = Some(now);
        }
        let after = parted.unwrap_or(after);
        // The places of the blanked images now, after the parts of the runs came back: a run in
        // front of one stands there as its parts.
        for (index, at) in &placed {
            if let Some(m) = moved.iter_mut().find(|m| m.0 == *index) {
                m.1 = at.len();
            }
        }
        let blanked: Vec<u32> = works
            .iter()
            .filter_map(|w| match w {
                pixels::Work::Partial {
                    index,
                    blanked: true,
                    ..
                } => Some(pixels::place_after(*index, &moved)),
                _ => None,
            })
            .collect();
        // The x-ray: with the objects that meet the regions gone and before the boxes come, the
        // page must show nothing inside a region. What it still draws there belongs to an object
        // whose bounds do not hold what it draws (a Type 3 glyph that paints outside the box it
        // declares, say), which no test by bounds finds; a box would only cover it. The parts of
        // the runs that are split are drawn too: none of their glyphs may reach a region (the
        // stroke of a kept glyph may; then the runs go whole in the end, see `give_up`). A blanked
        // image is set aside: under the regions it holds the fill colour and nothing else, which
        // the check of its samples holds it to.
        if !nothing_drawn_inside(copy, p, &shown, &blanked)? {
            return give_up(Refusal::InkUnderMark);
        }
        // The boxes come. The parts of the runs that are split are written again with them: PDFium
        // keeps the resources (a font, a graphics state) of the objects it writes, and would drop
        // those of new objects it does not write again.
        {
            let raw = RawPage::load(copy, p)?;
            partial_text::touch(&raw, &placed);
            if objects::boxes(&raw, &shown, fill).is_err() {
                return give_up(Refusal::Collateral);
            }
        }
        let Some(boxed) = describe(copy) else {
            return give_up(Refusal::Collateral);
        };
        let added = Expect::Added {
            page: p,
            objects: shown.len() as u32,
            annots: 0,
        };
        if !changecheck::diff(&after, &boxed, &added).is_empty() {
            return give_up(Refusal::Collateral);
        }
        // Nothing looks different outside the regions and what went (of a run that is split, only
        // its glyphs that go; of a picture that keeps a part, only its samples that go, and a pixel
        // and a half along the edges of the pieces of a cut one): a run whose parts look different
        // is split more finely, a picture whose rest looks different goes whole.
        let frame = RawPage::load(copy, p)?.frame;
        let mut skips: Vec<[f32; 4]> = shown.iter().map(|r| frame.drawn_rect(*r)).collect();
        skips.extend(found.items.iter().map(|i| i.rect));
        let mut seams: Vec<[f32; 4]> = Vec::new();
        let mut shifted: Vec<[f32; 4]> = Vec::new();
        for w in &works {
            if let pixels::Work::Partial {
                gone,
                seams: s,
                bounds,
                blanked,
                ..
            } = w
            {
                skips.push(frame.drawn_rect(*gone));
                if !*blanked {
                    shifted.push(frame.drawn_rect(*bounds));
                }
                for l in s {
                    let a = frame.drawn(l[0], l[1]);
                    let b = frame.drawn(l[2], l[3]);
                    seams.push([a[0] as f32, a[1] as f32, b[0] as f32, b[1] as f32]);
                }
            }
        }
        let Ok(now) = guard::look_content(copy, p) else {
            return give_up(Refusal::Collateral);
        };
        let differ = |skips: &[[f32; 4]]| {
            guard::differing_outside_lines(&look, &now, skips, &seams, pixels::SEAM_REACH, &shifted)
        };
        let differing = differ(&skips);
        if differing != 0 {
            // The runs and the pictures whose own bounds hold some of the difference.
            let explains = |b: [f32; 4]| {
                let mut more = skips.clone();
                more.push(frame.drawn_rect(b));
                differ(&more) < differing
            };
            let finer = Finer {
                runs: found
                    .rebuild
                    .iter()
                    .filter(|r| explains(r.bounds))
                    .map(|r| (p, r.index))
                    .collect(),
                pictures: works
                    .iter()
                    .filter_map(|w| match w {
                        pixels::Work::Partial { index, bounds, .. } if explains(*bounds) => {
                            Some((p, *index))
                        }
                        _ => None,
                    })
                    .collect(),
            };
            if !finer.runs.is_empty() || !finer.pictures.is_empty() {
                return Ok(Err(Retry::Split(finer)));
            }
            return give_up(Refusal::Collateral);
        }
        // The parts read back from the page as PDFium wrote it: the same characters, each glyph
        // where it was.
        if !placed.is_empty() {
            let raw = RawPage::load(copy, p)?;
            let bad = partial_text::read_back(&raw, &found.rebuild, &placed);
            if !bad.is_empty() {
                return Ok(Err(Retry::Split(Finer::runs(
                    bad.into_iter().map(|i| (p, i)).collect(),
                ))));
            }
        }
        out.insert(
            p,
            Worked {
                items: found.items,
                needles: found.needles,
                mcids: found.mcids,
                form_marks: found.form_marks,
                described: found.described,
            },
        );
    }
    Ok(Ok(out))
}

/// Sorts out the images of the page that partial regions meet and whole-object regions do not
/// (see [`pixels`]): those that keep a part leave `found.remove`, their item is one of
/// [`ItemKind::Pixels`] with the box of what they lose, and their work is given back; the others
/// stay in `found.remove` and go whole, and so do those `taken_whole` names (by their place: what was left of them failed a check before). An
/// image is one of the page (not of a form), so its place is its own. `kinds` are the regions
/// whole, `shown` their parts on the page, each with whether it is partial.
#[allow(clippy::too_many_arguments)]
fn partial_images<'b>(
    raw: &RawPage<'b>,
    copy: &PdfDocument<'_>,
    found: &mut objects::Found,
    kinds: &[([f32; 4], bool)],
    shown: &[([f32; 4], bool)],
    fill: [u8; 3],
    images: &HashMap<[u8; 32], facts::ImageFacts>,
    taken_whole: &dyn Fn(u32) -> bool,
) -> Vec<pixels::Work<'b>> {
    let partial: Vec<[f32; 4]> = shown.iter().filter(|(_, k)| *k).map(|(r, _)| *r).collect();
    if partial.is_empty() {
        return Vec::new();
    }
    let Some(doc) = crate::annots::raw_document(copy) else {
        return Vec::new();
    };
    let whole: Vec<[f32; 4]> = kinds
        .iter()
        .filter(|(_, k)| !*k)
        .map(|(r, _)| marks::grown(*r, marks::GROW))
        .collect();
    let mut works = Vec::new();
    let candidates: Vec<u32> = found.remove.iter().copied().collect();
    for index in candidates {
        let Some(o) = raw.object(index) else {
            continue;
        };
        if objects::kind(raw, o) != objects::OBJ_IMAGE || taken_whole(index) {
            continue;
        }
        let Some(b) = objects::bounds(raw, o) else {
            continue;
        };
        if whole.iter().any(|z| marks::meets(b, *z)) {
            continue;
        }
        let facts = objects::image_hash(raw, o).and_then(|h| images.get(&h));
        let work = pixels::work(raw, doc, index, &partial, fill, facts);
        if let pixels::Work::Partial { gone, .. } = &work {
            found.remove.remove(&index);
            if let Some(k) = found.item_places.iter().position(|i| *i == index) {
                found.items[k].kind = ItemKind::Pixels;
                found.items[k].rect = raw.frame.drawn_rect(*gone);
            }
            works.push(work);
        }
    }
    works
}

/// Test builds only: on this thread, every Type 3 glyph is trusted (the rule that refuses pages
/// drawing with glyphs that paint outside their boxes is off), so that a test reaches the x-ray.
#[cfg(debug_assertions)]
pub use crate::scrub::type3::trust_type3_for_tests;

/// Test builds only: the next plan that makes a page flat expects an image of another size there,
/// as if the rewrite had spoiled it (see [`spoil_next_flat_for_tests`]).
#[cfg(debug_assertions)]
static SPOIL_FLAT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Test builds only: the check of the pages a plan makes flat (`flatten::check_flat`) is to find
/// the next one spoiled.
#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn spoil_next_flat_for_tests() {
    SPOIL_FLAT.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// How far inside a region the x-ray looks (the verifier leaves out half a point too).
pub(crate) const XRAY_EDGE: f32 = 0.5;

/// Whether the page `p` of `copy`, drawn without its annotations and with every object it still
/// has made to draw opaque black ink ([`tiles::neutralise`]: white, transparent, blended or
/// invisible ink counts), shows only white inside each region less [`XRAY_EDGE`] and one pixel, at
/// full resolution ([`tiles::unlike`]; see [`objects_on`]). The page is loaded afresh and changed
/// in memory only: it is never written from that handle, and the next load reads the page as it
/// was. A page that cannot be drawn, a region too big to draw, and a region with too few pixels
/// left to check even when drawn finer (nothing inside it once [`XRAY_EDGE`] is left out, or less
/// than [`tiles::MIN_SIDE`] pixels across or up at [`tiles::FINE_MAX`]) show something: the x-ray
/// never passes a region for having nothing to look at.
fn nothing_drawn_inside(
    copy: &PdfDocument<'_>,
    p: u32,
    regions: &[[f32; 4]],
    aside: &[u32],
) -> Result<bool, Failure> {
    let raw = RawPage::load(copy, p)?;
    // The objects set aside are not drawn (in memory only: the page is not written from here).
    for &i in aside {
        let Some(o) = raw.object(i) else {
            return Ok(false);
        };
        // SAFETY: the object belongs to the loaded page.
        if !raw
            .b
            .is_true(unsafe { raw.b.FPDFPageObj_SetIsActive(o, 0) })
        {
            return Ok(false);
        }
    }
    if !tiles::neutralise(raw.b, raw.page) {
        return Ok(false);
    }
    let inner: Vec<[f32; 4]> = regions
        .iter()
        .map(|r| marks::grown(*r, -XRAY_EDGE))
        .collect();
    // A region with nothing left inside it to look at is not passed: it cannot be checked.
    if inner.iter().any(|i| !(i[0] < i[2] && i[1] < i[3])) {
        return Ok(false);
    }
    let boxes: Vec<([f32; 4], [u8; 3])> = inner.into_iter().map(|i| (i, [255; 3])).collect();
    Ok(tiles::unlike(raw.b, raw.page, &boxes, 1, guard::TOLERANCE)
        .into_iter()
        .all(|n| n == Some(0)))
}

/// Whether the x-ray has too few pixels inside the region `r` to look at, however finely it draws
/// (see [`nothing_drawn_inside`]).
fn too_small(r: [f32; 4]) -> bool {
    let least = (tiles::MIN_SIDE as f32 + 2.0) / tiles::FINE_MAX;
    let inner = marks::grown(r, -XRAY_EDGE);
    !(inner[2] - inner[0] >= least && inner[3] - inner[1] >= least)
}

/// The images of the pages to make flat, with the regions burned in.
fn flat_images(
    copy: &PdfDocument<'_>,
    pages: &[u32],
    regions: &[CheckRegion],
    size: usize,
) -> Result<Vec<FlatPage>, Failure> {
    if pages.is_empty() {
        return Ok(Vec::new());
    }
    let spec = FlattenSpec {
        pages: pages.to_vec(),
        dpi: FLATTEN_DEFAULT_DPI,
        gray: false,
        burn: regions
            .iter()
            .filter(|r| pages.contains(&r.page))
            .copied()
            .collect(),
        into_new: false,
        drop_shared: false,
    };
    let plans = pages
        .iter()
        .map(|&p| flatten::plan(copy, p, &spec))
        .collect::<Result<Vec<_>, Failure>>()?;
    let sizes: Vec<(u32, u32)> = plans.iter().map(|p| (p.w, p.h)).collect();
    if flatten::memory(&sizes, false, size as u64) > flatten::FLATTEN_MEMORY {
        return Err((
            ErrorCode::FlattenTooLarge,
            "the pages to make flat do not fit in the memory a redaction may take".to_string(),
        ));
    }
    plans
        .iter()
        .map(|p| flatten::draw(copy, p, &spec, &spec.burn).map(|d| d.flat))
        .collect()
}

/// `Redact(Plan)`: works out the plan on the document as a save writes it, keeps it for `Apply`,
/// and answers with it.
pub(crate) fn plan(
    engine: &mut Engine,
    pdfium: &'static Pdfium,
    doc: u32,
    spec: PlanSpec,
    progress: &mut dyn FnMut(u32),
) -> Result<ResponseBody, Failure> {
    engine.redact_plans.remove(&doc);
    let document = engine.document(doc)?;
    if spec
        .marks
        .iter()
        .any(|m| m.page >= document.pages().len() as u32)
    {
        return Err((
            ErrorCode::PageOutOfRange,
            "a marked page does not exist".to_string(),
        ));
    }
    if save::security_revision(document) != 0 {
        return Err((
            ErrorCode::ScrubEncrypted,
            "the document is encrypted, so nothing can be redacted in it; make a flat copy instead"
                .to_string(),
        ));
    }
    pages::content_writable(document, ErrorCode::RedactRefused)?;
    engine.check_source(progress)?;
    let password = engine.passwords.get(&doc).map(|s| s.0.as_str());
    let bytes = save::serialise_clean(pdfium, document, password, progress)?;
    engine.check_source(progress)?;
    let set = engine.scrubs.get(&doc).copied().unwrap_or_default();
    let mut outcome = dry_run(pdfium, &bytes, &spec, set, progress)?;
    drop(bytes);
    engine.redact_ids = engine.redact_ids.wrapping_add(1).max(1);
    let id = (u64::from(doc) << 32) | u64::from(engine.redact_ids);
    outcome.plan.id = id;
    if let Some(result) = outcome.result {
        engine.redact_plans.insert(
            doc,
            Stored {
                id,
                changes: engine.changes,
                result,
                scrub: outcome.scrub,
                applied: outcome.applied,
            },
        );
    }
    Ok(ResponseBody::Redact(RedactResponse::Planned(Box::new(
        outcome.plan,
    ))))
}

/// `Redact(Apply)`: puts the result of the plan `id` in place of the document (see the module).
pub(crate) fn apply(
    engine: &mut Engine,
    pdfium: &'static Pdfium,
    doc: u32,
    id: u64,
    progress: &mut dyn FnMut(u32),
) -> Result<ResponseBody, Failure> {
    engine.document(doc)?;
    let stale = || {
        (
            ErrorCode::RedactStale,
            "the document changed since the redaction was planned, or the plan is not the last one; plan it again"
                .to_string(),
        )
    };
    let Some(stored) = engine.redact_plans.remove(&doc) else {
        return Err(stale());
    };
    if stored.id != id || stored.changes != engine.changes {
        return Err(stale());
    }
    engine.check_source(progress)?;
    engine.changes = engine.changes.wrapping_add(1);
    pages::replace_document(engine, pdfium, doc, None, stored.result)?;
    engine.tools.entry(doc).or_default().forget_snapshots();
    engine.annots.remove(&doc);
    engine.author_bytes.remove(&doc);
    engine.fill_snapshots.remove(&doc);
    engine.edit_uploads.remove(&doc);
    engine.scrubs.insert(doc, stored.scrub);
    Ok(ResponseBody::Redact(RedactResponse::Applied(
        stored.applied,
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(flattened: &[u32], applies: bool) -> RedactPlan {
        RedactPlan {
            id: 0,
            items: Vec::new(),
            flattened: flattened.to_vec(),
            refusals: if applies {
                Vec::new()
            } else {
                vec![PageRefusal {
                    page: 0,
                    why: Refusal::Collateral,
                }]
            },
            also_on: Vec::new(),
            also_marks: Vec::new(),
            structure: false,
            verdict: Verdict::Clean,
            spec: CheckSpec {
                scrub: ScrubSet::default(),
                needles: Vec::new(),
                regions: Vec::new(),
            },
        }
    }

    #[test]
    fn a_picture_goes_whole_once_and_a_page_past_the_rounds_has_nothing_split() {
        let finer = |runs: Vec<(u32, u32)>, pictures: Vec<(u32, u32)>| Finer { runs, pictures };
        let mut s = Split::default();
        s.again(&finer(vec![(0, 3)], vec![(0, 5)])).unwrap();
        assert!(s.whole_pictures.contains(&(0, 5)));
        assert_eq!(s.levels[&(0, 3)], partial_text::Level::Words);
        // The same picture once more, or nothing named: the work cannot go on.
        assert!(s.again(&finer(Vec::new(), vec![(0, 5)])).is_err());
        assert!(s.again(&Finer::default()).is_err());
        // Six rounds take pictures whole one by one; the seventh makes its page whole instead,
        // and a page that is whole already cannot be named again.
        let mut t = Split::default();
        for i in 0..MAX_SPLIT_ROUNDS as u32 {
            t.again(&finer(Vec::new(), vec![(1, i)])).unwrap();
            assert!(t.whole_pages.is_empty(), "round {i}");
        }
        t.again(&finer(Vec::new(), vec![(1, 99)])).unwrap();
        assert!(t.whole_pages.contains(&1));
        assert!(!t.whole_pictures.contains(&(1, 99)));
        assert!(t.again(&finer(Vec::new(), vec![(1, 100)])).is_err());
    }

    #[test]
    fn a_region_of_about_a_point_or_less_across_is_too_small_to_look_under() {
        // The x-ray leaves out half a point at each side, and a pixel of 1/64 point inside that.
        let least = 1.0 + 6.0 / 64.0;
        assert!(too_small([0.0, 0.0, 0.3, 0.3]));
        assert!(too_small([0.0, 0.0, 40.0, 0.3]));
        assert!(too_small([0.0, 0.0, 40.0, 1.0]));
        assert!(too_small([0.0, 0.0, least - 0.01, 40.0]));
        assert!(!too_small([0.0, 0.0, least + 0.01, 40.0]));
        assert!(!too_small([10.0, 10.0, 50.0, 50.0]));
    }

    #[test]
    fn whole_objects_are_taken_when_the_split_fails_or_makes_more_pages_flat() {
        let whole = plan(&[], true);
        // The split plan failed, or does not apply.
        assert!(better(&whole, None));
        assert!(better(&whole, Some(&plan(&[], false))));
        // It applies with no page flat: it stays.
        assert!(!better(&whole, Some(&plan(&[], true))));
        // It makes a page flat that whole objects do not.
        assert!(better(&whole, Some(&plan(&[2], true))));
        assert!(better(&plan(&[2], true), Some(&plan(&[1, 2], true))));
        // Whole objects make as many pages flat, or another one.
        assert!(!better(&plan(&[2], true), Some(&plan(&[2], true))));
        assert!(!better(&plan(&[3], true), Some(&plan(&[1, 2], true))));
    }
}
