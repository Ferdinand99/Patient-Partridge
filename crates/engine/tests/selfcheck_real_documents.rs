//! The self-check on ordinary documents: files that Cairo, Ghostscript and LibreOffice made of our
//! own short Norwegian letter, with the fonts those programs embed (TrueType subsets of DejaVu and
//! Liberation, with and without an encoding, Type 1C subsets of the standard fonts, and the
//! standard fonts not embedded). Each file is saved once through the engine, and that copy is
//! judged as the redaction self-check judges what it is about to write: a needle that is not in
//! the file must be clean (a save the check cannot judge is refused, so a check that refuses
//! ordinary documents makes redaction useless), and a needle that is in it must be found.
//!
//! The files are in `fixtures/real-documents`. The embedded fonts are subsets of DejaVu (Bitstream
//! Vera licence), Liberation (SIL Open Font Licence) and the URW base fonts of Ghostscript (AGPL
//! with the font exception), all of which may be embedded in documents.
//!
//! LibreOffice writes a trailer key, `/DocChecksum`, that the canonical profile does not allow,
//! and the engine's rewrite keeps it, so its exports are outside the profile and the check cannot
//! judge them. That is right for the check; the redaction rewrite is to drop every trailer key the
//! profile does not allow. Until then these files are checked once the key is taken out of the
//! engine's copy.

mod common;

use common::{ask, engine, open, save_all};
use partridge_engine::selfcheck::scan;
use partridge_protocol::{
    CheckSpec, Needle, NeedleKind, RedactRequest, RedactResponse, RequestBody, ResponseBody,
    Verdict,
};

/// Text that is in every file.
const PRESENT: &str = "brev fra kontoret";
/// Text that is in none of them.
const ABSENT: [&str; 2] = ["Ola Nordmann", "Zqxj Vwkp"];

fn text(t: &str) -> CheckSpec {
    CheckSpec {
        needles: vec![Needle::text(NeedleKind::Text, t)],
        ..CheckSpec::default()
    }
}

/// The copy the engine writes of `raw` (open, save everything, close).
fn saved(raw: &[u8]) -> Vec<u8> {
    let mut guard = engine();
    let engine = &mut guard.0;
    let doc = open(engine, raw, None).expect("the document opens");
    let out = save_all(engine, doc);
    let _ = ask(engine, RequestBody::Close { doc });
    out
}

fn full_check(bytes: &[u8], spec: CheckSpec) -> Verdict {
    let mut guard = engine();
    let engine = &mut guard.0;
    let doc = match open(engine, bytes, None) {
        Ok(d) => d,
        Err(code) => panic!("the file does not open: {code:?}"),
    };
    let body = ask(
        engine,
        RequestBody::Redact(RedactRequest::Check { doc, spec }),
    );
    let _ = ask(engine, RequestBody::Close { doc });
    match body {
        ResponseBody::Redact(RedactResponse::Checked(v)) => v,
        other => panic!("unexpected answer {other:?}"),
    }
}

/// The documents, by name.
fn documents() -> Vec<(String, Vec<u8>)> {
    let dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/real-documents");
    let mut out: Vec<(String, Vec<u8>)> = std::fs::read_dir(&dir)
        .expect("the documents")
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "pdf"))
        .map(|p| {
            (
                p.file_name().unwrap().to_string_lossy().into_owned(),
                std::fs::read(&p).unwrap(),
            )
        })
        .collect();
    out.sort();
    out
}

/// The trailer key `/DocChecksum` and its value overwritten with spaces (the offsets stay).
fn without_doc_checksum(file: &[u8]) -> Vec<u8> {
    let key = b"/DocChecksum";
    let mut out = file.to_vec();
    let at = out
        .windows(key.len())
        .position(|w| w == key)
        .expect("a /DocChecksum");
    let mut end = at + key.len();
    while out[end].is_ascii_whitespace() {
        end += 1;
    }
    assert_eq!(out[end], b'/', "its value is a name");
    end += 1;
    while out[end].is_ascii_alphanumeric() {
        end += 1;
    }
    out[at..end].fill(b' ');
    out
}

/// What the check says of the copy: (problems of the profile, every verdict that is wrong).
fn judge(name: &str, copy: &[u8]) -> Vec<String> {
    let mut wrong = Vec::new();
    for absent in ABSENT {
        let s = scan(copy, &text(absent));
        let full = full_check(copy, text(absent));
        println!("REAL {name}: absent {absent:?}: scan={s:?} check={full:?}");
        if !s.is_clean() || !full.is_clean() {
            wrong.push(format!(
                "{name}: {absent:?} is not in it, but scan={s:?} check={full:?}"
            ));
        }
    }
    let s = scan(copy, &text(PRESENT));
    let full = full_check(copy, text(PRESENT));
    println!("REAL {name}: present: scan={s:?} check={full:?}");
    if !matches!(s, Verdict::Found(_)) || !matches!(full, Verdict::Found(_)) {
        wrong.push(format!(
            "{name}: the text in it was not found: scan={s:?} check={full:?}"
        ));
    }
    wrong
}

#[test]
fn ordinary_documents_inside_the_profile_are_clean_and_their_text_is_found() {
    let mut wrong = Vec::new();
    let mut judged = 0;
    for (name, raw) in documents() {
        if name.starts_with("lo-") {
            continue;
        }
        let copy = saved(&raw);
        let problems = partridge_pdftext::canon::problems(&copy);
        assert!(
            problems.is_empty(),
            "{name} is outside the profile: {problems:?}"
        );
        wrong.extend(judge(&name, &copy));
        judged += 1;
    }
    assert_eq!(judged, 9);
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn libreoffice_exports_are_outside_the_profile_only_because_of_their_trailer_key() {
    let mut wrong = Vec::new();
    let mut judged = 0;
    for (name, raw) in documents() {
        if !name.starts_with("lo-") {
            continue;
        }
        let copy = saved(&raw);
        // As the engine writes it today: outside the profile, for /DocChecksum alone, and so
        // never called clean.
        let problems = partridge_pdftext::canon::problems(&copy);
        assert!(!problems.is_empty(), "{name}");
        assert!(
            problems.iter().all(|p| p.contains("/DocChecksum")),
            "{name}: {problems:?}"
        );
        assert!(!scan(&copy, &text(ABSENT[0])).is_clean(), "{name}");
        // Once the key is gone (as the redaction rewrite is to drop it): inside, and checked.
        let copy = without_doc_checksum(&copy);
        let problems = partridge_pdftext::canon::problems(&copy);
        assert!(problems.is_empty(), "{name}: {problems:?}");
        wrong.extend(judge(&name, &copy));
        judged += 1;
    }
    assert_eq!(judged, 4);
    assert!(wrong.is_empty(), "{wrong:#?}");
}
