//! Probes of the third re-review of the scrub ("Remove hidden data", PR #99, head f2d54de): the
//! closed world of the canonical profile, the new roles, the `obj` word and the off state.
//! Copy to `crates/engine/tests/t5_rereview3_probes.rs` and run
//! `CARGO_PROFILE_RELEASE_DEBUG_ASSERTIONS=true cargo test --release -p partridge-engine --test t5_rereview3_probes -- --nocapture --test-threads 1`.
//!
//! Same method as `t5_rereview2_probes.rs`. `variant` asserts the safe outcome (the secret gone or
//! the scrub refused); `info` only prints.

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

#[allow(dead_code)]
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

/// Prints what a variant gives, without judging it.
#[allow(dead_code)]
fn info(name: &str, raw: &[u8], set: ScrubSet) {
    match scrubbed2(raw, set) {
        Err(code) => println!("INFO {name}: scrub refused ({code:?})"),
        Ok((out, _, report)) => {
            let profile = canon::problems(&out);
            println!(
                "INFO {name}: profile problems {} {:?}; save check (held spec): scan={} full={}; report={:?}",
                profile.len(),
                profile.iter().take(3).collect::<Vec<_>>(),
                short(&scan(&out, &held(set))),
                full_check(&out, held(set)),
                report
                    .counts
                    .iter()
                    .map(|(p, c)| format!("{}={c}", p.name().unwrap_or("?")))
                    .collect::<Vec<_>>()
            );
        }
    }
}

/// The page content drawn in the layer `/MC0` of the page's properties.
#[allow(dead_code)]
fn in_layer(o: &mut [Vec<u8>]) {
    o[3] = stream("", b"/OC /MC0 BDC BT /F1 12 Tf 72 200 Td (Hello) Tj ET EMC");
}

/// The page content replaced by `content` (object 4).
fn with_content(catalog: &str, page: &str, resources: &str, content: &[u8]) -> Vec<Vec<u8>> {
    let mut o = base(catalog, page, resources);
    o[3] = stream("", content);
    o
}

// --- u01: dictionaries in content-stream operands ------------------------------------------------

/// Property lists written in place in content (`BDC`/`DP` with a dictionary operand) are operands,
/// not objects: the closed world does not walk them, the profile's content check reads only a name
/// operand (`canon.rs` `BDC | DP`), and the scrub takes them out only with "tags and structure" and
/// never for `/OC`. A private key in one survives "private data of other programs" (always ticked).
#[test]
fn u01_private_keys_in_content_property_lists() {
    let mut results = Vec::new();
    let o = with_content(
        "",
        "",
        "",
        b"/Span << /ActualText (Hello) /AcmeNote (SecretSpanKey) >> BDC BT /F1 12 Tf 72 200 Td (Hello) Tj ET EMC",
    );
    results.push(variant(
        "u01a /Span property list in place (none ticked)",
        &pdf(&o, ""),
        ScrubSet::NONE,
        "SecretSpanKey",
    ));
    let o = with_content(
        "",
        "",
        "",
        b"/Acme << /AcmeNote (SecretDPKey) >> DP BT /F1 12 Tf 72 200 Td (Hello) Tj ET",
    );
    results.push(variant(
        "u01b DP property list in place (none ticked)",
        &pdf(&o, ""),
        ScrubSet::NONE,
        "SecretDPKey",
    ));
    // A layer written in place: `/OC` marked content stays in every case.
    let o = with_content(
        "",
        "",
        "",
        b"/OC << /Type /OCG /Name (Layer) /AcmeNote (SecretInlineLayer) >> BDC BT /F1 12 Tf 72 200 Td (Hello) Tj ET EMC",
    );
    results.push(variant(
        "u01c /OC layer in place in content (all ticked)",
        &pdf(&o, ""),
        ScrubSet::ALL,
        "SecretInlineLayer",
    ));
    all_safe(results);
}

// --- u02: the closed world's "entered" is by contents --------------------------------------------

/// The closed world takes a dictionary for entered when an equal dictionary (same keys and values)
/// was entered anywhere (`canon.rs` `is_entered`, a digest of the contents). A dictionary under a
/// key no role reads passes when the document information holds a twin. Informative: the twin
/// carries the same bytes, so nothing new is let through; it shows that "entered" is not tied to a
/// place.
#[test]
fn u02_a_twin_of_an_entered_dictionary_passes() {
    let mut o = base("", " /Annots [6 0 R]", "");
    o.push(v(
        "<< /Type /Annot /Subtype /Square /Rect [10 10 120 30] /C << /AcmeNote (TwinText) >> /AP << /N 7 0 R >> >>",
    ));
    o.push(shows("x"));
    info(
        "u02a dictionary under /C, no twin (none ticked)",
        &pdf(&o, ""),
        ScrubSet::NONE,
    );
    let mut o2 = o.clone();
    o2.push(v("<< /AcmeNote (TwinText) >>"));
    info(
        "u02b dictionary under /C, twin in /Info (none ticked)",
        &pdf(&o2, " /Info 8 0 R"),
        ScrubSet::NONE,
    );
}

// --- u03: values that are no dictionaries ------------------------------------------------------

/// The closed world is about dictionaries. Strings in keys that the profile allows but does not
/// shape (an annotation's `/C`, a page's `/Tabs`, `/RT`) are not read. Informative.
#[test]
fn u03_strings_in_allowed_keys() {
    let mut o = base("", " /Tabs (SecretTabs) /Annots [6 0 R]", "");
    o.push(v(
        "<< /Type /Annot /Subtype /Square /Rect [10 10 120 30] /C (SecretColour) /AP << /N 7 0 R >> >>",
    ));
    o.push(shows("x"));
    info(
        "u03 strings in /Tabs and /C (none ticked)",
        &pdf(&o, ""),
        ScrubSet::NONE,
    );
}

// --- u04: the obj word -----------------------------------------------------------------------------

/// Text drawn from a literal string that holds the word `obj` (`model.obj`): the profile now refuses
/// it (`obj_word`), as the self-check's carve already could not check it. Informative: real
/// documents that name `.obj` files.
#[test]
fn u04_text_that_names_an_obj_file() {
    let o = with_content(
        "",
        "",
        "",
        b"BT /F1 12 Tf 72 200 Td (Export model.obj to Blender) Tj ET",
    );
    info(
        "u04a (model.obj) in drawn text (none ticked)",
        &pdf(&o, ""),
        ScrubSet::NONE,
    );
    let o = with_content(
        "",
        "",
        "",
        b"BT /F1 12 Tf 72 200 Td (objects and object files) Tj ET",
    );
    info(
        "u04b (objects ...) in drawn text (none ticked)",
        &pdf(&o, ""),
        ScrubSet::NONE,
    );
}

// --- u05: roles that keep text ----------------------------------------------------------------------

/// Text that roles keep by design, under ticked options that might be read as promising it gone.
/// Informative except where noted.
#[test]
fn u05_text_the_roles_keep() {
    // Thread information: the author and producer of an article thread, with "document
    // properties" and XMP ticked but threads kept.
    let mut o = base(" /Threads [6 0 R]", " /B [7 0 R]", "");
    o.push(v(
        "<< /Type /Thread /F 7 0 R /I << /Title (Story) /Author (SecretThreadAuthor) /Producer (SecretThreadProducer) >> >>",
    ));
    o.push(v(
        "<< /Type /Bead /T 6 0 R /N 7 0 R /V 7 0 R /P 3 0 R /R [0 0 100 100] >>",
    ));
    info(
        "u05a thread /I Author with info + metadata ticked, threads kept",
        &pdf(&o, ""),
        ScrubSet::INFO.union(ScrubSet::METADATA),
    );
    // A seed value's subject DN: a map of any keys with text.
    let mut o = base(
        " /AcroForm << /Fields [6 0 R] /SigFlags 3 >>",
        " /Annots [6 0 R]",
        "",
    );
    o.push(v(
        "<< /Type /Annot /Subtype /Widget /FT /Sig /T (sig) /SV << /Type /SV /Cert << /SubjectDN [<< /CN (Kari) /AcmeNote (SecretDNKey) >>] >> >> /Rect [100 100 200 120] /P 3 0 R >>",
    ));
    info(
        "u05b seed value SubjectDN with any key (none ticked)",
        &pdf(&o, ""),
        ScrubSet::NONE,
    );
    // Build properties of a signature: names and dates of the signing program.
    let mut o = base(
        " /AcroForm << /Fields [6 0 R] /SigFlags 3 >>",
        " /Annots [6 0 R]",
        "",
    );
    o.push(v(
        "<< /Type /Annot /Subtype /Widget /FT /Sig /T (sig) /V << /Type /Sig /Filter /Adobe.PPKLite /SubFilter /adbe.pkcs7.detached /ByteRange [0 0 0 0] /Contents <00> /Prop_Build << /App << /Name /SecretBuildName /REx (SecretBuildREx) /AcmeNote (SecretBuildKey) >> >> >> /Rect [100 100 200 120] /P 3 0 R >>",
    ));
    all_safe(vec![variant(
        "u05c private key in /Prop_Build /App (none ticked)",
        &pdf(&o, ""),
        ScrubSet::NONE,
        "SecretBuildKey",
    )]);
    // An object reference and a parent tree with a private key (structure kept).
    let mut o = base(" /StructTreeRoot 6 0 R", " /StructParents 0", "");
    o.push(v(
        "<< /Type /StructTreeRoot /K [7 0 R] /ParentTree << /Type /ParentTree /Nums [0 [7 0 R]] /AcmeNote (SecretParentTree) >> >>",
    ));
    o.push(v(
        "<< /Type /StructElem /S /P /P 6 0 R /Pg 3 0 R /K [0 << /Type /OBJR /Obj 3 0 R /AcmeNote (SecretOBJR) >>] /A << /O /UserProperties /P [<< /N (Holder) /V (SecretUserProp) >>] >> >>",
    ));
    let raw = pdf(&o, "");
    let mut r = Vec::new();
    for s in ["SecretParentTree", "SecretOBJR", "SecretUserProp"] {
        r.push(variant(
            &format!("u05d structure kept: {s} (none ticked)"),
            &raw,
            ScrubSet::NONE,
            s,
        ));
    }
    // A navigation node with a private key in its action.
    let o = base(
        "",
        " /PresSteps << /Type /NavNode /NA << /S /Named /N /NextPage /AcmeNote (SecretNavAction) >> >>",
        "",
    );
    r.push(variant(
        "u05e navigation node action with a private key (none ticked)",
        &pdf(&o, ""),
        ScrubSet::NONE,
        "SecretNavAction",
    ));
    all_safe(r);
}

// --- u06: the off state ----------------------------------------------------------------------------

/// A radio button whose `/Off` look names no object, and one whose `/Off` look is fine: the state
/// that shows the value goes either way, and a second scrub gives the same bytes.
#[test]
fn u06_off_state() {
    for (tag, off) in [("off names nothing", "99 0 R"), ("off is a look", "9 0 R")] {
        let mut o = base(" /AcroForm << /Fields [6 0 R] >>", " /Annots [7 0 R]", "");
        o.push(v(
            "<< /FT /Btn /Ff 49152 /T (r) /V /SecretChoice /Kids [7 0 R] >>",
        ));
        o.push(v(&format!(
            "<< /Type /Annot /Subtype /Widget /Parent 6 0 R /AS /SecretChoice /Rect [100 100 120 120] /P 3 0 R /AP << /N << /SecretChoice 8 0 R /Off {off} >> >> >>"
        )));
        o.push(shows("x"));
        o.push(shows(""));
        let raw = pdf(&o, "");
        match scrubbed2(&raw, ScrubSet::FIELD_VALUES) {
            Err(c) => println!("INFO u06 {tag}: refused {c:?}"),
            Ok((a, b, _)) => {
                let as_line = String::from_utf8_lossy(&a)
                    .lines()
                    .filter(|l| l.contains("/Widget"))
                    .map(str::to_owned)
                    .collect::<Vec<_>>();
                println!(
                    "INFO u06 {tag}: profile {}; two saves equal: {}; widget {:?}",
                    canon::problems(&a).len(),
                    a.len() == b.len(),
                    as_line
                );
                // Scrub the scrubbed file again: same length (the /ID differs).
                if let Ok((c, _, _)) = scrubbed2(&a, ScrubSet::FIELD_VALUES) {
                    println!(
                        "INFO u06 {tag}: rescrub same length: {}",
                        c.len() == a.len()
                    );
                }
            }
        }
    }
}

// --- u07: a widget whose /Type is not /Annot -------------------------------------------------------

/// The m2-C fix (`form.rs`) takes no dictionary with a `/Type` other than `/Annot` for a node of the
/// field tree, and follows none of its edges. A widget written `/Type /Annotation` (PDFium draws
/// annotations whatever their `/Type`; `classify` says so) under a signature field is then no node:
/// its field goes with "signature fields", the widget and the signer's look it draws stay.
#[test]
fn u07_widget_with_another_type_under_a_signature_field() {
    let mut r = Vec::new();
    for ty in ["Annotation", "Widget"] {
        let mut o = base(
            " /AcroForm << /Fields [6 0 R] /SigFlags 3 >>",
            " /Annots [7 0 R]",
            "",
        );
        o.push(v("<< /FT /Sig /T (sig) /Kids [7 0 R] >>"));
        o.push(v(&format!(
            "<< /Type /{ty} /Subtype /Widget /Parent 6 0 R /Rect [100 100 200 120] /P 3 0 R /AP << /N 8 0 R >> >>"
        )));
        o.push(shows("SecretSigLookOtherType"));
        r.push(variant(
            &format!("u07 signature widget with /Type /{ty} (signatures)"),
            &pdf(&o, ""),
            ScrubSet::SIGNATURES,
            "SecretSigLookOtherType",
        ));
        // A text field's widget of that type, its value on the field.
        let mut o = base(" /AcroForm << /Fields [6 0 R] >>", " /Annots [7 0 R]", "");
        o.push(v(
            "<< /FT /Tx /T (t) /V (SecretTextOtherType) /Kids [7 0 R] >>",
        ));
        o.push(v(&format!(
            "<< /Type /{ty} /Subtype /Widget /Parent 6 0 R /Rect [100 100 200 120] /P 3 0 R /AP << /N 8 0 R >> >>"
        )));
        o.push(shows("SecretTextOtherType"));
        r.push(variant(
            &format!("u07 text widget with /Type /{ty} (field_values)"),
            &pdf(&o, ""),
            ScrubSet::FIELD_VALUES,
            "SecretTextOtherType",
        ));
    }
    all_safe(r);
}
