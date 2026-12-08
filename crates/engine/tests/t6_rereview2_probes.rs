//! Re-review 2 probes for PR #100 (Task 6), head 53e286f: the overlap detection
//! (`scrub::gate::shared`) and the gate behind it.
//!
//! Run as an engine integration test: copy to `crates/engine/tests/t6_rereview2_probes.rs` and run
//! `cargo test -p partridge-engine --test t6_rereview2_probes -- --nocapture --test-threads 1`.
//!
//! Page 0 is made flat, page 1 stays. Each probe asserts the SECURE outcome under the R1 ruling:
//! refused (plainly, or with the `FlattenShared` offer), or the secret (drawn only by what page 0
//! draws) is nowhere in the saved file. When a probe is refused with the offer, the offer is taken
//! and the result must be clean.

mod common;

use common::{ask, engine, error_code, open, save_all};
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

fn run(raw: &[u8], pages: Vec<u32>, drop_shared: bool) -> Outcome {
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
        ResponseBody::Redact(RedactResponse::FlattenShared(sh)) => {
            let _ = ask(e, RequestBody::Close { doc });
            return Outcome::Shared(sh);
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

fn holds(out: &[u8], secret: &str) -> (bool, Verdict) {
    let spec = CheckSpec {
        needles: vec![Needle::text(NeedleKind::Text, secret)],
        ..CheckSpec::default()
    };
    (kit::text_in_file(out, secret), scan(out, &spec))
}

fn assert_secure(name: &str, raw: &[u8], secret: &str) {
    assert!(kit::text_in_file(raw, secret), "{name}: input must hold it");
    match run(raw, vec![0], false) {
        Outcome::Refused(code) => eprintln!("PROBE {name}: refused {code:?}"),
        Outcome::Shared(sh) => {
            eprintln!("PROBE {name}: refused with offer {sh:?}");
            let taken = if sh.pages.is_empty() {
                run(raw, vec![0], true)
            } else {
                let mut all = vec![0];
                all.extend_from_slice(&sh.pages);
                run(raw, all, false)
            };
            match taken {
                Outcome::Flat(report, out) => {
                    let (b, verdict) = holds(&out, secret);
                    eprintln!(
                        "PROBE {name}: offer taken, {} pages flat; secret bytes={b} scan={verdict:?}",
                        report.pages
                    );
                    assert!(
                        !b && verdict == Verdict::Clean,
                        "{name}: LEAK after the offer"
                    );
                }
                Outcome::Refused(code) => eprintln!("PROBE {name}: offer taken, refused {code:?}"),
                Outcome::Shared(sh) => eprintln!("PROBE {name}: offer taken, shared again {sh:?}"),
            }
        }
        Outcome::Flat(_, out) => {
            let (b, verdict) = holds(&out, secret);
            eprintln!("PROBE {name}: flattened, no offer; secret bytes={b} scan={verdict:?}");
            assert!(
                !b && verdict == Verdict::Clean,
                "{name}: LEAK - kept without the shared-drawing refusal"
            );
        }
    }
}

/// Catalog, root, Helvetica, page 0 (content 5), page 1 (content 7), the secret form 31, extras.
fn doc(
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
        (
            4,
            v(&format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400]{page0} /Contents 5 0 R >>")),
        ),
        (5, s("", c0)),
        (
            6,
            v(&format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400]{page1} /Contents 7 0 R >>")),
        ),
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

const KEPT: &[u8] = b"BT /F1 12 Tf 72 300 Td (Kept page) Tj ET";
const P0_DRAWS_FORM: &str = " /Resources << /Font << /F1 3 0 R >> /XObject << /FmS 31 0 R >> >>";
const P1_PLAIN: &str = " /Resources << /Font << /F1 3 0 R >> >>";

/// A soft-mask group (form 40, with the secret as text) in an `ExtGState` both pages use
/// (`/GS1 gs`, the same graphics state object 41). `drawn` follows `XObject` and `Pattern` only.
#[test]
fn o1_softmask_group_in_a_shared_extgstate() {
    let gs = " /ExtGState << /GS1 41 0 R >>";
    let raw = doc(
        "",
        &format!(" /Resources << /Font << /F1 3 0 R >>{gs} >>"),
        &format!(" /Resources << /Font << /F1 3 0 R >>{gs} >>"),
        b"q /GS1 gs 0 0 1 rg 0 0 400 400 re f Q",
        b"BT /F1 12 Tf 72 300 Td (Kept page) Tj ET q /GS1 gs 1 0 0 rg 0 0 10 10 re f Q",
        &[
            (41, v("<< /Type /ExtGState /SMask << /S /Luminosity /G 40 0 R >> >>")),
            (
                40,
                s(
                    "/Type /XObject /Subtype /Form /BBox [0 0 400 400] /Group << /S /Transparency /CS /DeviceGray >> /Resources << /Font << /F1 3 0 R >> >>",
                    format!("1 g BT /F1 30 Tf 20 200 Td ({SECRET}) Tj ET").as_bytes(),
                ),
            ),
        ],
    );
    assert_secure("o1-smask-shared-gs", &raw, SECRET);
}

/// The same soft-mask group in two different graphics states (41 on page 0, 42 on page 1).
#[test]
fn o2_softmask_group_shared_by_two_extgstates() {
    let raw = doc(
        "",
        " /Resources << /Font << /F1 3 0 R >> /ExtGState << /GS1 41 0 R >> >>",
        " /Resources << /Font << /F1 3 0 R >> /ExtGState << /GS2 42 0 R >> >>",
        b"q /GS1 gs 0 0 1 rg 0 0 400 400 re f Q",
        b"BT /F1 12 Tf 72 300 Td (Kept page) Tj ET q /GS2 gs 1 0 0 rg 0 0 10 10 re f Q",
        &[
            (41, v("<< /Type /ExtGState /SMask << /S /Luminosity /G 40 0 R >> >>")),
            (42, v("<< /Type /ExtGState /CA 0.9 /SMask << /S /Luminosity /G 40 0 R >> >>")),
            (
                40,
                s(
                    "/Type /XObject /Subtype /Form /BBox [0 0 400 400] /Group << /S /Transparency /CS /DeviceGray >> /Resources << /Font << /F1 3 0 R >> >>",
                    format!("1 g BT /F1 30 Tf 20 200 Td ({SECRET}) Tj ET").as_bytes(),
                ),
            ),
        ],
    );
    assert_secure("o2-smask-two-gs", &raw, SECRET);
}

/// Two images (one per page) share one `/SMask` image whose samples spell the secret.
#[test]
fn o3_image_softmask_shared_by_two_images() {
    let raw = doc(
        "",
        " /Resources << /XObject << /Im1 43 0 R >> >>",
        " /Resources << /Font << /F1 3 0 R >> /XObject << /Im2 44 0 R >> >>",
        b"q 200 0 0 100 50 50 cm /Im1 Do Q",
        b"BT /F1 12 Tf 72 300 Td (Kept page) Tj ET q 20 0 0 10 10 10 cm /Im2 Do Q",
        &[
            (
                43,
                s(
                    "/Type /XObject /Subtype /Image /Width 16 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /SMask 45 0 R",
                    &[10u8; 16],
                ),
            ),
            (
                44,
                s(
                    "/Type /XObject /Subtype /Image /Width 16 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /SMask 45 0 R",
                    &[200u8; 16],
                ),
            ),
            (
                45,
                s(
                    "/Type /XObject /Subtype /Image /Width 16 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8",
                    SECRET.as_bytes(),
                ),
            ),
        ],
    );
    assert_secure("o3-image-smask", &raw, SECRET);
}

/// A push button on page 1 whose `/MK /I` icon is the form only page 0 draws visibly.
#[test]
fn o4_mk_icon_of_a_kept_button() {
    let raw = doc(
        " /AcroForm << /Fields [24 0 R] /DA (/F1 10 Tf 0 g) /DR << /Font << /F1 3 0 R >> >> >>",
        P0_DRAWS_FORM,
        &format!("{P1_PLAIN} /Annots [24 0 R]"),
        b"q 1 0 0 1 50 200 cm /FmS Do Q",
        KEPT,
        &[
            (
                24,
                v("<< /Type /Annot /Subtype /Widget /FT /Btn /Ff 65536 /T (b) /Rect [40 40 140 60] /P 6 0 R /MK << /I 31 0 R >> /AP << /N 25 0 R >> >>"),
            ),
            (
                25,
                s(
                    "/Type /XObject /Subtype /Form /BBox [0 0 100 20] /Resources << /Font << /F1 3 0 R >> >>",
                    b"BT /F1 10 Tf 2 5 Td (Press) Tj ET",
                ),
            ),
        ],
    );
    assert_secure("o4-mk-icon", &raw, SECRET);
}

/// The down appearance (`/AP /D`) of a widget on page 1 is page 0's form.
#[test]
fn o5_down_appearance_of_a_kept_widget() {
    let raw = doc(
        " /AcroForm << /Fields [24 0 R] /DA (/F1 10 Tf 0 g) /DR << /Font << /F1 3 0 R >> >> >>",
        P0_DRAWS_FORM,
        &format!("{P1_PLAIN} /Annots [24 0 R]"),
        b"q 1 0 0 1 50 200 cm /FmS Do Q",
        KEPT,
        &[
            (
                24,
                v("<< /Type /Annot /Subtype /Widget /FT /Btn /Ff 65536 /T (b) /Rect [40 40 140 60] /P 6 0 R /AP << /N 25 0 R /D 31 0 R >> >>"),
            ),
            (
                25,
                s(
                    "/Type /XObject /Subtype /Form /BBox [0 0 100 20] /Resources << /Font << /F1 3 0 R >> >>",
                    b"BT /F1 10 Tf 2 5 Td (Press) Tj ET",
                ),
            ),
        ],
    );
    assert_secure("o5-down-ap", &raw, SECRET);
}

/// A widget in the form's `/Fields` that no page lists in `/Annots` (its `/P` is page 1), whose
/// appearance is page 0's form.
#[test]
fn o6_unlisted_widget_with_the_form_as_appearance() {
    let raw = doc(
        " /AcroForm << /Fields [26 0 R] /DA (/F1 10 Tf 0 g) /DR << /Font << /F1 3 0 R >> >> >>",
        P0_DRAWS_FORM,
        P1_PLAIN,
        b"q 1 0 0 1 50 200 cm /FmS Do Q",
        KEPT,
        &[(
            26,
            v("<< /Type /Annot /Subtype /Widget /FT /Tx /T (u) /V (v) /Rect [40 40 340 90] /P 6 0 R /AP << /N 31 0 R >> >>"),
        )],
    );
    assert_secure("o6-unlisted-widget", &raw, SECRET);
}

/// A Type 3 font both pages use: glyph `a` (only page 0 shows it) draws the secret form through
/// the font's resources; page 1 shows only glyph `b`.
#[test]
fn o7_type3_glyph_draws_the_form() {
    let t3 = " /Font << /F1 3 0 R /T3 46 0 R >>";
    let raw = doc(
        "",
        &format!(" /Resources <<{t3} >>"),
        &format!(" /Resources <<{t3} >>"),
        b"BT /T3 1 Tf 50 200 Td (a) Tj ET",
        b"BT /F1 12 Tf 72 300 Td (Kept page) Tj ET BT /T3 1 Tf 50 100 Td (b) Tj ET",
        &[
            (
                46,
                v("<< /Type /Font /Subtype /Type3 /FontBBox [0 0 300 50] /FontMatrix [1 0 0 1 0 0] /CharProcs << /a 47 0 R /b 48 0 R >> /Encoding << /Type /Encoding /Differences [97 /a /b] >> /FirstChar 97 /LastChar 98 /Widths [300 10] /Resources << /XObject << /FmS 31 0 R >> >> >>"),
            ),
            (47, s("", b"300 0 0 0 300 50 d1 /FmS Do")),
            (48, s("", b"10 0 0 0 10 10 d1 0 0 10 10 re f")),
        ],
    );
    assert_secure("o7-type3-glyph", &raw, SECRET);
}

/// A popup listed on page 1 whose parent is a note listed only on page 0 (its text the secret).
#[test]
fn o8_popup_on_kept_page_of_a_note_on_the_flat_page() {
    let raw = doc(
        "",
        &format!("{P1_PLAIN} /Annots [50 0 R]"),
        &format!("{P1_PLAIN} /Annots [51 0 R]"),
        b"BT /F1 12 Tf 72 300 Td (Flat page) Tj ET",
        KEPT,
        &[
            (
                50,
                v(&format!("<< /Type /Annot /Subtype /Text /Rect [10 10 30 30] /Contents ({SECRET}) /Popup 51 0 R >>")),
            ),
            (
                51,
                v("<< /Type /Annot /Subtype /Popup /Rect [40 40 200 120] /Parent 50 0 R >>"),
            ),
        ],
    );
    assert_secure("o8-popup-parent", &raw, SECRET);
}
