//! The self-check of a saved file (V3): before a file that was redacted (or scrubbed) is put in
//! place, the engine reads it again and looks for everything that must be gone from it.
//!
//! [`check`] answers [`Verdict::Clean`] only when every layer read the whole file and found
//! nothing. A finding gives [`Verdict::Found`] with the kinds and the counts of what was found
//! (never the needles themselves), and anything the check could not read gives
//! [`Verdict::CouldNotCheck`]: the app does not put such a file in place (it fails closed).
//!
//! Three layers, each with its own way of reading:
//!
//! - [`bytes`]: the bytes of the file as they are, in every encoding of every needle; every object
//!   and stream carved out of the bytes (also those that no cross-reference entry names), and the
//!   data of every stream with its filters undone (Flate, ASCIIHex, ASCII85, LZW, RunLength; an
//!   unknown filter is "could not check").
//! - [`structure`]: the check's own reader of the objects: strings, names and keys decoded, object
//!   streams, the strings that content streams show and their inline images, the hashes of
//!   images, the trailers, the revisions, and the places a scrub empties.
//! - [`objects`]: the file as PDFium reads it (the reader the app and Chrome use): the text of
//!   every page (also with its annotations flattened into it, in memory), the contents of
//!   annotations and fields, and the regions (no character, annotation,
//!   drawing or image sample that is not the fill colour may meet a region, and the page drawn as
//!   it is must show the fill colour there).
//!
//! [`scan`] is the first two layers alone: a pure function of the bytes and the spec, which the
//! fuzz target `selfcheck` runs. If a needle stands in the file as it is, `scan` never says clean.
//!
//! The check only ever judges files the engine wrote itself with one full rewrite, and those have
//! one shape: the canonical profile of the verifier (`partridge_pdftext::canon`, the same code). A
//! file outside the profile is "could not check" whatever else the layers say (a finding still
//! wins): the layers read what such a file holds, but no reader of objects understands every trick
//! a file outside it can play (objects inside strings or stream data, entries of the
//! cross-reference table that point where no object was carved, a `/Length` given by reference,
//! two copies of one object, a `stream` keyword with odd white space).
//!
//! The needles are secrets: they are never written to a log or an error, the answer names only
//! kinds and counts, and every copy the check makes of them is overwritten when it is let go of.

pub(crate) mod bytes;
mod objects;
mod structure;
pub(crate) use structure::text_forms;

/// The biggest stream the check inflates, and the most pixels it draws a page in (for the memory a
/// flatten counts, see `crate::flatten::memory`).
pub(crate) use bytes::MAX_DECODED;
pub(crate) use objects::RENDER_PIXELS;

use std::collections::BTreeMap;

pub use partridge_protocol::{
    CheckRegion, CheckSpec, Finding, Needle, NeedleKind, Place, ScrubSet, Unchecked, Verdict,
};
use pdfium_render::prelude::Pdfium;

/// What the layers found, and the first reason one of them could not finish.
#[derive(Debug, Default)]
pub(crate) struct Report {
    pub(crate) found: BTreeMap<(Place, Option<NeedleKind>), u32>,
    pub(crate) stop: Option<Unchecked>,
    /// What is being searched is the text of the document's metadata (its markup taken out) or
    /// an attached file: a place of the document outside the content of its pages (see
    /// [`NeedleKind::Elsewhere`]).
    pub(crate) document_stream: bool,
}

impl Report {
    /// Something of the needle kind `needle` (or of none) was found at `place`. A needle of
    /// [`NeedleKind::Elsewhere`] counts only in the text of the document outside the content of its
    /// pages: the strings of its objects, the text of its metadata and its attached files, and the
    /// annotations and fields as PDFium reads them (the copies a page still shows stay). Not in the
    /// syntax of PDF: names and keys (`/Type /Page`), or the tags of XML.
    pub fn found(&mut self, place: Place, needle: Option<NeedleKind>) {
        if needle == Some(NeedleKind::Elsewhere) && !self.outside_the_pages(place) {
            return;
        }
        let count = self.found.entry((place, needle)).or_insert(0);
        *count = count.saturating_add(1);
    }

    fn outside_the_pages(&self, place: Place) -> bool {
        match place {
            Place::String | Place::Annotation | Place::FormField => true,
            Place::Stream => self.document_stream,
            _ => false,
        }
    }

    pub fn stop(&mut self, why: Unchecked) {
        self.stop.get_or_insert(why);
    }

    /// A finding wins over a part that could not be read: both keep the file from being put in
    /// place, and a finding says more.
    pub fn verdict(&self) -> Verdict {
        if !self.found.is_empty() {
            return Verdict::Found(
                self.found
                    .iter()
                    .map(|(&(place, needle), &count)| Finding {
                        place,
                        needle,
                        count,
                    })
                    .collect(),
            );
        }
        match self.stop {
            Some(why) => Verdict::CouldNotCheck(why),
            None => Verdict::Clean,
        }
    }
}

/// The largest file the check reads.
pub const MAX_CHECKED_BYTES: usize = partridge_protocol::MAX_SAVE_BYTES;

/// The layers that read the bytes and the structure (no PDFium): a pure function of `file` and
/// `spec`.
pub fn scan(file: &[u8], spec: &CheckSpec) -> Verdict {
    let mut report = Report::default();
    scan_into(file, spec, &mut report, true);
    report.verdict()
}

/// [`scan`] without the canonical profile: the layers alone, for the tests of each way they read.
#[cfg(test)]
pub(crate) fn scan_layers(file: &[u8], spec: &CheckSpec) -> Verdict {
    let mut report = Report::default();
    scan_into(file, spec, &mut report, false);
    report.verdict()
}

/// Holds the file to the canonical profile: a file outside it is "could not check".
fn profile(file: &[u8], report: &mut Report) {
    if !partridge_pdftext::canon::problems(file).is_empty() {
        report.stop(Unchecked::Profile);
    }
}

/// The first two layers. The facts are `None` when the file is not to be read further (it is
/// encrypted, too large, or the spec looks for nothing).
fn scan_into(
    file: &[u8],
    spec: &CheckSpec,
    report: &mut Report,
    canonical: bool,
) -> Option<(bytes::Needles, structure::Facts)> {
    if spec.is_empty() {
        // A check that looks for nothing would call anything clean.
        report.stop(Unchecked::BadStructure);
        return None;
    }
    let needles = match bytes::Needles::prepare(spec) {
        Ok(n) => n,
        Err(why) => {
            report.stop(why);
            return None;
        }
    };
    if file.len() > MAX_CHECKED_BYTES {
        report.stop(Unchecked::TooLarge);
        return None;
    }
    let mut budget = bytes::Budget::for_file(file.len());
    let facts = structure::read(file, &needles, spec, report, &mut budget);
    // Last, so that a reason a layer gave comes first.
    if canonical {
        profile(file, report);
    }
    (!facts.encrypted).then_some((needles, facts))
}

/// The whole check: [`scan`], then the file as PDFium reads it. `progress` is told the number of
/// pages looked at now and then.
pub fn check(
    pdfium: &Pdfium,
    file: &[u8],
    spec: &CheckSpec,
    progress: &mut dyn FnMut(u32),
) -> Verdict {
    let mut report = Report::default();
    if let Some((needles, facts)) = scan_into(file, spec, &mut report, true) {
        type3_regions(file, spec, &mut report);
        unboxed_regions(file, spec, &mut report);
        objects::check(pdfium, file, &needles, spec, &facts, &mut report, progress);
    }
    report.verdict()
}

/// A region on a page that has no box a reader shows one way (no media box of four numbers with an
/// area, or a crop box apart from it: PDFium draws such a page in a size of its own, and the
/// verifier cannot check a region there): "could not check", as the redaction refuses the page.
fn unboxed_regions(file: &[u8], spec: &CheckSpec, report: &mut Report) {
    let mut pages: Vec<u32> = spec.regions.iter().map(|r| r.page).collect();
    pages.sort_unstable();
    pages.dedup();
    if !pages.is_empty() && !crate::scrub::facts::unboxed_pages(file, &pages).is_empty() {
        report.stop(Unchecked::Region);
    }
}

/// A region on a page that can draw with a Type 3 font whose glyphs paint outside the boxes they
/// declare, or cannot be measured (the rule a redaction refuses such a page by, see
/// `crate::scrub::type3`): the bounds of what the page draws cannot be trusted there, so the region
/// is "could not check" whatever the drawings show.
fn type3_regions(file: &[u8], spec: &CheckSpec, report: &mut Report) {
    let mut pages: Vec<u32> = spec.regions.iter().map(|r| r.page).collect();
    pages.sort_unstable();
    pages.dedup();
    if pages.is_empty() {
        return;
    }
    match crate::scrub::facts::untrusted_type3(file, &pages) {
        Ok(untrusted) if untrusted.is_empty() => {}
        _ => report.stop(Unchecked::Region),
    }
}

#[cfg(test)]
mod tests;
