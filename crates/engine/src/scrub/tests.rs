//! The scrub as a pure function: each place on its own, in a file in the clear, with compressed
//! streams, and with an older revision; every result inside the canonical profile, read back by
//! the self-check, and the same when scrubbed again. Each case is built so that the place is the
//! only one that removes its secret: a scrub that forgets the place turns its test red.

use std::io::Write as _;

use super::*;
use crate::selfcheck;
use partridge_pdftext::canon;
use partridge_protocol::{CheckSpec, Needle, NeedleKind, Verdict};

/// One object of a test file: a dictionary or other value, or a stream (its dictionary and data).
#[derive(Clone)]
enum O {
    V(String),
    S(String, Vec<u8>),
}

fn v(s: &str) -> O {
    O::V(s.to_owned())
}

fn s(dict: &str, data: &[u8]) -> O {
    O::S(dict.to_owned(), data.to_vec())
}

fn zlib(data: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    e.write_all(data).unwrap();
    e.finish().unwrap()
}

/// The bytes of objects `(number, object)`, from offset `at`; returns them and their offsets.
fn body(objs: &[(u32, O)], at: usize, compress: bool) -> (Vec<u8>, Vec<(u32, usize)>) {
    let mut out = Vec::new();
    let mut offsets = Vec::new();
    for (n, o) in objs {
        offsets.push((*n, at + out.len()));
        out.extend_from_slice(format!("{n} 0 obj\n").as_bytes());
        match o {
            O::V(text) => out.extend_from_slice(text.as_bytes()),
            O::S(dict, data) => {
                let (data, filter) = if compress && !dict.contains("/Filter") {
                    (zlib(data), " /Filter /FlateDecode")
                } else {
                    (data.clone(), "")
                };
                out.extend_from_slice(
                    format!("<< {dict}{filter} /Length {} >>\nstream\n", data.len()).as_bytes(),
                );
                out.extend_from_slice(&data);
                out.extend_from_slice(b"\nendstream");
            }
        }
        out.extend_from_slice(b"\nendobj\n");
    }
    (out, offsets)
}

fn xref(offsets: &[(u32, usize)], with_zero: bool) -> String {
    let mut sorted = offsets.to_vec();
    sorted.sort();
    let mut t = String::from("xref\n");
    if with_zero {
        t.push_str("0 1\n0000000000 65535 f \n");
    }
    for (n, o) in sorted {
        t.push_str(&format!("{n} 1\n{o:010} 00000 n \n"));
    }
    t
}

/// A file of these objects; `update` objects are appended in a second revision.
fn file(objs: &[(u32, O)], trailer: &str, compress: bool, update: &[(u32, O)]) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n".to_vec();
    let (b, offsets) = body(objs, out.len(), compress);
    out.extend_from_slice(&b);
    let size = objs
        .iter()
        .chain(update)
        .map(|(n, _)| *n)
        .max()
        .unwrap_or(0)
        + 1;
    let first = out.len();
    out.extend_from_slice(xref(&offsets, true).as_bytes());
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {size} /Root 1 0 R /ID [<0102> <0102>]{trailer} >>\nstartxref\n{first}\n%%EOF\n"
        )
        .as_bytes(),
    );
    if !update.is_empty() {
        let (b, offsets) = body(update, out.len(), compress);
        out.extend_from_slice(&b);
        let second = out.len();
        out.extend_from_slice(xref(&offsets, false).as_bytes());
        out.extend_from_slice(
            format!(
                "trailer\n<< /Size {size} /Root 1 0 R /ID [<0102> <0102>] /Prev {first}{trailer} >>\nstartxref\n{second}\n%%EOF\n"
            )
            .as_bytes(),
        );
    }
    out
}

const FONT: &str = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>";

/// A document of one page with `catalog` and `page` added to the catalog and the page, and
/// `extra` objects from number 10 on.
fn doc(catalog: &str, page: &str, content: &[u8], extra: &[(u32, O)]) -> Vec<(u32, O)> {
    let mut objs = vec![
        (1, v(&format!("<< /Type /Catalog /Pages 2 0 R{catalog} >>"))),
        (2, v("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")),
        (
            3,
            v(&format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R{page} >>"
            )),
        ),
        (4, s("", content)),
        (5, v(FONT)),
    ];
    objs.extend(extra.iter().cloned());
    objs
}

const TEXT: &[u8] = b"BT /F1 12 Tf 72 200 Td (Hello) Tj ET";

/// One place: a document that holds `needle` there and nowhere else, and the trailer it needs.
struct Case {
    name: &'static str,
    place: ScrubSet,
    objs: Vec<(u32, O)>,
    trailer: &'static str,
    needle: &'static str,
}

fn cases() -> Vec<Case> {
    let appearance = |text: &str| {
        s(
            "/Type /XObject /Subtype /Form /BBox [0 0 100 20] /Resources << /Font << /F1 5 0 R >> >>",
            format!("BT /F1 10 Tf 2 5 Td ({text}) Tj ET").as_bytes(),
        )
    };
    vec![
        Case {
            name: "info",
            place: ScrubSet::INFO,
            objs: doc("", "", TEXT, &[(10, v("<< /Title (SecretTitle) /Author (Kari) >>"))]),
            trailer: " /Info 10 0 R",
            needle: "SecretTitle",
        },
        Case {
            name: "xmp of the catalog",
            place: ScrubSet::METADATA,
            objs: doc(
                " /Metadata 10 0 R",
                "",
                TEXT,
                &[(
                    10,
                    s(
                        "/Type /Metadata /Subtype /XML",
                        b"<x:xmpmeta xmlns:x='adobe:ns:meta/'><dc:title>SecretXmp</dc:title></x:xmpmeta>",
                    ),
                )],
            ),
            trailer: "",
            needle: "SecretXmp",
        },
        Case {
            name: "xmp of a page",
            place: ScrubSet::METADATA,
            objs: doc(
                "",
                " /Metadata 10 0 R",
                TEXT,
                &[(
                    10,
                    s(
                        "/Type /Metadata /Subtype /XML",
                        b"<x:xmpmeta xmlns:x='adobe:ns:meta/'>SecretPageXmp</x:xmpmeta>",
                    ),
                )],
            ),
            trailer: "",
            needle: "SecretPageXmp",
        },
        Case {
            name: "bookmarks",
            place: ScrubSet::OUTLINES,
            objs: doc(
                " /Outlines 10 0 R",
                "",
                TEXT,
                &[
                    (10, v("<< /Type /Outlines /First 11 0 R /Last 11 0 R /Count 1 >>")),
                    (11, v("<< /Title (SecretBookmark) /Parent 10 0 R /Dest [3 0 R /Fit] >>")),
                ],
            ),
            trailer: "",
            needle: "SecretBookmark",
        },
        Case {
            name: "structure tree",
            place: ScrubSet::STRUCTURE,
            objs: doc(
                " /StructTreeRoot 10 0 R /MarkInfo << /Marked true >>",
                " /StructParents 0",
                TEXT,
                &[
                    (10, v("<< /Type /StructTreeRoot /K 11 0 R >>")),
                    (11, v("<< /Type /StructElem /S /Figure /P 10 0 R /Alt (SecretAlt) >>")),
                ],
            ),
            trailer: "",
            needle: "SecretAlt",
        },
        Case {
            name: "tags in content",
            place: ScrubSet::STRUCTURE,
            objs: doc(
                "",
                "",
                b"/Span << /ActualText (SecretActual) >> BDC BT /F1 12 Tf 72 200 Td (Hello) Tj ET EMC",
                &[],
            ),
            trailer: "",
            needle: "SecretActual",
        },
        Case {
            name: "thumbnail",
            place: ScrubSet::THUMBNAILS,
            objs: doc(
                "",
                " /Thumb 10 0 R",
                TEXT,
                &[(
                    10,
                    s(
                        "/Type /XObject /Subtype /Image /Width 12 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8",
                        b"SecretThumbn",
                    ),
                )],
            ),
            trailer: "",
            needle: "SecretThumbn",
        },
        Case {
            name: "private data of an application",
            place: ScrubSet::PIECE_INFO,
            objs: doc(
                "",
                " /PieceInfo << /Illustrator << /Private (SecretPiece) >> >>",
                TEXT,
                &[],
            ),
            trailer: "",
            needle: "SecretPiece",
        },
        Case {
            name: "attachment",
            place: ScrubSet::ATTACHMENTS,
            objs: doc(
                " /Names << /EmbeddedFiles << /Names [(a.txt) 10 0 R] >> >>",
                "",
                TEXT,
                &[
                    (10, v("<< /Type /Filespec /F (a.txt) /Desc (SecretDesc) /EF << /F 11 0 R >> >>")),
                    (11, s("/Type /EmbeddedFile", b"SecretFileData")),
                ],
            ),
            trailer: "",
            needle: "SecretDesc",
        },
        Case {
            name: "associated file",
            place: ScrubSet::ATTACHMENTS,
            objs: doc(
                "",
                " /AF [10 0 R]",
                TEXT,
                &[
                    (10, v("<< /Type /Filespec /F (a.txt) /AFRelationship /Source /EF << /F 11 0 R >> >>")),
                    (11, s("/Type /EmbeddedFile", b"SecretAssociated")),
                ],
            ),
            trailer: "",
            needle: "SecretAssociated",
        },
        Case {
            name: "file attachment annotation",
            place: ScrubSet::ATTACHMENTS,
            objs: doc(
                "",
                " /Annots [10 0 R]",
                TEXT,
                &[
                    (
                        10,
                        v("<< /Type /Annot /Subtype /FileAttachment /Rect [10 10 20 20] /FS 11 0 R >>"),
                    ),
                    (11, v("<< /Type /Filespec /F (SecretAttached.txt) >>")),
                ],
            ),
            trailer: "",
            needle: "SecretAttached",
        },
        Case {
            name: "javascript",
            place: ScrubSet::SCRIPTS,
            objs: doc(
                " /OpenAction 10 0 R /Names << /JavaScript << /Names [(x) 11 0 R] >> >>",
                " /AA << /O 11 0 R /C << /S /JavaScript /JS (SecretScript3) >> >>",
                TEXT,
                &[
                    (10, v("<< /S /JavaScript /JS (app.alert\\('SecretScript'\\)) >>")),
                    (11, v("<< /S /JavaScript /JS (SecretScript2) >>")),
                ],
            ),
            trailer: "",
            needle: "SecretScript",
        },
        Case {
            name: "launch on a link",
            place: ScrubSet::SCRIPTS,
            objs: doc(
                "",
                " /Annots [10 0 R]",
                TEXT,
                &[(
                    10,
                    v("<< /Type /Annot /Subtype /Link /Rect [10 10 20 20] /A << /S /Launch /F (SecretProgram.exe) >> >>"),
                )],
            ),
            trailer: "",
            needle: "SecretProgram",
        },
        Case {
            name: "rich text",
            place: ScrubSet::RICH_TEXT,
            objs: doc(
                "",
                " /Annots [10 0 R]",
                TEXT,
                &[(
                    10,
                    v("<< /Type /Annot /Subtype /Text /Rect [10 10 20 20] /RC (<p>SecretRich</p>) >>"),
                )],
            ),
            trailer: "",
            needle: "SecretRich",
        },
        Case {
            name: "field value",
            place: ScrubSet::FIELD_VALUES,
            objs: doc(
                " /AcroForm << /Fields [10 0 R] /DA (/Helv 10 Tf 0 g) >>",
                " /Annots [10 0 R]",
                TEXT,
                &[
                    (
                        10,
                        v("<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /V (SecretValue) /DV (SecretValue) /Rect [100 100 200 120] /P 3 0 R /AP << /N 11 0 R >> >>"),
                    ),
                    (11, appearance("SecretValue")),
                ],
            ),
            trailer: "",
            needle: "SecretValue",
        },
        Case {
            name: "older revision",
            place: ScrubSet::ONE_REVISION,
            objs: doc("", "", TEXT, &[(10, v("<< /Title (SecretOldTitle) >>"))]),
            trailer: " /Info 10 0 R",
            needle: "SecretOldTitle",
        },
        Case {
            name: "named destination",
            place: ScrubSet::DESTINATIONS,
            objs: doc(
                " /Names << /Dests << /Names [(SecretDest) [3 0 R /Fit]] >> >> /Dests << /SecretDestOld [3 0 R /Fit] >>",
                " /Annots [10 0 R]",
                TEXT,
                &[(
                    10,
                    v("<< /Type /Annot /Subtype /Link /Rect [10 10 20 20] /Dest (SecretDest) >>"),
                )],
            ),
            trailer: "",
            needle: "SecretDest",
        },
        Case {
            name: "page labels",
            place: ScrubSet::PAGE_LABELS,
            objs: doc(" /PageLabels << /Nums [0 << /P (SecretLabel) >>] >>", "", TEXT, &[]),
            trailer: "",
            needle: "SecretLabel",
        },
        Case {
            name: "threads",
            place: ScrubSet::THREADS,
            objs: doc(
                " /Threads [10 0 R]",
                " /B [11 0 R]",
                TEXT,
                &[
                    (10, v("<< /Type /Thread /I << /Title (SecretThread) >> /F 11 0 R >>")),
                    (
                        11,
                        v("<< /Type /Bead /T 10 0 R /N 11 0 R /V 11 0 R /P 3 0 R /R [0 0 10 10] >>"),
                    ),
                ],
            ),
            trailer: "",
            needle: "SecretThread",
        },
        Case {
            name: "author of a comment",
            place: ScrubSet::ANNOT_AUTHORS,
            objs: doc(
                "",
                " /Annots [10 0 R]",
                TEXT,
                &[(
                    10,
                    v("<< /Type /Annot /Subtype /Text /Rect [10 10 20 20] /T (SecretAuthor) /M (D:20200101) >>"),
                )],
            ),
            trailer: "",
            needle: "SecretAuthor",
        },
        Case {
            name: "text of a comment",
            place: ScrubSet::ANNOT_CONTENTS,
            objs: doc(
                "",
                " /Annots [10 0 R]",
                TEXT,
                &[(
                    10,
                    v("<< /Type /Annot /Subtype /Text /Rect [10 10 20 20] /Contents (SecretComment) >>"),
                )],
            ),
            trailer: "",
            needle: "SecretComment",
        },
        Case {
            name: "pop-up",
            place: ScrubSet::POPUPS,
            objs: doc(
                "",
                " /Annots [10 0 R 11 0 R]",
                TEXT,
                &[
                    (
                        10,
                        v("<< /Type /Annot /Subtype /Square /Rect [10 10 20 20] /Popup 11 0 R >>"),
                    ),
                    (
                        11,
                        v("<< /Type /Annot /Subtype /Popup /Rect [30 30 90 90] /Parent 10 0 R /NM (SecretPopupName) >>"),
                    ),
                ],
            ),
            trailer: "",
            needle: "SecretPopupName",
        },
        Case {
            name: "the whole form",
            place: ScrubSet::FORM,
            objs: doc(
                " /AcroForm << /Fields [10 0 R] >>",
                " /Annots [10 0 R]",
                TEXT,
                &[
                    (
                        10,
                        v("<< /Type /Annot /Subtype /Widget /FT /Tx /T (SecretFieldName) /Rect [100 100 200 120] /P 3 0 R >>"),
                    ),
                ],
            ),
            trailer: "",
            needle: "SecretFieldName",
        },
        Case {
            name: "signature field",
            place: ScrubSet::SIGNATURES,
            objs: doc(
                " /AcroForm << /Fields [10 0 R] /SigFlags 3 >>",
                " /Annots [10 0 R]",
                TEXT,
                &[
                    (
                        10,
                        v("<< /Type /Annot /Subtype /Widget /FT /Sig /T (sig) /V 11 0 R /Rect [100 100 200 120] /P 3 0 R >>"),
                    ),
                    (
                        11,
                        v("<< /Type /Sig /Filter /Adobe.PPKLite /Name (SecretSigner) /Contents <00> >>"),
                    ),
                ],
            ),
            trailer: "",
            needle: "SecretSigner",
        },
        Case {
            name: "multimedia",
            place: ScrubSet::MEDIA,
            objs: doc(
                "",
                " /Annots [10 0 R]",
                TEXT,
                &[(
                    10,
                    v("<< /Type /Annot /Subtype /Screen /Rect [10 10 20 20] /T (SecretMovie) /A << /S /Rendition /OP 0 >> >>"),
                )],
            ),
            trailer: "",
            needle: "SecretMovie",
        },
    ]
}

/// The file of a case: in the clear, compressed, or (for the older revision) with the secret in
/// a revision that an update replaced.
fn variants(c: &Case) -> Vec<(&'static str, Vec<u8>)> {
    if c.place == ScrubSet::ONE_REVISION {
        let update = [(10, v("<< /Title (Plain) >>"))];
        return vec![
            ("updated", file(&c.objs, c.trailer, false, &update)),
            (
                "updated, compressed",
                file(&c.objs, c.trailer, true, &update),
            ),
        ];
    }
    let mut out = vec![
        ("plain", file(&c.objs, c.trailer, false, &[])),
        ("compressed", file(&c.objs, c.trailer, true, &[])),
    ];
    // The place in an update of the document (the first revision without it).
    let base = file(
        &doc("", "", TEXT, &[]),
        "",
        false,
        &c.objs
            .iter()
            .filter(|(n, _)| [1, 3, 4].contains(n) || *n >= 10)
            .cloned()
            .collect::<Vec<_>>(),
    );
    if c.trailer.is_empty() {
        out.push(("in an update", base));
    }
    out
}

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
            if !ScrubSet::REQUIRED.contains(c.place) {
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
            // The survey does not read content streams for their tags.
            if c.name != "tags in content" {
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
