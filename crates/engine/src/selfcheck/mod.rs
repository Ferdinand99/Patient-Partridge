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
//!   every page, the contents of annotations and fields, and the regions (no character, annotation,
//!   drawing or image sample that is not the fill colour may meet a region, and the page drawn as
//!   it is must show the fill colour there).
//!
//! [`scan`] is the first two layers alone: a pure function of the bytes and the spec, which the
//! fuzz target `selfcheck` runs. If a needle stands in the file as it is, `scan` never says clean.
//!
//! The needles are secrets: they are never written to a log or an error, the answer names only
//! kinds and counts, and every copy the check makes of them is overwritten when it is let go of.

mod bytes;
mod objects;
mod structure;

use std::collections::BTreeMap;

pub use partridge_protocol::{
    CheckRegion, CheckSpec, Finding, Needle, NeedleKind, Place, ScrubSet, Unchecked, Verdict,
};
use pdfium_render::prelude::Pdfium;

/// What the layers found, and the first reason one of them could not finish.
#[derive(Debug, Default)]
pub(crate) struct Report {
    found: BTreeMap<(Place, Option<NeedleKind>), u32>,
    stop: Option<Unchecked>,
}

impl Report {
    pub fn found(&mut self, place: Place, needle: Option<NeedleKind>) {
        let count = self.found.entry((place, needle)).or_insert(0);
        *count = count.saturating_add(1);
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
    scan_into(file, spec, &mut report);
    report.verdict()
}

/// The first two layers. The facts are `None` when the file is not to be read further (it is
/// encrypted, too large, or the spec looks for nothing).
fn scan_into(
    file: &[u8],
    spec: &CheckSpec,
    report: &mut Report,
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
    if let Some((needles, facts)) = scan_into(file, spec, &mut report) {
        objects::check(pdfium, file, &needles, spec, &facts, &mut report, progress);
    }
    report.verdict()
}

#[cfg(test)]
mod tests;
