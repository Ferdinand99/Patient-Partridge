//! The scrub as a pure function: each place on its own, in a file in the clear, with compressed
//! streams, and with an older revision; every result inside the canonical profile, read back by
//! the self-check, and the same when scrubbed again. Each case is built so that the place is the
//! only one that removes its secret: a scrub that forgets the place turns its test red.

use super::*;
use crate::selfcheck;
use partridge_pdftext::canon;
use partridge_protocol::{CheckSpec, Needle, NeedleKind, Verdict};
use partridge_testkit::scrub::{cases, doc, file, s, v, variants, zlib, FONT, TEXT};

fn needle_spec(needle: &str) -> CheckSpec {
    CheckSpec {
        needles: vec![Needle::text(NeedleKind::Metadata, needle)],
        ..CheckSpec::default()
    }
}

/// The scrub without its last check against the profile, for the tests that look at what stays.
fn rewrite(bytes: &[u8], set: ScrubSet) -> Vec<u8> {
    let src = read::read(bytes).unwrap();
    let g = keys::Graph::load(&src).unwrap();
    let mut s = keys::Scrubber::new(&g, set);
    s.run().unwrap();
    write::write(&src, &g, &s, set).unwrap().bytes
}

#[test]
fn each_place_is_taken_out_when_asked_and_stays_when_not() {
    for c in cases() {
        for (variant, bytes) in variants(&c) {
            let at = format!("{} ({variant})", c.name);
            // The input holds the secret.
            assert!(
                matches!(
                    selfcheck::scan_layers(&bytes, &needle_spec(c.needle)),
                    Verdict::Found(_)
                ),
                "{at}: the input does not hold its secret"
            );
            let out = match apply(&bytes, &c.place) {
                Ok(out) => out,
                Err(e) => panic!("{at}: {e:?}"),
            };
            let problems = canon::problems(&out);
            assert!(problems.is_empty(), "{at}: {problems:?}");
            // Gone, as the self-check reads it (with the profile), and from the place itself.
            assert_eq!(
                selfcheck::scan(&out, &needle_spec(c.needle)),
                Verdict::Clean,
                "{at}: the secret is still there"
            );
            assert!(
                !out.windows(c.needle.len())
                    .any(|w| w == c.needle.as_bytes()),
                "{at}"
            );
            // The self-check finds none of the places the scrub emptied (the two agree).
            let emptied = CheckSpec {
                scrub: c.place.union(ScrubSet::REQUIRED),
                ..CheckSpec::default()
            };
            assert_eq!(
                selfcheck::scan(&out, &emptied),
                Verdict::Clean,
                "{at}: a place stays"
            );
            // A second scrub changes nothing.
            assert_eq!(apply(&out, &c.place).unwrap(), out, "{at}: not idempotent");
            // Not asked (and not a place every scrub takes): it stays.
            if !ScrubSet::REQUIRED.contains(c.place) && variant != "in a replaced revision" {
                let kept = rewrite(&bytes, ScrubSet::REQUIRED);
                assert!(
                    matches!(
                        selfcheck::scan_layers(&kept, &needle_spec(c.needle)),
                        Verdict::Found(_)
                    ),
                    "{at}: taken out without being asked"
                );
            }
        }
    }
}

#[test]
fn the_report_counts_what_was_taken_out_and_the_survey_what_is_there() {
    for c in cases() {
        let bytes = file(&c.objs, c.trailer, false, &[]);
        let survey = survey(&bytes).unwrap();
        let (_, report) = apply_report(&bytes, c.place).unwrap();
        if c.place != ScrubSet::ONE_REVISION {
            // The survey does not read content streams (for their tags or the property lists
            // written in them).
            if c.name != "tags in content" && !c.name.ends_with("written in content") {
                assert!(
                    survey.count(c.place) > 0,
                    "survey of {}: {survey:?}",
                    c.name
                );
            }
            assert!(
                report.count(c.place) > 0,
                "report of {}: {report:?}",
                c.name
            );
        }
        // A scrub counts only what it took out.
        for (p, _) in &report.counts {
            assert!(
                c.place.union(ScrubSet::REQUIRED).contains(*p),
                "{}: counted {:?}",
                c.name,
                p.name()
            );
        }
    }
}

#[test]
fn what_stays_is_kept_whole() {
    // A document with a bit of everything that is not scrubbed: the link, the field (its name and
    // value, with values not scrubbed), the text, the page tree, the font.
    let objs = doc(
        " /AcroForm << /Fields [10 0 R] >> /Outlines 12 0 R",
        " /Annots [10 0 R 11 0 R] /Rotate 90",
        TEXT,
        &[
            (
                10,
                v("<< /Type /Annot /Subtype /Widget /FT /Tx /T (KeptName) /V (KeptValue) /Rect [100 100 200 120] /P 3 0 R >>"),
            ),
            (
                11,
                v("<< /Type /Annot /Subtype /Link /Rect [10 10 20 20] /A << /S /URI /URI (https://example.org/kept) >> >>"),
            ),
            (12, v("<< /Type /Outlines /First 13 0 R /Last 13 0 R /Count 1 >>")),
            (13, v("<< /Title (KeptBookmark) /Parent 12 0 R /Dest [3 0 R /Fit] >>")),
        ],
    );
    let bytes = file(&objs, "", true, &[]);
    let out = apply(&bytes, &ScrubSet::REQUIRED).unwrap();
    for kept in [
        "KeptName",
        "KeptValue",
        "https://example.org/kept",
        "KeptBookmark",
        "Hello",
    ] {
        assert!(
            matches!(selfcheck::scan(&out, &needle_spec(kept)), Verdict::Found(_)),
            "{kept} is gone"
        );
    }
    let text = String::from_utf8_lossy(&out);
    assert!(text.contains("/Rotate 90"));
}

#[test]
fn the_rewrite_is_one_revision_in_the_shape_of_the_profile() {
    // The quirks of real writers that the profile does not take (see the gate of the self-check):
    // a trailer key of LibreOffice, a Type 3 font with /CIDToGIDMap (Chromium), /Type /Stream on a
    // font program (Microsoft Print to PDF), content in ASCII85 and Flate (ReportLab), comments in
    // content, a cross-reference stream left as an object, and an object that nothing uses.
    let a85 = {
        // ASCII85 of zlib data of the text, by hand: the ASCII85 of the bytes, `~>` at the end.
        let z = zlib(TEXT);
        let mut out = Vec::new();
        for chunk in z.chunks(4) {
            let mut b = [0u8; 4];
            b[..chunk.len()].copy_from_slice(chunk);
            let mut n = u32::from_be_bytes(b);
            let mut d = [0u8; 5];
            for i in (0..5).rev() {
                d[i] = (n % 85) as u8 + b'!';
                n /= 85;
            }
            out.extend_from_slice(&d[..chunk.len() + 1]);
        }
        out.extend_from_slice(b"~>");
        out
    };
    let objs = vec![
        (1, v("<< /Type /Catalog /Pages 2 0 R >>")),
        (2, v("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")),
        (
            3,
            v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Resources << /Font << /F1 5 0 R /F3 6 0 R >> >> /Contents [4 0 R 9 0 R] /Annots [21 0 R] >>"),
        ),
        (4, s("/Filter [/ASCII85Decode /FlateDecode]", &a85)),
        (5, v(FONT)),
        (
            6,
            v("<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1 1] /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs << /a 7 0 R >> /Encoding << /Type /Encoding /Differences [97 /a] >> /FirstChar 97 /LastChar 97 /Widths [1000] /CIDToGIDMap /Identity /Resources << >> >>"),
        ),
        (7, s("/Type /Stream", b"1000 0 0 0 1000 1000 d1 0 0 1000 1000 re f % a comment\n")),
        (8, s("/Type /XRef /W [1 2 1]", b"\x00\x00\x00\x00")),
        (9, s("", b"% a comment at the start\nBT /F3 12 Tf 10 10 Td (a) Tj ET")),
        (20, v("<< /Orphan (nothing uses me) >>")),
        (
            21,
            v("<< /Type /Annot /Subtype /Square /Rect [10 10 20 20] /PDFIUM_HasGeneratedAP true >>"),
        ),
    ];
    let bytes = file(&objs, " /DocChecksum /0123456789ABCDEF", false, &[]);
    let (out, report) = apply_report(&bytes, ScrubSet::REQUIRED).unwrap();
    let problems = canon::problems(&out);
    assert!(problems.is_empty(), "{problems:?}");
    assert!(report.count(ScrubSet::ONE_REVISION) >= 3, "{report:?}");
    let text = String::from_utf8_lossy(&out);
    for gone in [
        "DocChecksum",
        "CIDToGIDMap",
        "ASCII85",
        "/XRef",
        "Orphan",
        "/Prev",
    ] {
        assert!(!text.contains(gone), "{gone}");
    }
    assert_eq!(text.matches("startxref").count(), 1);
    assert!(!text.contains("PDFIUM_HasGeneratedAP"));
    assert_eq!(text.matches("%%EOF").count(), 1);
    // The page has one content stream now, with both parts in it and no comment.
    assert_eq!(apply(&out, &ScrubSet::REQUIRED).unwrap(), out);
}

#[test]
fn hidden_layers_stay_and_are_reported() {
    let objs = doc(
        " /OCProperties << /OCGs [10 0 R 11 0 R] /D << /OFF [10 0 R] >> >>",
        "",
        b"/OC /L1 BDC BT /F1 12 Tf 72 200 Td (Hidden) Tj ET EMC",
        &[
            (10, v("<< /Type /OCG /Name (Hidden layer) >>")),
            (11, v("<< /Type /OCG /Name (Shown layer) >>")),
        ],
    );
    let mut objs = objs;
    objs[2] = (
        3,
        v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Resources << /Font << /F1 5 0 R >> /Properties << /L1 10 0 R /S0 << /MCID 0 >> >> >> /Contents 4 0 R >>"),
    );
    let bytes = file(&objs, "", false, &[]);
    let survey = survey(&bytes).unwrap();
    assert_eq!(survey.hidden_layers, 1);
    assert_eq!(survey.hidden_pages, vec![0]);
    let (out, report) = apply_report(&bytes, ScrubSet::DEFAULT).unwrap();
    assert_eq!(report.hidden_pages, vec![0]);
    let text = String::from_utf8_lossy(&out);
    // The layers and the property that puts the content in one stay; the other property goes.
    assert!(text.contains("/OCProperties"));
    assert!(text.contains("/L1"));
    assert!(!text.contains("MCID"));
    assert!(matches!(
        selfcheck::scan(&out, &needle_spec("Hidden")),
        Verdict::Found(_)
    ));
}

#[test]
fn what_cannot_be_read_or_checked_is_refused_whole() {
    let good = file(&doc("", "", TEXT, &[]), "", false, &[]);
    assert!(apply(&good, &ScrubSet::DEFAULT).is_ok());
    // Encrypted.
    let enc = file(
        &doc(
            "",
            "",
            TEXT,
            &[(10, v("<< /Filter /Standard /V 2 /R 3 >>"))],
        ),
        " /Encrypt 10 0 R",
        false,
        &[],
    );
    assert_eq!(apply(&enc, &ScrubSet::DEFAULT), Err(ScrubError::Encrypted));
    // A stream whose length is wrong.
    let text = String::from_utf8_lossy(&good).replace(
        &format!("/Length {}", TEXT.len()),
        &format!("/Length {}", TEXT.len() + 3),
    );
    assert!(matches!(
        apply(text.as_bytes(), &ScrubSet::DEFAULT),
        Err(ScrubError::Unreadable(_))
    ));
    // A filter that is not undone.
    let lzw = file(
        &doc("", "", TEXT, &[(10, s("/Filter /Crypt", b"x"))]),
        " /Info 10 0 R",
        false,
        &[],
    );
    assert!(apply(&lzw, &ScrubSet::NONE).is_err());
    // An image codec outside the profile: refused, nothing half done.
    let jbig2 = doc(
        "",
        " /Resources << /XObject << /I 10 0 R >> >>",
        b"q 10 0 0 10 0 0 cm /I Do Q",
        &[(
            10,
            s(
                "/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 1 /Filter /JBIG2Decode",
                b"\x00",
            ),
        )],
    );
    let mut jbig2 = jbig2;
    jbig2[2] = (
        3,
        v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Resources << /XObject << /I 10 0 R >> >> /Contents 4 0 R >>"),
    );
    assert!(matches!(
        apply(&file(&jbig2, "", false, &[]), &ScrubSet::DEFAULT),
        Err(ScrubError::Unchecked(_))
    ));
    // Not a PDF, an empty file, a cut file.
    assert!(apply(b"", &ScrubSet::DEFAULT).is_err());
    assert!(apply(b"%PDF-1.7\n", &ScrubSet::DEFAULT).is_err());
    assert!(apply(&good[..good.len() / 2], &ScrubSet::DEFAULT).is_err());
}

#[test]
fn a_check_box_loses_its_value_and_shows_off() {
    let on = s(
        "/Type /XObject /Subtype /Form /BBox [0 0 10 10]",
        b"0 0 10 10 re f",
    );
    let off = s("/Type /XObject /Subtype /Form /BBox [0 0 10 10]", b"");
    let objs = doc(
        " /AcroForm << /Fields [10 0 R] >>",
        " /Annots [10 0 R]",
        TEXT,
        &[
            (
                10,
                v("<< /Type /Annot /Subtype /Widget /FT /Btn /T (agree) /V /Yes /AS /Yes /Opt [(SecretExport)] /Rect [10 10 20 20] /P 3 0 R /AP << /N << /Yes 11 0 R /Off 12 0 R >> >> >>"),
            ),
            (11, on),
            (12, off),
        ],
    );
    let bytes = file(&objs, "", false, &[]);
    let out = apply(&bytes, &ScrubSet::FIELD_VALUES).unwrap();
    let text = String::from_utf8_lossy(&out);
    assert!(text.contains("/AS /Off"), "{text}");
    assert!(!text.contains("/V /Yes"));
    assert!(!text.contains("SecretExport"));
    // The name of the field stays: it is not a value.
    assert!(text.contains("(agree)"));
    // Without the place, all of it stays.
    let kept = apply(&bytes, &ScrubSet::NONE).unwrap();
    let text = String::from_utf8_lossy(&kept);
    assert!(text.contains("/AS /Yes") && text.contains("SecretExport"));
}

/// The pages named for a document of one page whose catalog has `ocg` hidden (object 10) and
/// whose page (`page`) and further objects draw with it in one way.
fn hidden_pages(page_extra: &str, extra: &[(u32, partridge_testkit::scrub::O)]) -> Vec<u32> {
    let mut objs = doc(
        " /OCProperties << /OCGs [10 0 R] /D << /OFF [10 0 R] >> >>",
        "",
        TEXT,
        &[(10, v("<< /Type /OCG /Name (Layer) >>"))],
    );
    objs.extend(extra.iter().cloned());
    objs[2] = (
        3,
        v(&format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R{page_extra} >>"
        )),
    );
    let r = survey(&file(&objs, "", false, &[])).unwrap();
    assert_eq!(r.hidden_layers, 1);
    r.hidden_pages
}

#[test]
fn hidden_layers_are_found_wherever_a_page_draws_with_them() {
    let form = |res: &str| {
        s(
            &format!("/Type /XObject /Subtype /Form /BBox [0 0 10 10] /Resources << {res} >>"),
            b"/OC /oc BDC 0 0 1 1 re f EMC",
        )
    };
    // Nothing draws with it.
    assert_eq!(
        hidden_pages(" /Resources << /Font << /F1 5 0 R >> >>", &[]),
        Vec::<u32>::new()
    );
    // The page's own properties.
    assert_eq!(
        hidden_pages(
            " /Resources << /Font << /F1 5 0 R >> /Properties << /oc 10 0 R >> >>",
            &[]
        ),
        vec![0]
    );
    // A form two levels down.
    assert_eq!(
        hidden_pages(
            " /Resources << /Font << /F1 5 0 R >> /XObject << /A 11 0 R >> >>",
            &[
                (11, form("/XObject << /B 12 0 R >>")),
                (12, form("/Properties << /oc 10 0 R >>")),
            ]
        ),
        vec![0]
    );
    // An XObject that is itself in the layer.
    assert_eq!(
        hidden_pages(
            " /Resources << /Font << /F1 5 0 R >> /XObject << /A 11 0 R >> >>",
            &[(
                11,
                s(
                    "/Type /XObject /Subtype /Form /BBox [0 0 1 1] /OC 10 0 R",
                    b"0 0 1 1 re f"
                )
            )]
        ),
        vec![0]
    );
    // A tiling pattern and a Type 3 font.
    assert_eq!(
        hidden_pages(
            " /Resources << /Font << /F1 5 0 R >> /Pattern << /P 11 0 R >> >>",
            &[(
                11,
                s(
                    "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 1 1] /XStep 1 /YStep 1 /Resources << /Properties << /oc 10 0 R >> >>",
                    b"0 0 1 1 re f"
                )
            )]
        ),
        vec![0]
    );
    assert_eq!(
        hidden_pages(
            " /Resources << /Font << /F1 5 0 R /F3 11 0 R >> >>",
            &[(
                11,
                v("<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1 1] /FontMatrix [1 0 0 1 0 0] /CharProcs << >> /Encoding << /Differences [] >> /FirstChar 0 /LastChar 0 /Widths [0] /Resources << /Properties << /oc 10 0 R >> >> >>")
            )]
        ),
        vec![0]
    );
    // Resources inherited from the page tree.
    let mut objs = doc(
        " /OCProperties << /OCGs [10 0 R] /D << /OFF [10 0 R] >> >>",
        "",
        TEXT,
        &[(10, v("<< /Type /OCG /Name (Layer) >>"))],
    );
    objs[1] = (
        2,
        v("<< /Type /Pages /Kids [3 0 R] /Count 1 /Resources << /Font << /F1 5 0 R >> /Properties << /oc 10 0 R >> >> >>"),
    );
    objs[2] = (
        3,
        v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R >>"),
    );
    let r = survey(&file(&objs, "", false, &[])).unwrap();
    assert_eq!(r.hidden_pages, vec![0]);
    // An annotation in the layer, and one whose appearance draws in it.
    assert_eq!(
        hidden_pages(
            " /Resources << /Font << /F1 5 0 R >> >> /Annots [11 0 R]",
            &[(
                11,
                v("<< /Type /Annot /Subtype /Square /Rect [0 0 1 1] /OC 10 0 R >>")
            )]
        ),
        vec![0]
    );
    assert_eq!(
        hidden_pages(
            " /Resources << /Font << /F1 5 0 R >> >> /Annots [11 0 R]",
            &[
                (
                    11,
                    v("<< /Type /Annot /Subtype /Square /Rect [0 0 1 1] /AP << /N << /On 12 0 R >> >> >>")
                ),
                (12, form("/Properties << /oc 10 0 R >>")),
            ]
        ),
        vec![0]
    );
    // A membership dictionary that names the hidden group only in its visibility expression.
    assert_eq!(
        hidden_pages(
            " /Resources << /Font << /F1 5 0 R >> /Properties << /m 11 0 R >> >>",
            &[(11, v("<< /Type /OCMD /VE [/Not 10 0 R] >>"))]
        ),
        vec![0]
    );
}

#[test]
fn private_data_of_layers_and_viewer_settings_goes() {
    let objs = doc(
        " /OCProperties << /OCGs [10 0 R] /D << /ON [10 0 R] /Creator (SecretConfigMaker) >> >> /ViewerPreferences << /HideToolbar false /PrivateNote (SecretPrivate) >>",
        "",
        TEXT,
        &[(
            10,
            v("<< /Type /OCG /Name (Layer) /Usage << /User << /Type /Ind /Name (SecretUser) >> /CreatorInfo << /Creator (Tool) /Subtype /Artwork >> /Print << /PrintState /ON >> >> /Private (SecretKey) >>"),
        )],
    );
    let bytes = file(&objs, "", false, &[]);
    let out = apply(&bytes, &ScrubSet::NONE).unwrap();
    let text = String::from_utf8_lossy(&out);
    for gone in [
        "SecretConfigMaker",
        "SecretPrivate",
        "SecretUser",
        "CreatorInfo",
        "SecretKey",
    ] {
        assert!(!text.contains(gone), "{gone}");
    }
    // The keys of the specification stay.
    for kept in ["/HideToolbar", "/PrintState", "(Layer)", "/ON"] {
        assert!(text.contains(kept), "{kept}");
    }
}

#[test]
fn things_are_counted_once_and_the_form_counts_fields() {
    // One free text comment (with its text) and one file attachment comment (with its file), which
    // share an appearance: one of each.
    let objs = doc(
        "",
        " /Annots [10 0 R 11 0 R]",
        TEXT,
        &[
            (
                10,
                v("<< /Type /Annot /Subtype /FreeText /Rect [100 100 200 120] /DA (/Helv 10 Tf 0 g) /Contents (note) /AP << /N 13 0 R >> >>"),
            ),
            (
                11,
                v("<< /Type /Annot /Subtype /FileAttachment /Rect [10 10 30 30] /FS << /Type /Filespec /F (a.txt) /EF << /F 12 0 R >> >> /AP << /N 13 0 R >> >>"),
            ),
            (12, s("/Type /EmbeddedFile", b"attached")),
            (13, s("/Type /XObject /Subtype /Form /BBox [0 0 1 1]", b"0 0 1 1 re f")),
        ],
    );
    let r = survey(&file(&objs, "", false, &[])).unwrap();
    assert_eq!(
        (
            r.count(ScrubSet::ANNOT_CONTENTS),
            r.count(ScrubSet::ATTACHMENTS)
        ),
        (1, 1),
        "{r:?}"
    );
    // A group of three radio buttons and a text field with two widgets: two fields, two values.
    let mut extra = vec![(
        10,
        v("<< /FT /Btn /Ff 49152 /T (choice) /V /B /Kids [11 0 R 12 0 R 13 0 R] >>"),
    )];
    for n in 11..=13 {
        extra.push((
            n,
            v("<< /Type /Annot /Subtype /Widget /Parent 10 0 R /Rect [10 10 20 20] /P 3 0 R /AS /Off /AP << /N << /A 17 0 R /Off 17 0 R >> >> >>"),
        ));
    }
    extra.push((
        14,
        v("<< /FT /Tx /T (text) /V (typed) /Kids [15 0 R 16 0 R] >>"),
    ));
    for n in 15..=16 {
        extra.push((
            n,
            v("<< /Type /Annot /Subtype /Widget /Parent 14 0 R /Rect [100 100 200 120] /P 3 0 R /AP << /N 17 0 R >> >>"),
        ));
    }
    extra.push((
        17,
        s(
            "/Type /XObject /Subtype /Form /BBox [0 0 1 1]",
            b"0 0 1 1 re f",
        ),
    ));
    let objs = doc(
        " /AcroForm << /Fields [10 0 R 14 0 R] >>",
        " /Annots [11 0 R 12 0 R 13 0 R 15 0 R 16 0 R]",
        TEXT,
        &extra,
    );
    let r = survey(&file(&objs, "", false, &[])).unwrap();
    assert_eq!(
        (r.count(ScrubSet::FORM), r.count(ScrubSet::FIELD_VALUES)),
        (2, 2),
        "{r:?}"
    );
}

#[test]
fn a_look_shared_with_a_free_text_comment_goes_with_it() {
    let objs = doc(
        "",
        " /Annots [10 0 R 11 0 R]",
        TEXT,
        &[
            (
                10,
                v("<< /Type /Annot /Subtype /FreeText /Rect [100 100 200 120] /DA (/Helv 10 Tf 0 g) /AP << /N 12 0 R >> >>"),
            ),
            (
                11,
                v("<< /Type /Annot /Subtype /Square /Rect [100 100 200 120] /AP << /N 12 0 R >> >>"),
            ),
            (
                12,
                s(
                    "/Type /XObject /Subtype /Form /BBox [0 0 100 20] /Resources << /Font << /F1 5 0 R >> >>",
                    b"BT /F1 10 Tf 2 5 Td (SecretSharedLook) Tj ET",
                ),
            ),
        ],
    );
    let out = apply(&file(&objs, "", false, &[]), &ScrubSet::ANNOT_CONTENTS).unwrap();
    assert_eq!(
        selfcheck::scan(&out, &needle_spec("SecretSharedLook")),
        Verdict::Clean
    );
    // The square stays, without the look.
    assert!(out.windows(7).any(|w| w == b"/Square"));
}

#[test]
fn a_typed_group_named_only_by_the_resources_is_cut_too() {
    // Named by `/Properties` of the page (for `/OC /MC0 BDC`) and by nothing else.
    let mut objs = doc(
        "",
        "",
        b"/OC /MC0 BDC BT /F1 12 Tf 10 10 Td (x) Tj ET EMC",
        &[(
            10,
            v("<< /Type /OCG /Name (Layer) /AcmeNote (SecretOnlyInResources) >>"),
        )],
    );
    objs[2] = (
        3,
        v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Resources << /Font << /F1 5 0 R >> /Properties << /MC0 10 0 R >> >> /Contents 4 0 R >>"),
    );
    let out = apply(&file(&objs, "", false, &[]), &ScrubSet::NONE).unwrap();
    assert!(!out.windows(21).any(|w| w == b"SecretOnlyInResources"));
}

/// Found by the fuzz target: a font program that holds `G\0 0 obj` (the word, but no object
/// header that can be read). The self-check reads data that holds `obj` as a file inside the file
/// and cannot place that word, so the profile refuses it and the scrub with it, instead of giving
/// back a file the self-check cannot judge.
#[test]
fn a_font_program_that_holds_the_word_obj_is_refused() {
    let data = include_bytes!("../../tests/fixtures/scrub/fuzz-obj-word.bin");
    let (head, file) = data.split_first_chunk::<4>().unwrap();
    let set = ScrubSet::from_bits(u32::from_le_bytes(*head) & ScrubSet::ALL.bits()).unwrap();
    match apply(file, &set) {
        Err(ScrubError::Unchecked(p)) => {
            assert!(p.iter().any(|x| x.contains("the word obj")), "{p:?}")
        }
        Err(other) => panic!("{other:?}"),
        Ok(out) => {
            let emptied = CheckSpec {
                scrub: set.union(ScrubSet::REQUIRED),
                ..CheckSpec::default()
            };
            assert_eq!(selfcheck::scan(&out, &emptied), Verdict::Clean);
        }
    }
}

/// The dictionaries that a reader finds by their place (the closed world of the profile): each
/// keeps the keys of its list only, in place and as the object a reference names, and the scrub is
/// not refused for a key of a writer's own.
#[test]
fn dictionaries_found_by_their_place_keep_only_their_keys() {
    let form = |stream: &str| {
        s(
            "/Type /XObject /Subtype /Form /BBox [0 0 10 10] /Resources << >>",
            stream.as_bytes(),
        )
    };
    // Name, what is ticked, the objects, the secret that must go, and what must stay.
    type Case = (
        &'static str,
        ScrubSet,
        Vec<(u32, partridge_testkit::scrub::O)>,
        &'static str,
        &'static str,
    );
    let cases: Vec<Case> = vec![
        (
            "outline item",
            ScrubSet::NONE,
            doc(
                " /Outlines 10 0 R",
                "",
                TEXT,
                &[
                    (10, v("<< /Type /Outlines /First 11 0 R /Last 11 0 R /Count 1 >>")),
                    (
                        11,
                        v("<< /Title (Intro) /Parent 10 0 R /Dest [3 0 R /Fit] /AcmeNote (SecretOutline) >>"),
                    ),
                ],
            ),
            "SecretOutline",
            "(Intro)",
        ),
        (
            "developer extensions",
            ScrubSet::NONE,
            doc(
                " /Extensions << /ADBE << /BaseVersion /1.7 /ExtensionLevel 3 /AcmeNote (SecretExtension) >> >>",
                "",
                TEXT,
                &[],
            ),
            "SecretExtension",
            "/ExtensionLevel",
        ),
        (
            "thread information",
            ScrubSet::NONE,
            doc(
                " /Threads [10 0 R]",
                " /B [11 0 R]",
                TEXT,
                &[
                    (
                        10,
                        v("<< /Type /Thread /F 11 0 R /I << /Title (Story) /AcmeNote (SecretThread) >> >>"),
                    ),
                    (
                        11,
                        v("<< /Type /Bead /T 10 0 R /N 11 0 R /V 11 0 R /P 3 0 R /R [0 0 100 100] >>"),
                    ),
                ],
            ),
            "SecretThread",
            "(Story)",
        ),
        (
            "navigation node",
            ScrubSet::NONE,
            doc(
                "",
                " /PresSteps << /Type /NavNode /Dur 1 /AcmeNote (SecretNavigation) >>",
                TEXT,
                &[],
            ),
            "SecretNavigation",
            "/NavNode",
        ),
        (
            "file specification of a go-to-remote link",
            ScrubSet::NONE,
            doc(
                "",
                " /Annots [10 0 R]",
                TEXT,
                &[(
                    10,
                    v("<< /Type /Annot /Subtype /Link /Rect [10 10 120 30] /A << /S /GoToR /F << /Type /Filespec /F (other.pdf) /AcmeNote (SecretFileSpec) >> /D [0 /Fit] >> >>"),
                )],
            ),
            "SecretFileSpec",
            "(other.pdf)",
        ),
        (
            "structure element and its attributes",
            ScrubSet::NONE,
            doc(
                " /StructTreeRoot 10 0 R /MarkInfo << /Marked true >>",
                "",
                TEXT,
                &[
                    (10, v("<< /Type /StructTreeRoot /K 11 0 R >>")),
                    (
                        11,
                        v("<< /Type /StructElem /S /P /P 10 0 R /Pg 3 0 R /K 0 /AcmeNote (SecretStructure) /A << /O /UserProperties /P [<< /N (n) /V (SecretProperty) >>] >> >>"),
                    ),
                ],
            ),
            "Secret",
            "/StructElem",
        ),
        (
            "marked-content properties of no type",
            ScrubSet::NONE,
            {
                let mut o = doc(
                    "",
                    "",
                    b"/OC /MC0 BDC BT /F1 12 Tf 72 200 Td (Hello) Tj ET EMC",
                    &[(10, v("<< /Name (Layer) /AcmeNote (SecretProperties) >>"))],
                );
                o[2] = (
                    3,
                    v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Resources << /Font << /F1 5 0 R >> /Properties << /MC0 10 0 R >> >> /Contents 4 0 R >>"),
                );
                o
            },
            "SecretProperties",
            "(Layer)",
        ),
        (
            "lock and seed value of a signature field",
            ScrubSet::FIELD_VALUES,
            doc(
                " /AcroForm << /Fields [10 0 R] /SigFlags 3 >>",
                " /Annots [10 0 R]",
                TEXT,
                &[
                    (
                        10,
                        v("<< /Type /Annot /Subtype /Widget /FT /Sig /T (sig) /Lock << /Type /SigFieldLock /Action /Include /Fields [(Locked)] /AcmeNote (PrivateLockKey) >> /SV 11 0 R /Rect [100 100 200 120] /P 3 0 R /AP << /N 12 0 R >> >>"),
                    ),
                    (11, v("<< /Type /SV /Reasons [(Reason)] /AcmeNote (PrivateSeedKey) >>")),
                    (12, form("0 g 0 0 10 10 re f")),
                ],
            ),
            "Private",
            "(Reason)",
        ),
        (
            "a layer of no type in place",
            ScrubSet::NONE,
            doc(
                "",
                " /Annots [10 0 R]",
                TEXT,
                &[
                    (
                        10,
                        v("<< /Type /Annot /Subtype /Square /Rect [10 10 120 30] /OC << /Name (Layer) /AcmeNote (SecretInlineLayer) >> /AP << /N 11 0 R >> >>"),
                    ),
                    (11, form("0 g 0 0 10 10 re f")),
                ],
            ),
            "SecretInlineLayer",
            "(Layer)",
        ),
        (
            "a typed group that only an action names",
            ScrubSet::NONE,
            doc(
                "",
                " /Annots [11 0 R]",
                TEXT,
                &[
                    (10, v("<< /Type /OCG /Name (Layer) /AcmeNote (SecretActionLayer) >>")),
                    (
                        11,
                        v("<< /Type /Annot /Subtype /Link /Rect [10 10 120 30] /A << /S /SetOCGState /State [/OFF 10 0 R] >> >>"),
                    ),
                ],
            ),
            "SecretActionLayer",
            "(Layer)",
        ),
    ];
    for (name, set, objs, secret, kept) in cases {
        let out = match apply(&file(&objs, "", false, &[]), &set) {
            Ok(out) => out,
            Err(e) => panic!("{name}: {e:?}"),
        };
        let text = String::from_utf8_lossy(&out);
        assert!(!text.contains(secret), "{name}: {text}");
        assert!(text.contains(kept), "{name}: {kept} is gone: {text}");
    }
}

/// The seed value and the lock of a signature field are what the author of the form asks of a
/// signature, not what was typed: they stay with "what was typed or chosen" (cut to their lists),
/// and go with "signature fields", with the field.
#[test]
fn a_seed_value_and_a_lock_go_with_the_signature_fields_only() {
    let objs = doc(
        " /AcroForm << /Fields [10 0 R] /SigFlags 3 >>",
        " /Annots [10 0 R]",
        TEXT,
        &[
            (
                10,
                v("<< /Type /Annot /Subtype /Widget /FT /Sig /T (sig) /Lock << /Type /SigFieldLock /Action /Include /Fields [(Locked)] >> /SV << /Type /SV /Reasons [(Reason)] >> /Rect [100 100 200 120] /P 3 0 R >>"),
            ),
        ],
    );
    let raw = file(&objs, "", false, &[]);
    let text = String::from_utf8_lossy(&apply(&raw, &ScrubSet::FIELD_VALUES).unwrap()).into_owned();
    assert!(text.contains("/SV") && text.contains("(Reason)"), "{text}");
    assert!(
        text.contains("/Lock") && text.contains("(Locked)"),
        "{text}"
    );
    let text = String::from_utf8_lossy(&apply(&raw, &ScrubSet::SIGNATURES).unwrap()).into_owned();
    assert!(
        !text.contains("(Reason)") && !text.contains("(Locked)"),
        "{text}"
    );
}

/// The actions of a navigation node are actions like any other: with "scripts", a script goes.
#[test]
fn the_actions_of_a_navigation_node_go_with_scripts() {
    let objs = doc(
        "",
        " /PresSteps << /Type /NavNode /NA << /S /JavaScript /JS (app.alert(1)) >> >>",
        TEXT,
        &[],
    );
    let out = apply(&file(&objs, "", false, &[]), &ScrubSet::SCRIPTS).unwrap();
    let text = String::from_utf8_lossy(&out);
    assert!(!text.contains("JavaScript"), "{text}");
    assert!(text.contains("/NavNode"), "{text}");
}

/// An action's `/Fields` that names a page makes no node of the page (nor of the page tree): with
/// "the whole form" the form goes and the scrub is not refused.
#[test]
fn an_action_that_names_a_page_as_a_field_does_not_pull_the_pages_into_the_form() {
    let objs = doc(
        " /AcroForm << /Fields [10 0 R] >>",
        " /Annots [10 0 R 11 0 R]",
        TEXT,
        &[
            (
                10,
                v("<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /V (SecretFieldValue) /Rect [10 10 120 30] /P 3 0 R >>"),
            ),
            (
                11,
                v("<< /Type /Annot /Subtype /Link /Rect [10 40 120 60] /A << /S /ResetForm /Fields [3 0 R] >> >>"),
            ),
        ],
    );
    let out = apply(&file(&objs, "", false, &[]), &ScrubSet::FORM).unwrap();
    let text = String::from_utf8_lossy(&out);
    assert!(!text.contains("SecretFieldValue"), "{text}");
    assert!(text.contains("/Page"), "{text}");
}

/// A dictionary that no role of the profile reads (here the destination of a go-to action written
/// as a dictionary) refuses the scrub: no list says which of its keys may stay.
#[test]
fn a_dictionary_that_no_role_reads_refuses_the_scrub() {
    let objs = doc(
        "",
        " /Annots [10 0 R]",
        TEXT,
        &[(
            10,
            v("<< /Type /Annot /Subtype /Link /Rect [10 10 120 30] /A << /S /GoTo /D << /AcmeNote (SecretDestination) >> >> >>"),
        )],
    );
    match apply(&file(&objs, "", false, &[]), &ScrubSet::NONE) {
        Err(ScrubError::Unchecked(p)) => assert!(
            p.iter()
                .any(|x| x.contains("no role of the profile enters")),
            "{p:?}"
        ),
        other => panic!("{other:?}"),
    }
}

/// Found by the fuzz target: a radio button whose off appearance names an object the file does not
/// have. That entry is null and goes, so the state is not set to off (it would name an appearance
/// that is not there), and a second scrub gives the same bytes.
#[test]
fn an_off_appearance_that_names_nothing_is_no_off_state() {
    let data = include_bytes!("../../tests/fixtures/scrub/fuzz-off-state.bin");
    let (head, file) = data.split_first_chunk::<4>().unwrap();
    let set = ScrubSet::from_bits(u32::from_le_bytes(*head) & ScrubSet::ALL.bits()).unwrap();
    let out = apply(file, &set).unwrap();
    assert_eq!(
        apply(&out, &set).unwrap(),
        out,
        "a second scrub changed the bytes"
    );
}

/// "Document properties" takes the information of an article thread (its `/I`), and only that: the
/// icon of a push button (`/MK /I`, a form) is no thread's information and stays, and the
/// self-check, which reads the rule by the same place, does not take it for one.
#[test]
fn the_icon_of_a_push_button_is_not_the_information_of_a_thread() {
    let icon = s(
        "/Type /XObject /Subtype /Form /BBox [0 0 20 20] /Resources << >>",
        b"0 0 1 rg 0 0 20 20 re f",
    );
    let objs = doc(
        " /AcroForm << /Fields [10 0 R] >> /Threads [12 0 R << /Type /Thread /F 13 0 R /I << /Title (DirectThreadInfo) >> >>]",
        " /Annots [10 0 R] /B [13 0 R]",
        TEXT,
        &[
            (
                10,
                v("<< /Type /Annot /Subtype /Widget /FT /Btn /Ff 65536 /T (Go) /Rect [10 10 30 30] /MK << /TP 1 /I 11 0 R >> /AP << /N 11 0 R >> >>"),
            ),
            (11, icon),
            (
                12,
                v("<< /Type /Thread /F 13 0 R /I << /Title (ThreadInfo) >> >>"),
            ),
            (
                13,
                v("<< /Type /Bead /T 12 0 R /N 13 0 R /V 13 0 R /P 3 0 R /R [0 0 100 100] >>"),
            ),
        ],
    );
    let out = apply(&file(&objs, "", false, &[]), &ScrubSet::INFO).unwrap();
    let text = String::from_utf8_lossy(&out);
    // The icon stays, named by the button.
    assert!(text.contains("/MK <</TP 1/I "), "{text}");
    // The information of both threads (by a reference and in place) goes.
    assert!(!text.contains("ThreadInfo"), "{text}");
    let emptied = CheckSpec {
        scrub: ScrubSet::INFO.union(ScrubSet::REQUIRED),
        ..CheckSpec::default()
    };
    assert_eq!(selfcheck::scan(&out, &emptied), Verdict::Clean);
}

/// The self-check's rule for thread information is tied to the place as the scrub's is: a file that
/// keeps a button's icon is clean for "document properties", one that keeps a thread's information
/// (by a reference, or written in place in `/Threads`) is not.
#[test]
fn the_self_check_reads_thread_information_by_its_place() {
    let icon = s(
        "/Type /XObject /Subtype /Form /BBox [0 0 20 20] /Resources << >>",
        b"0 0 1 rg 0 0 20 20 re f",
    );
    let button = (
        10,
        v("<< /Type /Annot /Subtype /Widget /FT /Btn /Ff 65536 /T (Go) /Rect [10 10 30 30] /MK << /TP 1 /I 11 0 R >> /AP << /N 11 0 R >> >>"),
    );
    let info = CheckSpec {
        scrub: ScrubSet::INFO,
        ..CheckSpec::default()
    };
    let objs = doc(
        " /AcroForm << /Fields [10 0 R] >>",
        " /Annots [10 0 R]",
        TEXT,
        &[button.clone(), (11, icon.clone())],
    );
    let kept = apply(&file(&objs, "", false, &[]), &ScrubSet::NONE).unwrap();
    assert!(String::from_utf8_lossy(&kept).contains("/MK <</TP 1/I "));
    assert_eq!(selfcheck::scan(&kept, &info), Verdict::Clean);
    let bead = (
        13,
        v("<< /Type /Bead /T 12 0 R /N 13 0 R /V 13 0 R /P 3 0 R /R [0 0 100 100] >>"),
    );
    for (threads, extra) in [
        (
            " /Threads [12 0 R]",
            vec![
                (12, v("<< /F 13 0 R /I << /Title (Story) >> >>")),
                bead.clone(),
            ],
        ),
        (" /Threads [<< /I << /Title (Story) >> >>]", vec![]),
    ] {
        let page = if extra.is_empty() { "" } else { " /B [13 0 R]" };
        let objs = doc(threads, page, TEXT, &extra);
        let kept = apply(&file(&objs, "", false, &[]), &ScrubSet::NONE).unwrap();
        assert!(
            String::from_utf8_lossy(&kept).contains("(Story)"),
            "{threads}"
        );
        assert!(
            matches!(selfcheck::scan(&kept, &info), Verdict::Found(_)),
            "{threads}"
        );
        let out = apply(&file(&objs, "", false, &[]), &ScrubSet::INFO).unwrap();
        assert!(
            !String::from_utf8_lossy(&out).contains("(Story)"),
            "{threads}"
        );
        assert_eq!(selfcheck::scan(&out, &info), Verdict::Clean, "{threads}");
    }
}
