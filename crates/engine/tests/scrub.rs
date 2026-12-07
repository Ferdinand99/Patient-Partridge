//! The scrub through the engine (PDFium in front of it, as the app has it): the places of the
//! document data in files as they are, compressed, with an older revision and with object streams
//! (the redaction corpus); ordinary documents of many producers, which are outside the canonical
//! profile when the engine writes them as they are and must be inside once scrubbed; and how a
//! scrubbed document behaves afterwards (every save scrubbed again, no step back to before it).

mod common;

use common::rewrite::{rebuild, replace};
use common::{ask, engine, error_code, open, save_all};
use partridge_engine::selfcheck::scan;
use partridge_pdftext::canon;
use partridge_protocol::{
    CheckSpec, ErrorCode, Needle, NeedleKind, PagesRequest, PagesResponse, RedactRequest,
    RedactResponse, RequestBody, ResponseBody, ScrubReport, ScrubSet, Verdict,
};
use partridge_testkit::redact::redaction_cases;

/// What the corpus run of the scrub asks for: the places of the verifier's `scrubbed` and the
/// dialog's defaults.
fn corpus_set() -> ScrubSet {
    ScrubSet::SCRUBBED.union(ScrubSet::DEFAULT)
}

fn scrub(
    e: &mut partridge_engine::Engine,
    doc: u32,
    set: ScrubSet,
) -> Result<ScrubReport, ErrorCode> {
    match ask(e, RequestBody::Redact(RedactRequest::Scrub { doc, set })) {
        ResponseBody::Redact(RedactResponse::Scrubbed(r)) => Ok(r),
        other => Err(error_code(other)),
    }
}

fn survey(e: &mut partridge_engine::Engine, doc: u32) -> ScrubReport {
    match ask(e, RequestBody::Redact(RedactRequest::Survey { doc })) {
        ResponseBody::Redact(RedactResponse::Surveyed(r)) => r,
        other => panic!("{other:?}"),
    }
}

/// The file the engine saves after a scrub of `raw` with `set`.
fn scrubbed(raw: &[u8], set: ScrubSet) -> Result<Vec<u8>, ErrorCode> {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, raw, None)?;
    let result = scrub(e, doc, set).map(|_| save_all(e, doc));
    let _ = ask(e, RequestBody::Close { doc });
    result
}

/// The file the engine saves of `raw` with nothing removed.
fn saved(raw: &[u8]) -> Vec<u8> {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, raw, None).expect("the document opens");
    let out = save_all(e, doc);
    let _ = ask(e, RequestBody::Close { doc });
    out
}

/// The engine's full self-check (PDFium too) of a file.
fn full_check(bytes: &[u8], spec: CheckSpec) -> Verdict {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, bytes, None).expect("the file opens");
    let body = ask(e, RequestBody::Redact(RedactRequest::Check { doc, spec }));
    let _ = ask(e, RequestBody::Close { doc });
    match body {
        ResponseBody::Redact(RedactResponse::Checked(v)) => v,
        other => panic!("unexpected answer {other:?}"),
    }
}

fn text(t: &str) -> CheckSpec {
    CheckSpec {
        needles: vec![Needle::text(NeedleKind::Text, t)],
        ..CheckSpec::default()
    }
}

/// The hiding places of the document data, whose secrets the scrub takes out (every variant: in
/// the clear, compressed, object streams, an older revision). The spec of each is its marks with
/// the scrub of the corpus run; the text of the two whose name is only in the document data
/// (structure, named destination) is searched for as well.
const DOCUMENT_DATA: [&str; 12] = [
    "doc-info.",
    "doc-info-two-revisions.",
    "doc-xmp.",
    "image-xmp.",
    "doc-pieceinfo.",
    "doc-bookmark.",
    "doc-attachment.",
    "doc-structure.",
    "doc-named-dest.",
    "doc-launch-attachment.",
    "annot-file-attachment.",
    "own-features",
];

#[test]
fn every_place_of_the_document_data_is_gone_in_every_variant() {
    let mut wrong = Vec::new();
    let mut seen = 0;
    for case in redaction_cases() {
        if !DOCUMENT_DATA.iter().any(|p| case.name.starts_with(p)) {
            continue;
        }
        seen += 1;
        // Before: the engine's copy as it is still holds the secret (or is outside the profile).
        let mut spec = case.marks.check_spec();
        spec.regions.clear();
        spec.needles.retain(|n| n.kind != NeedleKind::ImageSha256);
        spec.scrub = ScrubSet::SCRUBBED;
        let before = scan(&saved(&case.pdf), &spec);
        let out = match scrubbed(&case.pdf, corpus_set()) {
            Ok(out) => out,
            Err(code) => {
                wrong.push(format!("{}: the scrub was refused ({code:?})", case.name));
                continue;
            }
        };
        let problems = canon::problems(&out);
        let s = scan(&out, &spec);
        let full = full_check(&out, spec.clone());
        println!(
            "SCRUB {}: before={before:?} after: scan={s:?} check={full:?} profile={}",
            case.name,
            problems.len()
        );
        if before.is_clean() {
            wrong.push(format!("{}: the input does not hold its secret", case.name));
        }
        if !problems.is_empty() || !s.is_clean() || !full.is_clean() {
            wrong.push(format!(
                "{}: scan={s:?} check={full:?} profile={problems:?}",
                case.name
            ));
        }
    }
    assert!(seen >= 30, "only {seen} cases");
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn the_survey_counts_what_the_document_holds_and_changes_nothing() {
    let case = redaction_cases()
        .into_iter()
        .find(|c| c.name == "doc-bookmark.plain")
        .unwrap();
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &case.pdf, None).unwrap();
    let before = save_all(e, doc);
    let r = survey(e, doc);
    assert!(r.count(ScrubSet::OUTLINES) > 0, "{r:?}");
    // The same file again (but for the file identifier, which every write makes anew).
    let after = save_all(e, doc);
    assert_eq!(after.len(), before.len());
    assert!(after.windows(9).any(|w| w == b"/Outlines"));
    let _ = ask(e, RequestBody::Close { doc });
}

#[test]
fn a_scrubbed_document_stays_scrubbed_and_has_no_step_back() {
    let case = redaction_cases()
        .into_iter()
        .find(|c| c.name == "doc-info.plain")
        .unwrap();
    let metadata = CheckSpec {
        needles: case
            .marks
            .metadata
            .iter()
            .map(|m| Needle::text(NeedleKind::Metadata, m))
            .collect(),
        scrub: ScrubSet::SCRUBBED,
        ..CheckSpec::default()
    };
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &case.pdf, None).unwrap();
    // A change that can be taken back, before the scrub.
    let token = match ask(
        e,
        RequestBody::Pages(PagesRequest::InsertBlank {
            doc,
            at: 1,
            width: 200.0,
            height: 200.0,
        }),
    ) {
        ResponseBody::Pages(PagesResponse::Changed { snapshot, .. }) => snapshot,
        other => panic!("{other:?}"),
    };
    assert_ne!(token, 0);
    let report = scrub(e, doc, corpus_set()).unwrap();
    assert!(report.count(ScrubSet::INFO) > 0, "{report:?}");
    // The step back would bring the document data back: it is gone.
    let back = ask(
        e,
        RequestBody::Pages(PagesRequest::Restore {
            doc,
            snapshot: token,
        }),
    );
    assert_eq!(error_code(back), ErrorCode::SnapshotGone);
    // A later change, and the save after it: still scrubbed, inside the profile.
    let _ = ask(
        e,
        RequestBody::AddNote {
            doc,
            page: 0,
            x: 100.0,
            y: 100.0,
            color: [255, 220, 0, 255],
            text: "a note".into(),
        },
    );
    let out = save_all(e, doc);
    let _ = ask(e, RequestBody::Close { doc });
    drop(guard);
    let problems = canon::problems(&out);
    assert!(problems.is_empty(), "{problems:?}");
    assert_eq!(scan(&out, &metadata), Verdict::Clean);
    assert_eq!(full_check(&out, metadata), Verdict::Clean);
}

#[test]
fn an_encrypted_document_is_refused_and_left_as_it_is() {
    let case = redaction_cases()
        .into_iter()
        .find(|c| c.name == "encrypted.plain")
        .unwrap();
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &case.pdf, None).unwrap();
    let before = save_all(e, doc);
    assert_eq!(scrub(e, doc, corpus_set()), Err(ErrorCode::ScrubEncrypted));
    assert_eq!(
        error_code(ask(e, RequestBody::Redact(RedactRequest::Survey { doc }))),
        ErrorCode::ScrubEncrypted
    );
    // Nothing changed, and the next save is not scrubbed: still protected, the same size.
    let after = save_all(e, doc);
    assert_eq!(after.len(), before.len());
    assert!(after.windows(8).any(|w| w == b"/Encrypt"));
    let _ = ask(e, RequestBody::Close { doc });
}

// ---- ordinary documents -------------------------------------------------------------------------

/// Text that is in every document of the set, and texts in none of them.
const PRESENT: &str = "brev fra kontoret";
const ABSENT: [&str; 2] = ["Ola Nordmann", "Zqxj Vwkp"];

fn documents() -> Vec<(String, Vec<u8>)> {
    let base =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/real-documents");
    let mut out = Vec::new();
    for dir in [base.clone(), base.join("producers")] {
        for p in std::fs::read_dir(&dir).unwrap().filter_map(Result::ok) {
            let p = p.path();
            if p.extension().is_some_and(|x| x == "pdf") {
                // With `/` on every system, so that the names below match on Windows too.
                let name = p
                    .strip_prefix(&base)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                out.push((name, std::fs::read(&p).unwrap()));
            }
        }
    }
    out.sort();
    out
}

/// Judges a scrubbed copy: inside the profile, the absent texts clean, the present one found, by
/// the scan and by the full check.
fn judge(name: &str, out: &[u8]) -> Vec<String> {
    let mut wrong = Vec::new();
    let problems = canon::problems(out);
    if !problems.is_empty() {
        wrong.push(format!(
            "{name}: outside the profile after the scrub: {problems:?}"
        ));
        return wrong;
    }
    for absent in ABSENT {
        let s = scan(out, &text(absent));
        let full = full_check(out, text(absent));
        if !s.is_clean() || !full.is_clean() {
            wrong.push(format!(
                "{name}: {absent:?} is not in it, but scan={s:?} check={full:?}"
            ));
        }
    }
    let s = scan(out, &text(PRESENT));
    let full = full_check(out, text(PRESENT));
    if !matches!(s, Verdict::Found(_)) || !matches!(full, Verdict::Found(_)) {
        wrong.push(format!(
            "{name}: the text in it was not found: scan={s:?} check={full:?}"
        ));
    }
    wrong
}

#[test]
fn ordinary_documents_are_inside_the_profile_once_scrubbed() {
    let mut wrong = Vec::new();
    let mut outside_before = Vec::new();
    for (name, raw) in documents() {
        let before = canon::problems(&saved(&raw));
        if !before.is_empty() {
            outside_before.push(name.clone());
        }
        match scrubbed(&raw, corpus_set()) {
            Ok(out) => {
                let w = judge(&name, &out);
                println!(
                    "REAL {name}: before {} problem(s), after: {}",
                    before.len(),
                    if w.is_empty() {
                        "inside, clean/found"
                    } else {
                        "WRONG"
                    }
                );
                wrong.extend(w);
            }
            Err(code) => wrong.push(format!("{name}: the scrub was refused ({code:?})")),
        }
    }
    println!("REAL outside the profile before the scrub: {outside_before:?}");
    // The writers whose files the engine's plain rewrite leaves outside the profile: LibreOffice
    // (/DocChecksum), Chromium (/CIDToGIDMap on Type 3 fonts), ReportLab (ASCII85 content).
    for quirk in ["lo-", "producers/chromium.pdf", "producers/reportlab.pdf"] {
        assert!(
            outside_before.iter().any(|n| n.contains(quirk)),
            "{quirk}: expected outside before the scrub ({outside_before:?})"
        );
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Microsoft Print to PDF writes `/Type /Stream` into the dictionaries of its font programs (its
/// files embed whole fonts of the system, so none is kept here): the same key on the font program
/// of a TrueType subset keeps the engine's copy outside the profile, and the scrub takes it out.
#[test]
fn font_programs_marked_as_streams_are_inside_the_profile_once_scrubbed() {
    let raw = std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/real-documents/cairo-liberationsans.pdf"),
    )
    .unwrap();
    let marked = rebuild(&saved(&raw), &|_, obj| {
        if obj.windows(7).any(|w| w == b"Length1") {
            replace(obj, b"<<", b"<</Type/Stream")
        } else {
            obj.to_vec()
        }
    });
    let before = canon::problems(&saved(&marked));
    assert!(
        before.iter().any(|p| p.contains("/Type")),
        "the engine's copy keeps the key: {before:?}"
    );
    let out = scrubbed(&marked, corpus_set()).unwrap();
    let wrong = judge(
        "cairo-liberationsans (font programs marked as streams)",
        &out,
    );
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Every place of the scrub (the cases of `partridge_testkit::scrub`), in every way a file can hold
/// it: in the clear, compressed, in an update, only in a revision an update replaced, and with
/// object streams and a cross-reference stream. Through the engine: the secret is gone from the
/// saved file, the file is inside the profile, and the check a scrub-only session makes at the save
/// is clean.
#[test]
fn every_place_in_every_variant_is_gone_through_the_engine() {
    use partridge_testkit::scrub::{cases, engine_variants};
    let mut wrong = Vec::new();
    let mut runs = 0;
    for c in cases() {
        let held = CheckSpec {
            scrub: c.place.union(ScrubSet::REQUIRED),
            ..CheckSpec::default()
        };
        let secret = CheckSpec {
            needles: vec![Needle::text(NeedleKind::Metadata, c.needle)],
            ..CheckSpec::default()
        };
        for (variant, bytes) in engine_variants(&c) {
            runs += 1;
            let at = format!("{} ({variant})", c.name);
            if scan(&bytes, &secret).is_clean() {
                wrong.push(format!("{at}: the input does not hold its secret"));
                continue;
            }
            let out = match scrubbed(&bytes, c.place) {
                Ok(out) => out,
                Err(code) => {
                    wrong.push(format!("{at}: refused ({code:?})"));
                    continue;
                }
            };
            let problems = canon::problems(&out);
            let gone = scan(&out, &secret);
            let save = scan(&out, &held);
            let full = full_check(&out, secret.clone());
            println!(
                "MATRIX {at}: profile={} secret={gone:?} save={save:?} full={full:?}",
                problems.len()
            );
            if !problems.is_empty() || !gone.is_clean() || !save.is_clean() || !full.is_clean() {
                wrong.push(format!(
                    "{at}: profile={problems:?} secret={gone:?} save={save:?} full={full:?}"
                ));
            }
        }
    }
    assert!(runs >= 120, "only {runs} runs");
    assert!(wrong.is_empty(), "{wrong:#?}");
}
