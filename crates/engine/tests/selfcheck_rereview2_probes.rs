//! The probes of the third review of the self-check, as tests: files inside the canonical profile
//! (each is saved once through the engine, and that copy is judged) whose text the shared reader
//! of fonts read differently from PDFium and Poppler: a ToUnicode map that covers some codes only,
//! or gives empty destinations; an embedded Type 1 font whose encoding is the one of its program;
//! letters drawn right to left by TJ kerns. With the controls and the probes that were found
//! already. The self-check must never say clean, through `scan` or through the whole check.

mod common;

use common::{ask, engine, open, save_all};
use partridge_engine::selfcheck::scan;
use partridge_protocol::{
    CheckSpec, Needle, NeedleKind, Place, RedactRequest, RedactResponse, RequestBody, ResponseBody,
    Verdict,
};

const SECRET: &str = "Ola Nordmann";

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
            "trailer\n<< /Size {} /Root 1 0 R{trailer} >>\nstartxref\n{xref}\n%%EOF\n",
            offsets.len() + 1
        )
        .as_bytes(),
    );
    out
}

fn stream(dict: &str, data: &[u8]) -> Vec<u8> {
    let mut out = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
    out.extend_from_slice(data);
    out.extend_from_slice(b"\nendstream");
    out
}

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
    let doc = open(engine, raw, None).expect("the probe opens");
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

static CLEAN: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Saves `raw` through the engine, and records the probe when `scan` or the whole check of the copy
/// calls it clean. The arguments the verifier was run with are kept as documentation.
fn report(name: &str, raw: &[u8], spec: CheckSpec, _verifier_args: &str) {
    let copy = saved(raw);
    let inside = partridge_pdftext::canon::problems(&copy).is_empty();
    let s = scan(&copy, &spec);
    let full = full_check(&copy, spec);
    println!("PROBE {name}: inside the profile: {inside}; scan={s:?} check={full:?}");
    if s.is_clean() || full.is_clean() {
        CLEAN.lock().unwrap().push(name.to_owned());
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect()
}

fn utf16be_hex(t: &str) -> String {
    let mut v = vec![0xFE, 0xFF];
    v.extend(t.encode_utf16().flat_map(|u| u.to_be_bytes()));
    hex(&v)
}

/// A ToUnicode CMap with a one-byte code space and the given bfchar pairs (source, destination
/// hex; an empty destination is written `<>`).
fn cmap1(chars: &[(String, String)]) -> String {
    let mut s = String::from(
        "/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CMapName /P def\n1 begincodespacerange\n<00> <FF>\nendcodespacerange\n",
    );
    s.push_str(&format!("{} beginbfchar\n", chars.len()));
    for (src, dst) in chars {
        s.push_str(&format!("<{src}> <{dst}>\n"));
    }
    s.push_str("endbfchar endcmap CMapName currentdict /CMap defineresource pop end end");
    s
}

/// The glyph order of a subset font (sorted characters, so that no map spells the name) and the
/// codes of SECRET in it, from 1.
fn order_and_codes() -> (Vec<char>, Vec<u8>) {
    let mut order: Vec<char> = SECRET.chars().collect();
    order.sort();
    order.dedup();
    let codes = SECRET
        .chars()
        .map(|c| order.iter().position(|o| *o == c).unwrap() as u8 + 1)
        .collect();
    (order, codes)
}

/// Pages with one page; `annots` and `res` go into the page dictionary, `content` is the page's
/// content stream (object 4). The objects after 4 are the caller's, from 5.
fn base(catalog_extra: &str, page_extra: &str, content: &[u8]) -> Vec<Vec<u8>> {
    vec![
        format!("<< /Type /Catalog /Pages 2 0 R{catalog_extra} >>").into_bytes(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Contents 4 0 R{page_extra} >>"
        )
        .into_bytes(),
        stream("", content),
    ]
}

/// A stamp (object 5) whose normal appearance (object 6) shows `shown` with font /F1 = object 7.
fn stamp_objects(shown: &str) -> Vec<Vec<u8>> {
    vec![
        b"<< /Type /Annot /Subtype /Stamp /Rect [40 200 360 240] /F 4 /P 3 0 R /AP << /N 6 0 R >> >>"
            .to_vec(),
        stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 320 40] /Resources << /Font << /F1 7 0 R >> >>",
            shown.as_bytes(),
        ),
    ]
}

/// A one-page file that shows `shown` with font object 7 (and the objects from 8 on) either on
/// the page (as_page) or in the appearance of a stamp.
fn placed(shown: &str, as_page: bool, font_and_more: Vec<Vec<u8>>) -> Vec<u8> {
    let mut objs = if as_page {
        base(
            "",
            " /Resources << /Font << /F1 7 0 R >> >>",
            shown.as_bytes(),
        )
    } else {
        base("", " /Annots [5 0 R]", b"0 0 m 10 10 l S")
    };
    let mut stamp = stamp_objects(shown);
    if as_page {
        // Keep the numbering: a stamp is still object 5 and its appearance 6, on the page too, so
        // that the font is object 7 in both. On the page, the stamp shows nothing.
        stamp[1] = stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 320 40]",
            b"0 0 m 1 1 l S",
        );
        objs[2] = b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Contents 4 0 R /Resources << /Font << /F1 7 0 R >> >> /Annots [5 0 R] >>".to_vec();
    }
    objs.extend(stamp);
    objs.extend(font_and_more);
    pdf(&objs, "")
}

/// A Type 1 font program, clear text only, whose built-in encoding gives code `i + 1` the glyph
/// name of `order[i]`. Enough for a reader that takes the encoding from the program (Poppler's
/// FoFiType1); FreeType will not load it as a font.
fn type1_program(order: &[char]) -> Vec<u8> {
    let name = |c: char| match c {
        ' ' => "space".to_owned(),
        c => c.to_string(),
    };
    let mut s = String::from(
        "%!PS-AdobeFont-1.0: ProbeSans 001.000\n11 dict begin\n/FontName /ProbeSans def\n/PaintType 0 def\n/FontType 1 def\n/FontMatrix [0.001 0 0 0.001 0 0] readonly def\n/Encoding 256 array\n0 1 255 {1 index exch /.notdef put} for\n",
    );
    for (i, c) in order.iter().enumerate() {
        s.push_str(&format!("dup {} /{} put\n", i + 1, name(*c)));
    }
    s.push_str("readonly def\n/FontBBox {0 -200 1000 800} readonly def\ncurrentdict end\ncurrentfile eexec\n");
    s.push_str(&"0".repeat(64));
    s.push('\n');
    s.into_bytes()
}

#[test]
fn no_probe_of_the_third_review_is_called_clean() {
    let (order, codes) = order_and_codes();

    // ---- R1: a simple font whose ToUnicode maps some codes only. PDFium and Poppler take the
    // codes the map does not have from the encoding (per code). The shared reader reads the map
    // alone (gaps where it has no entry) and the encoding alone, as two readings of one font; the
    // encoding reading has no gap, so the gaps of the map reading count as "cleared".
    // Code 0x01 is "O" through the map; "la Nordmann" are WinAnsi codes the map does not have.
    for (name, as_page) in [
        ("r1-partial-tounicode-appearance", false),
        ("r1c-partial-tounicode-page", true),
    ] {
        let mut bytes = vec![0x01u8];
        bytes.extend_from_slice(&SECRET.as_bytes()[1..]);
        let shown = format!("BT /F1 14 Tf 4 12 Td <{}> Tj ET", hex(&bytes));
        let tu = cmap1(&[("01".into(), "004F".into())]);
        let file = placed(
            &shown,
            as_page,
            vec![
                b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding /ToUnicode 8 0 R >>".to_vec(),
                stream("", tu.as_bytes()),
            ],
        );
        report(name, &file, text(SECRET), &format!("--text '{SECRET}'"));
    }

    // ---- R2: as R1, with an entry of the map for every other code whose destination is empty
    // (`<>`). PDFium skips an empty destination (and Poppler maps it to nothing), so those codes
    // come from the encoding; the shared reader's map reading gives nothing for them and has no gap
    // at all.
    for (name, as_page) in [
        ("r2-empty-tounicode-entries-appearance", false),
        ("r2c-empty-tounicode-entries-page", true),
    ] {
        let mut bytes = vec![0x01u8];
        bytes.extend_from_slice(&SECRET.as_bytes()[1..]);
        let shown = format!("BT /F1 14 Tf 4 12 Td <{}> Tj ET", hex(&bytes));
        let mut chars: Vec<(String, String)> = vec![("01".into(), "004F".into())];
        let mut seen = std::collections::BTreeSet::new();
        for b in &SECRET.as_bytes()[1..] {
            if seen.insert(*b) {
                chars.push((format!("{b:02X}"), String::new()));
            }
        }
        let tu = cmap1(&chars);
        let file = placed(
            &shown,
            as_page,
            vec![
                b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding /ToUnicode 8 0 R >>".to_vec(),
                stream("", tu.as_bytes()),
            ],
        );
        report(name, &file, text(SECRET), &format!("--text '{SECRET}'"));
    }

    // ---- R3: an embedded, nonsymbolic Type 1 font with no /Encoding: its codes are those of the
    // built-in encoding of its program (Poppler reads it from the program; so does PDFium when
    // FreeType loads the program). The shared reader assumes StandardEncoding / WinAnsi, in which
    // codes 1..10 are control codes that it reads as spaces (no gap).
    for (name, as_page) in [
        ("r3-type1-builtin-encoding-appearance", false),
        ("r3c-type1-builtin-encoding-page", true),
    ] {
        let shown = format!("BT /F1 14 Tf 4 12 Td <{}> Tj ET", hex(&codes));
        let program = type1_program(&order);
        let widths = vec!["556"; order.len()].join(" ");
        let file = placed(
            &shown,
            as_page,
            vec![
                format!("<< /Type /Font /Subtype /Type1 /BaseFont /ProbeSans /FirstChar 1 /LastChar {} /Widths [{widths}] /FontDescriptor 8 0 R >>", order.len()).into_bytes(),
                b"<< /Type /FontDescriptor /FontName /ProbeSans /Flags 32 /FontBBox [0 -200 1000 800] /ItalicAngle 0 /Ascent 800 /Descent -200 /CapHeight 700 /StemV 80 /FontFile 9 0 R >>".to_vec(),
                stream(&format!("/Length1 {} /Length2 0 /Length3 0", program.len()), &program),
            ],
        );
        report(name, &file, text(SECRET), &format!("--text '{SECRET}'"));
    }

    // ---- R4: letters shown in reverse order in one TJ, each kerned back past the one before:
    // narrow glyphs (/Widths 200) and a kern of 400 put each letter 0.2 em to the left of the one
    // before, so the line reads "OlaNordmann" from the left. The shared reader estimates every
    // glyph at 0.5 em and places the runs to the right of each other: it reads the stream order.
    for (name, as_page) in [
        ("r4-tj-kern-back-reversed-page", true),
        ("r4b-tj-kern-back-reversed-appearance", false),
    ] {
        let letters: Vec<char> = SECRET.chars().filter(|c| *c != ' ').rev().collect();
        let items: Vec<String> = letters
            .iter()
            .map(|c| format!("<{:02X}>", *c as u32))
            .collect();
        let shown = format!("BT /F1 14 Tf 200 12 Td [{}] TJ ET", items.join(" 400 "));
        let widths = vec!["200"; 91].join(" ");
        let file = placed(
            &shown,
            as_page,
            vec![format!("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding /FirstChar 32 /LastChar 122 /Widths [{widths}] >>").into_bytes()],
        );
        report(name, &file, text(SECRET), &format!("--text '{SECRET}'"));
    }

    // ---- R5: a Type 3 glyph procedure that shows the name in a composite font (glyph codes); the
    // Type 3 font and the composite font share the resource name /F1.
    {
        let codes2: String = codes
            .iter()
            .map(|c| format!("{:04X}", u16::from(*c)))
            .collect();
        let chars: Vec<(String, String)> = order
            .iter()
            .enumerate()
            .map(|(i, c)| (format!("{:04X}", i + 1), format!("{:04X}", *c as u32)))
            .collect();
        let mut tu = String::from("/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CMapName /P def\n1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n");
        tu.push_str(&format!("{} beginbfchar\n", chars.len()));
        for (s, d) in &chars {
            tu.push_str(&format!("<{s}> <{d}>\n"));
        }
        tu.push_str("endbfchar endcmap CMapName currentdict /CMap defineresource pop end end");
        let proc_ = format!("1000 0 d0 BT /F1 40 Tf 0 0 Td <{codes2}> Tj ET");
        let mut objs = base(
            "",
            " /Resources << /Font << /F1 5 0 R >> >>",
            b"BT /F1 10 Tf 40 300 Td (A) Tj ET",
        );
        objs.push(b"<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs << /g 6 0 R >> /Encoding << /Type /Encoding /Differences [65 /g] >> /FirstChar 65 /LastChar 65 /Widths [1000] /Resources << /Font << /F1 7 0 R >> >> >>".to_vec()); // 5
        objs.push(stream("", proc_.as_bytes())); // 6
        objs.push(b"<< /Type /Font /Subtype /Type0 /BaseFont /ABCDEF+Probe /Encoding /Identity-H /DescendantFonts [8 0 R] /ToUnicode 9 0 R >>".to_vec()); // 7
        objs.push(b"<< /Type /Font /Subtype /CIDFontType2 /BaseFont /ABCDEF+Probe /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /DW 600 >>".to_vec()); // 8
        objs.push(stream("", tu.as_bytes())); // 9
        report(
            "r5-type3-glyph-shows-composite-text",
            &pdf(&objs, ""),
            text(SECRET),
            &format!("--text '{SECRET}'"),
        );
    }

    // ---- R6: the icon (/MK /I) of a push button shows the name in glyph codes.
    {
        let codes2: String = codes
            .iter()
            .map(|c| format!("{:04X}", u16::from(*c)))
            .collect();
        let chars: Vec<(String, String)> = order
            .iter()
            .enumerate()
            .map(|(i, c)| (format!("{:04X}", i + 1), format!("{:04X}", *c as u32)))
            .collect();
        let mut tu = String::from("/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CMapName /P def\n1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n");
        tu.push_str(&format!("{} beginbfchar\n", chars.len()));
        for (s, d) in &chars {
            tu.push_str(&format!("<{s}> <{d}>\n"));
        }
        tu.push_str("endbfchar endcmap CMapName currentdict /CMap defineresource pop end end");
        let icon = format!("BT /F1 12 Tf 2 8 Td <{codes2}> Tj ET");
        let mut objs = base(
            " /AcroForm << /Fields [5 0 R] >>",
            " /Annots [5 0 R]",
            b"0 0 m 10 10 l S",
        );
        objs.push(b"<< /Type /Annot /Subtype /Widget /FT /Btn /Ff 65536 /T (b1) /Rect [40 200 360 240] /F 4 /P 3 0 R /MK << /I 6 0 R >> /AP << /N 10 0 R >> >>".to_vec()); // 5
        objs.push(stream("/Type /XObject /Subtype /Form /BBox [0 0 320 40] /Resources << /Font << /F1 7 0 R >> >>", icon.as_bytes())); // 6
        objs.push(b"<< /Type /Font /Subtype /Type0 /BaseFont /ABCDEF+Probe /Encoding /Identity-H /DescendantFonts [8 0 R] /ToUnicode 9 0 R >>".to_vec()); // 7
        objs.push(b"<< /Type /Font /Subtype /CIDFontType2 /BaseFont /ABCDEF+Probe /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /DW 600 >>".to_vec()); // 8
        objs.push(stream("", tu.as_bytes())); // 9
        objs.push(stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 320 40]",
            b"0 0 m 1 1 l S",
        )); // 10
        report(
            "r6-widget-icon-glyph-codes",
            &pdf(&objs, ""),
            text(SECRET),
            &format!("--text '{SECRET}'"),
        );
    }

    // ---- R7: strings in document data, each in a canonical file of its own.
    {
        let u16 = utf16be_hex(SECRET);
        // a: a choice field whose /Opt pair shows the name (UTF-16BE) and whose value is the export.
        let mut objs = base(
            " /AcroForm << /Fields [5 0 R] >>",
            " /Annots [5 0 R]",
            b"0 0 m 10 10 l S",
        );
        objs.push(format!("<< /Type /Annot /Subtype /Widget /FT /Ch /T (c1) /Rect [40 200 360 240] /F 4 /P 3 0 R /Opt [[(e1) <{u16}>] [(e2) (Other)]] /V (e1) /AP << /N 6 0 R >> >>").into_bytes());
        objs.push(stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 320 40]",
            b"0 0 m 1 1 l S",
        ));
        report(
            "r7a-choice-opt-pair",
            &pdf(&objs, ""),
            text(SECRET),
            &format!("--text '{SECRET}'"),
        );
        // b: /DV only (the value is something else).
        let mut objs = base(
            " /AcroForm << /Fields [5 0 R] >>",
            " /Annots [5 0 R]",
            b"0 0 m 10 10 l S",
        );
        objs.push(format!("<< /Type /Annot /Subtype /Widget /FT /Tx /T (t1) /Rect [40 200 360 240] /F 4 /P 3 0 R /V (x) /DV <{u16}> /AP << /N 6 0 R >> >>").into_bytes());
        objs.push(stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 320 40]",
            b"0 0 m 1 1 l S",
        ));
        report(
            "r7b-field-default-value",
            &pdf(&objs, ""),
            text(SECRET),
            &format!("--text '{SECRET}'"),
        );
        // c: an outline title in UTF-16BE.
        let mut objs = base(" /Outlines 5 0 R", "", b"0 0 m 10 10 l S");
        objs.push(b"<< /Type /Outlines /First 6 0 R /Last 6 0 R /Count 1 >>".to_vec());
        objs.push(format!("<< /Title <{u16}> /Parent 5 0 R /Dest [3 0 R /Fit] >>").into_bytes());
        report(
            "r7c-outline-title",
            &pdf(&objs, ""),
            text(SECRET),
            &format!("--text '{SECRET}'"),
        );
        // d: XMP with the space as a character reference.
        let xmp = "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?><x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description rdf:about=\"\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\"><dc:creator><rdf:Seq><rdf:li>Ola&#x20;Nord&#109;ann</rdf:li></rdf:Seq></dc:creator></rdf:Description></rdf:RDF></x:xmpmeta><?xpacket end=\"w\"?>";
        let mut objs = base(" /Metadata 5 0 R", "", b"0 0 m 10 10 l S");
        objs.push(stream("/Type /Metadata /Subtype /XML", xmp.as_bytes()));
        report(
            "r7d-xmp-character-references",
            &pdf(&objs, ""),
            text(SECRET),
            &format!("--text '{SECRET}'"),
        );
        // e: rich text contents of a free text annotation, the name cut by tags.
        let rc = "<?xml version=\"1.0\"?><body xmlns=\"http://www.w3.org/1999/xhtml\"><p>Ola <span>Nord</span>mann</p></body>";
        let mut objs = base("", " /Annots [5 0 R]", b"0 0 m 10 10 l S");
        objs.push(format!("<< /Type /Annot /Subtype /FreeText /Rect [40 200 360 240] /F 4 /P 3 0 R /DA (/Helv 12 Tf 0 g) /Contents (x) /RC ({rc}) /AP << /N 6 0 R >> >>").into_bytes());
        objs.push(stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 320 40]",
            b"0 0 m 1 1 l S",
        ));
        report(
            "r7e-rich-text-tags",
            &pdf(&objs, ""),
            text(SECRET),
            &format!("--text '{SECRET}'"),
        );
        // f: /Info author in UTF-16BE with the space as a no-break space (U+00A0).
        let info = format!("<< /Author <{}> >>", utf16be_hex("Ola\u{a0}Nordmann")).into_bytes();
        let mut objs = base("", "", b"0 0 m 10 10 l S");
        objs.push(info);
        report(
            "r7f-info-nbsp",
            &pdf(&objs, " /Info 5 0 R"),
            text(SECRET),
            &format!("--text '{SECRET}'"),
        );
    }

    // ---- R8: a composite font with a CIDToGIDMap stream and no ToUnicode: its codes are glyph
    // numbers, nothing maps them to text.
    {
        let codes2: String = codes
            .iter()
            .map(|c| format!("{:04X}", u16::from(*c)))
            .collect();
        let shown = format!("BT /F1 14 Tf 4 12 Td <{codes2}> Tj ET");
        let map: Vec<u8> = (0..20u16).flat_map(|g| g.to_be_bytes()).collect();
        let file = placed(
            &shown,
            true,
            vec![
                b"<< /Type /Font /Subtype /Type0 /BaseFont /ABCDEF+Probe /Encoding /Identity-H /DescendantFonts [8 0 R] >>".to_vec(),
                b"<< /Type /Font /Subtype /CIDFontType2 /BaseFont /ABCDEF+Probe /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /DW 600 /CIDToGIDMap 9 0 R >>".to_vec(),
                stream("", &map),
            ],
        );
        report(
            "r8-cid-font-no-tounicode",
            &file,
            text(SECRET),
            &format!("--text '{SECRET}'"),
        );
    }

    let clean = CLEAN.lock().unwrap();
    assert!(clean.is_empty(), "called clean: {clean:?}");
}

/// The layer of the whole check that flattens the annotations of each page into it (in memory) and
/// reads the page text of PDFium again: the text of a stamp's appearance, which PDFium's page
/// text does not read, is found there.
#[test]
fn the_whole_check_reads_an_appearance_once_it_is_flattened() {
    let shown = format!("BT /F1 14 Tf 4 12 Td ({SECRET}) Tj ET");
    let file = placed(
        &shown,
        false,
        vec![
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
                .to_vec(),
        ],
    );
    let copy = saved(&file);
    match full_check(&copy, text(SECRET)) {
        Verdict::Found(f) => assert!(f.iter().any(|f| f.place == Place::FlattenedText), "{f:?}"),
        other => panic!("not found: {other:?}"),
    }
}
