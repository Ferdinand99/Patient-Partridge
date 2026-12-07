//! The probes of the review of the scrub ("Remove hidden data"), kept as tests. Each goes the way
//! the app goes: the file is opened by PDFium, the engine's `Scrub` request takes the places out,
//! the engine's save writes the result (scrubbed again by the held set), and the saved bytes are
//! judged by the self-check the way the app judges a scrub-only session (spec
//! `{ scrub: set ∪ REQUIRED }`, no needles; `scan` and the full check with PDFium). A second scan
//! with the secret as a needle shows that the secret is gone from the file.

mod common;

use common::{ask, engine, error_code, open, save_all};
use partridge_engine::selfcheck::scan;
use partridge_pdftext::canon;
use partridge_protocol::{
    CheckSpec, ErrorCode, Needle, NeedleKind, RedactRequest, RedactResponse, RequestBody,
    ResponseBody, ScrubReport, ScrubSet, Verdict,
};

/// A file from object bodies 1..=n, with a classic table.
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
            "trailer\n<< /Size {} /Root 1 0 R /ID [<0102> <0102>]{trailer} >>\nstartxref\n{xref}\n%%EOF\n",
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

/// Objects 1..=5 of a one-page document (catalog, pages, page, content, font) with `catalog` and
/// `page` added; the caller's objects follow from number 6.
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

/// An appearance form that shows `text`.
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

/// The file the engine saves after a scrub of `raw` with `set`, and the report of the scrub.
fn scrubbed(raw: &[u8], set: ScrubSet) -> Result<(Vec<u8>, ScrubReport), ErrorCode> {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, raw, None)?;
    let result = scrub(e, doc, set).map(|r| (save_all(e, doc), r));
    let _ = ask(e, RequestBody::Close { doc });
    result
}

/// The engine's full self-check (PDFium too), in short words.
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

/// Scrubs `raw` with `set` through the engine and checks what a scrub-only session sees on save
/// (the held spec, no needles: clean) and that `secret` is gone from the file. Returns the report.
fn probe(name: &str, raw: &[u8], set: ScrubSet, secret: &str) -> ScrubReport {
    let before = scan(raw, &needle(secret));
    assert!(
        !before.is_clean(),
        "{name}: the input does not hold its secret"
    );
    match scrubbed(raw, set) {
        Err(code) => panic!("{name}: the scrub was refused ({code:?})"),
        Ok((out, report)) => {
            let profile = canon::problems(&out);
            let save_scan = scan(&out, &held(set));
            let save_full = full_check(&out, held(set));
            let secret_scan = scan(&out, &needle(secret));
            let raw_bytes = contains(&out, secret.as_bytes());
            println!(
                "PROBE {name}: input holds secret: {}; profile problems {}; save check (held spec, no needles): scan={} full={}; secret still in file: scan={} raw-bytes={}; report={:?}",
                !before.is_clean(),
                profile.len(),
                short(&save_scan),
                save_full,
                short(&secret_scan),
                raw_bytes,
                report
                    .counts
                    .iter()
                    .map(|(p, c)| format!("{}={c}", p.name().unwrap_or("?")))
                    .collect::<Vec<_>>()
            );
            assert!(profile.is_empty(), "{name}: {profile:?}");
            assert_eq!(short(&save_scan), "Clean", "{name}: the save check");
            assert_eq!(save_full, "Clean", "{name}: the full save check");
            assert_eq!(
                short(&secret_scan),
                "Clean",
                "{name}: the secret is still there"
            );
            assert!(!raw_bytes, "{name}: the secret is in the bytes");
            report
        }
    }
}

/// A text field whose widget is a kid of the field (PDFium shows it as the field's control) but
/// names no `/Parent`: the field type of the widget is not found, so its appearance (which shows
/// the value) stays when the values of form fields are removed.
#[test]
fn p01_text_widget_without_parent_keeps_the_shown_value() {
    let mut o = base(" /AcroForm << /Fields [6 0 R] >>", " /Annots [7 0 R]", "");
    o.push(v("<< /FT /Tx /T (name) /V (SecretTyped) /Kids [7 0 R] >>"));
    o.push(v(
        "<< /Type /Annot /Subtype /Widget /Rect [100 100 200 120] /P 3 0 R /AP << /N 8 0 R >> >>",
    ));
    o.push(shows("SecretTyped"));
    probe(
        "p01 text widget without /Parent (field_values)",
        &pdf(&o, ""),
        ScrubSet::FIELD_VALUES,
        "SecretTyped",
    );
}

/// A merged text field and widget without `/Rect` and without `/Type /Annot`: a field, not an
/// annotation for the scrub, so its appearance stays.
#[test]
fn p02_text_widget_without_rect_keeps_the_shown_value() {
    let mut o = base(" /AcroForm << /Fields [6 0 R] >>", " /Annots [6 0 R]", "");
    o.push(v(
        "<< /Subtype /Widget /FT /Tx /T (name) /V (SecretNoRect) /P 3 0 R /AP << /N 7 0 R >> >>",
    ));
    o.push(shows("SecretNoRect"));
    probe(
        "p02 text widget without /Rect (field_values)",
        &pdf(&o, ""),
        ScrubSet::FIELD_VALUES,
        "SecretNoRect",
    );
}

/// "The whole form": a field that a reset action of a link names goes, with the action.
#[test]
fn p03_whole_form_keeps_a_field_named_by_an_action() {
    let mut o = base(
        " /AcroForm << /Fields [6 0 R] >>",
        " /Annots [7 0 R 8 0 R]",
        "",
    );
    o.push(v(
        "<< /FT /Tx /T (fieldname) /V (SecretFormValue) /Kids [7 0 R] >>",
    ));
    o.push(v(
        "<< /Type /Annot /Subtype /Widget /Rect [100 100 200 120] /P 3 0 R /Parent 6 0 R >>",
    ));
    o.push(v(
        "<< /Type /Annot /Subtype /Link /Rect [10 10 20 20] /A << /S /ResetForm /Fields [6 0 R] >> >>",
    ));
    probe(
        "p03 whole form, field named by a ResetForm action (form)",
        &pdf(&o, ""),
        ScrubSet::FORM,
        "SecretFormValue",
    );
}

/// "Text of comments": the rich text of the same comment stays unless "formatted text" is ticked.
#[test]
fn p04_text_of_comments_keeps_the_rich_text() {
    let mut o = base("", " /Annots [6 0 R]", "");
    o.push(v(
        "<< /Type /Annot /Subtype /Text /Rect [10 10 30 30] /Contents (SecretComment) /RC (<?xml version=\"1.0\"?><body xmlns=\"http://www.w3.org/1999/xhtml\"><p>SecretComment</p></body>) >>",
    ));
    probe(
        "p04 comment /RC with annot_contents only",
        &pdf(&o, ""),
        ScrubSet::ANNOT_CONTENTS,
        "SecretComment",
    );
}

/// "Text of comments": a free text comment still draws its text.
#[test]
fn p05_text_of_comments_keeps_free_text_appearance() {
    let mut o = base("", " /Annots [6 0 R]", "");
    o.push(v(
        "<< /Type /Annot /Subtype /FreeText /Rect [100 100 200 120] /DA (/Helv 10 Tf 0 g) /Contents (SecretFree) /AP << /N 7 0 R >> >>",
    ));
    o.push(shows("SecretFree"));
    probe(
        "p05 FreeText appearance with annot_contents",
        &pdf(&o, ""),
        ScrubSet::ANNOT_CONTENTS,
        "SecretFree",
    );
}

/// An annotation with a `/Type` other than `/Annot`: PDFium draws it, the scrub does not take it
/// for an annotation (its author stays), the self-check does.
#[test]
fn p06_annotation_with_another_type_keeps_its_author() {
    let mut o = base("", " /Annots [6 0 R]", "");
    o.push(v(
        "<< /Type /Annotation /Subtype /Text /Rect [10 10 30 30] /T (SecretAuthor) /Contents (note) >>",
    ));
    let r = probe(
        "p06 annotation with /Type /Annotation (annot_authors)",
        &pdf(&o, ""),
        ScrubSet::ANNOT_AUTHORS,
        "SecretAuthor",
    );
    assert_eq!(r.count(ScrubSet::ANNOT_AUTHORS), 1, "{r:?}");
}

/// A field node without `/T` and `/FT` (its type from its parent) holding the value: the scrub
/// does not take it for a field, the self-check does.
#[test]
fn p07_field_node_without_name_keeps_its_value() {
    let mut o = base(" /AcroForm << /Fields [6 0 R] >>", " /Annots [8 0 R]", "");
    o.push(v("<< /FT /Tx /T (top) /Kids [7 0 R] >>"));
    o.push(v("<< /Parent 6 0 R /V (SecretNodeValue) /Kids [8 0 R] >>"));
    o.push(v(
        "<< /Type /Annot /Subtype /Widget /Rect [100 100 200 120] /P 3 0 R /Parent 7 0 R >>",
    ));
    let r = probe(
        "p07 field node without /T and /FT (field_values)",
        &pdf(&o, ""),
        ScrubSet::FIELD_VALUES,
        "SecretNodeValue",
    );
    assert_eq!(r.count(ScrubSet::FIELD_VALUES), 1, "{r:?}");
}

/// A signature widget that is a kid of its signature field but names no `/Parent`: with
/// "signatures" its field goes, its widget (which shows the signer) stays.
#[test]
fn p08_signature_widget_without_parent_keeps_its_look() {
    let mut o = base(
        " /AcroForm << /Fields [6 0 R] /SigFlags 3 >>",
        " /Annots [7 0 R]",
        "",
    );
    o.push(v("<< /FT /Sig /T (sig) /Kids [7 0 R] >>"));
    o.push(v(
        "<< /Type /Annot /Subtype /Widget /Rect [100 100 200 120] /P 3 0 R /AP << /N 8 0 R >> >>",
    ));
    o.push(shows("SecretSigner"));
    probe(
        "p08 signature widget without /Parent (signatures)",
        &pdf(&o, ""),
        ScrubSet::SIGNATURES,
        "SecretSigner",
    );
}

/// A JPEG of the corpus with a JFIF thumbnail (4 x 1 RGB) in its APP0 segment: the scrub keeps
/// APP0 whole, the profile accepts it.
#[test]
fn p09_jfif_thumbnail_stays() {
    let case = partridge_testkit::redact::redaction_cases()
        .into_iter()
        .find(|c| c.name.starts_with("image-jpeg.") && c.name.contains("plain"))
        .expect("image-jpeg case");
    let at = case
        .pdf
        .windows(3)
        .position(|w| w == [0xFF, 0xD8, 0xFF])
        .unwrap();
    let end = at
        + case.pdf[at..]
            .windows(10)
            .position(|w| w == b"\nendstream")
            .unwrap();
    let jpeg = &case.pdf[at..end];
    // Rebuild with a JFIF APP0 that carries a 4 x 1 thumbnail ("SecretThumb!" as RGB samples).
    let thumb = b"SecretThumb!";
    let mut app0 = b"JFIF\0\x01\x01\0\0\x01\0\x01".to_vec();
    app0.extend_from_slice(&[4, 1]);
    app0.extend_from_slice(thumb);
    let mut data = vec![0xFF, 0xD8, 0xFF, 0xE0];
    data.extend_from_slice(&((app0.len() + 2) as u16).to_be_bytes());
    data.extend_from_slice(&app0);
    // Skip an APP0 of the original, keep the rest.
    let mut i = 2;
    if jpeg[2..4] == [0xFF, 0xE0] {
        i = 4 + usize::from(jpeg[4]) * 256 + usize::from(jpeg[5]);
    }
    data.extend_from_slice(&jpeg[i..]);
    let mut o = base("", "", " /XObject << /Im1 6 0 R >>");
    o[3] = stream("", b"q 144 0 0 144 72 100 cm /Im1 Do Q");
    o.push(stream(
        "/Type /XObject /Subtype /Image /Width 48 /Height 48 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /DCTDecode",
        &data,
    ));
    let raw = pdf(&o, "");
    // The input as the profile reads it: outside (the thumbnail).
    assert!(canon::problems(&raw)
        .iter()
        .any(|p| p.contains("thumbnail")));
    let (out, _) = scrubbed(&raw, ScrubSet::DEFAULT).expect("the scrub");
    assert!(
        canon::problems(&out).is_empty(),
        "{:?}",
        canon::problems(&out)
    );
    assert!(!contains(&out, thumb), "the thumbnail stays");
    assert_eq!(short(&scan(&out, &held(ScrubSet::DEFAULT))), "Clean");
}

/// Hidden layers named by inherited resources (the page tree node) and by the resources of an
/// annotation's appearance: the survey names no page.
#[test]
fn p10_hidden_layer_pages_missed() {
    // a) inherited resources
    let o = vec![
        v("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [6 0 R] /D << /OFF [6 0 R] >> >> >>"),
        v("<< /Type /Pages /Kids [3 0 R] /Count 1 /Resources << /Font << /F1 5 0 R >> /Properties << /oc1 6 0 R >> >> >>"),
        v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R >>"),
        stream("", b"/OC /oc1 BDC BT /F1 12 Tf 72 200 Td (HiddenText) Tj ET EMC"),
        v("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>"),
        v("<< /Type /OCG /Name (Layer) >>"),
    ];
    let a = survey_of(&pdf(&o, ""));
    // b) an annotation whose appearance draws in the hidden layer
    let mut o = base(
        " /OCProperties << /OCGs [6 0 R] /D << /OFF [6 0 R] >> >>",
        " /Annots [7 0 R]",
        "",
    );
    o.push(v("<< /Type /OCG /Name (Layer) >>"));
    o.push(v(
        "<< /Type /Annot /Subtype /Square /Rect [100 100 200 120] /AP << /N 8 0 R >> >>",
    ));
    o.push(stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 100 20] /Resources << /Font << /F1 5 0 R >> /Properties << /oc1 6 0 R >> >>",
        b"/OC /oc1 BDC BT /F1 10 Tf 2 5 Td (HiddenAp) Tj ET EMC",
    ));
    let b = survey_of(&pdf(&o, ""));
    let show = |r: &Result<ScrubReport, ErrorCode>| match r {
        Ok(r) => format!(
            "layers={} pages_total={} pages={:?}",
            r.hidden_layers, r.hidden_pages_total, r.hidden_pages
        ),
        Err(c) => format!("refused {c:?}"),
    };
    assert_eq!(
        show(&a),
        "layers=1 pages_total=1 pages=[0]",
        "inherited resources"
    );
    assert_eq!(
        show(&b),
        "layers=1 pages_total=1 pages=[0]",
        "annotation appearance"
    );
}

/// What the dialog's counts count: three bookmarks and an Info of four entries.
#[test]
fn p11_counts() {
    let mut o = base(" /Outlines 6 0 R", "", "");
    o.push(v("<< /Type /Outlines /First 7 0 R /Last 9 0 R /Count 3 >>"));
    o.push(v(
        "<< /Title (One) /Parent 6 0 R /Next 8 0 R /Dest [3 0 R /Fit] >>",
    ));
    o.push(v(
        "<< /Title (Two) /Parent 6 0 R /Prev 7 0 R /Next 9 0 R /Dest [3 0 R /Fit] >>",
    ));
    o.push(v(
        "<< /Title (Three) /Parent 6 0 R /Prev 8 0 R /Dest [3 0 R /Fit] >>",
    ));
    o.push(v("<< /Title (T) /Author (A) /Subject (S) /Keywords (K) >>"));
    o.push(v("<< /FT /Tx /T (f) /V (v) /DV (d) /Type /Annot /Subtype /Widget /Rect [1 1 50 20] /P 3 0 R /AP << /N 12 0 R >> >>"));
    o.push(shows("v"));
    o[0] = v("<< /Type /Catalog /Pages 2 0 R /Outlines 6 0 R /AcroForm << /Fields [11 0 R] >> >>");
    o[2] = v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R /Annots [11 0 R] >>");
    let r = survey_of(&pdf(&o, " /Info 10 0 R")).expect("the survey");
    assert_eq!(r.count(ScrubSet::OUTLINES), 3, "{r:?}");
    assert_eq!(r.count(ScrubSet::INFO), 4, "{r:?}");
    assert_eq!(r.count(ScrubSet::FIELD_VALUES), 1, "{r:?}");
    assert_eq!(r.count(ScrubSet::FORM), 1, "{r:?}");
}

/// Private data in dictionaries that the profile does not hold to a list of keys: the name of a
/// person in an optional content group's usage (as Illustrator and Acrobat write it), and a private
/// key in the viewer preferences. Every place ticked.
#[test]
fn p12_private_data_in_unchecked_dictionaries() {
    let mut o = base(
        " /OCProperties << /OCGs [6 0 R] /D << /ON [6 0 R] >> >> /ViewerPreferences << /HideToolbar false /PrivateNote (SecretPrivate) >>",
        "",
        "",
    );
    o.push(v(
        "<< /Type /OCG /Name (Layer) /Usage << /User << /Type /Ind /Name (SecretUser) >> /CreatorInfo << /Creator (Tool) /Subtype /Artwork >> >> >>",
    ));
    probe(
        "p12a OCG /Usage /User (all places)",
        &pdf(&o, ""),
        ScrubSet::ALL,
        "SecretUser",
    );
    probe(
        "p12b private key in /ViewerPreferences (all places)",
        &pdf(&o, ""),
        ScrubSet::ALL,
        "SecretPrivate",
    );
}

/// A launch action whose `/Type` is not `/Action`: the scrub leaves it (fail closed: the profile
/// should refuse the result).
#[test]
fn p13_launch_with_another_type() {
    let mut o = base("", " /Annots [6 0 R]", "");
    o.push(v(
        "<< /Type /Annot /Subtype /Link /Rect [10 10 20 20] /A << /Type /Act /S /Launch /F (SecretCalc.exe) >> >>",
    ));
    probe(
        "p13 launch action with /Type /Act (default)",
        &pdf(&o, ""),
        ScrubSet::DEFAULT,
        "SecretCalc",
    );
}

/// JavaScript in the additional actions of a widget and of a page, and in a `/Next` chain of a
/// link: always removed.
#[test]
fn p14_scripts_in_aa_and_next() {
    let mut o = base(
        " /AcroForm << /Fields [6 0 R] >>",
        " /Annots [6 0 R 7 0 R] /AA << /O << /S /JavaScript /JS (app.alert('SecretJsPage')) >> >>",
        "",
    );
    o.push(v(
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (f) /Rect [100 100 200 120] /P 3 0 R /AA << /K 8 0 R >> >>",
    ));
    o.push(v(
        "<< /Type /Annot /Subtype /Link /Rect [10 10 20 20] /A << /S /URI /URI (https://example.org) /Next [8 0 R << /S /JavaScript /JS (SecretJsNext) >>] >> >>",
    ));
    o.push(v("<< /S /JavaScript /JS (SecretJsWidget) >>"));
    for s in ["SecretJsPage", "SecretJsWidget", "SecretJsNext"] {
        probe(
            &format!("p14 {s} (required only)"),
            &pdf(&o, ""),
            ScrubSet::NONE,
            s,
        );
    }
}

/// Named destinations whose tree lies deep (`/Kids` of `/Kids`) and only in an older revision.
#[test]
fn p15_named_destinations_deep_and_old() {
    let mut o = base(" /Names << /Dests 6 0 R >>", " /Annots [9 0 R]", "");
    o.push(v("<< /Kids [7 0 R] >>"));
    o.push(v("<< /Kids [8 0 R] /Limits [(SecretDest) (SecretDest)] >>"));
    o.push(v(
        "<< /Names [(SecretDest) [3 0 R /Fit]] /Limits [(SecretDest) (SecretDest)] >>",
    ));
    o.push(v(
        "<< /Type /Annot /Subtype /Link /Rect [10 10 20 20] /Dest (SecretDest) >>",
    ));
    probe(
        "p15a named destination in a deep tree (destinations)",
        &pdf(&o, ""),
        ScrubSet::DESTINATIONS,
        "SecretDest",
    );
    // An older revision: the catalog of the first revision has the tree; the update drops it.
    let first = pdf(&o, "");
    let cat_at = first.len();
    let mut upd = first.clone();
    upd.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
    let xref_at = upd.len();
    let prev = {
        let t = String::from_utf8_lossy(&first);
        let s = t.rfind("startxref\n").unwrap() + 10;
        t[s..].lines().next().unwrap().trim().to_owned()
    };
    upd.extend_from_slice(
        format!(
            "xref\n1 1\n{cat_at:010} 00000 n \ntrailer\n<< /Size {} /Root 1 0 R /ID [<0102> <0102>] /Prev {prev} >>\nstartxref\n{xref_at}\n%%EOF\n",
            o.len() + 1
        )
        .as_bytes(),
    );
    probe(
        "p15b named destination only in an older revision (default)",
        &upd,
        ScrubSet::DEFAULT,
        "SecretDest",
    );
}

/// Bookmarks that run in a circle, with the structure on a form XObject and private data of an
/// application on the page and on the form.
#[test]
fn p16_outline_cycle_pieceinfo_structparents() {
    let mut o = base(
        " /Outlines 6 0 R",
        " /PieceInfo << /Illustrator << /Private (SecretPiecePage) >> >>",
        " /XObject << /Fm1 9 0 R >>",
    );
    o[3] = stream("", b"q /Fm1 Do Q BT /F1 12 Tf 72 200 Td (Hello) Tj ET");
    o.push(v("<< /Type /Outlines /First 7 0 R /Last 8 0 R /Count 2 >>"));
    o.push(v(
        "<< /Title (SecretMark) /Parent 6 0 R /Next 8 0 R /Prev 8 0 R /Dest [3 0 R /Fit] >>",
    ));
    o.push(v(
        "<< /Title (Two) /Parent 6 0 R /Next 7 0 R /Prev 7 0 R /Dest [3 0 R /Fit] >>",
    ));
    o.push(stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 10 10] /StructParents 4 /PieceInfo << /App << /Private (SecretPieceForm) >> >>",
        b"0 0 1 1 re f",
    ));
    for s in ["SecretMark", "SecretPiecePage", "SecretPieceForm"] {
        probe(
            &format!("p16 {s} (default)"),
            &pdf(&o, ""),
            ScrubSet::DEFAULT,
            s,
        );
    }
}
