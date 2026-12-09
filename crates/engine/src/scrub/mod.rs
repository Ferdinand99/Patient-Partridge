//! Removing hidden data and structure from a document: the scrub ("Fjern skjulte data").
//!
//! [`apply`] is a pure function of the bytes of a file and a [`ScrubSet`]: it reads every object
//! that the document uses, takes the places of the set out of them (see `keys`), and writes the
//! document again in one full rewrite (see `write`): one revision, one classic cross-reference
//! table, nothing that nothing uses, every stream with Flate alone (or its image codec), no
//! comment in content, a trailer of `/Size`, `/Root`, `/Info` and `/ID` only. An update appended
//! to the old bytes would leave what was taken out in the revision before it, so the scrub never
//! appends one.
//!
//! The places of [`ScrubSet::REQUIRED`] are always taken out, whatever the set: a file that keeps
//! them is outside the canonical profile that the self-check and the verifier hold files to
//! (`partridge_pdftext::canon`), so a save of it would be refused anyway. The result is held to
//! that profile before it is given back; a document whose result is outside it (an image codec
//! or an annotation kind that the profile does not have, a structure the engine does not write) is
//! refused whole.
//!
//! It fails closed: anything it cannot read (an object, a stream, its filters, a cross-reference
//! table) refuses the whole scrub, never half of it; an encrypted document is refused (V7).
//!
//! `/OCProperties` is never taken out: that would show what hidden layers hide. [`survey`] and the
//! report of a scrub name the pages that draw in a hidden layer instead, for the person to make
//! them flat.
//!
//! The tags of the structure (marked content in content streams) are taken out by the writer of
//! the content streams, not through PDFium (`FPDFPageObj_RemoveMark` would need PDFium to write
//! every page's content again, which it does with losses); the result is the same: no `BMC`,
//! `BDC` (but those of optional content), `EMC`, `MP` or `DP` with their properties.

mod content;
pub mod facts;
mod gate;
mod keys;
mod read;
pub(crate) mod type3;
mod usage;
mod write;

/// The cleaner of the scrub for a JPEG, which the picture tools use for a JPEG they put in.
pub(crate) use write::clean_jpeg;

#[cfg(test)]
mod tests;

use partridge_protocol::{ErrorCode, MAX_REPORT_PAGES};
pub use partridge_protocol::{ScrubReport, ScrubSet};

/// Why a scrub was refused. Nothing was removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScrubError {
    /// The document is encrypted.
    Encrypted,
    /// A part of it could not be read (for the code and the tests; the person gets plain words).
    Unreadable(&'static str),
    /// The result would be outside the canonical profile: the self-check could not vouch for it.
    /// The ways it is outside (words of the profile, which name structures, never content).
    Unchecked(Vec<String>),
    /// The result would be bigger than a save may be.
    TooLarge,
    /// Pages are made flat, and pages that stay (from 0), or annotations that stay (by their
    /// pages), hold what they drew (see `gate::shared`): the flatten is refused, so that they are
    /// made flat too or taken out, never kept with it.
    Shared {
        pages: Vec<u32>,
        annotation_pages: Vec<u32>,
    },
    /// Pages are made flat, and something that is neither a page nor an annotation that stays (an
    /// outline, a named destination, a node of the form, the catalog) holds what they drew (see
    /// `gate::shared`): it can be neither made flat nor taken out with them, so the flatten is
    /// refused.
    SharedDocument,
}

impl ScrubError {
    /// The error the engine gives for it.
    pub fn into_failure(self) -> crate::Failure {
        match self {
            ScrubError::Encrypted => (
                ErrorCode::ScrubEncrypted,
                "the document is encrypted, so hidden data cannot be removed from it".to_string(),
            ),
            ScrubError::Unreadable(_) => (
                ErrorCode::ScrubUnreadable,
                "a part of the document could not be read, so nothing was removed".to_string(),
            ),
            ScrubError::Unchecked(_) => (
                ErrorCode::ScrubUnchecked,
                "the document holds something that could not be checked after the removal (an image, an annotation or a structure of a kind the check does not read), so nothing was removed"
                    .to_string(),
            ),
            ScrubError::TooLarge => (
                ErrorCode::SaveTooLarge,
                "the document is too big to be written again".to_string(),
            ),
            ScrubError::Shared { .. } => (
                ErrorCode::FlattenFailed,
                "pages that stay draw what the pages to make flat drew, so nothing was changed"
                    .to_string(),
            ),
            ScrubError::SharedDocument => (
                ErrorCode::FlattenSharedDocument,
                "something of the document beside its pages and annotations (a bookmark, a named destination, a form field, a layer) holds what the pages to make flat drew, so it would stay in the file; nothing was changed"
                    .to_string(),
            ),
        }
    }
}

impl ScrubError {
    /// The error of a save of a scrubbed document whose new scrub was refused (a change since the
    /// scrub added something the scrub cannot write in the shape the check reads).
    pub fn into_save_failure(self) -> crate::Failure {
        match self {
            ScrubError::TooLarge => self.into_failure(),
            _ => (
                ErrorCode::SaveFailed,
                "the document could not be written without the hidden data that was removed from it (a change since then added something of a kind the check before saving does not read), so nothing was written"
                    .to_string(),
            ),
        }
    }
}

/// The bytes of a scrubbed file with both parts of its file identifier made anew at random, so that
/// the identifier ties the file to no other (the one the scrub writes comes from the bytes).
///
/// The random bytes come from the system (`getrandom`: `ProcessPrng` on Windows, which the
/// standard library imports already). Not ring's generator: on Windows it imports `bcrypt.dll`,
/// which is not on the system's list of known libraries, and the engine could not start in its
/// AppContainer (see `.cargo/config.toml` and `tests/windows_imports.rs`).
pub fn with_fresh_id(bytes: Vec<u8>) -> Result<Vec<u8>, crate::Failure> {
    let failed = || {
        (
            ErrorCode::SaveFailed,
            "the document could not be given a new file identifier, so nothing was written"
                .to_string(),
        )
    };
    let mut random = [0u8; 32];
    getrandom::fill(&mut random).map_err(|_| failed())?;
    write::fresh_id(bytes, &random).ok_or_else(failed)
}

/// A page to write as an image and nothing else (see `crate::flatten`): its content becomes one
/// image, drawn with `matrix` (from the unit square of the image to the page's default user space),
/// and its annotations, and the form fields only it shows, go.
#[derive(Debug, Clone, PartialEq)]
pub struct FlatPage {
    /// The page, from 0, in the order of the page tree.
    pub index: usize,
    pub width: u32,
    pub height: u32,
    /// One byte a pixel (grey) or three (red, green, blue), rows from the top.
    pub gray: bool,
    /// The samples, compressed with Flate (a zlib stream) as the image is written: a page is
    /// compressed as soon as it is drawn, so that the samples of many pages are never held at once.
    pub data: Vec<u8>,
    pub matrix: [f64; 6],
}

impl FlatPage {
    /// A flat page of the samples `samples` (compressed here).
    pub fn new(
        index: usize,
        width: u32,
        height: u32,
        gray: bool,
        samples: &[u8],
        matrix: [f64; 6],
    ) -> FlatPage {
        let mut e = deflater();
        // Writing to a vector does not fail.
        let _ = std::io::Write::write_all(&mut e, samples);
        FlatPage {
            index,
            width,
            height,
            gray,
            data: e.finish().unwrap_or_default(),
            matrix,
        }
    }

    /// The number of bytes the samples take once inflated.
    pub fn size(&self) -> u64 {
        u64::from(self.width) * u64::from(self.height) * if self.gray { 1 } else { 3 }
    }

    /// Whether `data` is one whole zlib stream of exactly the samples of the image, and nothing
    /// after it (read in steps: the samples are never held at once).
    fn whole(&self) -> bool {
        use std::io::Read;
        let expected = self.size();
        let mut d = flate2::read::ZlibDecoder::new(self.data.as_slice());
        let mut buf = vec![0u8; 64 * 1024];
        let mut total: u64 = 0;
        loop {
            match d.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    total += n as u64;
                    if total > expected {
                        return false;
                    }
                }
                Err(_) => return false,
            }
        }
        total == expected && d.total_in() == self.data.len() as u64
    }
}

/// The compressor of the samples of a flat page (Flate, as every stream the scrub writes).
pub fn deflater() -> flate2::write::ZlibEncoder<Vec<u8>> {
    flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::new(6))
}

/// What went with the pages made flat.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FlatDrops {
    pub links: u32,
    pub annotations: u32,
    pub widgets: u32,
    /// The document had a structure tree, which goes whole when pages are made flat (its
    /// alternative and actual texts may describe them), with `/MarkInfo` (`ScrubSet::STRUCTURE`).
    pub structure: bool,
    /// The annotations of pages that stay that went with the flat pages (they drew what those drew).
    pub shared: u32,
}

/// The document written again without the places of `set` (and of [`ScrubSet::REQUIRED`]).
pub fn apply(bytes: &[u8], set: &ScrubSet) -> Result<Vec<u8>, ScrubError> {
    apply_report(bytes, *set).map(|(out, _)| out)
}

/// [`apply`], and what was taken out.
pub fn apply_report(bytes: &[u8], set: ScrubSet) -> Result<(Vec<u8>, ScrubReport), ScrubError> {
    apply_flat(bytes, set, &[], None, &mut |_| {}).map(|(out, report, _)| (out, report))
}

/// [`apply_report`], with the pages of `flats` written as images (see [`FlatPage`]). The page tree
/// must hold `pages` pages (as PDFium counts them) when it is given: a flat page is named by its
/// place, so the two must agree on the places. `progress` is told now and then (the app ends an
/// engine that says nothing for long).
///
/// Before anything is written, the objects that the flat pages reached in the input (their
/// content, their resources, the annotations that went with them, everything they named) are
/// looked for in what is to be written: one that is written although nothing that stays uses it
/// refuses the whole write (see `gate`), whatever rule of the scrub let it through.
pub fn apply_flat(
    bytes: &[u8],
    set: ScrubSet,
    flats: &[FlatPage],
    pages: Option<usize>,
    progress: &mut dyn FnMut(u32),
) -> Result<(Vec<u8>, ScrubReport, FlatDrops), ScrubError> {
    flat_inner(bytes, set, flats, pages, false, progress, None, None)
}

/// [`apply_flat`]. Anything the flat pages drew (but fonts that are not Type 3) that is still to be
/// written refuses it: held by pages that stay (shown or not) or annotations that stay (hidden or
/// not, listed by a page or not), it is refused naming them ([`ScrubError::Shared`]), unless
/// `drop_shared` takes those annotations out with the flat pages; held by anything else, it is
/// refused plainly ([`ScrubError::SharedDocument`]). See `gate::shared`.
pub fn apply_flat_with(
    bytes: &[u8],
    set: ScrubSet,
    flats: &[FlatPage],
    pages: Option<usize>,
    drop_shared: bool,
    progress: &mut dyn FnMut(u32),
) -> Result<(Vec<u8>, ScrubReport, FlatDrops), ScrubError> {
    flat_inner(bytes, set, flats, pages, drop_shared, progress, None, None)
}

/// What a redaction of whole objects asks of the scrub's rewrite besides the places of its set:
/// the annotations it takes out (with the nodes of the form left with no widget), and the fields
/// and widgets whose value it empties everywhere (by object, in the bytes given). Every owner of
/// resources keeps only what its content uses of them, so that what a removed object drew (an
/// image, a form, a font) goes from the file with it.
#[derive(Debug, Default, Clone)]
pub struct Redaction {
    pub drop: Vec<u32>,
    pub clear: Vec<u32>,
    /// The redaction marks of other programs written in place in a list of annotations (not by
    /// reference) go too: they have no object to name in `drop`.
    pub redact_marks_in_place: bool,
}

/// [`apply_flat_with`] for a redaction (see [`Redaction`]): the pages of `flats` are written as
/// images, the annotations of `redaction` go, the values it names are emptied, and resources are
/// cut to their use on every page.
pub fn apply_redaction(
    bytes: &[u8],
    set: ScrubSet,
    flats: &[FlatPage],
    pages: Option<usize>,
    redaction: &Redaction,
    progress: &mut dyn FnMut(u32),
) -> Result<(Vec<u8>, ScrubReport, FlatDrops), ScrubError> {
    flat_inner(
        bytes,
        set,
        flats,
        pages,
        false,
        progress,
        None,
        Some(redaction),
    )
}

/// What the last check of [`apply_flat`] finds, without refusing: the objects of the input that
/// only the flat pages used and that would be written (empty when the write is sound). For the fuzz
/// target and the tests, which hold the rules of the scrub to that check: what pages that stay
/// share with the flat pages ([`ScrubError::Shared`]) does not refuse it.
pub fn flat_leftovers(
    bytes: &[u8],
    set: ScrubSet,
    flats: &[FlatPage],
    pages: Option<usize>,
) -> Result<Vec<u32>, ScrubError> {
    let mut found = Vec::new();
    flat_inner(
        bytes,
        set,
        flats,
        pages,
        false,
        &mut |_| {},
        Some(&mut found),
        None,
    )?;
    Ok(found)
}

#[allow(clippy::too_many_arguments)]
fn flat_inner(
    bytes: &[u8],
    set: ScrubSet,
    flats: &[FlatPage],
    pages: Option<usize>,
    drop_shared: bool,
    progress: &mut dyn FnMut(u32),
    leftovers_found: Option<&mut Vec<u32>>,
    redaction: Option<&Redaction>,
) -> Result<(Vec<u8>, ScrubReport, FlatDrops), ScrubError> {
    let set = set.union(ScrubSet::REQUIRED);
    let src = read::read(bytes)?;
    let g = keys::Graph::load(&src)?;
    let structure = !set.contains(ScrubSet::STRUCTURE) && structure_with_flat_pages(&g, flats);
    let set = if structure {
        set.union(ScrubSet::STRUCTURE)
    } else {
        set
    };
    if pages.is_some_and(|n| n != g.pages().len()) {
        return Err(ScrubError::Unreadable(
            "the page tree does not hold the pages PDFium counts",
        ));
    }
    for (i, f) in flats.iter().enumerate() {
        if f.width == 0 || f.height == 0 || f.matrix.iter().any(|v| !v.is_finite()) || !f.whole() {
            return Err(ScrubError::Unreadable(
                "an image of a flat page is not whole",
            ));
        }
        progress(i as u32 + 1);
    }
    let redact = |s: &mut keys::Scrubber<'_>, more: &[u32]| {
        if let Some(r) = redaction {
            s.prune = true;
            let mut drop = r.drop.clone();
            drop.extend_from_slice(more);
            s.also_drop(&drop);
            s.clear_values(&r.clear);
            s.redact_marks_in_place = r.redact_marks_in_place;
        } else if !more.is_empty() {
            s.also_drop(more);
        }
    };
    let mut s = keys::Scrubber::with_flats(&g, set, flats);
    redact(&mut s, &[]);
    if !flats.is_empty() || redaction.is_some() {
        s.read_usage(&src);
    }
    s.run()?;
    // What stays of what the flat pages drew: refused, never kept with them. (Not when only the
    // last check's findings are asked for: the rules are held to that check on every file.)
    if !flats.is_empty() && leftovers_found.is_none() {
        let mut shared = gate::shared(&src, &g, &s, write::info_object(&g, &s, set));
        if drop_shared && !shared.document && !shared.annotations.is_empty() {
            // The annotations that hold it go with the flat pages: the scrub again, without them.
            s = keys::Scrubber::with_flats(&g, set, flats);
            redact(&mut s, &shared.annotations);
            s.read_usage(&src);
            s.run()?;
            shared = gate::shared(&src, &g, &s, write::info_object(&g, &s, set));
        }
        if shared.document {
            return Err(ScrubError::SharedDocument);
        }
        if !shared.is_empty() {
            return Err(ScrubError::Shared {
                pages: shared.pages,
                annotation_pages: shared.annotation_pages,
            });
        }
    }
    let drops = FlatDrops {
        links: s.flat_links,
        annotations: s.flat_annots,
        widgets: s.flat_widgets,
        shared: s.also_dropped(),
        structure,
    };
    let mut report = std::mem::take(&mut s.report);
    report.add(ScrubSet::ONE_REVISION, leftovers(&src, &g));
    if set.contains(ScrubSet::INFO) {
        report.add(ScrubSet::INFO, info(&g));
    }
    let written = write::write(&src, &g, &s, set, progress, leftovers_found)?;
    report.add(ScrubSet::STRUCTURE, written.marks);
    report.add(ScrubSet::PIECE_INFO, written.private);
    hidden(&g, &mut report);
    if !flats.is_empty() {
        // A page made flat draws nothing in a hidden layer any more.
        report
            .hidden_pages
            .retain(|p| !flats.iter().any(|f| f.index == *p as usize));
        let hidden_pages = keys::hidden_layers(&g).1;
        let gone = flats
            .iter()
            .filter(|f| hidden_pages.contains(&(f.index as u32)))
            .count() as u32;
        report.hidden_pages_total = report.hidden_pages_total.saturating_sub(gone);
    }
    let problems = partridge_pdftext::canon::problems(&written.bytes);
    if !problems.is_empty() {
        return Err(ScrubError::Unchecked(problems));
    }
    Ok((written.bytes, report, drops))
}

/// Whether pages are made flat in a document that has a structure tree. The tree then goes whole,
/// with `/MarkInfo`: whether an element describes a flat page cannot be told for sure (an element
/// may name no page at all, and its alternative and actual texts may describe several pages), and
/// the marked content of a flat page that its elements pointed at is gone.
fn structure_with_flat_pages(g: &keys::Graph, flats: &[FlatPage]) -> bool {
    !flats.is_empty() && g.objs[&g.root].value.get("StructTreeRoot").is_some()
}

/// The ways in which `bytes` is outside the canonical profile that the result of a scrub is held to
/// (empty when it is inside), for the fuzz target and the tests.
pub fn profile_problems(bytes: &[u8]) -> Vec<String> {
    partridge_pdftext::canon::problems(bytes)
}

/// What the document holds of each place of a scrub, and its hidden layers. Changes nothing. The
/// tags inside content streams are not counted (the structure tree that names them is).
pub fn survey(bytes: &[u8]) -> Result<ScrubReport, ScrubError> {
    let src = read::read(bytes)?;
    let g = keys::Graph::load(&src)?;
    let mut s = keys::Scrubber::new(&g, ScrubSet::ALL);
    s.run()?;
    let mut report = std::mem::take(&mut s.report);
    report.add(ScrubSet::ONE_REVISION, leftovers(&src, &g));
    report.add(ScrubSet::INFO, info(&g));
    hidden(&g, &mut report);
    Ok(report)
}

/// What a full rewrite drops by itself: the revisions before the last, the objects nothing uses,
/// and the trailer keys other than those of the profile.
fn leftovers(src: &read::Source<'_>, g: &keys::Graph) -> u32 {
    let keys = g
        .trailer
        .entries()
        .iter()
        .filter(|(k, _)| !matches!(k.as_str(), "Size" | "Root" | "Info" | "ID" | "Prev"))
        .count() as u32;
    (src.sections.saturating_sub(1) as u32)
        .saturating_add(g.unreached)
        .saturating_add(keys)
}

/// How many entries the document information dictionary has that hold something.
fn info(g: &keys::Graph) -> u32 {
    use partridge_pdftext::pdfobj::Obj;
    match g.trailer.get("Info").map(|i| g.resolve(i)) {
        Some(Obj::Dict(d)) => d
            .iter()
            .filter(|(_, v)| match g.resolve(v) {
                Obj::Null => false,
                Obj::Str(s) => !s.is_empty(),
                _ => true,
            })
            .count() as u32,
        _ => 0,
    }
}

fn hidden(g: &keys::Graph, report: &mut ScrubReport) {
    let (layers, pages) = keys::hidden_layers(g);
    report.hidden_layers = layers;
    report.hidden_pages_total = pages.len() as u32;
    report.hidden_pages = pages.into_iter().take(MAX_REPORT_PAGES).collect();
}
