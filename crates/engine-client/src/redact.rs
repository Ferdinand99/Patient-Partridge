//! Redaction, from the app's side: the self-check of a file (`Redact(Check)`), the scrub of
//! hidden data (`Redact(Survey)` and `Redact(Scrub)`), pages made flat (`Redact(Flatten)`), and the
//! redaction of whole objects (`Redact(Plan)` and `Redact(Apply)`). A plan carries the needles of
//! what it takes out: they stay with the app (see `src-tauri/src/redact.rs`).
//!
//! The needles of a check are secrets. They go to the engine and nowhere else: the request is
//! checked here (every needle must be one the protocol carries whole, so that none is dropped on the
//! way), its frame is overwritten once it is written (see `partridge_protocol::write_request`), and
//! the needles are overwritten when the spec is dropped. The answer names kinds and counts only.

use partridge_protocol::{
    Applied, CheckSpec, ErrorCode, Finding, FlattenReport, FlattenShared, FlattenSpec, PlanSpec,
    RedactPlan, RedactRequest, RedactResponse, RequestBody, ResponseBody, ScrubReport, ScrubSet,
    Unchecked, Verdict, MAX_CHECK_REGIONS, MAX_NEEDLES,
};

use crate::{ClientError, EngineClient};

fn refuse(message: &str) -> ClientError {
    ClientError::Engine {
        code: ErrorCode::InvalidRequest,
        message: message.into(),
    }
}

/// A spec the protocol carries whole: no needle or region would be left out by the encoder, and it
/// looks for something.
pub fn spec_ok(spec: &CheckSpec) -> Result<(), ClientError> {
    if spec.is_empty() {
        return Err(refuse("the check has nothing to look for"));
    }
    if spec.needles.len() > MAX_NEEDLES {
        return Err(refuse("the check has too many things to look for"));
    }
    if spec.regions.len() > MAX_CHECK_REGIONS {
        return Err(refuse("the check has too many regions"));
    }
    if !spec.needles.iter().all(|n| n.is_valid()) {
        return Err(refuse("a text to look for is empty, too long or not text"));
    }
    let boxes = spec.regions.iter().all(|r| {
        r.rect
            .iter()
            .all(|v| v.is_finite() && v.abs() <= partridge_protocol::MAX_COORDINATE)
            && r.rect[0] < r.rect[2]
            && r.rect[1] < r.rect[3]
    });
    if !boxes {
        return Err(refuse("a region is not a box on a page"));
    }
    Ok(())
}

/// A finding in words, without anything of what was found: the kind of needle, the place and the
/// count, for a message.
pub fn describe(findings: &[Finding]) -> String {
    findings
        .iter()
        .map(|f| match f.needle {
            Some(kind) => format!("{} in {} ({})", kind.name(), f.place.name(), f.count),
            None => format!("{} ({})", f.place.name(), f.count),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Why a file could not be checked, in words.
pub fn describe_unchecked(why: Unchecked) -> &'static str {
    match why {
        Unchecked::Encrypted => "the file is encrypted",
        Unchecked::UnknownFilter => {
            "a stream of the file is compressed in a way the check does not read"
        }
        Unchecked::BadStream => "a stream of the file could not be read",
        Unchecked::BadStructure => "the structure of the file could not be read",
        Unchecked::TooLarge => "the file is too large to check",
        Unchecked::TooDeep => "the file nests too deep to check",
        Unchecked::Unreadable => "the file could not be read",
        Unchecked::Pdfium => "the file or a page of it could not be loaded",
        Unchecked::PageText => "the text of a page could not be read in full",
        Unchecked::Image => "an image in a redacted region could not be compared",
        Unchecked::Region => "a redacted region could not be checked",
        Unchecked::TooMuchWork => "the check would take too long",
        Unchecked::Font => "text in a font that cannot be read could hold what was to be removed",
        Unchecked::Profile => "the file is not in the shape that the engine writes",
    }
}

impl EngineClient {
    /// Checks the file that the engine's document `doc` was opened from against `spec` (see
    /// `RedactRequest::Check`). The spec is dropped (and its needles overwritten) when the request
    /// is sent.
    pub fn self_check(&self, doc: u64, spec: CheckSpec) -> Result<Verdict, ClientError> {
        spec_ok(&spec)?;
        self.call(
            doc,
            "self-check",
            move |doc| RequestBody::Redact(RedactRequest::Check { doc, spec }),
            |body| match body {
                ResponseBody::Redact(RedactResponse::Checked(verdict)) => Ok(verdict),
                other => Err(other),
            },
        )
    }

    /// What the engine's document `doc` holds of each place of a scrub, and its hidden layers.
    /// Changes nothing.
    pub fn scrub_survey(&self, doc: u64) -> Result<ScrubReport, ClientError> {
        self.call(
            doc,
            "survey of hidden data",
            move |doc| RequestBody::Redact(RedactRequest::Survey { doc }),
            |body| match body {
                ResponseBody::Redact(RedactResponse::Surveyed(report)) => Ok(report),
                other => Err(other),
            },
        )
    }

    /// Takes the places of `set` (and those every scrub takes) out of the engine's document `doc`,
    /// in one full rewrite, and keeps them out of every later save of it. Nothing is removed when
    /// the engine refuses (`ScrubEncrypted`, `ScrubUnreadable`, `ScrubUnchecked`).
    pub fn scrub(&self, doc: u64, set: ScrubSet) -> Result<ScrubReport, ClientError> {
        self.call(
            doc,
            "removal of hidden data",
            move |doc| RequestBody::Redact(RedactRequest::Scrub { doc, set }),
            |body| match body {
                ResponseBody::Redact(RedactResponse::Scrubbed(report)) => Ok(report),
                other => Err(other),
            },
        )
    }
}

/// The answer to a flatten: the pages were made flat, or pages that stay (or annotations on them)
/// draw what they drew, and nothing changed (see [`FlattenShared`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Flattened {
    Done(FlattenReport),
    Shared(FlattenShared),
}

impl EngineClient {
    /// Makes pages of the engine's document `doc` flat (see `FlattenSpec`). A spec the protocol
    /// would not carry whole is refused here. Nothing changes when the engine refuses
    /// (`FlattenTooLarge`, `FlattenFailed`, `ScrubEncrypted` in place, `ScrubUnchecked`).
    pub fn flatten(&self, doc: u64, spec: FlattenSpec) -> Result<Flattened, ClientError> {
        if !spec.is_valid() {
            return Err(refuse(
                "the pages, the resolution or the boxes to make flat cannot be used",
            ));
        }
        self.call(
            doc,
            "flattening of pages",
            move |doc| RequestBody::Redact(RedactRequest::Flatten { doc, spec }),
            |body| match body {
                ResponseBody::Redact(RedactResponse::Flattened(report)) => {
                    Ok(Flattened::Done(report))
                }
                ResponseBody::Redact(RedactResponse::FlattenShared(shared)) => {
                    Ok(Flattened::Shared(shared))
                }
                other => Err(other),
            },
        )
    }
}

impl EngineClient {
    /// Works out a redaction of whole objects on a copy of the document (see `Redact(Plan)`): what
    /// it takes out, what it refuses, and the check of its result. Changes nothing. The plan holds
    /// the needles of what it takes out.
    pub fn redact_plan(&self, doc: u64, spec: PlanSpec) -> Result<RedactPlan, ClientError> {
        if !spec.is_valid() {
            return Err(refuse("the marks of the redaction cannot be used"));
        }
        self.call(
            doc,
            "plan of a redaction",
            move |doc| RequestBody::Redact(RedactRequest::Plan { doc, spec }),
            |body| match body {
                ResponseBody::Redact(RedactResponse::Planned(plan)) => Ok(*plan),
                other => Err(other),
            },
        )
    }

    /// Puts the result of the plan `plan` in place of the document (see `Redact(Apply)`).
    pub fn redact_apply(&self, doc: u64, plan: u64) -> Result<Applied, ClientError> {
        self.call(
            doc,
            "redaction",
            move |doc| RequestBody::Redact(RedactRequest::Apply { doc, plan }),
            |body| match body {
                ResponseBody::Redact(RedactResponse::Applied(applied)) => Ok(applied),
                other => Err(other),
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use partridge_protocol::{CheckRegion, Needle, NeedleKind, Place, ScrubSet};

    #[test]
    fn a_spec_that_would_lose_something_on_the_way_is_refused() {
        let ok = CheckSpec {
            needles: vec![Needle::text(NeedleKind::Text, "Ola")],
            ..CheckSpec::default()
        };
        assert!(spec_ok(&ok).is_ok());
        assert!(spec_ok(&CheckSpec::default()).is_err());
        let mut many = ok.clone();
        many.needles = (0..=MAX_NEEDLES)
            .map(|_| Needle::text(NeedleKind::Text, "x"))
            .collect();
        assert!(spec_ok(&many).is_err());
        let mut empty = ok.clone();
        empty.needles.push(Needle::text(NeedleKind::Field, ""));
        assert!(spec_ok(&empty).is_err());
        let mut flat = ok.clone();
        flat.regions.push(CheckRegion {
            page: 0,
            rect: [1.0, 1.0, 1.0, 5.0],
            fill: [0, 0, 0],
        });
        assert!(spec_ok(&flat).is_err());
        let scrub_only = CheckSpec {
            scrub: ScrubSet::ALL,
            ..CheckSpec::default()
        };
        assert!(spec_ok(&scrub_only).is_ok());
    }

    #[test]
    fn a_description_names_kinds_and_counts_only() {
        let text = describe(&[
            Finding {
                place: Place::PageText,
                needle: Some(NeedleKind::Text),
                count: 2,
            },
            Finding {
                place: Place::Scrub,
                needle: None,
                count: 1,
            },
        ]);
        assert_eq!(text, "text in page_text (2), scrub (1)");
        for why in Unchecked::ALL {
            assert!(!describe_unchecked(why).is_empty());
        }
    }
}
