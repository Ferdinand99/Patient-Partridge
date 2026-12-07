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
/// The random bytes come from the keys of the standard library's hasher, which it takes from the
/// system's random source (`ProcessPrng` on Windows). The engine does not ask the system for them
/// itself: on Windows that would import `bcrypt.dll`, which is not on the system's list of known
/// libraries, and the engine could not start in its AppContainer (see `.cargo/config.toml`).
pub fn with_fresh_id(bytes: Vec<u8>) -> Result<Vec<u8>, crate::Failure> {
    use std::hash::{BuildHasher, Hasher};
    use std::sync::atomic::{AtomicU64, Ordering};
    static CALLS: AtomicU64 = AtomicU64::new(0);
    let call = CALLS.fetch_add(1, Ordering::Relaxed);
    let mut seed = Vec::with_capacity(64);
    for part in 0..8u64 {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u64(call);
        h.write_u64(part);
        seed.extend_from_slice(&h.finish().to_le_bytes());
    }
    let digest = ring::digest::digest(&ring::digest::SHA256, &seed);
    let mut random = [0u8; 32];
    random.copy_from_slice(digest.as_ref());
    write::fresh_id(bytes, &random).ok_or_else(|| {
        (
            ErrorCode::SaveFailed,
            "the document could not be given a new file identifier, so nothing was written"
                .to_string(),
        )
    })
}

/// The document written again without the places of `set` (and of [`ScrubSet::REQUIRED`]).
pub fn apply(bytes: &[u8], set: &ScrubSet) -> Result<Vec<u8>, ScrubError> {
    apply_report(bytes, *set).map(|(out, _)| out)
}

/// [`apply`], and what was taken out.
pub fn apply_report(bytes: &[u8], set: ScrubSet) -> Result<(Vec<u8>, ScrubReport), ScrubError> {
    let set = set.union(ScrubSet::REQUIRED);
    let src = read::read(bytes)?;
    let g = keys::Graph::load(&src)?;
    let mut s = keys::Scrubber::new(&g, set);
    s.run()?;
    let mut report = std::mem::take(&mut s.report);
    report.add(ScrubSet::ONE_REVISION, leftovers(&src, &g));
    if set.contains(ScrubSet::INFO) {
        report.add(ScrubSet::INFO, info(&g));
    }
    let written = write::write(&src, &g, &s, set)?;
    report.add(ScrubSet::STRUCTURE, written.marks);
    hidden(&g, &mut report);
    let problems = partridge_pdftext::canon::problems(&written.bytes);
    if !problems.is_empty() {
        return Err(ScrubError::Unchecked(problems));
    }
    Ok((written.bytes, report))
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
