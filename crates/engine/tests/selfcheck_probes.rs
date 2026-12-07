//! The probes of the review of the self-check, as tests: each file holds something the spec says
//! must be gone, in a place the first version of the check did not read (an object stream, a
//! duplicate object, filter parameters by reference, a length that swallows an object, a header
//! glued to an `endobj`, a JPEG comment behind Flate, XML with references, rich text with tags,
//! glyph names of `/Differences`, an appearance in glyph codes, WinAnsi in a form nothing draws, a
//! Launch action and a file attachment, a widget value without `/FT`). The verifier gives exit 1
//! (or exit 2) on each; the self-check must never say clean.

mod common;

use common::{ask, engine, open};
use partridge_engine::selfcheck::scan;
use partridge_protocol::{
    CheckSpec, Needle, NeedleKind, RedactRequest, RedactResponse, RequestBody, ResponseBody,
    ScrubSet, Verdict,
};
use partridge_testkit as kit;
use partridge_testkit::redact::corpus_cases;

const SECRET: &str = "Ola Nordmann";

fn pdf(objects: &[Vec<u8>], trailer: &str, tail: &[u8]) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n".to_vec();
    let mut offsets = Vec::new();
    for (i, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    }
    out.extend_from_slice(tail);
    let xref = out.len();
    out.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
    );
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R{trailer} >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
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

fn base(catalog_extra: &str, page_extra: &str, content: &[u8]) -> Vec<Vec<u8>> {
    vec![
        format!("<< /Type /Catalog /Pages 2 0 R{catalog_extra} >>").into_bytes(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R{page_extra} >>"
        )
        .into_bytes(),
        stream("", content),
    ]
}

fn text(kind: NeedleKind, t: &str) -> CheckSpec {
    CheckSpec {
        needles: vec![Needle::text(kind, t)],
        ..CheckSpec::default()
    }
}

fn full_check(bytes: &[u8], spec: CheckSpec) -> Verdict {
    let mut guard = engine();
    let engine = &mut guard.0;
    let doc = open(engine, bytes, None).expect("the file opens");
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

/// Records a probe that the check calls clean (all probes run; the test lists every one).
fn report(name: &str, file: &[u8], spec: CheckSpec, _verifier_args: &str, pdfium: bool) {
    let s = scan(file, &spec.clone());
    let full = pdfium.then(|| full_check(file, spec));
    println!("PROBE {name}: scan={s:?} check={full:?}");
    if s.is_clean() || full.as_ref().is_some_and(Verdict::is_clean) {
        CLEAN.lock().unwrap().push(name.to_owned());
    }
}

#[test]
fn no_probe_of_the_review_is_called_clean() {
    // P1: scrub places whose value is a reference into an object stream.
    for name in ["doc-bookmark", "doc-structure", "doc-pieceinfo", "doc-info"] {
        let c = corpus_cases()
            .into_iter()
            .find(|c| c.name == format!("{name}.objstm"))
            .unwrap_or_else(|| panic!("{name}"));
        let spec = CheckSpec {
            scrub: ScrubSet::SCRUBBED,
            ..CheckSpec::default()
        };
        report(
            &format!("p1-objstm-scrub-{name}"),
            &c.pdf,
            spec,
            "--scrubbed",
            true,
        );
        // Control: the compressed variant (no object stream).
        let c = corpus_cases()
            .into_iter()
            .find(|c| c.name == format!("{name}.compressed"))
            .unwrap();
        let spec = CheckSpec {
            scrub: ScrubSet::SCRUBBED,
            ..CheckSpec::default()
        };
        report(
            &format!("p1-control-{name}"),
            &c.pdf,
            spec,
            "--scrubbed",
            false,
        );
    }

    // P2: a duplicate object number; the table names the first (the outline), the second is empty.
    {
        let mut objs = base(" /Outlines 5 0 R", "", b"0 0 m 10 10 l S");
        objs.push(b"<< /Type /Outlines /First 6 0 R /Last 6 0 R /Count 1 >>".to_vec());
        objs.push(b"<< /Title (Kapittel 1) /Parent 5 0 R /Dest [3 0 R /Fit] >>".to_vec());
        let file = pdf(&objs, "", b"5 0 obj\n<< >>\nendobj\n");
        let spec = CheckSpec {
            scrub: ScrubSet::OUTLINES,
            ..CheckSpec::default()
        };
        report(
            "p2-duplicate-object",
            &file,
            spec,
            "--forbid-key /Outlines",
            true,
        );
    }

    // P3: /DecodeParms by reference: the PNG predictor is not undone.
    {
        let row = 4usize;
        let mut plain = format!(
            "<?xpacket begin=\"\"?><x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><dc>{SECRET}</dc></x:xmpmeta><?xpacket end=\"w\"?>"
        )
        .into_bytes();
        while plain.len() % row != 0 {
            plain.push(b' ');
        }
        let mut predicted = Vec::new();
        for chunk in plain.chunks(row) {
            predicted.push(1u8); // Sub
            for i in 0..row {
                let left = if i == 0 { 0 } else { chunk[i - 1] };
                predicted.push(chunk[i].wrapping_sub(left));
            }
        }
        let mut objs = base(" /Metadata 5 0 R", "", b"0 0 m 10 10 l S");
        objs.push(stream(
            "/Type /Metadata /Subtype /XML /Filter /FlateDecode /DecodeParms 6 0 R",
            &kit::flate(&predicted),
        ));
        objs.push(format!("<< /Predictor 12 /Columns {row} >>").into_bytes());
        let file = pdf(&objs, "", b"");
        report(
            "p3-decodeparms-by-reference",
            &file,
            text(NeedleKind::Metadata, SECRET),
            &format!("--metadata '{SECRET}'"),
            true,
        );
    }

    // P4: a stream whose /Length runs over the next object; the next object's stream holds the
    // name compressed, and the table points at it.
    {
        let harmless = kit::flate(b"nothing here");
        let secret_xmp = kit::flate(
            format!("<?xpacket begin=\"\"?><x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><dc>{SECRET}</dc></x:xmpmeta><?xpacket end=\"w\"?>").as_bytes(),
        );
        // Object 6 as it will be written by `pdf`.
        let obj6_body = stream(
            "/Type /Metadata /Subtype /XML /Filter /FlateDecode",
            &secret_xmp,
        );
        let mut swallowed = harmless.clone();
        swallowed.extend_from_slice(b"\nendstream\nendobj\n6 0 obj\n");
        swallowed.extend_from_slice(&obj6_body);
        // Object 5's data ends where object 6's stream data ends.
        let obj6_data_end = swallowed.len() - b"\nendstream".len();
        let mut obj5 = format!(
            "<< /Type /EmbeddedFile /Filter /FlateDecode /Length {obj6_data_end} >>\nstream\n"
        )
        .into_bytes();
        obj5.extend_from_slice(&harmless);
        obj5.extend_from_slice(b"\nendstream");
        let mut objs = base(" /Metadata 6 0 R", "", b"0 0 m 10 10 l S");
        objs.push(obj5);
        objs.push(obj6_body);
        let file = pdf(&objs, "", b"");
        // Patch object 5's length to run to the end of object 6's data.
        let at5 = kit_find(&file, b"5 0 obj").unwrap();
        let s5 = kit_find_from(&file, b"stream\n", at5).unwrap() + 7;
        let at6 = kit_find(&file, b"6 0 obj").unwrap();
        let s6 = kit_find_from(&file, b"stream\n", at6).unwrap() + 7;
        let e6 = s6 + secret_xmp.len();
        let new_len = e6 - s5;
        let old = format!("/Length {obj6_data_end} >>");
        let new = format!(
            "/Length {:0width$} >>",
            new_len,
            width = obj6_data_end.to_string().len()
        );
        assert_eq!(old.len(), new.len());
        let mut file = file;
        let p = kit_find(&file, old.as_bytes()).unwrap();
        file[p..p + old.len()].copy_from_slice(new.as_bytes());
        report(
            "p4-length-swallows-object",
            &file,
            text(NeedleKind::Metadata, SECRET),
            &format!("--metadata '{SECRET}'"),
            true,
        );
    }

    // P5: an object whose header is glued to the `endobj` before it (the table points at it).
    {
        let objs = base("", "", b"0 0 m 10 10 l S");
        let mut file = pdf(&objs, " /Info 5 0 R", b"");
        // Append object 5 glued to endobj of object 4, then fix the table by rebuilding.
        let glued = b"endobj5 0 obj\n<< /Author (Ola N\\157rdmann) >>\nendobj\n";
        let at = kit_find(&file, b"xref\n").unwrap();
        let mut head = file[..at].to_vec();
        // Remove the last "endobj\n" of object 4 and glue.
        assert!(head.ends_with(b"endobj\n"));
        head.truncate(head.len() - b"endobj\n".len());
        let off5 = head.len() + b"endobj".len();
        head.extend_from_slice(glued);
        // Rebuild xref with 6 entries.
        let offs: Vec<usize> = (1..=4)
            .map(|n| kit_find(&head, format!("\n{n} 0 obj").as_bytes()).unwrap() + 1)
            .collect();
        let xref = head.len();
        head.extend_from_slice(b"xref\n0 6\n0000000000 65535 f \n");
        for o in offs.iter().chain(std::iter::once(&off5)) {
            head.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        head.extend_from_slice(
            format!("trailer\n<< /Size 6 /Root 1 0 R /Info 5 0 R >>\nstartxref\n{xref}\n%%EOF\n")
                .as_bytes(),
        );
        file = head;
        report(
            "p5-glued-header",
            &file,
            text(NeedleKind::Metadata, SECRET),
            &format!("--metadata '{SECRET}'"),
            true,
        );
    }

    // P6: a JPEG behind Flate whose comment segment holds the name (no image needles).
    {
        let mut jpeg = b"\xff\xd8\xff\xfe\x00\x0e".to_vec();
        jpeg.extend_from_slice(SECRET.as_bytes());
        jpeg.extend_from_slice(b"\xff\xd9");
        let mut objs = base(
            "",
            " /Resources << /XObject << /Im 5 0 R >> >>",
            b"q 10 0 0 10 0 0 cm /Im Do Q",
        );
        objs.push(stream(
            "/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter [/FlateDecode /DCTDecode]",
            &kit::flate(&jpeg),
        ));
        let file = pdf(&objs, "", b"");
        report(
            "p6-jpeg-comment-behind-flate",
            &file,
            text(NeedleKind::Metadata, SECRET),
            &format!("--metadata '{SECRET}'"),
            true,
        );
    }

    // P7: XML that is not XMP, with a character reference (an XFA-like data stream).
    {
        let xml = "<?xml version=\"1.0\"?><data><name>Ola&#32;Nordmann</name></data>";
        let mut objs = base(
            " /AcroForm << /Fields [] /XFA [(datasets) 5 0 R] >>",
            "",
            b"0 0 m 10 10 l S",
        );
        objs.push(stream("/Filter /FlateDecode", &kit::flate(xml.as_bytes())));
        let file = pdf(&objs, "", b"");
        report(
            "p7-xml-reference",
            &file,
            text(NeedleKind::Field, SECRET),
            &format!("--field '{SECRET}'"),
            true,
        );
    }

    // P8: rich text whose tags split the name (no /Contents).
    {
        let mut objs = base("", " /Annots [5 0 R]", b"0 0 m 10 10 l S");
        objs.push(b"<< /Type /Annot /Subtype /Text /Rect [10 10 30 30] /RC (<?xml version=\"1.0\"?><body xmlns=\"http://www.w3.org/1999/xhtml\"><p>Ola <b>Nord</b>mann</p></body>) >>".to_vec());
        let file = pdf(&objs, "", b"");
        report(
            "p8-rich-text-tags",
            &file,
            text(NeedleKind::Annotation, SECRET),
            &format!("--text '{SECRET}'"),
            true,
        );
    }

    // P9: the glyph names of /Differences spell the name.
    {
        let mut objs = base(
            "",
            " /Resources << /Font << /F1 5 0 R >> >>",
            b"BT /F1 12 Tf 10 10 Td <0102030405060708090A0B0C> Tj ET",
        );
        objs.push(b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding << /Type /Encoding /Differences [1 /O /l /a /space /N /o /r /d /m /a /n /n] >> >>".to_vec());
        let file = pdf(&objs, "", b"");
        // Without PDFium (its page text would see the drawn text): what the structure gives.
        report(
            "p9-differences-glyph-names",
            &file,
            text(NeedleKind::Text, SECRET),
            &format!("--text '{SECRET}'"),
            false,
        );
    }

    // P10: text in an annotation appearance, in two-byte glyph codes with a ToUnicode map (no
    // /Contents): PDFium's page text does not read appearances.
    {
        let names = ["O", "l", "a", " ", "N", "o", "r", "d", "m", "a", "n", "n"];
        let mut cmap = String::from("/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CMapName /P def 1 begincodespacerange <0000> <FFFF> endcodespacerange 12 beginbfchar\n");
        for (i, n) in names.iter().enumerate() {
            let u = n.chars().next().unwrap() as u32;
            cmap.push_str(&format!("<{:04X}> <{:04X}>\n", i + 1, u));
        }
        cmap.push_str("endbfchar endcmap CMapName currentdict /CMap defineresource pop end end");
        let codes: String = (1..=12).map(|i| format!("{i:04X}")).collect();
        let ap = format!("BT /F1 12 Tf 2 6 Td <{codes}> Tj ET");
        let mut objs = base("", " /Annots [5 0 R]", b"0 0 m 10 10 l S");
        objs.push(
            b"<< /Type /Annot /Subtype /Stamp /Rect [72 200 252 224] /F 4 /AP << /N 6 0 R >> >>"
                .to_vec(),
        );
        objs.push(stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 180 24] /Resources << /Font << /F1 7 0 R >> >>",
            ap.as_bytes(),
        ));
        objs.push(b"<< /Type /Font /Subtype /Type0 /BaseFont /ABCDEF+Probe /Encoding /Identity-H /DescendantFonts [8 0 R] /ToUnicode 9 0 R >>".to_vec());
        objs.push(b"<< /Type /Font /Subtype /CIDFontType2 /BaseFont /ABCDEF+Probe /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /DW 600 >>".to_vec());
        objs.push(stream("", cmap.as_bytes()));
        let file = pdf(&objs, "", b"");
        report(
            "p10-appearance-glyph-codes",
            &file,
            text(NeedleKind::Text, SECRET),
            &format!("--text '{SECRET}'"),
            true,
        );
    }

    // P10b: as P10, with the codes given in the order of the glyphs (a subset font), not of the name.
    {
        let order = [' ', 'N', 'O', 'a', 'd', 'l', 'm', 'n', 'o', 'r'];
        let mut cmap = String::from("/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CMapName /P def 1 begincodespacerange <0000> <FFFF> endcodespacerange 10 beginbfchar\n");
        for (i, c) in order.iter().enumerate() {
            cmap.push_str(&format!("<{:04X}> <{:04X}>\n", i + 1, *c as u32));
        }
        cmap.push_str("endbfchar endcmap CMapName currentdict /CMap defineresource pop end end");
        let codes: String = SECRET
            .chars()
            .map(|c| format!("{:04X}", order.iter().position(|o| *o == c).unwrap() + 1))
            .collect();
        let ap = format!("BT /F1 12 Tf 2 6 Td <{codes}> Tj ET");
        let mut objs = base("", " /Annots [5 0 R]", b"0 0 m 10 10 l S");
        objs.push(
            b"<< /Type /Annot /Subtype /Stamp /Rect [72 200 252 224] /F 4 /AP << /N 6 0 R >> >>"
                .to_vec(),
        );
        objs.push(stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 180 24] /Resources << /Font << /F1 7 0 R >> >>",
            ap.as_bytes(),
        ));
        objs.push(b"<< /Type /Font /Subtype /Type0 /BaseFont /ABCDEF+Probe /Encoding /Identity-H /DescendantFonts [8 0 R] /ToUnicode 9 0 R >>".to_vec());
        objs.push(b"<< /Type /Font /Subtype /CIDFontType2 /BaseFont /ABCDEF+Probe /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /DW 600 >>".to_vec());
        objs.push(stream("", cmap.as_bytes()));
        let file = pdf(&objs, "", b"");
        report(
            "p10b-appearance-glyph-codes-subset-order",
            &file,
            text(NeedleKind::Text, SECRET),
            &format!("--text '{SECRET}'"),
            true,
        );
    }

    // P9b: a font the page lists but does not use, whose /Differences glyph names spell the name.
    {
        let mut objs = base(
            "",
            " /Resources << /Font << /F1 5 0 R >> >>",
            b"0 0 m 10 10 l S",
        );
        objs.push(b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding << /Type /Encoding /Differences [1 /O /l /a /space /N /o /r /d /m /a /n /n] >> >>".to_vec());
        let file = pdf(&objs, "", b"");
        report(
            "p9b-differences-unused-font",
            &file,
            text(NeedleKind::Text, SECRET),
            &format!("--text '{SECRET}'"),
            true,
        );
    }

    // P11: a curly apostrophe in WinAnsi in a form XObject that the page lists but does not draw.
    {
        let needle = "O\u{2019}Brien";
        let mut objs = base(
            "",
            " /Resources << /XObject << /Fx 5 0 R >> >>",
            b"0 0 m 10 10 l S",
        );
        objs.push(stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 100 20] /Resources << /Font << /F1 6 0 R >> >>",
            b"BT /F1 12 Tf 2 6 Td (O\\222Brien) Tj ET",
        ));
        objs.push(
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
                .to_vec(),
        );
        let file = pdf(&objs, "", b"");
        report(
            "p11-winansi-undrawn-form",
            &file,
            text(NeedleKind::Text, needle),
            &format!("--text '{needle}'"),
            true,
        );
    }

    // P12: a Launch action on a link and an attachment annotation, with SCRIPTS and ATTACHMENTS
    // scrubbed.
    {
        let mut objs = base("", " /Annots [5 0 R 6 0 R]", b"0 0 m 10 10 l S");
        objs.push(b"<< /Type /Annot /Subtype /Link /Rect [10 10 30 30] /A << /S /Launch /F (cmd.exe) >> >>".to_vec());
        objs.push(b"<< /Type /Annot /Subtype /FileAttachment /Rect [40 10 60 30] /FS << /Type /Filespec /F (a.txt) /EF << /F 7 0 R >> >> >>".to_vec());
        objs.push(stream("/Type /EmbeddedFile", b"anything"));
        let file = pdf(&objs, "", b"");
        let spec = CheckSpec {
            scrub: ScrubSet::SCRIPTS.union(ScrubSet::ATTACHMENTS),
            ..CheckSpec::default()
        };
        report(
            "p12-launch-and-file-annotation",
            &file,
            spec,
            "--scrubbed",
            true,
        );
    }

    // P13: a widget without /FT or /Parent (a merged field and widget at the top) with a /V, field
    // values scrubbed.
    {
        let mut objs = base(
            " /AcroForm << /Fields [5 0 R] >>",
            " /Annots [5 0 R]",
            b"0 0 m 10 10 l S",
        );
        objs.push(
            b"<< /Type /Annot /Subtype /Widget /T (a) /V (x) /Rect [10 10 30 30] >>".to_vec(),
        );
        let file = pdf(&objs, "", b"");
        let spec = CheckSpec {
            scrub: ScrubSet::FIELD_VALUES,
            ..CheckSpec::default()
        };
        report(
            "p13-widget-value-without-ft",
            &file,
            spec,
            "--forbid-key /V",
            true,
        );
    }
    let clean = CLEAN.lock().unwrap();
    assert!(clean.is_empty(), "called clean: {clean:?}");
}

fn kit_find(hay: &[u8], what: &[u8]) -> Option<usize> {
    kit_find_from(hay, what, 0)
}

fn kit_find_from(hay: &[u8], what: &[u8], from: usize) -> Option<usize> {
    (from..hay.len().saturating_sub(what.len() - 1)).find(|&i| &hay[i..i + what.len()] == what)
}
