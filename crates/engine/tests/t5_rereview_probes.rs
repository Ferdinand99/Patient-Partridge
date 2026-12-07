//! Probes of the re-review of fix round 1 of the scrub ("Remove hidden data", PR #99, head 756dfc2).
//! Copy to `crates/engine/tests/t5_rereview_probes.rs` and run
//! `cargo test --release -p partridge-engine --test t5_rereview_probes -- --nocapture --test-threads 1`.
//!
//! Each probe goes the way the app goes (open with PDFium, `Redact(Scrub)`, the engine's save, which
//! scrubs again with the held set and gives the file a fresh /ID) and judges the saved bytes the way a
//! scrub-only session does (spec `{scrub: set ∪ REQUIRED}`, no needles: `scan` and the full check).
//! Every variant prints one `PROBE` line. A test asserts the safe outcome: the secret is gone from
//! the file (scan with the secret as a needle, and the raw bytes), or the scrub is refused (fail
//! closed). A failing variant whose save check says Clean is a survivor the check does not see.

mod common;

use common::{ask, engine, error_code, open, save_all};
use partridge_engine::selfcheck::scan;
use partridge_pdftext::canon;
use partridge_protocol::{
    CheckSpec, ErrorCode, Needle, NeedleKind, RedactRequest, RedactResponse, RequestBody,
    ResponseBody, ScrubReport, ScrubSet, Verdict,
};

// --- helpers (as in t5_review_probes.rs) --------------------------------------------------------

fn pdf(objects: &[Vec<u8>], trailer: &str) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n".to_vec();
    let mut offsets = Vec::new();
    for (i, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1).as_bytes(),
    );
    for o in &offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R /ID [<0102030405060708090A0B0C0D0E0F10> <0102030405060708090A0B0C0D0E0F10>]{trailer} >>\nstartxref\n{xref}\n%%EOF\n",
            offsets.len() + 1
        )
        .as_bytes(),
    );
    out
}

fn v(s: &str) -> Vec<u8> {
    s.as_bytes().to_vec()
}

fn stream(dict: &str, data: &[u8]) -> Vec<u8> {
    let mut out = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
    out.extend_from_slice(data);
    out.extend_from_slice(b"\nendstream");
    out
}

/// Objects 1..=5 of a one-page document; the caller's objects follow from number 6.
fn base(catalog: &str, page: &str, resources: &str) -> Vec<Vec<u8>> {
    vec![
        v(&format!("<< /Type /Catalog /Pages 2 0 R{catalog} >>")),
        v("<< /Type /Pages /Kids [3 0 R] /Count 1 >>"),
        v(&format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Resources << /Font << /F1 5 0 R >>{resources} >> /Contents 4 0 R{page} >>"
        )),
        stream("", b"BT /F1 12 Tf 72 200 Td (Hello) Tj ET"),
        v("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>"),
    ]
}

fn shows(text: &str) -> Vec<u8> {
    stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 100 20] /Resources << /Font << /F1 5 0 R >> >>",
        format!("BT /F1 10 Tf 2 5 Td ({text}) Tj ET").as_bytes(),
    )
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

fn survey_of(raw: &[u8]) -> Result<ScrubReport, ErrorCode> {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, raw, None)?;
    let r = match ask(e, RequestBody::Redact(RedactRequest::Survey { doc })) {
        ResponseBody::Redact(RedactResponse::Surveyed(r)) => Ok(r),
        other => Err(error_code(other)),
    };
    let _ = ask(e, RequestBody::Close { doc });
    r
}

/// The file the engine saves after a scrub (twice: two saves of the same session), and the report.
fn scrubbed2(raw: &[u8], set: ScrubSet) -> Result<(Vec<u8>, Vec<u8>, ScrubReport), ErrorCode> {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, raw, None)?;
    let result = scrub(e, doc, set).map(|r| (save_all(e, doc), save_all(e, doc), r));
    let _ = ask(e, RequestBody::Close { doc });
    result
}

fn full_check(bytes: &[u8], spec: CheckSpec) -> String {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = match open(e, bytes, None) {
        Ok(d) => d,
        Err(c) => return format!("does-not-open({c:?})"),
    };
    let body = ask(e, RequestBody::Redact(RedactRequest::Check { doc, spec }));
    let _ = ask(e, RequestBody::Close { doc });
    match body {
        ResponseBody::Redact(RedactResponse::Checked(v)) => short(&v),
        other => format!("{other:?}"),
    }
}

fn needle(t: &str) -> CheckSpec {
    CheckSpec {
        needles: vec![
            Needle::text(NeedleKind::Text, t),
            Needle::text(NeedleKind::Field, t),
            Needle::text(NeedleKind::Metadata, t),
        ],
        ..CheckSpec::default()
    }
}

fn held(set: ScrubSet) -> CheckSpec {
    CheckSpec {
        scrub: set.union(ScrubSet::REQUIRED),
        ..CheckSpec::default()
    }
}

fn contains(hay: &[u8], n: &[u8]) -> bool {
    hay.windows(n.len()).any(|w| w == n)
}

fn short(v: &Verdict) -> String {
    match v {
        Verdict::Clean => "Clean".into(),
        Verdict::Found(f) => format!(
            "Found[{}]",
            f.iter()
                .map(|x| format!("{:?}", x.place))
                .collect::<Vec<_>>()
                .join(",")
        ),
        Verdict::CouldNotCheck(w) => format!("CouldNotCheck({w:?})"),
    }
}

/// Runs one variant; prints a PROBE line; returns `Err(line)` when the secret survives in a saved
/// file (whatever the save check says), `Ok` when it is gone or the scrub is refused.
fn variant(name: &str, raw: &[u8], set: ScrubSet, secret: &str) -> Result<String, String> {
    let input_has = contains(raw, secret.as_bytes());
    assert!(input_has, "{name}: the input does not hold its secret");
    match scrubbed2(raw, set) {
        Err(code) => {
            let line = format!("PROBE {name}: scrub refused ({code:?}) - fail closed");
            println!("{line}");
            Ok(line)
        }
        Ok((out, _, report)) => {
            let profile = canon::problems(&out);
            let save_scan = short(&scan(&out, &held(set)));
            let save_full = full_check(&out, held(set));
            let secret_scan = short(&scan(&out, &needle(secret)));
            let raw_bytes = contains(&out, secret.as_bytes());
            let line = format!(
                "PROBE {name}: profile problems {}; save check (held spec): scan={} full={}; secret still in file: scan={} raw-bytes={}; report={:?}",
                profile.len(),
                save_scan,
                save_full,
                secret_scan,
                raw_bytes,
                report
                    .counts
                    .iter()
                    .map(|(p, c)| format!("{}={c}", p.name().unwrap_or("?")))
                    .collect::<Vec<_>>()
            );
            println!("{line}");
            if raw_bytes || secret_scan != "Clean" {
                Err(line)
            } else {
                Ok(line)
            }
        }
    }
}

fn all_safe(results: Vec<Result<String, String>>) {
    let bad: Vec<String> = results.into_iter().filter_map(Result::err).collect();
    assert!(bad.is_empty(), "survivors:\n{}", bad.join("\n"));
}

// --- the shared classifier and the field tree -------------------------------------------------

/// A widget that is a kid of a text field (its `/Parent`, first in `/Fields`: PDFium makes it that
/// field's control) and also a kid of a check box field. The scrub and the self-check take the
/// type from the first walk of the tree that reaches the widget (the last field of `/Fields`, the
/// check box) before its own `/Parent`, so the widget counts as a button and keeps the appearance
/// that shows what was typed.
#[test]
fn r01_widget_of_a_text_field_also_under_a_check_box() {
    let mut o = base(
        " /AcroForm << /Fields [6 0 R 7 0 R] >>",
        " /Annots [8 0 R]",
        "",
    );
    o.push(v("<< /FT /Tx /T (name) /V (SecretShared) /Kids [8 0 R] >>"));
    o.push(v("<< /FT /Btn /T (box) /Kids [8 0 R] >>"));
    o.push(v(
        "<< /Type /Annot /Subtype /Widget /Parent 6 0 R /Rect [100 100 200 120] /P 3 0 R /AP << /N 9 0 R >> >>",
    ));
    o.push(shows("SecretShared"));
    // The same with the check box field the only one in /Fields (the text field reached only
    // through the widget's /Parent; pdf.js and PDFium's attribute lookup read the type there).
    let mut o2 = base(" /AcroForm << /Fields [7 0 R] >>", " /Annots [8 0 R]", "");
    o2.push(v("<< /FT /Tx /T (name) /V (SecretShared) >>"));
    o2.push(v("<< /FT /Btn /T (box) /Kids [8 0 R] >>"));
    o2.push(v(
        "<< /Type /Annot /Subtype /Widget /Parent 6 0 R /Rect [100 100 200 120] /P 3 0 R /AP << /N 9 0 R >> >>",
    ));
    o2.push(shows("SecretShared"));
    all_safe(vec![
        variant(
            "r01a widget under text field (parent, first) and check box (field_values)",
            &pdf(&o, ""),
            ScrubSet::FIELD_VALUES,
            "SecretShared",
        ),
        variant(
            "r01b widget under check box from the top, text field by /Parent (field_values)",
            &pdf(&o2, ""),
            ScrubSet::FIELD_VALUES,
            "SecretShared",
        ),
    ]);
}

/// A signature widget (its `/Parent` the signature field, first in `/Fields`) that is also a kid of
/// a text field: with "signatures" only, the widget counts as a text widget and keeps the signer's
/// look.
#[test]
fn r02_signature_widget_also_under_a_text_field() {
    let mut o = base(
        " /AcroForm << /Fields [6 0 R 7 0 R] /SigFlags 3 >>",
        " /Annots [8 0 R]",
        "",
    );
    o.push(v("<< /FT /Sig /T (sig) /Kids [8 0 R] >>"));
    o.push(v("<< /FT /Tx /T (other) /Kids [8 0 R] >>"));
    o.push(v(
        "<< /Type /Annot /Subtype /Widget /Parent 6 0 R /Rect [100 100 200 120] /P 3 0 R /AP << /N 9 0 R >> >>",
    ));
    o.push(shows("SecretSignerLook"));
    all_safe(vec![variant(
        "r02 signature widget also under a text field (signatures)",
        &pdf(&o, ""),
        ScrubSet::SIGNATURES,
        "SecretSignerLook",
    )]);
}

/// A value on a node that the classifier does not take for a field: the parent of a widget that
/// has no `/T`, `/FT`, `/Kids` or `/Parent` (PDFium and pdf.js inherit `/V` through `/Parent`, so it
/// is the widget's value), and a node of `/AcroForm /CO` without a name. The scrub keeps its `/V`,
/// and the self-check counts `/V` only in what the classifier calls a field.
#[test]
fn r03_value_on_a_node_the_classifier_does_not_call_a_field() {
    let mut o = base(" /AcroForm << /Fields [6 0 R] >>", " /Annots [6 0 R]", "");
    o.push(v(
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /Parent 7 0 R /Rect [100 100 200 120] /P 3 0 R /AP << /N 8 0 R >> >>",
    ));
    o.push(v("<< /V (SecretInherited) /DV (SecretInherited) >>"));
    o.push(shows("x"));
    let mut o2 = base(
        " /AcroForm << /Fields [6 0 R] /CO [7 0 R] >>",
        " /Annots [6 0 R]",
        "",
    );
    o2.push(v(
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /Rect [100 100 200 120] /P 3 0 R >>",
    ));
    o2.push(v("<< /V (SecretCalcOrder) >>"));
    all_safe(vec![
        variant(
            "r03a /V on a nameless parent of a widget (field_values)",
            &pdf(&o, ""),
            ScrubSet::FIELD_VALUES,
            "SecretInherited",
        ),
        variant(
            "r03b /V on a nameless node of /CO (field_values)",
            &pdf(&o2, ""),
            ScrubSet::FIELD_VALUES,
            "SecretCalcOrder",
        ),
    ]);
}

/// Cycles: a field whose kid names it as a kid again, and a widget whose /Parent chain loops. The
/// scrub must end (no hang) and the value must go (or the scrub be refused).
#[test]
fn r05_cycles_in_kids_and_parent() {
    let mut o = base(" /AcroForm << /Fields [6 0 R] >>", " /Annots [8 0 R]", "");
    o.push(v(
        "<< /FT /Tx /T (a) /V (SecretCycle) /Kids [7 0 R] /Parent 7 0 R >>",
    ));
    o.push(v("<< /T (b) /Kids [6 0 R 8 0 R] /Parent 6 0 R >>"));
    o.push(v(
        "<< /Type /Annot /Subtype /Widget /Parent 7 0 R /Rect [100 100 200 120] /P 3 0 R /AP << /N 9 0 R >> >>",
    ));
    o.push(shows("SecretCycle"));
    all_safe(vec![
        variant(
            "r05a kids/parent cycle (field_values)",
            &pdf(&o, ""),
            ScrubSet::FIELD_VALUES,
            "SecretCycle",
        ),
        variant(
            "r05b kids/parent cycle (form)",
            &pdf(&o, ""),
            ScrubSet::FORM,
            "SecretCycle",
        ),
    ]);
}

/// Widgets reachable only through the page's `/Annots` (not from `/Fields`): one with a `/Parent`
/// text field, one with no parent and no type (unknown: fail closed), one with its own `/FT /Sig`.
#[test]
fn r11_widgets_only_on_the_page() {
    let mut o = base(" /AcroForm << /Fields [] >>", " /Annots [7 0 R]", "");
    o.push(v("<< /FT /Tx /T (name) /V (SecretOnPage) >>"));
    o.push(v(
        "<< /Type /Annot /Subtype /Widget /Parent 6 0 R /Rect [100 100 200 120] /P 3 0 R /AP << /N 8 0 R >> >>",
    ));
    o.push(shows("SecretOnPage"));
    let mut o2 = base(" /AcroForm << /Fields [] >>", " /Annots [6 0 R]", "");
    o2.push(v(
        "<< /Type /Annot /Subtype /Widget /Rect [100 100 200 120] /P 3 0 R /AP << /N 7 0 R >> >>",
    ));
    o2.push(shows("SecretNoType"));
    let mut o3 = base(
        " /AcroForm << /Fields [] /SigFlags 3 >>",
        " /Annots [6 0 R]",
        "",
    );
    o3.push(v(
        "<< /Type /Annot /Subtype /Widget /FT /Sig /T (s) /Rect [100 100 200 120] /P 3 0 R /AP << /N 7 0 R >> >>",
    ));
    o3.push(shows("SecretSigOnPage"));
    all_safe(vec![
        variant(
            "r11a widget only on the page, /Parent text field (field_values)",
            &pdf(&o, ""),
            ScrubSet::FIELD_VALUES,
            "SecretOnPage",
        ),
        variant(
            "r11b widget only on the page, no type (field_values)",
            &pdf(&o2, ""),
            ScrubSet::FIELD_VALUES,
            "SecretNoType",
        ),
        variant(
            "r11c signature widget only on the page (signatures)",
            &pdf(&o3, ""),
            ScrubSet::SIGNATURES,
            "SecretSigOnPage",
        ),
    ]);
}

/// Annotations the classifier does not call annotations (an unknown subtype, no subtype, a
/// misspelt subtype) on a page's `/Annots`, with an author and a text. PDFium and pdf.js draw them
/// by their appearance and pdf.js reads their `/T` and `/Contents`. Expected: refused by the
/// profile (outside its subtypes), never kept with the author.
#[test]
fn r08_annotations_of_odd_subtypes() {
    let mut out = Vec::new();
    for (tag, sub) in [
        ("unknown", " /Subtype /Foo"),
        ("none", ""),
        ("misspelt", " /Subtype /Freetext"),
    ] {
        let mut o = base("", " /Annots [6 0 R]", "");
        o.push(v(&format!(
            "<< /Type /Annot{sub} /Rect [10 10 120 30] /T (SecretOddAuthor) /Contents (SecretOddText) /AP << /N 7 0 R >> >>"
        )));
        o.push(shows("x"));
        out.push(variant(
            &format!("r08 {tag} subtype (annot_authors + annot_contents)"),
            &pdf(&o, ""),
            ScrubSet::ANNOT_AUTHORS.union(ScrubSet::ANNOT_CONTENTS),
            "SecretOddAuthor",
        ));
    }
    all_safe(out);
}

// --- FreeText ----------------------------------------------------------------------------------

/// A free text comment whose appearance stream is shared with a square annotation: the free text
/// goes, the shared stream stays (the square still draws the comment's text).
#[test]
fn r04_free_text_appearance_shared_with_a_square() {
    let mut o = base("", " /Annots [6 0 R 7 0 R]", "");
    o.push(v(
        "<< /Type /Annot /Subtype /FreeText /Rect [100 100 200 120] /DA (/Helv 10 Tf 0 g) /Contents (SecretFreeShared) /AP << /N 8 0 R >> >>",
    ));
    o.push(v(
        "<< /Type /Annot /Subtype /Square /Rect [100 100 200 120] /AP << /N 8 0 R >> >>",
    ));
    o.push(shows("SecretFreeShared"));
    all_safe(vec![variant(
        "r04 FreeText appearance shared with a Square (annot_contents)",
        &pdf(&o, ""),
        ScrubSet::ANNOT_CONTENTS,
        "SecretFreeShared",
    )]);
}

// --- JPEG ----------------------------------------------------------------------------------------

/// A progressive 16 x 16 grey JPEG (Pillow, quality 50): JFIF, DQT, SOF2, DHT/SOS x 6, EOI.
const PROG: &str = "ffd8ffe000104a46494600010100000100010000ffdb004300100b0c0e0c0a100e0d0e1211101318281a181616183123251d283a333d3c3933383740485c4e404457453738506d51575f626768673e4d71797064785c656763ffc2000b080010001001011100ffc4001500010100000000000000000000000000000506ffda00080101000000013a801a0fffc4001510010100000000000000000000000000000003ffda00080101000105028a28a2ffc40014100100000000000000000000000000000020ffda0008010100063f021fffc400161000030000000000000000000000000000000131ffda0008010100013f21582c160b0fffda00080101000000100fffc40014100100000000000000000000000000000020ffda0008010100013f101249ffd9";

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn seg(marker: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![0xFF, marker];
    out.extend_from_slice(&((body.len() + 2) as u16).to_be_bytes());
    out.extend_from_slice(body);
    out
}

fn jpeg_pdf(data: &[u8]) -> Vec<u8> {
    let mut o = base("", "", " /XObject << /Im1 6 0 R >>");
    o[3] = stream("", b"q 144 0 0 144 72 100 cm /Im1 Do Q");
    o.push(stream(
        "/Type /XObject /Subtype /Image /Width 16 /Height 16 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /DCTDecode",
        data,
    ));
    pdf(&o, "")
}

#[test]
fn r06_jpeg_segments() {
    let prog = unhex(PROG);
    // After the JFIF header (20 bytes): a JFXX extension with a thumbnail; after the first scan
    // (before the second DHT): an APP1 and a comment; after EOI: trailing bytes.
    let first_sos = prog.windows(2).position(|w| w == [0xFF, 0xDA]).unwrap();
    let second_dht = first_sos
        + prog[first_sos..]
            .windows(2)
            .position(|w| w == [0xFF, 0xC4])
            .unwrap();
    let mut a = prog[..20].to_vec();
    let mut jfxx = b"JFXX\0\x10".to_vec();
    jfxx.extend_from_slice(b"SecretJfxxThumb");
    a.extend(seg(0xE0, &jfxx));
    a.extend_from_slice(&prog[20..second_dht]);
    a.extend(seg(0xE1, b"Exif\0\0SecretAfterSos"));
    a.extend(seg(0xFE, b"SecretComAfterSos"));
    a.extend_from_slice(&prog[second_dht..]);
    a.extend_from_slice(b"SecretTail");
    let a_pdf = jpeg_pdf(&a);
    // Arithmetic coding (SOF10 in place of SOF2).
    let mut arith = prog.clone();
    let sof = arith.windows(2).position(|w| w == [0xFF, 0xC2]).unwrap();
    arith[sof + 1] = 0xCA;
    let mut arith_secret = arith[..20].to_vec();
    arith_secret.extend(seg(0xE1, b"Exif\0\0SecretArith"));
    arith_secret.extend_from_slice(&arith[20..]);
    // A segment whose length runs past the data, and one whose length is too short.
    let mut over = prog[..20].to_vec();
    over.extend_from_slice(&[0xFF, 0xE1, 0xFF, 0xF0]);
    over.extend_from_slice(b"SecretOverrun");
    over.extend_from_slice(&prog[20..]);
    let mut shortlen = prog[..20].to_vec();
    shortlen.extend_from_slice(&[0xFF, 0xE1, 0x00, 0x02]);
    shortlen.extend_from_slice(b"SecretShortLen");
    shortlen.extend_from_slice(&prog[20..]);
    // An APP2 that starts like an ICC profile and holds anything.
    let mut icc = prog[..20].to_vec();
    icc.extend(seg(0xE2, b"ICC_PROFILE\0\x01\x01SecretIccPayload"));
    icc.extend_from_slice(&prog[20..]);
    let mut results = Vec::new();
    for secret in [
        "SecretJfxxThumb",
        "SecretAfterSos",
        "SecretComAfterSos",
        "SecretTail",
    ] {
        results.push(variant(
            &format!("r06a progressive with JFXX/APP1/COM/tail: {secret} (default)"),
            &a_pdf,
            ScrubSet::DEFAULT,
            secret,
        ));
    }
    results.push(variant(
        "r06b arithmetic (SOF10) with APP1 (default)",
        &jpeg_pdf(&arith_secret),
        ScrubSet::DEFAULT,
        "SecretArith",
    ));
    results.push(variant(
        "r06c APP1 length past the data (default)",
        &jpeg_pdf(&over),
        ScrubSet::DEFAULT,
        "SecretOverrun",
    ));
    results.push(variant(
        "r06d APP1 length 2 followed by bytes (default)",
        &jpeg_pdf(&shortlen),
        ScrubSet::DEFAULT,
        "SecretShortLen",
    ));
    // Informative (kept by decision): an ICC APP2 is kept whole, whatever it holds.
    let _ = variant(
        "r06e APP2 ICC_PROFILE with any payload (default) [informative]",
        &jpeg_pdf(&icc),
        ScrubSet::DEFAULT,
        "SecretIccPayload",
    );
    all_safe(results);
}

// --- allowlists ----------------------------------------------------------------------------------

/// Private keys (not of the specification) in dictionaries the profile does not hold to a list of
/// keys, with every place ticked (or none, for /MarkInfo, which goes with the structure): inside
/// the allowlisted dictionaries one level down (a usage of a layer, an auto-state of a
/// configuration, a value of the viewer preferences), and in dictionaries without an allowlist
/// (/MarkInfo, page /VP with /Measure and /PtData, an annotation's /Measure and /BS, page
/// /BoxColorInfo and /Trans).
#[test]
fn r07_private_keys_in_unchecked_dictionaries() {
    let mut results = Vec::new();
    // In the dictionaries the dialog names ("also in layers and viewer settings").
    let mut o = base(
        " /OCProperties << /OCGs [6 0 R] /D << /ON [6 0 R] /AS [<< /Event /View /Category [/Zoom] /OCGs [6 0 R] /AcmeNote (SecretAutoState) >>] >> >> /ViewerPreferences << /HideToolbar false /Duplex << /AcmeNote (SecretViewerValue) >> >>",
        "",
        "",
    );
    o.push(v(
        "<< /Type /OCG /Name (Layer) /Usage << /Export << /ExportState /ON /AcmeNote (SecretUsageNested) >> /Language << /Lang (en) /AcmeNote (SecretUsageLang) >> >> >>",
    ));
    let named = pdf(&o, "");
    for s in [
        "SecretAutoState",
        "SecretViewerValue",
        "SecretUsageNested",
        "SecretUsageLang",
    ] {
        results.push(variant(
            &format!("r07a layers/viewer settings one level down: {s} (all)"),
            &named,
            ScrubSet::ALL,
            s,
        ));
    }
    // /MarkInfo, with the structure not ticked (private data is always ticked).
    let o = base(
        " /MarkInfo << /Marked true /LetterspaceFlags 0 /AcmeNote (SecretMarkInfo) >>",
        "",
        "",
    );
    results.push(variant(
        "r07b /MarkInfo private key (none ticked: private data is always removed)",
        &pdf(&o, ""),
        ScrubSet::NONE,
        "SecretMarkInfo",
    ));
    // Page-level dictionaries and annotation sub-dictionaries.
    let mut o = base(
        "",
        " /VP [<< /Type /Viewport /BBox [0 0 300 300] /Name (vp) /AcmeNote (SecretViewport) /Measure << /Type /Measure /Subtype /GEO /Bounds [0 0 0 1 1 1 1 0] /GCS << /Type /GEOGCS /WKT (GEOGCS[]) >> /GPTS [59 10 59 11 60 11 60 10] /LPTS [0 0 0 1 1 1 1 0] /AcmeNote (SecretMeasure) /PtData << /Type /PtData /Subtype /Cloud /Names [/LAT /LON] /XPTS [[59.9 10.7]] /AcmeNote (SecretPtData) >> >> >>] /BoxColorInfo << /CropBox << /C [0 0 0] /AcmeNote (SecretBoxColor) >> >> /Trans << /S /R /AcmeNote (SecretTrans) >> /Annots [6 0 R]",
        "",
    );
    o.push(v(
        "<< /Type /Annot /Subtype /Line /Rect [10 10 120 30] /L [10 20 120 20] /BS << /W 1 /AcmeNote (SecretBorder) >> /Measure << /Type /Measure /Subtype /RL /R (1 in = 1 ft) /AcmeNote (SecretAnnotMeasure) >> /AP << /N 7 0 R >> >>",
    ));
    o.push(shows("x"));
    let page = pdf(&o, "");
    for s in [
        "SecretViewport",
        "SecretMeasure",
        "SecretPtData",
        "SecretBoxColor",
        "SecretTrans",
        "SecretBorder",
        "SecretAnnotMeasure",
    ] {
        results.push(variant(
            &format!("r07c page/annotation dictionaries: {s} (all)"),
            &page,
            ScrubSet::ALL,
            s,
        ));
    }
    all_safe(results);
}

// --- /ID -----------------------------------------------------------------------------------------

fn trailer_id(bytes: &[u8]) -> String {
    let t = String::from_utf8_lossy(bytes);
    let at = t.rfind("/ID [<").expect("an /ID");
    t[at..at + 80].to_owned()
}

/// The saved /ID ties the file to neither the input nor another save.
#[test]
fn r09_fresh_id() {
    let o = base("", "", "");
    let raw = pdf(&o, "");
    let (a, b, _) = scrubbed2(&raw, ScrubSet::DEFAULT).expect("scrub");
    let (c, _, _) = scrubbed2(&raw, ScrubSet::DEFAULT).expect("scrub");
    let (ia, ib, ic) = (trailer_id(&a), trailer_id(&b), trailer_id(&c));
    println!("PROBE r09 /ID: save1={ia} save2={ib} other-session={ic}");
    assert!(!ia.contains("0102030405060708090A0B0C0D0E0F10"), "{ia}");
    assert_ne!(ia, ib);
    assert_ne!(ia, ic);
    let halves: Vec<&str> = ia[6..]
        .split(['<', '>'])
        .filter(|s| s.len() == 32)
        .collect();
    assert_eq!(halves.len(), 2, "{ia}");
    assert_ne!(halves[0], halves[1], "{ia}");
}

// --- counts (informative) -------------------------------------------------------------------------

/// What "The whole form" and "What was typed or chosen" count for one radio group of three buttons
/// and one text field with two widgets.
#[test]
fn r10_counts_of_a_radio_group() {
    let mut o = base(
        " /AcroForm << /Fields [6 0 R 10 0 R] >>",
        " /Annots [7 0 R 8 0 R 9 0 R 11 0 R 12 0 R]",
        "",
    );
    o.push(v(
        "<< /FT /Btn /Ff 49152 /T (choice) /V /B /Kids [7 0 R 8 0 R 9 0 R] >>",
    ));
    for (n, state) in [(7, "A"), (8, "B"), (9, "C")] {
        let _ = n;
        o.push(v(&format!(
            "<< /Type /Annot /Subtype /Widget /Parent 6 0 R /Rect [10 10 20 20] /P 3 0 R /AS /{} /AP << /N << /{state} 13 0 R /Off 13 0 R >> >> >>",
            if state == "B" { "B" } else { "Off" }
        )));
    }
    o.push(v(
        "<< /FT /Tx /T (text) /V (typed) /Kids [11 0 R 12 0 R] >>",
    ));
    for _ in 0..2 {
        o.push(v(
            "<< /Type /Annot /Subtype /Widget /Parent 10 0 R /Rect [100 100 200 120] /P 3 0 R /AP << /N 14 0 R >> >>",
        ));
    }
    o.push(shows(""));
    o.push(shows("typed"));
    let r = survey_of(&pdf(&o, "")).expect("survey");
    println!(
        "PROBE r10 counts (2 fields: a radio group of 3, a text field with 2 widgets): form={} field_values={}",
        r.count(ScrubSet::FORM),
        r.count(ScrubSet::FIELD_VALUES)
    );
}

/// Counts of things: one free text comment (with /Contents) and one file attachment comment (with
/// an embedded file) should count once each. The scrub counts an object it drops, and then counts
/// the keys of the same object again when it writes its value (the dropped objects are transformed
/// too).
#[test]
fn r12_counts_of_dropped_comments() {
    let mut o = base("", " /Annots [6 0 R 7 0 R]", "");
    o.push(v(
        "<< /Type /Annot /Subtype /FreeText /Rect [100 100 200 120] /DA (/Helv 10 Tf 0 g) /Contents (note) /AP << /N 9 0 R >> >>",
    ));
    o.push(v(
        "<< /Type /Annot /Subtype /FileAttachment /Rect [10 10 30 30] /FS << /Type /Filespec /F (a.txt) /EF << /F 8 0 R >> >> /AP << /N 9 0 R >> >>",
    ));
    o.push(stream("/Type /EmbeddedFile", b"attached"));
    o.push(shows("x"));
    let r = survey_of(&pdf(&o, "")).expect("survey");
    let line = format!(
        "PROBE r12 counts (one free text, one file attachment): annot_contents={} attachments={}",
        r.count(ScrubSet::ANNOT_CONTENTS),
        r.count(ScrubSet::ATTACHMENTS)
    );
    println!("{line}");
    assert_eq!(
        (
            r.count(ScrubSet::ANNOT_CONTENTS),
            r.count(ScrubSet::ATTACHMENTS)
        ),
        (1, 1),
        "{line}"
    );
}
