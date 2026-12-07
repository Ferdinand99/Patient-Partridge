//! Probes of the second re-review of the scrub ("Remove hidden data", PR #99, head baba79c): fix
//! round 2 (the shared reading of the form in `pdftext::form`, the allowlists of `pdftext::shapes`).
//! Copy to `crates/engine/tests/t5_rereview2_probes.rs` and run
//! `CARGO_PROFILE_RELEASE_DEBUG_ASSERTIONS=true cargo test --release -p partridge-engine --test t5_rereview2_probes -- --nocapture --test-threads 1`.
//!
//! Same method as `t5_rereview_probes.rs`: each variant goes the way the app goes (open with PDFium,
//! `Redact(Scrub)`, two engine saves) and the saved bytes are judged as a scrub-only session judges
//! them (held spec, no needles: scan and full check). A test asserts the safe outcome: the secret is
//! gone from the saved file, or the scrub is refused. `s06` checks the shapes directly, `s07` only
//! prints (informative).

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
fn in_layer(o: &mut [Vec<u8>]) {
    o[3] = stream("", b"/OC /MC0 BDC BT /F1 12 Tf 72 200 Td (Hello) Tj ET EMC");
}

// --- s01: layers that the allowlists do not reach -------------------------------------------------

/// Private keys in layer dictionaries that are layers to PDFium and pdf.js but that the scrub and
/// the profile find only by `/Type /OCG` or `/Type /OCMD` (direct): a group without `/Type`
/// (PDFium's `CheckOCGDictVisible` reads a missing type as `OCG`, pdf.js reads every entry of
/// `/OCGs`), a group whose `/Type` is an indirect name, an entry of `/Order` that names a dictionary
/// of no type, and a dictionary that a membership's `/VE` names. "Private data of other programs
/// (also in layers and viewer settings)" is always ticked.
#[test]
fn s01_layers_the_allowlists_do_not_reach() {
    let mut results = Vec::new();
    // a: a group with no /Type.
    let mut o = base(
        " /OCProperties << /OCGs [6 0 R] /D << /ON [6 0 R] /Order [6 0 R] >> >>",
        "",
        " /Properties << /MC0 6 0 R >>",
    );
    in_layer(&mut o);
    o.push(v(
        "<< /Name (Layer) /AcmeNote (SecretUntypedOCG) /Usage << /Export << /ExportState /ON /AcmeNote (SecretUntypedUsage) >> >> >>",
    ));
    let a = pdf(&o, "");
    for s in ["SecretUntypedOCG", "SecretUntypedUsage"] {
        results.push(variant(
            &format!("s01a group without /Type: {s} (none ticked)"),
            &a,
            ScrubSet::NONE,
            s,
        ));
    }
    // b: a group whose /Type is an indirect name.
    let mut o = base(
        " /OCProperties << /OCGs [6 0 R] /D << /ON [6 0 R] >> >>",
        "",
        " /Properties << /MC0 6 0 R >>",
    );
    in_layer(&mut o);
    o.push(v(
        "<< /Type 7 0 R /Name (Layer) /AcmeNote (SecretIndirectType) >>",
    ));
    o.push(v("/OCG"));
    results.push(variant(
        "s01b group whose /Type is an indirect /OCG (none ticked)",
        &pdf(&o, ""),
        ScrubSet::NONE,
        "SecretIndirectType",
    ));
    // c: an entry of /Order that names a dictionary of no type.
    let mut o = base(
        " /OCProperties << /OCGs [6 0 R] /D << /ON [6 0 R] /Order [6 0 R 7 0 R] >> >>",
        "",
        " /Properties << /MC0 6 0 R >>",
    );
    in_layer(&mut o);
    o.push(v("<< /Type /OCG /Name (Layer) >>"));
    o.push(v("<< /AcmeNote (SecretOrderEntry) >>"));
    results.push(variant(
        "s01c /Order names a dictionary of no type (none ticked)",
        &pdf(&o, ""),
        ScrubSet::NONE,
        "SecretOrderEntry",
    ));
    // d: a membership dictionary whose /VE names a dictionary of no type.
    let mut o = base(
        " /OCProperties << /OCGs [6 0 R] /D << /ON [6 0 R] >> >>",
        "",
        " /Properties << /MC0 7 0 R >>",
    );
    in_layer(&mut o);
    o.push(v("<< /Type /OCG /Name (Layer) >>"));
    o.push(v("<< /Type /OCMD /VE [/And 6 0 R 8 0 R] >>"));
    o.push(v("<< /Name (Other) /AcmeNote (SecretVisibilityTerm) >>"));
    results.push(variant(
        "s01d /VE names a dictionary of no type (none ticked)",
        &pdf(&o, ""),
        ScrubSet::NONE,
        "SecretVisibilityTerm",
    ));
    all_safe(results);
}

/// Regression guard: an inline membership dictionary in an annotation's `/OC` (typed) is cut by the
/// scrub (the profile does not key-check it: `shaped_objects` reads objects only).
#[test]
fn s01e_inline_membership_dictionary_is_cut() {
    let mut o = base(
        " /OCProperties << /OCGs [6 0 R] /D << /ON [6 0 R] >> >>",
        " /Annots [7 0 R]",
        "",
    );
    o.push(v("<< /Type /OCG /Name (Layer) >>"));
    o.push(v(
        "<< /Type /Annot /Subtype /Square /Rect [10 10 120 30] /OC << /Type /OCMD /OCGs [6 0 R] /AcmeNote (SecretInlineOCMD) >> /AP << /N 8 0 R >> >>",
    ));
    o.push(shows("x"));
    all_safe(vec![variant(
        "s01e inline typed OCMD in /OC (none ticked)",
        &pdf(&o, ""),
        ScrubSet::NONE,
        "SecretInlineOCMD",
    )]);
}

// --- s02: names given by reference --------------------------------------------------------------

/// `/Subtype` and `/FT` written as references to a name. The shared classifier reads both only when
/// they are direct (`DictView::name_of`); the profile (`dget`), pdf.js (`Dict.get`) and PDFium's
/// field attribute lookup (`GetString` of a reference) follow the reference. So a free text comment,
/// a comment, a pop-up and a signature field of this kind are none of these to the scrub and the
/// self-check, and inside the profile.
#[test]
fn s02_subtype_and_field_type_by_reference() {
    let mut results = Vec::new();
    // a: a free text comment.
    let mut o = base("", " /Annots [6 0 R]", "");
    o.push(v(
        "<< /Type /Annot /Subtype 7 0 R /Rect [10 10 120 30] /DA (/Helv 10 Tf 0 g) /T (SecretRefAuthor) /Contents (SecretRefFreeText) /AP << /N 8 0 R >> >>",
    ));
    o.push(v("/FreeText"));
    o.push(shows("SecretRefFreeText"));
    let a = pdf(&o, "");
    for s in ["SecretRefAuthor", "SecretRefFreeText"] {
        results.push(variant(
            &format!(
                "s02a free text with /Subtype by reference: {s} (annot_authors + annot_contents)"
            ),
            &a,
            ScrubSet::ANNOT_AUTHORS.union(ScrubSet::ANNOT_CONTENTS),
            s,
        ));
    }
    // b: a text comment (its author).
    let mut o = base("", " /Annots [6 0 R]", "");
    o.push(v(
        "<< /Type /Annot /Subtype 7 0 R /Rect [10 10 30 30] /T (SecretRefTextAuthor) /M (D:20260101000000Z) /AP << /N 8 0 R >> >>",
    ));
    o.push(v("/Text"));
    o.push(shows("x"));
    results.push(variant(
        "s02b text comment with /Subtype by reference (annot_authors)",
        &pdf(&o, ""),
        ScrubSet::ANNOT_AUTHORS,
        "SecretRefTextAuthor",
    ));
    // c: a pop-up.
    let mut o = base("", " /Annots [6 0 R 7 0 R]", "");
    o.push(v(
        "<< /Type /Annot /Subtype /Text /Rect [10 10 30 30] /Popup 7 0 R /AP << /N 9 0 R >> >>",
    ));
    o.push(v(
        "<< /Type /Annot /Subtype 8 0 R /Rect [40 40 200 120] /Parent 6 0 R /Contents (SecretRefPopup) /Open true >>",
    ));
    o.push(v("/Popup"));
    o.push(shows("x"));
    results.push(variant(
        "s02c pop-up with /Subtype by reference (popups)",
        &pdf(&o, ""),
        ScrubSet::POPUPS,
        "SecretRefPopup",
    ));
    // d: a signature field whose /FT is a reference to /Sig (merged with its widget).
    let mut o = base(
        " /AcroForm << /Fields [6 0 R] /SigFlags 3 >>",
        " /Annots [6 0 R]",
        "",
    );
    o.push(v(
        "<< /Type /Annot /Subtype /Widget /FT 7 0 R /T (sig) /V 8 0 R /Rect [100 100 200 120] /P 3 0 R /AP << /N 9 0 R >> >>",
    ));
    o.push(v("/Sig"));
    o.push(v(
        "<< /Type /Sig /Filter /Adobe.PPKLite /SubFilter /adbe.pkcs7.detached /Name (SecretRefSignerName) /M (D:20260101000000Z) /ByteRange [0 0 0 0] /Contents <00> >>",
    ));
    o.push(shows("SecretRefSignerLook"));
    let d = pdf(&o, "");
    for s in ["SecretRefSignerLook", "SecretRefSignerName"] {
        results.push(variant(
            &format!("s02d signature field with /FT by reference: {s} (signatures)"),
            &d,
            ScrubSet::SIGNATURES,
            s,
        ));
    }
    // e: the same, the type on the parent field.
    let mut o = base(
        " /AcroForm << /Fields [6 0 R] /SigFlags 3 >>",
        " /Annots [8 0 R]",
        "",
    );
    o.push(v("<< /FT 7 0 R /T (sig) /Kids [8 0 R] >>"));
    o.push(v("/Sig"));
    o.push(v(
        "<< /Type /Annot /Subtype /Widget /Parent 6 0 R /Rect [100 100 200 120] /P 3 0 R /AP << /N 9 0 R >> >>",
    ));
    o.push(shows("SecretRefParentSig"));
    results.push(variant(
        "s02e signature parent with /FT by reference (signatures)",
        &pdf(&o, ""),
        ScrubSet::SIGNATURES,
        "SecretRefParentSig",
    ));
    all_safe(results);
}

// --- s03: dictionaries the profile does not enter -----------------------------------------------

/// Private keys in dictionaries that a scrubbed file keeps and that the profile reaches only through
/// keys it does not enter (so it never key-checks them): the catalog's `/Extensions`, an outline
/// item, a signature field's `/Lock`, an article thread's `/I`, a page's `/PresSteps`, the file
/// specification of a go-to-remote action. "Private data of other programs" is always ticked.
#[test]
fn s03_private_keys_in_dictionaries_the_profile_does_not_enter() {
    let mut results = Vec::new();
    let o = base(
        " /Extensions << /ADBE << /BaseVersion /1.7 /ExtensionLevel 3 /AcmeNote (SecretExtensions) >> >>",
        "",
        "",
    );
    results.push(variant(
        "s03a /Extensions (none ticked)",
        &pdf(&o, ""),
        ScrubSet::NONE,
        "SecretExtensions",
    ));
    let mut o = base(" /Outlines 6 0 R", "", "");
    o.push(v("<< /Type /Outlines /First 7 0 R /Last 7 0 R /Count 1 >>"));
    o.push(v(
        "<< /Title (Intro) /Parent 6 0 R /Dest [3 0 R /Fit] /AcmeNote (SecretOutlineItem) >>",
    ));
    results.push(variant(
        "s03b outline item (none ticked)",
        &pdf(&o, ""),
        ScrubSet::NONE,
        "SecretOutlineItem",
    ));
    let mut o = base(
        " /AcroForm << /Fields [6 0 R] /SigFlags 3 >>",
        " /Annots [6 0 R]",
        "",
    );
    o.push(v(
        "<< /Type /Annot /Subtype /Widget /FT /Sig /T (sig) /Lock << /Type /SigFieldLock /Action /All /AcmeNote (SecretLock) >> /Rect [100 100 200 120] /P 3 0 R >>",
    ));
    results.push(variant(
        "s03c signature field /Lock (field_values)",
        &pdf(&o, ""),
        ScrubSet::FIELD_VALUES,
        "SecretLock",
    ));
    let mut o = base(" /Threads [6 0 R]", " /B [7 0 R]", "");
    o.push(v(
        "<< /Type /Thread /F 7 0 R /I << /Title (Story) /AcmeNote (SecretThreadInfo) >> >>",
    ));
    o.push(v(
        "<< /Type /Bead /T 6 0 R /N 7 0 R /V 7 0 R /P 3 0 R /R [0 0 100 100] >>",
    ));
    results.push(variant(
        "s03d article thread /I (none ticked)",
        &pdf(&o, ""),
        ScrubSet::NONE,
        "SecretThreadInfo",
    ));
    let o = base(
        "",
        " /PresSteps << /Type /NavNode /Dur 1 /AcmeNote (SecretNavNode) >>",
        "",
    );
    results.push(variant(
        "s03e page /PresSteps (none ticked)",
        &pdf(&o, ""),
        ScrubSet::NONE,
        "SecretNavNode",
    ));
    let mut o = base("", " /Annots [6 0 R]", "");
    o.push(v(
        "<< /Type /Annot /Subtype /Link /Rect [10 10 120 30] /A << /S /GoToR /F << /Type /Filespec /F (other.pdf) /AcmeNote (SecretFileSpec) >> /D [0 /Fit] >> >>",
    ));
    results.push(variant(
        "s03f go-to-remote file specification (none ticked)",
        &pdf(&o, ""),
        ScrubSet::NONE,
        "SecretFileSpec",
    ));
    all_safe(results);
}

/// Regression guards: what the scrub takes out, or the profile refuses, among the dictionaries the
/// brief names (each must be gone or the scrub refused).
#[test]
fn s04_dictionaries_that_go_or_are_refused() {
    let mut results = Vec::new();
    let cases: Vec<(&str, Vec<Vec<u8>>, ScrubSet, &str)> = vec![
        (
            "s04a /AA on the page, catalog, annotation (none ticked)",
            {
                let mut o = base(
                    " /AA << /WC << /S /URI /URI (https://example.org/SecretAACatalog) >> >>",
                    " /AA << /O << /S /URI /URI (https://example.org/SecretAACatalog) >> >> /Annots [6 0 R]",
                    "",
                );
                o.push(v("<< /Type /Annot /Subtype /Link /Rect [0 0 9 9] /AA << /E << /S /URI /URI (https://example.org/SecretAACatalog) >> >> >>"));
                o
            },
            ScrubSet::NONE,
            "SecretAACatalog",
        ),
        (
            "s04b /Collection with an item (none ticked)",
            base(" /Collection << /Type /Collection /Schema << /Who << /Subtype /S /N (SecretCollection) >> >> >>", "", ""),
            ScrubSet::NONE,
            "SecretCollection",
        ),
        (
            "s04c /OutputIntents with a private key (none ticked)",
            base(" /OutputIntents [<< /Type /OutputIntent /S /GTS_PDFA1 /OutputConditionIdentifier (sRGB) /AcmeNote (SecretOutputIntent) >>]", "", ""),
            ScrubSet::NONE,
            "SecretOutputIntent",
        ),
        (
            "s04d /Legal and /Perms (none ticked)",
            base(" /Legal << /JavaScriptActions 0 /Attestation (SecretLegal) >> /Perms << /DocMDP << /Name (SecretLegal) >> >>", "", ""),
            ScrubSet::NONE,
            "SecretLegal",
        ),
        (
            "s04e /Requirements (none ticked)",
            base(" /Requirements [<< /Type /Requirement /S /EnableJavaScripts /AcmeNote (SecretRequirements) >>]", "", ""),
            ScrubSet::NONE,
            "SecretRequirements",
        ),
        (
            "s04f /DPartRoot (none ticked)",
            base(" /DPartRoot << /Type /DPartRoot /AcmeNote (SecretDPart) >>", "", ""),
            ScrubSet::NONE,
            "SecretDPart",
        ),
        (
            "s04g page /Group with a private key (none ticked)",
            base("", " /Group << /Type /Group /S /Transparency /AcmeNote (SecretGroup) >>", ""),
            ScrubSet::NONE,
            "SecretGroup",
        ),
        (
            "s04h page /SeparationInfo (none ticked)",
            base("", " /SeparationInfo << /Pages [3 0 R] /DeviceColorant /Cyan /AcmeNote (SecretSeparation) >>", ""),
            ScrubSet::NONE,
            "SecretSeparation",
        ),
        (
            "s04i page /Trans with a private key (none ticked)",
            base("", " /Trans << /S /Dissolve /D 1 /AcmeNote (SecretTransition) >>", ""),
            ScrubSet::NONE,
            "SecretTransition",
        ),
        (
            "s04j /IRT target with a private key (none ticked)",
            {
                let mut o = base("", " /Annots [6 0 R 7 0 R]", "");
                o.push(v("<< /Type /Annot /Subtype /Text /Rect [0 0 9 9] /AcmeNote (SecretIRT) >>"));
                o.push(v("<< /Type /Annot /Subtype /Text /Rect [20 0 29 9] /IRT 6 0 R /RT /R >>"));
                o
            },
            ScrubSet::NONE,
            "SecretIRT",
        ),
        (
            "s04k /AP state that is a private dictionary (none ticked)",
            {
                let mut o = base("", " /Annots [6 0 R]", "");
                o.push(v("<< /Type /Annot /Subtype /Square /Rect [0 0 9 9] /AS /On /AP << /N << /On 7 0 R /Off << /AcmeNote (SecretAPState) >> >> >> >>"));
                o.push(shows("x"));
                o
            },
            ScrubSet::NONE,
            "SecretAPState",
        ),
    ];
    for (name, o, set, secret) in cases {
        results.push(variant(name, &pdf(&o, ""), set, secret));
    }
    all_safe(results);
}

// --- s05: the shared reading of the form ---------------------------------------------------------

/// Edge cases of the field tree (regression guards: each must hold).
#[test]
fn s05_field_tree_edge_cases() {
    let mut results = Vec::new();
    // a: /Kids cycle that mixes fields and widgets; one way gives Btn, another Tx.
    let mut o = base(
        " /AcroForm << /Fields [6 0 R 9 0 R] >>",
        " /Annots [8 0 R]",
        "",
    );
    o.push(v("<< /FT /Btn /T (a) /Kids [7 0 R] /Parent 7 0 R >>"));
    o.push(v("<< /T (b) /Kids [6 0 R 8 0 R] /Parent 6 0 R >>"));
    o.push(v(
        "<< /Type /Annot /Subtype /Widget /Parent 7 0 R /Kids [6 0 R] /Rect [100 100 200 120] /P 3 0 R /AP << /N 10 0 R >> >>",
    ));
    o.push(v(
        "<< /FT /Tx /T (c) /V (SecretMixedCycle) /Kids [8 0 R] >>",
    ));
    o.push(shows("SecretMixedCycle"));
    results.push(variant(
        "s05a cycle of fields and a widget, Btn one way and Tx another (field_values)",
        &pdf(&o, ""),
        ScrubSet::FIELD_VALUES,
        "SecretMixedCycle",
    ));
    // b: a widget under a check box and a signature field.
    let mut o = base(
        " /AcroForm << /Fields [6 0 R 7 0 R] /SigFlags 3 >>",
        " /Annots [8 0 R]",
        "",
    );
    o.push(v("<< /FT /Btn /T (box) /Kids [8 0 R] >>"));
    o.push(v("<< /FT /Sig /T (sig) /Kids [8 0 R] >>"));
    o.push(v(
        "<< /Type /Annot /Subtype /Widget /Parent 6 0 R /Rect [100 100 200 120] /P 3 0 R /AP << /N 9 0 R >> >>",
    ));
    o.push(shows("SecretBoxSig"));
    results.push(variant(
        "s05b widget under a check box (its parent) and a signature field (signatures)",
        &pdf(&o, ""),
        ScrubSet::SIGNATURES,
        "SecretBoxSig",
    ));
    // c: /FT three levels up, reached from the top only through /Parent.
    let mut o = base(" /AcroForm << /Fields [9 0 R] >>", " /Annots [9 0 R]", "");
    o.push(v("<< /FT /Tx /T (top) /Kids [7 0 R] >>"));
    o.push(v(
        "<< /T (mid) /Parent 6 0 R /Kids [8 0 R] /V (SecretDeepValue) >>",
    ));
    o.push(v("<< /T (low) /Parent 7 0 R /Kids [9 0 R] >>"));
    o.push(v(
        "<< /Type /Annot /Subtype /Widget /Parent 8 0 R /Rect [100 100 200 120] /P 3 0 R /AP << /N 10 0 R >> >>",
    ));
    o.push(shows("SecretDeepLook"));
    let c = pdf(&o, "");
    for s in ["SecretDeepValue", "SecretDeepLook"] {
        results.push(variant(
            &format!("s05c /FT three levels up, /Fields names only the widget: {s} (field_values)"),
            &c,
            ScrubSet::FIELD_VALUES,
            s,
        ));
    }
    // d: Btn at the top, Tx in the middle (PDFium: the nearest wins).
    let mut o = base(" /AcroForm << /Fields [6 0 R] >>", " /Annots [8 0 R]", "");
    o.push(v("<< /FT /Btn /T (top) /Kids [7 0 R] >>"));
    o.push(v("<< /FT /Tx /T (mid) /Parent 6 0 R /Kids [8 0 R] >>"));
    o.push(v(
        "<< /Type /Annot /Subtype /Widget /Parent 7 0 R /Rect [100 100 200 120] /P 3 0 R /AP << /N 9 0 R >> >>",
    ));
    o.push(shows("SecretNearestTx"));
    results.push(variant(
        "s05d Btn at the top, Tx nearer (field_values)",
        &pdf(&o, ""),
        ScrubSet::FIELD_VALUES,
        "SecretNearestTx",
    ));
    // e: text fields with flags: password, file select, comb; the flags inherited.
    for (tag, ff, extra) in [
        ("password", 8192, ""),
        ("file select", 1048576, ""),
        ("comb", 16777216, " /MaxLen 12"),
        ("multiline by reference", 4096, ""),
    ] {
        let mut o = base(" /AcroForm << /Fields [6 0 R] >>", " /Annots [7 0 R]", "");
        o.push(v(&format!(
            "<< /FT /Tx /T (f) /Ff {ff}{extra} /V (SecretFlagged) /Kids [7 0 R] >>"
        )));
        o.push(v(
            "<< /Type /Annot /Subtype /Widget /Parent 6 0 R /Rect [100 100 200 120] /P 3 0 R /AP << /N 8 0 R >> >>",
        ));
        o.push(shows("SecretFlagged"));
        results.push(variant(
            &format!("s05e text field, {tag} (field_values)"),
            &pdf(&o, ""),
            ScrubSet::FIELD_VALUES,
            "SecretFlagged",
        ));
    }
    // f: a check box that a push-button flag on another way makes a push button.
    let mut o = base(
        " /AcroForm << /Fields [6 0 R 7 0 R] >>",
        " /Annots [8 0 R]",
        "",
    );
    o.push(v(
        "<< /FT /Btn /T (box) /Ff 0 /V /SecretOn /Kids [8 0 R] >>",
    ));
    o.push(v("<< /FT /Btn /T (push) /Ff 65536 /Kids [8 0 R] >>"));
    o.push(v(
        "<< /Type /Annot /Subtype /Widget /Parent 6 0 R /AS /SecretOn /Rect [100 100 200 120] /P 3 0 R /AP << /N << /SecretOn 9 0 R /Off 9 0 R >> >> >>",
    ));
    o.push(shows("x"));
    info(
        "s05f check box and push button flags on two ways (field_values)",
        &pdf(&o, ""),
        ScrubSet::FIELD_VALUES,
    );
    // g: a signature field with /Lock and /SV (seed value) holding names.
    let mut o = base(
        " /AcroForm << /Fields [6 0 R] /SigFlags 3 >>",
        " /Annots [6 0 R]",
        "",
    );
    o.push(v(
        "<< /Type /Annot /Subtype /Widget /FT /Sig /T (sig) /Lock << /Type /SigFieldLock /Action /Include /Fields [(SecretSeedName)] >> /SV << /Type /SV /Reasons [(SecretSeedName)] /Cert << /Subject [(SecretSeedName)] >> >> /Rect [100 100 200 120] /P 3 0 R /AP << /N 7 0 R >> >>",
    ));
    o.push(shows("x"));
    let g = pdf(&o, "");
    results.push(variant(
        "s05g signature field with /Lock and /SV (signatures)",
        &g,
        ScrubSet::SIGNATURES,
        "SecretSeedName",
    ));
    // h: with "what was typed or chosen" the seed value and the lock stay, in their roles: they
    // are what the form asks of a signature, not what was typed (fix round 4, m3-E). The file is
    // inside the profile and the save check is clean; "signature fields" (g) removes them.
    match scrubbed2(&g, ScrubSet::FIELD_VALUES) {
        Err(code) => println!("PROBE s05h: scrub refused ({code:?}) - fail closed"),
        Ok((out, _, _)) => {
            let profile = canon::problems(&out);
            let save = short(&scan(&out, &held(ScrubSet::FIELD_VALUES)));
            println!(
                "PROBE s05h signature field with /Lock and /SV (field_values: kept in role): profile problems {}; save check {save}",
                profile.len()
            );
            assert!(profile.is_empty(), "{profile:?}");
            assert_eq!(save, "Clean");
            assert!(contains(&out, b"/SV") && contains(&out, b"/Lock"));
        }
    }
    all_safe(results);
}

// --- s06: the shapes, directly ----------------------------------------------------------------------

#[test]
fn s06_shapes_of_the_deviations() {
    use partridge_pdftext::pdfobj::{parse, Obj};
    use partridge_pdftext::shapes::{
        misfits, Shape, MARK_INFO, OC_PROPERTIES, TRANSITION, VIEWER_PREFERENCES,
    };
    let o = |t: &str| parse(t.as_bytes(), 0).unwrap().0;
    let none = |_: &Obj| Obj::Null;
    let check = |v: &str, s: &'static partridge_pdftext::shapes::Schema| {
        misfits(&o(v), &Shape::Dict(s), &none, "x")
    };
    // Every key a schema-valid transition can hold is a name, a number or a boolean.
    assert!(check(
        "<< /Type /Trans /S /Dissolve /D 1.5 /Dm /H /M /I /Di /None /SS 1 /B true >>",
        &TRANSITION
    )
    .is_empty());
    assert!(!check("<< /S /Dissolve /AcmeNote (x) >>", &TRANSITION).is_empty());
    assert!(!check("<< /S (Dissolve) >>", &TRANSITION).is_empty());
    assert!(!check("<< /Type /Transition >>", &TRANSITION).is_empty());
    // /Type of viewer preferences and mark information: their own names only.
    assert!(check("<< /Type /ViewerPreferences >>", &VIEWER_PREFERENCES).is_empty());
    assert!(!check("<< /Type /Acme >>", &VIEWER_PREFERENCES).is_empty());
    assert!(!check("<< /Type (MarkInfo) >>", &MARK_INFO).is_empty());
    // A reference in /Order or /OCGs is not followed (informative: what s01c shows).
    let p = check(
        "<< /OCGs [5 0 R] /D << /Order [5 0 R 6 0 R] >> >>",
        &OC_PROPERTIES,
    );
    println!("INFO s06 references in /OCGs and /Order are not followed: misfits={p:?}");
}

// --- s07: informative -----------------------------------------------------------------------------

/// An action whose `/Fields` names a page: the shared reading takes the page and the page tree for
/// nodes of the form (by position). Informative: with "the whole form", what happens.
#[test]
fn s07_action_fields_naming_a_page() {
    let o = base(
        " /AcroForm << /Fields [] >> /OpenAction << /S /ResetForm /Fields [3 0 R] >>",
        "",
        "",
    );
    let raw = pdf(&o, "");
    info(
        "s07a ResetForm /Fields names the page (form)",
        &raw,
        ScrubSet::FORM,
    );
    info(
        "s07b ResetForm /Fields names the page (field_values)",
        &raw,
        ScrubSet::FIELD_VALUES,
    );
    let o = base(" /AcroForm << /Fields [3 0 R] >>", "", "");
    info(
        "s07c /Fields names the page (form)",
        &pdf(&o, ""),
        ScrubSet::FORM,
    );
}
