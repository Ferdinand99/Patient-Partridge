//! The cases of the scrub of hidden data ("Remove hidden data"): one document for each place, with
//! its secret there and nowhere else, and the ways to write it: in the clear, with compressed
//! streams, in an update (the secret in the newest revision), with object streams and a
//! cross-reference stream, and with the secret only in a revision that an update replaced. The
//! engine's unit tests run the pure function on them, its integration tests the engine with PDFium.

use std::io::Write as _;

use partridge_protocol::ScrubSet;

/// One object of a test file: a dictionary or other value, or a stream (its dictionary and data).
#[derive(Clone)]
pub enum O {
    /// A value written as it is.
    V(String),
    /// A stream: its dictionary and its data.
    S(String, Vec<u8>),
}

pub fn v(s: &str) -> O {
    O::V(s.to_owned())
}

pub fn s(dict: &str, data: &[u8]) -> O {
    O::S(dict.to_owned(), data.to_vec())
}

pub fn zlib(data: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    e.write_all(data).unwrap();
    e.finish().unwrap()
}

/// The bytes of objects `(number, object)`, from offset `at`; returns them and their offsets.
pub fn body(objs: &[(u32, O)], at: usize, compress: bool) -> (Vec<u8>, Vec<(u32, usize)>) {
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

pub fn xref(offsets: &[(u32, usize)], with_zero: bool) -> String {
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
pub fn file(objs: &[(u32, O)], trailer: &str, compress: bool, update: &[(u32, O)]) -> Vec<u8> {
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

pub const FONT: &str = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>";

/// A document of one page with `catalog` and `page` added to the catalog and the page, and
/// `extra` objects from number 10 on.
pub fn doc(catalog: &str, page: &str, content: &[u8], extra: &[(u32, O)]) -> Vec<(u32, O)> {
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

pub const TEXT: &[u8] = b"BT /F1 12 Tf 72 200 Td (Hello) Tj ET";

/// One place: a document that holds `needle` there and nowhere else, and the trailer it needs.
pub struct Case {
    pub name: &'static str,
    pub place: ScrubSet,
    pub objs: Vec<(u32, O)>,
    pub trailer: &'static str,
    pub needle: &'static str,
}

pub fn cases() -> Vec<Case> {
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
                    v("<< /Type /Annot /Subtype /Widget /FT /Tx /T (rich) /RV (<p>SecretRich</p>) /Rect [10 10 20 20] /P 3 0 R >>"),
                )],
            ),
            trailer: "",
            needle: "SecretRich",
        },
        Case {
            name: "rich text of a widget",
            place: ScrubSet::RICH_TEXT,
            objs: doc(
                "",
                " /Annots [10 0 R]",
                TEXT,
                &[(
                    10,
                    v("<< /Type /Annot /Subtype /Widget /FT /Btn /T (push) /RC (<p>SecretWidgetRich</p>) /Rect [10 10 20 20] /P 3 0 R >>"),
                )],
            ),
            trailer: "",
            needle: "SecretWidgetRich",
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
        Case {
            name: "value shown by a widget that names no parent",
            place: ScrubSet::FIELD_VALUES,
            objs: doc(
                " /AcroForm << /Fields [10 0 R] >>",
                " /Annots [11 0 R]",
                TEXT,
                &[
                    (10, v("<< /FT /Tx /T (name) /V (SecretShown) /Kids [11 0 R] >>")),
                    (
                        11,
                        v("<< /Type /Annot /Subtype /Widget /Rect [100 100 200 120] /P 3 0 R /AP << /N 12 0 R >> >>"),
                    ),
                    (12, appearance("SecretShown")),
                ],
            ),
            trailer: "",
            needle: "SecretShown",
        },
        Case {
            name: "signature shown by a widget that names no parent",
            place: ScrubSet::SIGNATURES,
            objs: doc(
                " /AcroForm << /Fields [10 0 R] >>",
                " /Annots [11 0 R]",
                TEXT,
                &[
                    (10, v("<< /FT /Sig /T (sig) /Kids [11 0 R] >>")),
                    (
                        11,
                        v("<< /Type /Annot /Subtype /Widget /Rect [100 100 200 120] /P 3 0 R /AP << /N 12 0 R >> >>"),
                    ),
                    (12, appearance("SecretSigner")),
                ],
            ),
            trailer: "",
            needle: "SecretSigner",
        },
        Case {
            name: "widget of a text field that a check box lists too",
            place: ScrubSet::FIELD_VALUES,
            objs: doc(
                " /AcroForm << /Fields [10 0 R 11 0 R] >>",
                " /Annots [12 0 R]",
                TEXT,
                &[
                    (10, v("<< /FT /Tx /T (name) /V (SecretShared) /Kids [12 0 R] >>")),
                    (11, v("<< /FT /Btn /T (box) /Kids [12 0 R] >>")),
                    (
                        12,
                        v("<< /Type /Annot /Subtype /Widget /Parent 10 0 R /Rect [100 100 200 120] /P 3 0 R /AP << /N 13 0 R >> >>"),
                    ),
                    (13, appearance("SecretShared")),
                ],
            ),
            trailer: "",
            needle: "SecretShared",
        },
        Case {
            name: "widget under a check box from the top and a text field by its parent",
            place: ScrubSet::FIELD_VALUES,
            objs: doc(
                " /AcroForm << /Fields [11 0 R] >>",
                " /Annots [12 0 R]",
                TEXT,
                &[
                    (10, v("<< /FT /Tx /T (name) /V (SecretByParent) >>")),
                    (11, v("<< /FT /Btn /T (box) /Kids [12 0 R] >>")),
                    (
                        12,
                        v("<< /Type /Annot /Subtype /Widget /Parent 10 0 R /Rect [100 100 200 120] /P 3 0 R /AP << /N 13 0 R >> >>"),
                    ),
                    (13, appearance("SecretByParent")),
                ],
            ),
            trailer: "",
            needle: "SecretByParent",
        },
        Case {
            name: "signature widget that a text field lists too",
            place: ScrubSet::SIGNATURES,
            objs: doc(
                " /AcroForm << /Fields [10 0 R 11 0 R] /SigFlags 3 >>",
                " /Annots [12 0 R]",
                TEXT,
                &[
                    (10, v("<< /FT /Sig /T (sig) /Kids [12 0 R] >>")),
                    (11, v("<< /FT /Tx /T (other) /Kids [12 0 R] >>")),
                    (
                        12,
                        v("<< /Type /Annot /Subtype /Widget /Parent 10 0 R /Rect [100 100 200 120] /P 3 0 R /AP << /N 13 0 R >> >>"),
                    ),
                    (13, appearance("SecretSignerLook")),
                ],
            ),
            trailer: "",
            needle: "SecretSignerLook",
        },
        Case {
            name: "value on a nameless parent of a widget",
            place: ScrubSet::FIELD_VALUES,
            objs: doc(
                " /AcroForm << /Fields [10 0 R] >>",
                " /Annots [10 0 R]",
                TEXT,
                &[
                    (
                        10,
                        v("<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /Parent 11 0 R /Rect [100 100 200 120] /P 3 0 R >>"),
                    ),
                    (11, v("<< /V (SecretInherited) /DV (SecretInherited) >>")),
                ],
            ),
            trailer: "",
            needle: "SecretInherited",
        },
        Case {
            name: "value on a nameless node of the calculation order",
            place: ScrubSet::FIELD_VALUES,
            objs: doc(
                " /AcroForm << /Fields [10 0 R] /CO [11 0 R] >>",
                " /Annots [10 0 R]",
                TEXT,
                &[
                    (
                        10,
                        v("<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /Rect [100 100 200 120] /P 3 0 R >>"),
                    ),
                    (11, v("<< /V (SecretCalcOrder) >>")),
                ],
            ),
            trailer: "",
            needle: "SecretCalcOrder",
        },
        Case {
            name: "private key one level down in the usage of a layer",
            place: ScrubSet::PIECE_INFO,
            objs: doc(
                " /OCProperties << /OCGs [10 0 R] /D << /ON [10 0 R] /AS [<< /Event /View /Category [/Export] /OCGs [10 0 R] /AcmeNote (SecretAutoState) >>] >> >>",
                "",
                TEXT,
                &[(
                    10,
                    v("<< /Type /OCG /Name (Layer) /Usage << /Export << /ExportState /ON /AcmeNote (SecretUsageNested) >> >> >>"),
                )],
            ),
            trailer: "",
            needle: "SecretUsageNested",
        },
        Case {
            name: "private key of a layer group of no type",
            place: ScrubSet::PIECE_INFO,
            objs: doc(
                " /OCProperties << /OCGs [10 0 R] /D << /ON [10 0 R] >> >>",
                "",
                TEXT,
                &[(
                    10,
                    v("<< /Name (Layer) /AcmeNote (SecretUntypedLayer) >>"),
                )],
            ),
            trailer: "",
            needle: "SecretUntypedLayer",
        },
        Case {
            name: "free text comment whose subtype is a reference",
            place: ScrubSet::ANNOT_CONTENTS,
            objs: doc(
                "",
                " /Annots [10 0 R]",
                TEXT,
                &[
                    (
                        10,
                        v("<< /Type /Annot /Subtype 11 0 R /Rect [10 10 30 30] /Contents (SecretByReference) >>"),
                    ),
                    (11, v("/FreeText")),
                ],
            ),
            trailer: "",
            needle: "SecretByReference",
        },
        Case {
            name: "private key of a property list written in content",
            place: ScrubSet::PIECE_INFO,
            objs: doc(
                "",
                "",
                b"/Span << /ActualText (Hello) /AcmeNote (SecretSpanKey) >> BDC BT /F1 12 Tf 72 200 Td (Hello) Tj ET EMC /Acme << /AcmeNote (SecretSpanKey) >> DP",
                &[],
            ),
            trailer: "",
            needle: "SecretSpanKey",
        },
        Case {
            name: "private key of a layer written in content",
            place: ScrubSet::PIECE_INFO,
            objs: doc(
                "",
                "",
                b"/OC << /Type /OCG /Name (Layer) /AcmeNote (SecretInlineLayer) >> BDC BT /F1 12 Tf 72 200 Td (Hello) Tj ET EMC",
                &[],
            ),
            trailer: "",
            needle: "SecretInlineLayer",
        },
        Case {
            name: "text in plain values of a page and an annotation",
            place: ScrubSet::PIECE_INFO,
            objs: doc(
                "",
                " /Tabs (SecretPlainValue) /Annots [10 0 R]",
                TEXT,
                &[(
                    10,
                    v("<< /Type /Annot /Subtype /Square /Rect [10 10 30 30] /C (SecretPlainValue) /IC [(SecretPlainValue)] >>"),
                )],
            ),
            trailer: "",
            needle: "SecretPlainValue",
        },
        Case {
            name: "signature widget whose type is not Annot",
            place: ScrubSet::SIGNATURES,
            objs: doc(
                " /AcroForm << /Fields [10 0 R] /SigFlags 3 >>",
                " /Annots [11 0 R]",
                TEXT,
                &[
                    (10, v("<< /FT /Sig /T (sig) /Kids [11 0 R] >>")),
                    (
                        11,
                        v("<< /Type /Annotation /Subtype /Widget /Parent 10 0 R /Rect [100 100 200 120] /P 3 0 R /AP << /N 12 0 R >> >>"),
                    ),
                    (12, appearance("SecretSignerLook")),
                ],
            ),
            trailer: "",
            needle: "SecretSignerLook",
        },
        Case {
            name: "information of an article thread",
            place: ScrubSet::INFO,
            objs: doc(
                " /Threads [10 0 R]",
                " /B [11 0 R]",
                TEXT,
                &[
                    (
                        10,
                        v("<< /Type /Thread /F 11 0 R /I << /Title (Story) /Author (SecretThreadAuthor) >> >>"),
                    ),
                    (
                        11,
                        v("<< /Type /Bead /T 10 0 R /N 11 0 R /V 11 0 R /P 3 0 R /R [0 0 100 100] >>"),
                    ),
                ],
            ),
            trailer: "",
            needle: "SecretThreadAuthor",
        },
        Case {
            name: "viewport and measure of a page",
            place: ScrubSet::PIECE_INFO,
            objs: doc(
                "",
                " /VP [<< /Type /Viewport /BBox [0 0 300 300] /Name (SecretViewport) >>]",
                TEXT,
                &[],
            ),
            trailer: "",
            needle: "SecretViewport",
        },
        Case {
            name: "value shown by a widget of no known type",
            place: ScrubSet::FIELD_VALUES,
            objs: doc(
                "",
                " /Annots [11 0 R]",
                TEXT,
                &[
                    (
                        11,
                        v("<< /Type /Annot /Subtype /Widget /Rect [100 100 200 120] /P 3 0 R /AP << /N 12 0 R >> >>"),
                    ),
                    (12, appearance("SecretUntyped")),
                ],
            ),
            trailer: "",
            needle: "SecretUntyped",
        },
        Case {
            name: "field named by an action",
            place: ScrubSet::FORM,
            objs: doc(
                " /AcroForm << /Fields [10 0 R] >>",
                " /Annots [11 0 R 12 0 R]",
                TEXT,
                &[
                    (10, v("<< /FT /Tx /T (fieldname) /V (SecretNamed) /Kids [11 0 R] >>")),
                    (
                        11,
                        v("<< /Type /Annot /Subtype /Widget /Rect [100 100 200 120] /P 3 0 R /Parent 10 0 R >>"),
                    ),
                    (
                        12,
                        v("<< /Type /Annot /Subtype /Link /Rect [10 10 20 20] /A << /S /ResetForm /Fields [10 0 R] >> >>"),
                    ),
                ],
            ),
            trailer: "",
            needle: "SecretNamed",
        },
        Case {
            name: "field named by a hide action",
            place: ScrubSet::FORM,
            objs: doc(
                "",
                " /Annots [10 0 R]",
                TEXT,
                &[(
                    10,
                    v("<< /Type /Annot /Subtype /Link /Rect [10 10 20 20] /A << /S /Hide /T (SecretHiddenField) >> >>"),
                )],
            ),
            trailer: "",
            needle: "SecretHiddenField",
        },
        Case {
            name: "field in a list of annotations",
            place: ScrubSet::FORM,
            objs: doc(
                "",
                " /Annots [10 0 R]",
                TEXT,
                &[(10, v("<< /FT /Tx /T (stray) /V (SecretStray) >>"))],
            ),
            trailer: "",
            needle: "SecretStray",
        },
        Case {
            name: "rich text of a comment",
            place: ScrubSet::ANNOT_CONTENTS,
            objs: doc(
                "",
                " /Annots [10 0 R]",
                TEXT,
                &[(
                    10,
                    v("<< /Type /Annot /Subtype /Text /Rect [10 10 30 30] /RC (<p>SecretRichComment</p>) >>"),
                )],
            ),
            trailer: "",
            needle: "SecretRichComment",
        },
        Case {
            name: "free text comment",
            place: ScrubSet::ANNOT_CONTENTS,
            objs: doc(
                "",
                " /Annots [10 0 R]",
                TEXT,
                &[
                    (
                        10,
                        v("<< /Type /Annot /Subtype /FreeText /Rect [100 100 200 120] /DA (/Helv 10 Tf 0 g) /AP << /N 11 0 R >> >>"),
                    ),
                    (11, appearance("SecretFreeText")),
                ],
            ),
            trailer: "",
            needle: "SecretFreeText",
        },
        Case {
            name: "the people a layer is for",
            place: ScrubSet::PIECE_INFO,
            objs: doc(
                " /OCProperties << /OCGs [10 0 R] /D << /ON [10 0 R] >> >>",
                "",
                TEXT,
                &[(
                    10,
                    v("<< /Type /OCG /Name (Layer) /Usage << /User << /Type /Ind /Name (SecretLayerUser) >> >> >>"),
                )],
            ),
            trailer: "",
            needle: "SecretLayerUser",
        },
    ]
}

/// The file of a case: in the clear, compressed, or (for the older revision) with the secret in
/// a revision that an update replaced.
pub fn variants(c: &Case) -> Vec<(&'static str, Vec<u8>)> {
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
    // The secret only in a revision that an update replaced.
    out.push(("in a replaced revision", replaced_file(c)));
    out
}

/// [`variants`], and the case with object streams and a cross-reference stream (which the engine
/// reads through PDFium; the scrub alone refuses such a file).
pub fn engine_variants(c: &Case) -> Vec<(&'static str, Vec<u8>)> {
    let mut out = variants(c);
    // (The case of the earlier revision is one only with an update after it.)
    if c.place != ScrubSet::ONE_REVISION {
        out.push(("object streams", objstm_file(&c.objs, c.trailer)));
    }
    out
}

/// The file of a case with its objects (but for streams) in one object stream and a
/// cross-reference stream, as PDF 1.5 writers save.
pub fn objstm_file(objs: &[(u32, O)], trailer: &str) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n".to_vec();
    let size = objs.iter().map(|(n, _)| *n).max().unwrap_or(0) + 3;
    let container = size - 2;
    let xref_num = size - 1;
    // The objects that go into the object stream: their numbers and their text.
    let mut packed: Vec<(u32, String)> = Vec::new();
    let mut streams: Vec<(u32, O)> = Vec::new();
    for (n, o) in objs {
        match o {
            O::V(t) => packed.push((*n, t.clone())),
            O::S(..) => streams.push((*n, o.clone())),
        }
    }
    let mut header = String::new();
    let mut data = String::new();
    for (n, t) in &packed {
        header.push_str(&format!("{n} {} ", data.len()));
        data.push_str(t);
        data.push('\n');
    }
    let first = header.len();
    let content = zlib(format!("{header}{data}").as_bytes());
    let (b, mut offsets) = body(&streams, out.len(), true);
    out.extend_from_slice(&b);
    offsets.push((container, out.len()));
    out.extend_from_slice(
        format!(
            "{container} 0 obj\n<< /Type /ObjStm /N {} /First {first} /Filter /FlateDecode /Length {} >>\nstream\n",
            packed.len(),
            content.len()
        )
        .as_bytes(),
    );
    out.extend_from_slice(&content);
    out.extend_from_slice(b"\nendstream\nendobj\n");
    let xref_at = out.len();
    // Entries of 1 + 4 + 2 bytes: type, offset or container, generation or index.
    let mut rows = vec![0u8; size as usize * 7];
    rows[..7].copy_from_slice(&[0, 0, 0, 0, 0, 0xFF, 0xFF]);
    for (n, at) in offsets.iter().chain([(xref_num, xref_at)].iter()) {
        let r = &mut rows[*n as usize * 7..*n as usize * 7 + 7];
        r[0] = 1;
        r[1..5].copy_from_slice(&(*at as u32).to_be_bytes());
    }
    for (i, (n, _)) in packed.iter().enumerate() {
        let r = &mut rows[*n as usize * 7..*n as usize * 7 + 7];
        r[0] = 2;
        r[1..5].copy_from_slice(&container.to_be_bytes());
        r[5..7].copy_from_slice(&(i as u16).to_be_bytes());
    }
    let rows = zlib(&rows);
    out.extend_from_slice(
        format!(
            "{xref_num} 0 obj\n<< /Type /XRef /Size {size} /W [1 4 2] /Root 1 0 R /ID [<0102> <0102>]{trailer} /Filter /FlateDecode /Length {} >>\nstream\n",
            rows.len()
        )
        .as_bytes(),
    );
    out.extend_from_slice(&rows);
    out.extend_from_slice(format!("\nendstream\nendobj\nstartxref\n{xref_at}\n%%EOF\n").as_bytes());
    out
}

/// The file of a case whose secret is only in a revision that an update replaced: the first
/// revision is the case, the update gives the catalog and the page back as a plain document has
/// them (and drops the document information of the trailer).
pub fn replaced_file(c: &Case) -> Vec<u8> {
    let plain = doc("", "", TEXT, &[]);
    let update: Vec<(u32, O)> = plain
        .into_iter()
        .filter(|(n, _)| [1, 3, 4].contains(n))
        .collect();
    file_without_info(&c.objs, c.trailer, &update)
}

/// [`file`] with the update's trailer naming no document information.
fn file_without_info(objs: &[(u32, O)], trailer: &str, update: &[(u32, O)]) -> Vec<u8> {
    let mut out = file(objs, trailer, false, &[]);
    let size = objs
        .iter()
        .chain(update)
        .map(|(n, _)| *n)
        .max()
        .unwrap_or(0)
        + 1;
    let prev = {
        let t = String::from_utf8_lossy(&out).into_owned();
        let at = t.rfind("startxref\n").expect("startxref") + 10;
        t[at..].lines().next().unwrap_or("0").trim().to_owned()
    };
    let (b, offsets) = body(update, out.len(), false);
    out.extend_from_slice(&b);
    let at = out.len();
    out.extend_from_slice(xref(&offsets, false).as_bytes());
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {size} /Root 1 0 R /ID [<0102> <0102>] /Prev {prev} >>\nstartxref\n{at}\n%%EOF\n"
        )
        .as_bytes(),
    );
    out
}
