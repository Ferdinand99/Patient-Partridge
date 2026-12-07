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
mod keys;
mod read;
mod usage;
mod write;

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
    pub samples: Vec<u8>,
    pub matrix: [f64; 6],
}

/// What went with the pages made flat.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FlatDrops {
    pub links: u32,
    pub annotations: u32,
    pub widgets: u32,
    /// The structure tree described content of a flat page (its alternative and actual texts are
    /// that content), so the whole structure was taken out with it (`ScrubSet::STRUCTURE`).
    pub structure: bool,
}

/// The document written again without the places of `set` (and of [`ScrubSet::REQUIRED`]).
pub fn apply(bytes: &[u8], set: &ScrubSet) -> Result<Vec<u8>, ScrubError> {
    apply_report(bytes, *set).map(|(out, _)| out)
}

/// [`apply`], and what was taken out.
pub fn apply_report(bytes: &[u8], set: ScrubSet) -> Result<(Vec<u8>, ScrubReport), ScrubError> {
    apply_flat(bytes, set, &[], None).map(|(out, report, _)| (out, report))
}

/// [`apply_report`], with the pages of `flats` written as images (see [`FlatPage`]). The page tree
/// must hold `pages` pages (as PDFium counts them) when it is given: a flat page is named by its
/// place, so the two must agree on the places.
pub fn apply_flat(
    bytes: &[u8],
    set: ScrubSet,
    flats: &[FlatPage],
    pages: Option<usize>,
) -> Result<(Vec<u8>, ScrubReport, FlatDrops), ScrubError> {
    let set = set.union(ScrubSet::REQUIRED);
    let src = read::read(bytes)?;
    let g = keys::Graph::load(&src)?;
    let structure = !set.contains(ScrubSet::STRUCTURE) && structure_of_flat_pages(&g, flats);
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
    for f in flats {
        let per = if f.gray { 1 } else { 3 };
        if f.width == 0
            || f.height == 0
            || f.samples.len() as u64 != u64::from(f.width) * u64::from(f.height) * per
            || f.matrix.iter().any(|v| !v.is_finite())
        {
            return Err(ScrubError::Unreadable(
                "an image of a flat page is not whole",
            ));
        }
    }
    let mut s = keys::Scrubber::with_flats(&g, set, flats);
    if !flats.is_empty() {
        s.read_usage(&src);
    }
    s.run()?;
    let drops = FlatDrops {
        links: s.flat_links,
        annotations: s.flat_annots,
        widgets: s.flat_widgets,
        structure,
    };
    let mut report = std::mem::take(&mut s.report);
    report.add(ScrubSet::ONE_REVISION, leftovers(&src, &g));
    if set.contains(ScrubSet::INFO) {
        report.add(ScrubSet::INFO, info(&g));
    }
    let written = write::write(&src, &g, &s, set)?;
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

/// Whether the structure tree describes content of a page of `flats`: an element, a marked-content
/// or an object reference names the page (`/Pg`), the page has `/StructParents`, or an annotation
/// it lists has `/StructParent`. Such a tree is not cut element by element: its alternative and
/// actual texts may describe the page together with others, so it goes whole.
fn structure_of_flat_pages(g: &keys::Graph, flats: &[FlatPage]) -> bool {
    use partridge_pdftext::pdfobj::Obj;
    if flats.is_empty() || g.objs[&g.root].value.get("StructTreeRoot").is_none() {
        return false;
    }
    let pages = g.pages();
    let flat: std::collections::HashSet<u32> = flats
        .iter()
        .filter_map(|f| pages.get(f.index).copied())
        .collect();
    for &p in &flat {
        let d = &g.objs[&p].value;
        if d.get("StructParents").is_some() {
            return true;
        }
        if let Obj::Array(annots) = g.get(d, "Annots") {
            if annots
                .iter()
                .any(|a| g.resolve(a).get("StructParent").is_some())
            {
                return true;
            }
        }
    }
    fn names_page(v: &Obj, flat: &std::collections::HashSet<u32>, depth: usize) -> bool {
        if depth > 32 {
            return false;
        }
        match v {
            Obj::Dict(d) => d.iter().any(|(k, x)| {
                (k == "Pg" && matches!(x, Obj::Ref(n) if flat.contains(n)))
                    || names_page(x, flat, depth + 1)
            }),
            Obj::Array(a) => a.iter().any(|x| names_page(x, flat, depth + 1)),
            _ => false,
        }
    }
    g.objs.values().any(|l| names_page(&l.value, &flat, 0))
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
