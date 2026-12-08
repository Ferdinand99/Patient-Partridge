//! Redaction of whole objects (`Redact(Plan)` and `Redact(Apply)`).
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
//!    work starts again on a fresh copy without it.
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
pub mod reused;

use std::collections::{BTreeMap, BTreeSet};

use partridge_protocol::{
    Applied, CheckRegion, CheckSpec, ErrorCode, FlattenSpec, ItemKind, Needle, NeedleKind,
    PageRefusal, PlanItem, PlanSpec, RedactPlan, RedactResponse, Refusal, ResponseBody, ScrubSet,
    Unchecked, Verdict, FLATTEN_DEFAULT_DPI, MAX_NEEDLES, MAX_PLAN_ITEMS, MAX_REDACT_ANNOTS,
};
use pdfium_render::prelude::*;

use crate::changecheck::{self, Expect, Item, Pages, Scope};
use crate::edit::guard;
use crate::edit::image::RawPage;
use crate::scrub::facts::{self, Facts};
use crate::scrub::{self, FlatPage, Redaction, ScrubError};
use crate::{flatten, pages, save, selfcheck, Engine, Failure};

pub(crate) fn refused(message: &str) -> Failure {
    (ErrorCode::RedactRefused, message.to_string())
}

/// A plan kept for `Apply`: its id, its result and what it did.
pub(crate) struct Stored {
    id: u64,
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
pub fn dry_run(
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
    let mut by_page: BTreeMap<u32, Vec<&partridge_protocol::Mark>> = BTreeMap::new();
    for m in &spec.marks {
        by_page.entry(m.page).or_default().push(m);
    }
    let marked: Vec<u32> = by_page.keys().copied().collect();
    let unreadable = |e: ScrubError| -> Failure {
        match e {
            ScrubError::Unreadable(_) => (
                ErrorCode::ScrubUnreadable,
                "a part of the document could not be read, so nothing is redacted".to_string(),
            ),
            e => e.into_failure(),
        }
    };
    let f: Facts = facts::facts(bytes, &marked, MAX_REDACT_ANNOTS).map_err(unreadable)?;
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
        } else if *count > MAX_REDACT_ANNOTS {
            Some(Refusal::TooManyAnnotations)
        } else if annots.iter().any(|a| a.number == 0 || a.rect.is_none()) {
            Some(Refusal::Unreadable)
        } else {
            None
        };
        if let Some(why) = why {
            refusals.insert(p, why);
        }
    }
    // Objects, on a copy; again on a fresh copy when a page has to be left out.
    let mut regions: BTreeMap<u32, Vec<[f32; 4]>> = BTreeMap::new();
    let (copy, worked) = loop {
        let copy = pdfium
            .load_pdf_from_byte_slice(bytes, None)
            .map_err(|_| refused("the document could not be read again"))?;
        if copy.pages().len() as usize != f.pages {
            return Err(refused(
                "the page tree does not hold the pages PDFium counts",
            ));
        }
        match objects_on(
            &copy,
            &by_page,
            &refusals,
            spec.fill,
            &mut regions,
            progress,
        )? {
            Ok(worked) => break (copy, worked),
            // Each round refuses one more page, so the rounds come to an end; a page that is refused
            // already is never named again.
            Err((page, why)) => {
                if refusals.insert(page, why).is_some() {
                    return Err(refused("a refused page was worked on again"));
                }
            }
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
            if !zones.iter().any(|z| marks::meets(rect, *z)) {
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
            page_needles.extend(
                a.texts
                    .iter()
                    .map(|t| Needle::text(NeedleKind::Annotation, t.trim())),
            );
            if let Some(w) = &a.widget {
                page_needles.extend(
                    w.values
                        .iter()
                        .map(|t| Needle::text(NeedleKind::Field, t.trim())),
                );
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
                if let Some(page_needle) = a.texts.first() {
                    page_needles.push(Needle::text(NeedleKind::Annotation, page_needle.trim()));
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
    needles.retain(|n| n.is_valid());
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
                tree.holds(&texts, &page_marks, form_marks, &redaction.drop)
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
        flatten::check_flat(pdfium, &out, &flats)?;
    }
    // What placements the regions did not meet still show (a form or an image drawn elsewhere
    // too, the same text): named, and no needle of the whole file.
    {
        let doc = pdfium
            .load_pdf_from_byte_slice(&out, None)
            .map_err(|_| refused("the result could not be read back"))?;
        let (shown, pages) = reused::shown(&doc, &plan.spec.needles);
        plan.also_on = pages;
        let mut k = 0;
        plan.spec.needles.retain(|_| {
            k += 1;
            !shown[k - 1]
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

/// Whether an annotation of the page goes with the regions (its box meets one of them, grown).
fn gone_met(a: &facts::AnnotFacts, zones: &[[f32; 4]]) -> bool {
    a.rect
        .is_some_and(|r| zones.iter().any(|z| marks::meets(r, *z)))
}

/// The pages worked on, or the page to refuse and why (see [`objects_on`]).
type PageWork = Result<BTreeMap<u32, Worked>, (u32, Refusal)>;

/// What one page gave up.
#[derive(Debug, Default)]
struct Worked {
    items: Vec<PlanItem>,
    needles: Vec<Needle>,
    /// What ties what went to the structure tree (see [`objects::Found`]).
    mcids: Vec<i64>,
    form_marks: bool,
}

/// Takes the objects the regions meet off every marked page that is not refused, and draws the
/// boxes (see the module). `Ok(Err((page, why)))` names a page that is to be refused: PDFium did
/// not write it back as it was (the copy is spoiled), or what is on it could not be read or placed.
/// The work starts again on a fresh copy without that page.
fn objects_on(
    copy: &PdfDocument<'_>,
    by_page: &BTreeMap<u32, Vec<&partridge_protocol::Mark>>,
    refusals: &BTreeMap<u32, Refusal>,
    fill: [u8; 3],
    regions: &mut BTreeMap<u32, Vec<[f32; 4]>>,
    progress: &mut dyn FnMut(u32),
) -> Result<PageWork, Failure> {
    let mut out = BTreeMap::new();
    regions.clear();
    for (done, (&p, ms)) in by_page.iter().enumerate() {
        progress(done as u32 + 1);
        // A page that cannot be placed has no regions: it is refused, and cannot be made flat
        // either (there would be nothing to burn in).
        let unplaced = if refusals.contains_key(&p) {
            None
        } else {
            Some(Err((p, Refusal::Unreadable)))
        };
        let raw = match RawPage::load(copy, p) {
            Ok(raw) => raw,
            Err(_) => match unplaced {
                Some(e) => return Ok(e),
                None => continue,
            },
        };
        let Some(rs) = ms
            .iter()
            .map(|m| marks::user_rect(&raw.frame, m))
            .collect::<Option<Vec<[f32; 4]>>>()
        else {
            match unplaced {
                Some(e) => return Ok(e),
                None => continue,
            }
        };
        // Regions that overlap become one: the box of one would otherwise lie across the other.
        let rs = marks::merged(rs);
        regions.insert(p, rs.clone());
        if refusals.contains_key(&p) {
            continue;
        }
        let found = objects::find(&raw, p, &rs);
        drop(raw);
        if found.unreadable {
            return Ok(Err((p, Refusal::Unreadable)));
        }
        let scope = Scope::everything(Pages::These(vec![p]));
        let describe = |d: &PdfDocument<'_>| changecheck::snapshot(d, &scope).ok();
        // Drawn first: drawing a page may write appearances of its annotations (a widget without
        // one), which the description must already see.
        let Ok(look) = guard::look(copy, p) else {
            return Ok(Err((p, Refusal::Collateral)));
        };
        let Some(before) = describe(copy) else {
            return Ok(Err((p, Refusal::Collateral)));
        };
        // The objects go.
        if !found.remove.is_empty() {
            let raw = RawPage::load(copy, p)?;
            if objects::remove(&raw, &found.remove).is_err() {
                return Ok(Err((p, Refusal::Collateral)));
            }
        }
        let Some(after) = describe(copy) else {
            return Ok(Err((p, Refusal::Collateral)));
        };
        let gone: BTreeSet<Item> = found
            .remove
            .iter()
            .map(|&index| Item::Object { page: p, index })
            .collect();
        if !changecheck::diff(&before, &after, &Expect::Removed(gone)).is_empty() {
            return Ok(Err((p, Refusal::Collateral)));
        }
        // The boxes come.
        {
            let raw = RawPage::load(copy, p)?;
            if objects::boxes(&raw, &rs, fill).is_err() {
                return Ok(Err((p, Refusal::Collateral)));
            }
        }
        let Some(boxed) = describe(copy) else {
            return Ok(Err((p, Refusal::Collateral)));
        };
        let added = Expect::Added {
            page: p,
            objects: rs.len() as u32,
            annots: 0,
        };
        if !changecheck::diff(&after, &boxed, &added).is_empty() {
            return Ok(Err((p, Refusal::Collateral)));
        }
        // Nothing looks different outside the regions and what went.
        let frame = RawPage::load(copy, p)?.frame;
        let mut skips: Vec<[f32; 4]> = rs.iter().map(|r| frame.drawn_rect(*r)).collect();
        skips.extend(found.items.iter().map(|i| i.rect));
        match guard::look(copy, p) {
            Ok(now) if guard::differing_outside(&look, &now, &skips) == 0 => {}
            _ => return Ok(Err((p, Refusal::Collateral))),
        }
        out.insert(
            p,
            Worked {
                items: found.items,
                needles: found.needles,
                mcids: found.mcids,
                form_marks: found.form_marks,
            },
        );
    }
    Ok(Ok(out))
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
    if stored.id != id {
        return Err(stale());
    }
    engine.check_source(progress)?;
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
