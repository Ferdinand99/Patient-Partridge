//! Redaction in the app process: what must be gone from a document's next save (the needles, the
//! regions and the scrub), and the self-check of a file against it.
//!
//! The needles are secrets. They live in the memory of this process and of the engine, and nowhere
//! else: never in the window (an answer to it names kinds and counts, never a value), never in a
//! log or an error message (a `CheckSpec` shows only the kind and length of a needle). Every copy is
//! overwritten when it is dropped (`partridge_protocol::Needle`), as the signer's password is:
//! a spec that is replaced, taken for a save or forgotten when its document closes is gone from
//! memory. The redaction engine (Plan and Apply) hands its spec to [`Redactions::put`].

use std::collections::HashMap;
use std::sync::Mutex;

use partridge_engine_client::{
    describe_unchecked, CheckSpec, ClientError, EnginePool, SaveOptions, SaveOutcome, Verdict,
};
use serde::Serialize;
use tauri::State;

use crate::{blocking, CommandError, Engine};

/// The spec of each document whose next save must be checked, by the handle of the document.
#[derive(Default)]
pub struct Redactions(Mutex<HashMap<u64, CheckSpec>>);

impl Redactions {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<u64, CheckSpec>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Keeps `spec` for the next save of `doc`. A spec kept before is dropped (and overwritten).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn put(&self, doc: u64, spec: CheckSpec) {
        self.lock().insert(doc, spec);
    }

    /// A copy of the spec of `doc`, for a check (the copy is overwritten when it is dropped).
    pub fn get(&self, doc: u64) -> Option<CheckSpec> {
        self.lock().get(&doc).cloned()
    }

    /// Forgets the spec of `doc` (its document closed, or it was saved).
    pub fn forget(&self, doc: u64) {
        self.lock().remove(&doc);
    }
}

/// One kind of finding, for the window: where, what kind of needle, how often. Never a value.
#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FindingView {
    place: &'static str,
    kind: Option<&'static str>,
    count: u32,
}

/// The answer of a self-check, for the window.
#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CheckView {
    clean: bool,
    findings: Vec<FindingView>,
    /// Why the file could not be checked, in words, when it could not.
    unchecked: Option<&'static str>,
}

/// The window's view of a verdict.
pub fn view(verdict: &Verdict) -> CheckView {
    match verdict {
        Verdict::Clean => CheckView {
            clean: true,
            findings: Vec::new(),
            unchecked: None,
        },
        Verdict::Found(findings) => CheckView {
            clean: false,
            findings: findings
                .iter()
                .map(|f| FindingView {
                    place: f.place.name(),
                    kind: f.needle.map(|k| k.name()),
                    count: f.count,
                })
                .collect(),
            unchecked: None,
        },
        Verdict::CouldNotCheck(why) => CheckView {
            clean: false,
            findings: Vec::new(),
            unchecked: Some(describe_unchecked(*why)),
        },
    }
}

/// Saves `doc` (to `target`, or to its own file), with the new file checked against `spec` before
/// it is put in place when there is one (step 4b of the save). Every save of a document that has a
/// spec goes this way, so that nothing that was to be removed is saved unchecked.
pub fn save_checked(
    pool: &EnginePool,
    doc: u64,
    target: Option<&std::path::Path>,
    options: SaveOptions,
    spec: Option<CheckSpec>,
) -> Result<SaveOutcome, ClientError> {
    match (target, spec) {
        (Some(t), Some(spec)) => pool.save_as_checked(doc, t, options, &spec),
        (None, Some(spec)) => pool.save_checked(doc, options, &spec),
        (Some(t), None) => pool.save_as(doc, t, options),
        (None, None) => pool.save(doc, options),
    }
}

/// Checks the file of `doc` as it is on the disk against the spec the app holds for it. The
/// window gets kinds and counts; the needles stay here.
#[tauri::command]
pub async fn redaction_check(
    engine: State<'_, Engine>,
    redactions: State<'_, Redactions>,
    doc: u64,
) -> Result<CheckView, CommandError> {
    let Some(spec) = redactions.get(doc) else {
        return Err(CommandError {
            code: "redaction_nothing_to_check".into(),
            message: "nothing of this document is marked to be removed".into(),
        });
    };
    let pool = engine.0.clone();
    let verdict = blocking(move || pool.self_check(doc, spec)).await?;
    Ok(view(&verdict))
}

#[cfg(test)]
mod tests {
    use super::*;
    use partridge_engine_client::{Finding, Needle, NeedleKind, Place, SaveError, Unchecked};

    const SECRET: &str = "Ola Nordmann";

    fn spec() -> CheckSpec {
        CheckSpec {
            needles: vec![Needle::text(NeedleKind::Field, SECRET)],
            ..CheckSpec::default()
        }
    }

    #[test]
    fn the_window_gets_kinds_and_counts_and_never_a_needle() {
        let found = Verdict::Found(vec![Finding {
            place: Place::FormField,
            needle: Some(NeedleKind::Field),
            count: 2,
        }]);
        let json = serde_json::to_string(&view(&found)).unwrap();
        assert_eq!(
            json,
            r#"{"clean":false,"findings":[{"place":"form_field","kind":"field","count":2}],"unchecked":null}"#
        );
        let json =
            serde_json::to_string(&view(&Verdict::CouldNotCheck(Unchecked::Encrypted))).unwrap();
        assert!(json.contains("encrypted"));
        assert!(view(&Verdict::Clean).clean);
    }

    #[test]
    fn an_error_of_a_checked_save_holds_no_needle() {
        // What the window gets for a save the self-check refused: the code and the kinds.
        for err in [
            SaveError::RedactionLeft(vec![Finding {
                place: Place::PageText,
                needle: Some(NeedleKind::Text),
                count: 1,
            }]),
            SaveError::RedactionUnchecked(Unchecked::Image),
        ] {
            let command = CommandError::from(ClientError::Save(err));
            let shown = format!("{} {}", command.code, command.message);
            assert!(command.code.starts_with("save_redaction_"));
            assert!(!shown.contains(SECRET));
        }
    }

    #[test]
    fn a_spec_is_kept_per_document_and_forgotten() {
        let r = Redactions::default();
        assert!(r.get(1).is_none());
        r.put(1, spec());
        let copy = r.get(1).unwrap();
        assert_eq!(copy.needles[0].as_text(), Some(SECRET));
        // The state never shows a needle in its debug form either.
        assert!(!format!("{:?}", r.0.lock().unwrap()).contains(SECRET));
        r.forget(1);
        assert!(r.get(1).is_none());
    }
}
