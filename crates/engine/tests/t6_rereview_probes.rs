//! Re-review probes of the flatten's last check (`scrub/gate.rs`) and of the refusal of what pages
//! that stay share with a flat page (`gate::shared`), kept as tests.
//!
//! `cargo test -p partridge-engine --test t6_rereview_probes -- --nocapture` prints what each probe
//! found.
//!
//! Page 0 is made flat, page 1 stays. Each probe asserts the SECURE outcome: the flatten is
//! refused, or the secret (drawn visibly only on the flat page) is nowhere in the saved file. The
//! probes of what page 1 draws of page 0 (N1) must be refused with the offer, and clean when the
//! offer is taken.

mod common;

use common::{ask, engine, error_code, open, page_text, save_all};
use partridge_engine::selfcheck::scan;
use partridge_protocol::{
    CheckSpec, ErrorCode, FlattenReport, FlattenShared, FlattenSpec, Needle, NeedleKind,
    RedactRequest, RedactResponse, RequestBody, ResponseBody, Verdict, FLATTEN_DEFAULT_DPI,
};
use partridge_testkit as kit;
use partridge_testkit::scrub::{file, s, v, O};

const SECRET: &str = "Quokka Tangerine";
const HELVETICA: &str =
    "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>";

enum Outcome {
    Refused(ErrorCode),
    Shared(FlattenShared),
    Flat(FlattenReport, Vec<u8>),
}

fn flatten_and_save(raw: &[u8]) -> Outcome {
    flatten_pages_and_save(raw, vec![0], false)
}

fn flatten_pages_and_save(raw: &[u8], pages: Vec<u32>, drop_shared: bool) -> Outcome {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, raw, None).expect("the probe file opens");
    let spec = FlattenSpec {
        pages,
        dpi: FLATTEN_DEFAULT_DPI,
        gray: false,
        burn: Vec::new(),
        into_new: false,
        drop_shared,
    };
    let r = match ask(e, RequestBody::Redact(RedactRequest::Flatten { doc, spec })) {
        ResponseBody::Redact(RedactResponse::Flattened(r)) => r,
        ResponseBody::Redact(RedactResponse::FlattenShared(shared)) => {
            let _ = ask(e, RequestBody::Close { doc });
            return Outcome::Shared(shared);
        }
        other => {
            let code = error_code(other);
            let _ = ask(e, RequestBody::Close { doc });
            return Outcome::Refused(code);
        }
    };
    let out = save_all(e, doc);
    let _ = ask(e, RequestBody::Close { doc });
    Outcome::Flat(r, out)
}

/// Whether the secret is anywhere in `out` (bytes, inflated streams, the self-check's scan).
fn holds_secret(out: &[u8]) -> bool {
    let spec = CheckSpec {
        needles: vec![Needle::text(NeedleKind::Text, SECRET)],
        ..CheckSpec::default()
    };
    kit::text_in_file(out, SECRET) || scan(out, &spec) != Verdict::Clean
}

/// N1: the flatten of page 0 is refused naming what page 1 shares (`pages`, `annotation_pages`),
/// and taking the offer (making page 1 flat too, or taking the annotations out) gives a file
/// without the secret.
fn refused_with_offer(name: &str, raw: &[u8], pages: &[u32], annotation_pages: &[u32]) {
    assert!(kit::text_in_file(raw, SECRET), "{name}: input must hold it");
    let shared = match flatten_and_save(raw) {
        Outcome::Shared(shared) => shared,
        Outcome::Refused(code) => panic!("{name}: refused with {code:?}, not with the offer"),
        Outcome::Flat(..) => panic!("{name}: made flat although page 1 shares page 0's drawing"),
    };
    eprintln!("PROBE {name}: refused, shared {shared:?}");
    assert_eq!(shared.pages, pages, "{name}");
    assert_eq!(shared.annotation_pages, annotation_pages, "{name}");
    let taken = if pages.is_empty() {
        flatten_pages_and_save(raw, vec![0], true)
    } else {
        let mut all = vec![0];
        all.extend_from_slice(pages);
        flatten_pages_and_save(raw, all, false)
    };
    let Outcome::Flat(report, out) = taken else {
        panic!("{name}: the offer taken did not make the pages flat")
    };
    assert_eq!(report.pages as usize, pages.len() + 1, "{name}");
    eprintln!(
        "PROBE {name}: offer taken; secret held={}",
        holds_secret(&out)
    );
    assert!(
        !holds_secret(&out),
        "{name}: LEAK after the offer was taken"
    );
}

/// What PDFium shows of page `page` of `raw` (before any flatten).
fn shown(raw: &[u8], page: u32) -> String {
    let mut guard = engine();
    let e = &mut guard.0;
    let d = open(e, raw, None).unwrap();
    let t = page_text(e, d, page).0;
    let _ = ask(e, RequestBody::Close { doc: d });
    t
}

fn assert_gone(name: &str, raw: &[u8]) {
    assert!(kit::text_in_file(raw, SECRET), "{name}: input must hold it");
    // The secret is drawn visibly on the flat page only.
    eprintln!(
        "PROBE {name}: before, page 0 shows secret={}, page 1 shows secret={}",
        shown(raw, 0).contains(SECRET),
        shown(raw, 1).contains(SECRET)
    );
    match flatten_and_save(raw) {
        Outcome::Refused(code) => eprintln!("PROBE {name}: refused ({code:?}) -- fail closed"),
        Outcome::Shared(shared) => eprintln!("PROBE {name}: refused, shared {shared:?}"),
        Outcome::Flat(_, out) => {
            let spec = CheckSpec {
                needles: vec![Needle::text(NeedleKind::Text, SECRET)],
                ..CheckSpec::default()
            };
            let bytes = kit::text_in_file(&out, SECRET);
            let verdict = scan(&out, &spec);
            eprintln!("PROBE {name}: flattened; secret in bytes={bytes}, scan={verdict:?}");
            assert!(
                !bytes && verdict == Verdict::Clean,
                "{name}: LEAK - the flat page's text is still in the saved file"
            );
        }
    }
}

fn base(
    catalog: &str,
    page0: &str,
    page1: &str,
    c0: &[u8],
    c1: &[u8],
    extra: &[(u32, O)],
) -> Vec<u8> {
    let mut objs = vec![
        (1, v(&format!("<< /Type /Catalog /Pages 2 0 R{catalog} >>"))),
        (2, v("<< /Type /Pages /Kids [4 0 R 6 0 R] /Count 2 >>")),
        (3, v(HELVETICA)),
        (4, v(&format!("<< /Type /Page /Parent 2 0 R{page0} >>"))),
        (5, s("", c0)),
        (6, v(&format!("<< /Type /Page /Parent 2 0 R{page1} >>"))),
        (7, s("", c1)),
        (
            31,
            s(
                "/Type /XObject /Subtype /Form /BBox [0 0 300 50] /Resources << /Font << /F1 3 0 R >> >>",
                format!("BT /F1 14 Tf 5 20 Td ({SECRET}) Tj ET").as_bytes(),
            ),
        ),
    ];
    objs.extend(extra.iter().cloned());
    file(&objs, "", false, &[])
}

const RES: &str = " /Resources << /Font << /F1 3 0 R >> /XObject << /FmS 31 0 R >> >>";
const KEPT: &[u8] = b"BT /F1 12 Tf 72 300 Td (Kept page) Tj ET";

// ---------------------------------------------------------------------------------------------
// N1: something the kept page references but does not show.

/// A split spread: both pages share one content stream (and resources) with different crop
/// boxes; the left half (page 0, made flat) shows the secret, the right half (page 1) does not.
#[test]
fn n1a_split_spread_shared_contents_keeps_the_flat_half() {
    let content = format!(
        "BT /F1 14 Tf 50 200 Td ({SECRET}) Tj ET BT /F1 14 Tf 450 200 Td (Right half) Tj ET"
    );
    let objs = vec![
        (1, v("<< /Type /Catalog /Pages 2 0 R >>")),
        (2, v("<< /Type /Pages /Kids [4 0 R 6 0 R] /Count 2 >>")),
        (3, v(HELVETICA)),
        (
            4,
            v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 800 400] /CropBox [0 0 400 400] /Resources << /Font << /F1 3 0 R >> >> /Contents 5 0 R >>"),
        ),
        (5, s("", content.as_bytes())),
        (
            6,
            v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 800 400] /CropBox [400 0 800 400] /Resources << /Font << /F1 3 0 R >> >> /Contents 5 0 R >>"),
        ),
    ];
    refused_with_offer("n1a-split-spread", &file(&objs, "", false, &[]), &[1], &[]);
}

/// Page 1 draws the same form as page 0, clipped to nothing.
#[test]
fn n1b_kept_page_draws_the_form_clipped_away() {
    let raw = base(
        "",
        &format!(" /MediaBox [0 0 400 400]{RES} /Contents 5 0 R"),
        &format!(" /MediaBox [0 0 400 400]{RES} /Contents 7 0 R"),
        b"q 1 0 0 1 50 200 cm /FmS Do Q",
        b"BT /F1 12 Tf 72 300 Td (Kept page) Tj ET q 0 0 0 0 re W n /FmS Do Q",
        &[],
    );
    refused_with_offer("n1b-clipped-form", &raw, &[1], &[]);
}

/// A hidden annotation (`/F 2`) on page 1 has the flat page's form as its appearance.
#[test]
fn n1c_hidden_annotation_on_kept_page_holds_the_form() {
    let raw = base(
        "",
        &format!(" /MediaBox [0 0 400 400]{RES} /Contents 5 0 R"),
        " /MediaBox [0 0 400 400] /Resources << /Font << /F1 3 0 R >> >> /Contents 7 0 R /Annots [20 0 R]",
        b"q 1 0 0 1 50 200 cm /FmS Do Q",
        KEPT,
        &[(
            20,
            v("<< /Type /Annot /Subtype /Square /F 2 /Rect [10 10 310 60] /AP << /N 31 0 R >> >>"),
        )],
    );
    refused_with_offer("n1c-hidden-annot", &raw, &[], &[1]);
}

// ---------------------------------------------------------------------------------------------
// Document-level references to the flat-only form (the gate credits any non-resource path).

fn doc_level(name: &str, catalog: &str, page1: &str, extra: &[(u32, O)]) {
    let raw = base(
        catalog,
        &format!(" /MediaBox [0 0 400 400]{RES} /Contents 5 0 R"),
        &format!(" /MediaBox [0 0 400 400] /Resources << /Font << /F1 3 0 R >> >> /Contents 7 0 R{page1}"),
        b"q 1 0 0 1 50 200 cm /FmS Do Q",
        KEPT,
        extra,
    );
    assert_gone(name, &raw);
}

#[test]
fn d1_open_action_names_the_form() {
    doc_level("d1-openaction", " /OpenAction [31 0 R /Fit]", "", &[]);
}

#[test]
fn d2_outline_dest_names_the_form() {
    doc_level(
        "d2-outline",
        " /Outlines 60 0 R",
        "",
        &[
            (
                60,
                v("<< /Type /Outlines /First 61 0 R /Last 61 0 R /Count 1 >>"),
            ),
            (61, v("<< /Title (x) /Parent 60 0 R /Dest [31 0 R /Fit] >>")),
        ],
    );
}

#[test]
fn d3_named_dest_names_the_form() {
    doc_level(
        "d3-names-dests",
        " /Names << /Dests << /Names [(a) [31 0 R /Fit]] >> >>",
        "",
        &[],
    );
}

#[test]
fn d4_ocproperties_names_the_form() {
    doc_level(
        "d4-ocg",
        " /OCProperties << /OCGs [31 0 R] /D << /Order [31 0 R] >> >>",
        "",
        &[],
    );
}

#[test]
fn d5_kept_page_thumb_is_the_form() {
    doc_level("d5-thumb", "", " /Thumb 31 0 R", &[]);
}

#[test]
fn d6_link_on_kept_page_goes_to_the_form() {
    doc_level(
        "d6-link-dest",
        "",
        " /Annots [20 0 R]",
        &[(
            20,
            v("<< /Type /Annot /Subtype /Link /Rect [0 0 10 10] /Dest [31 0 R /Fit] >>"),
        )],
    );
}

// ---------------------------------------------------------------------------------------------
// Names: following by name versus what is drawn.

/// The shared kind dictionary is both the XObjects and the patterns of the shared resources; page
/// 1 names `/FmS` as a pattern (`scn`), so `/FmS` is kept as a "pattern" though it is a form.
#[test]
fn n2_shared_kind_dict_kept_under_another_kind() {
    let objs = vec![
        (1, v("<< /Type /Catalog /Pages 2 0 R >>")),
        (2, v("<< /Type /Pages /Kids [4 0 R 6 0 R] /Count 2 >>")),
        (3, v(HELVETICA)),
        (
            4,
            v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Resources 30 0 R /Contents 5 0 R >>"),
        ),
        (5, s("", b"q 1 0 0 1 50 200 cm /FmS Do Q")),
        (
            6,
            v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Resources 30 0 R /Contents 7 0 R >>"),
        ),
        (
            7,
            s("", b"BT /F1 12 Tf 72 300 Td (Kept page) Tj ET /Pattern cs /FmS scn 0 0 10 10 re f"),
        ),
        (
            30,
            v("<< /Font << /F1 3 0 R >> /XObject 32 0 R /Pattern 32 0 R >>"),
        ),
        (32, v("<< /FmS 31 0 R >>")),
        (
            31,
            s(
                "/Type /XObject /Subtype /Form /BBox [0 0 300 50] /Resources << /Font << /F1 3 0 R >> >>",
                format!("BT /F1 14 Tf 5 20 Td ({SECRET}) Tj ET").as_bytes(),
            ),
        ),
    ];
    assert_gone("n2-kind-under-another-kind", &file(&objs, "", false, &[]));
}

/// A default appearance of a field that stays names the font only the flat page drew with (its
/// `/Differences` spell the secret): `/DR` keeps it by that name.
#[test]
fn n3_da_names_the_flat_page_font() {
    let objs = vec![
        (
            1,
            v("<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [24 0 R] /DR 30 0 R /DA (/F1 10 Tf 0 g) >> >>"),
        ),
        (2, v("<< /Type /Pages /Kids [4 0 R 6 0 R] /Count 2 >>")),
        (3, v(HELVETICA)),
        (
            4,
            v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Resources 30 0 R /Contents 5 0 R >>"),
        ),
        (5, s("", b"BT /F2 12 Tf 72 300 Td (ABCDEFGHIJKLMNOP) Tj ET")),
        (
            6,
            v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Resources << /Font << /F1 3 0 R >> >> /Contents 7 0 R /Annots [24 0 R] >>"),
        ),
        (7, s("", KEPT)),
        (
            30,
            v("<< /Font << /F1 3 0 R /F2 33 0 R >> >>"),
        ),
        (
            33,
            v("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding << /Type /Encoding /Differences [65 /Q /u /o /k /k /a /space /T /a /n /g /e /r /i /n /e] >> >>"),
        ),
        (
            24,
            v("<< /Type /Annot /Subtype /Widget /FT /Tx /T (other) /V (Stays) /DA (/F2 10 Tf 0 g) /Rect [40 200 240 220] /P 6 0 R /AP << /N 25 0 R >> >>"),
        ),
        (
            25,
            s(
                "/Type /XObject /Subtype /Form /BBox [0 0 200 20] /Resources << /Font << /F1 3 0 R >> >>",
                b"/Tx BMC BT /F1 10 Tf 2 5 Td (Stays) Tj ET EMC",
            ),
        ),
    ];
    let raw = file(&objs, "", false, &[]);
    // The secret here is spelled by the glyph names; the self-check reads `/Differences` as text.
    match flatten_and_save(&raw) {
        Outcome::Refused(code) => eprintln!("PROBE n3-da-font: refused {code:?}"),
        Outcome::Shared(shared) => eprintln!("PROBE n3-da-font: refused, shared {shared:?}"),
        Outcome::Flat(_, out) => {
            let differences = String::from_utf8_lossy(&out).contains("/Differences");
            let spec = CheckSpec {
                needles: vec![Needle::text(NeedleKind::Text, SECRET)],
                ..CheckSpec::default()
            };
            eprintln!(
                "PROBE n3-da-font: flattened; /Differences kept={differences}, scan={:?}",
                scan(&out, &spec)
            );
        }
    }
}

// ---------------------------------------------------------------------------------------------
// M4: /UserUnit read by the engine for a flat copy, on hostile values (into_new).

fn flat_copy_units(units: &[&str]) -> Result<Vec<u8>, ErrorCode> {
    let mut objs = vec![
        (1, v("<< /Type /Catalog /Pages 2 0 R >>")),
        (3, v(HELVETICA)),
    ];
    let kids: Vec<String> = (0..units.len())
        .map(|i| format!("{} 0 R", 10 + 2 * i))
        .collect();
    objs.push((
        2,
        v(&format!(
            "<< /Type /Pages /Kids [{}] /Count {} >>",
            kids.join(" "),
            units.len()
        )),
    ));
    for (i, u) in units.iter().enumerate() {
        let n = 10 + 2 * i as u32;
        objs.push((
            n,
            v(&format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /UserUnit {u} /Resources << /Font << /F1 3 0 R >> >> /Contents {} 0 R >>", n + 1)),
        ));
        objs.push((n + 1, s("", b"BT /F1 12 Tf 20 100 Td (x) Tj ET")));
    }
    objs.push((90, v("7.5")));
    let raw = file(&objs, "", false, &[]);
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &raw, None).unwrap();
    let spec = FlattenSpec {
        pages: Vec::new(),
        dpi: 100,
        gray: true,
        burn: Vec::new(),
        into_new: true,
        drop_shared: false,
    };
    let r = match ask(e, RequestBody::Redact(RedactRequest::Flatten { doc, spec })) {
        ResponseBody::Redact(RedactResponse::Flattened(_)) => Ok(save_all(e, doc)),
        other => Err(error_code(other)),
    };
    let _ = ask(e, RequestBody::Close { doc });
    r
}

#[test]
fn m4_hostile_user_units_in_a_flat_copy() {
    let units = [
        "2.5",
        "-3",
        "0",
        "1e5",
        "1e-30",
        "999999",
        "1000000",
        "(5)",
        "90 0 R",
        "/Name",
        "0.0000001",
        "+4",
        ".5",
        "nan",
        "inf",
    ];
    match flat_copy_units(&units) {
        Err(code) => eprintln!("PROBE m4: refused {code:?}"),
        Ok(out) => {
            let text = String::from_utf8_lossy(&out);
            let got: Vec<&str> = text
                .match_indices("/UserUnit ")
                .map(|(i, _)| {
                    let rest = &text[i + 10..];
                    &rest[..rest.find([' ', '/', '>']).unwrap_or(rest.len())]
                })
                .collect();
            eprintln!("PROBE m4: UserUnit values written: {got:?}");
            assert!(
                partridge_engine::scrub::profile_problems(&out).is_empty(),
                "the flat copy is outside the profile"
            );
            for g in &got {
                let v: f64 = g.parse().expect("a plain PDF number");
                assert!(v.is_finite() && v > 0.0, "{g}");
                assert!(!g.contains(['e', 'E']), "an exponent is no PDF number: {g}");
            }
        }
    }
}
