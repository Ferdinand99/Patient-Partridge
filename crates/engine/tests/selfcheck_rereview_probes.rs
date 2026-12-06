//! The probes of the second review of the self-check, as tests: files that hold something the
//! spec says must be gone, in places where the first fix round still said clean (an appearance
//! without `/Subtype`, an orphan content stream, ToUnicode maps whose code space is not the font's,
//! objects inside strings and stream data that the cross-reference table names, an object stream
//! whose `/Type` is a reference, an indirect `/Length` with `endstream` in the data, a duplicated
//! ToUnicode map, a `stream` keyword with a space before its end of line, a long character
//! reference), with controls and the probes that were already found. The verifier gives exit 1 or
//! 2 on each; the self-check must never say clean, through `scan` or through the whole check.

mod common;

use std::collections::HashMap;

use common::{ask, engine, open};
use partridge_engine::selfcheck::scan;
use partridge_protocol::{
    CheckSpec, Needle, NeedleKind, RedactRequest, RedactResponse, RequestBody, ResponseBody,
    ScrubSet, Verdict,
};
use partridge_testkit as kit;

const SECRET: &str = "Ola Nordmann";

/// A file from object bodies 1..=n, with a classic table. `extra` adds table entries for object
/// numbers after n at the given offsets (an object that is not written as a body of its own).
fn pdf_x(objects: &[Vec<u8>], trailer: &str, tail: &[u8], extra: &[(&[u8], usize)]) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n".to_vec();
    let mut offsets = Vec::new();
    for (i, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    }
    out.extend_from_slice(tail);
    // Extra entries: the offset of a marker searched for in the bytes written, plus a delta.
    for (marker, delta) in extra {
        let at = find(&out, marker).expect("marker") + delta;
        offsets.push(at);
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

fn pdf(objects: &[Vec<u8>], trailer: &str, tail: &[u8]) -> Vec<u8> {
    pdf_x(objects, trailer, tail, &[])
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

fn scrub(s: ScrubSet) -> CheckSpec {
    CheckSpec {
        scrub: s,
        ..CheckSpec::default()
    }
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

/// Records a probe that the check calls clean (all probes run; the test lists every one). The
/// arguments the verifier was run with are kept as documentation of each probe.
fn report(name: &str, file: &[u8], spec: CheckSpec, _verifier_args: &str, pdfium: bool) {
    let s = scan(file, &spec);
    let full = pdfium.then(|| full_check(file, spec));
    println!("PROBE {name}: scan={s:?} check={full:?}");
    if s.is_clean() || full.as_ref().is_some_and(Verdict::is_clean) {
        CLEAN.lock().unwrap().push(name.to_owned());
    }
}

fn find(hay: &[u8], what: &[u8]) -> Option<usize> {
    hay.windows(what.len()).position(|w| w == what)
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect()
}

fn utf16be(t: &str) -> Vec<u8> {
    let mut v = vec![0xFE, 0xFF];
    v.extend(t.encode_utf16().flat_map(|u| u.to_be_bytes()));
    v
}

/// A ToUnicode CMap: code space ranges, then bfchar pairs (source hex, destination hex).
fn cmap(spaces: &[(&str, &str)], chars: &[(String, String)]) -> String {
    let mut s = String::from(
        "/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CMapName /P def\n",
    );
    s.push_str(&format!("{} begincodespacerange\n", spaces.len()));
    for (lo, hi) in spaces {
        s.push_str(&format!("<{lo}> <{hi}>\n"));
    }
    s.push_str("endcodespacerange\n");
    s.push_str(&format!("{} beginbfchar\n", chars.len()));
    for (src, dst) in chars {
        s.push_str(&format!("<{src}> <{dst}>\n"));
    }
    s.push_str("endbfchar endcmap CMapName currentdict /CMap defineresource pop end end");
    s
}

/// The glyph order of a subset font and the two-byte codes of SECRET in it.
fn subset_codes() -> (Vec<char>, String) {
    let order = vec![' ', 'N', 'O', 'a', 'd', 'l', 'm', 'n', 'o', 'r'];
    let codes: String = SECRET
        .chars()
        .map(|c| format!("{:04X}", order.iter().position(|o| *o == c).unwrap() + 1))
        .collect();
    (order, codes)
}

/// The LZW encoding of `data` as `LZWDecode` reads it with `early` (EarlyChange), with a clear code
/// first and the end code last.
fn lzw(data: &[u8], early: u32) -> Vec<u8> {
    let mut dict: HashMap<(u32, u8), u32> = HashMap::new();
    let mut next = 258u32;
    let mut codes: Vec<u32> = vec![256];
    let mut w: Option<u32> = None;
    for &c in data {
        match w {
            None => w = Some(u32::from(c)),
            Some(p) => {
                if let Some(&code) = dict.get(&(p, c)) {
                    w = Some(code);
                } else {
                    codes.push(p);
                    dict.insert((p, c), next);
                    next += 1;
                    w = Some(u32::from(c));
                }
            }
        }
    }
    if let Some(p) = w {
        codes.push(p);
    }
    codes.push(257);
    assert!(next < 4000);
    // Widths as a decoder reads them: 9 for the clear code and the first code after it; then
    // from the table length after the code before (258 + i - 1 for the i-th code after the clear).
    let width = |n: u32| match n {
        0..=511 => 9,
        512..=1023 => 10,
        1024..=2047 => 11,
        _ => 12,
    };
    let mut bits: u64 = 0;
    let mut have = 0u32;
    let mut out = Vec::new();
    for (k, code) in codes.iter().enumerate() {
        let wd = if k <= 1 {
            9
        } else {
            let i = (k - 1) as u32; // index after the clear code
            width(258 + i - 1 + early)
        };
        bits = (bits << wd) | u64::from(*code);
        have += wd;
        while have >= 8 {
            out.push((bits >> (have - 8)) as u8);
            have -= 8;
            bits &= (1u64 << have) - 1;
        }
    }
    if have > 0 {
        out.push((bits << (8 - have)) as u8);
    }
    out
}

fn ascii85(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for chunk in data.chunks(4) {
        let mut b = [0u8; 4];
        b[..chunk.len()].copy_from_slice(chunk);
        let v = u32::from_be_bytes(b);
        if v == 0 && chunk.len() == 4 {
            out.push(b'z');
            continue;
        }
        let mut d = [0u8; 5];
        let mut x = v;
        for i in (0..5).rev() {
            d[i] = (x % 85) as u8 + b'!';
            x /= 85;
        }
        out.extend_from_slice(&d[..chunk.len() + 1]);
    }
    out.extend_from_slice(b"~>");
    out
}

/// An xref stream (/W [1 4 2], no filter) for entries 0..size: (type, field 2, field 3).
fn xref_stream_data(entries: &[(u8, u32, u16)]) -> Vec<u8> {
    let mut v = Vec::new();
    for (t, a, b) in entries {
        v.push(*t);
        v.extend_from_slice(&a.to_be_bytes());
        v.extend_from_slice(&b.to_be_bytes());
    }
    v
}

#[test]
fn no_probe_of_the_second_review_is_called_clean() {
    // ---- N1: an appearance stream without /Subtype /Form, text in glyph codes (subset order).
    // PDFium draws an appearance whatever its /Subtype; the verifier reads every /AP stream as
    // content. The self-check reads through fonts only streams that say /Subtype /Form.
    {
        let (order, codes) = subset_codes();
        let chars: Vec<(String, String)> = order
            .iter()
            .enumerate()
            .map(|(i, c)| (format!("{:04X}", i + 1), format!("{:04X}", *c as u32)))
            .collect();
        let tu = cmap(&[("0000", "FFFF")], &chars);
        let ap = format!("BT /F1 12 Tf 2 6 Td <{codes}> Tj ET");
        let mut objs = base("", " /Annots [5 0 R]", b"0 0 m 10 10 l S");
        objs.push(
            b"<< /Type /Annot /Subtype /Stamp /Rect [72 200 252 224] /F 4 /AP << /N 6 0 R >> >>"
                .to_vec(),
        );
        objs.push(stream(
            "/Type /XObject /BBox [0 0 180 24] /Resources << /Font << /F1 7 0 R >> >>",
            ap.as_bytes(),
        ));
        objs.push(b"<< /Type /Font /Subtype /Type0 /BaseFont /ABCDEF+Probe /Encoding /Identity-H /DescendantFonts [8 0 R] /ToUnicode 9 0 R >>".to_vec());
        objs.push(b"<< /Type /Font /Subtype /CIDFontType2 /BaseFont /ABCDEF+Probe /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /DW 600 >>".to_vec());
        objs.push(stream("", tu.as_bytes()));
        let file = pdf(&objs, "", b"");
        report(
            "n1-appearance-without-subtype",
            &file,
            text(NeedleKind::Text, SECRET),
            &format!("--text '{SECRET}'"),
            true,
        );
    }

    // ---- N2: an orphan content stream (no /Subtype, nothing refers to it) in glyph codes. The
    // verifier reads an orphan that parses as content through its fonts.
    {
        let (order, codes) = subset_codes();
        let chars: Vec<(String, String)> = order
            .iter()
            .enumerate()
            .map(|(i, c)| (format!("{:04X}", i + 1), format!("{:04X}", *c as u32)))
            .collect();
        let tu = cmap(&[("0000", "FFFF")], &chars);
        let content = format!("BT /F1 12 Tf 2 6 Td <{codes}> Tj ET");
        let mut objs = base(
            "",
            " /Resources << /Font << /F1 7 0 R >> >>",
            b"0 0 m 10 10 l S",
        );
        objs.push(b"<< /Producer (probe) >>".to_vec()); // 5
        objs.push(stream(
            "/Resources << /Font << /F1 7 0 R >> >>",
            content.as_bytes(),
        )); // 6
        objs.push(b"<< /Type /Font /Subtype /Type0 /BaseFont /ABCDEF+Probe /Encoding /Identity-H /DescendantFonts [8 0 R] /ToUnicode 9 0 R >>".to_vec());
        objs.push(b"<< /Type /Font /Subtype /CIDFontType2 /BaseFont /ABCDEF+Probe /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /DW 600 >>".to_vec());
        objs.push(stream("", tu.as_bytes()));
        let file = pdf(&objs, "", b"");
        report(
            "n2-orphan-content-glyph-codes",
            &file,
            text(NeedleKind::Text, SECRET),
            &format!("--text '{SECRET}'"),
            true,
        );
    }

    // ---- N3: the code length of a font taken from its ToUnicode code space, not from the font.
    // A simple TrueType font (one-byte codes for every reader) whose ToUnicode declares a two-byte
    // code space: the one-byte entries spell the name, two-byte entries for the same bytes read in
    // pairs spell nothing. Shown in a form appearance (N3), and as page content as a control
    // (N3c: PDFium's page text reads the one-byte codes).
    for (name, as_page) in [
        ("n3-tounicode-code-space-simple-font", false),
        ("n3c-control-page-content", true),
    ] {
        let letters: Vec<char> = SECRET.chars().collect();
        let codes: Vec<u8> = (1..=letters.len() as u8).collect();
        let mut chars: Vec<(String, String)> = letters
            .iter()
            .zip(&codes)
            .map(|(c, code)| (format!("{code:02X}"), format!("{:04X}", *c as u32)))
            .collect();
        // In the order of the characters, so that the map itself does not spell the name.
        chars.sort_by(|a, b| a.1.cmp(&b.1));
        for pair in codes.chunks(2) {
            chars.push((format!("{:02X}{:02X}", pair[0], pair[1]), "0078".to_owned()));
        }
        let tu = cmap(&[("0000", "FFFF")], &chars);
        let shown = format!("BT /F1 12 Tf 2 6 Td <{}> Tj ET", hex(&codes));
        let font = b"<< /Type /Font /Subtype /TrueType /BaseFont /Arial /FirstChar 1 /LastChar 12 /Widths [600 600 600 600 600 600 600 600 600 600 600 600] /ToUnicode 9 0 R >>".to_vec();
        let mut objs = if as_page {
            base(
                "",
                " /Resources << /Font << /F1 7 0 R >> >>",
                shown.as_bytes(),
            )
        } else {
            base("", " /Annots [5 0 R]", b"0 0 m 10 10 l S")
        };
        objs.push(
            b"<< /Type /Annot /Subtype /Stamp /Rect [72 200 252 224] /F 4 /AP << /N 6 0 R >> >>"
                .to_vec(),
        );
        objs.push(stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 180 24] /Resources << /Font << /F1 7 0 R >> >>",
            shown.as_bytes(),
        ));
        objs.push(font);
        objs.push(b"<< /Producer (probe) >>".to_vec()); // 8
        objs.push(stream("", tu.as_bytes())); // 9
        let file = pdf(&objs, "", b"");
        report(
            name,
            &file,
            text(NeedleKind::Text, SECRET),
            &format!("--text '{SECRET}'"),
            true,
        );
    }

    // ---- N3b: the same for a composite font: Identity-H (two-byte codes for every reader), a
    // ToUnicode with a one-byte code space; two-byte entries spell the name, one-byte entries for
    // the same bytes spell nothing. Appearance (N3b) and page content control (N3bc).
    for (name, as_page) in [
        ("n3b-tounicode-code-space-identity-h", false),
        ("n3bc-control-page-content", true),
    ] {
        let letters: Vec<char> = SECRET.chars().collect();
        let codes: Vec<u16> = (0..letters.len() as u16).map(|i| 0x0101 + i).collect();
        let mut chars: Vec<(String, String)> = letters
            .iter()
            .zip(&codes)
            .map(|(c, code)| (format!("{code:04X}"), format!("{:04X}", *c as u32)))
            .collect();
        // In the order of the characters, so that the map itself does not spell the name.
        chars.sort_by(|a, b| a.1.cmp(&b.1));
        let bytes: Vec<u8> = codes.iter().flat_map(|c| c.to_be_bytes()).collect();
        let mut seen = std::collections::BTreeSet::new();
        for b in &bytes {
            if seen.insert(*b) {
                chars.push((format!("{b:02X}"), "0078".to_owned()));
            }
        }
        let tu = cmap(&[("00", "FF")], &chars);
        let shown = format!("BT /F1 12 Tf 2 6 Td <{}> Tj ET", hex(&bytes));
        let mut objs = if as_page {
            base(
                "",
                " /Resources << /Font << /F1 7 0 R >> >>",
                shown.as_bytes(),
            )
        } else {
            base("", " /Annots [5 0 R]", b"0 0 m 10 10 l S")
        };
        objs.push(
            b"<< /Type /Annot /Subtype /Stamp /Rect [72 200 252 224] /F 4 /AP << /N 6 0 R >> >>"
                .to_vec(),
        );
        objs.push(stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 180 24] /Resources << /Font << /F1 7 0 R >> >>",
            shown.as_bytes(),
        ));
        objs.push(b"<< /Type /Font /Subtype /Type0 /BaseFont /ABCDEF+Probe /Encoding /Identity-H /DescendantFonts [8 0 R] /ToUnicode 9 0 R >>".to_vec());
        objs.push(b"<< /Type /Font /Subtype /CIDFontType2 /BaseFont /ABCDEF+Probe /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /DW 600 >>".to_vec());
        objs.push(stream("", tu.as_bytes()));
        let file = pdf(&objs, "", b"");
        report(
            name,
            &file,
            text(NeedleKind::Text, SECRET),
            &format!("--text '{SECRET}'"),
            true,
        );
    }

    // ---- N4: an object inside the string of another object, named by the table. Readers read
    // object 6 at its offset; the carver skips an `obj` inside another object. Info names it.
    // The author is a hex string with spaces (no raw form of the needle in the bytes).
    {
        let hexsp: String = SECRET.bytes().map(|b| format!("{b:02X} ")).collect();
        let inner = format!("6 0 obj << /Author <{hexsp}> /Title (Rapport) >> endobj");
        let objs = {
            let mut o = base("", "", b"0 0 m 10 10 l S");
            o.push(format!("<< /Note (x {inner} y) >>").into_bytes()); // 5
            o
        };
        let file = pdf_x(&objs, " /Info 6 0 R", b"", &[(b"6 0 obj << /Author", 0)]);
        report(
            "n4-object-inside-a-string-info-needle",
            &file,
            text(NeedleKind::Metadata, SECRET),
            &format!("--metadata '{SECRET}'"),
            true,
        );
        report(
            "n4b-object-inside-a-string-info-scrub",
            &file,
            scrub(ScrubSet::INFO),
            "--forbid-key /Info",
            true,
        );
    }

    // ---- N5: the Info dictionary is an object inside the data of an unfiltered stream (the table
    // points there). Scrub INFO: the reference is not in the check's index, so it counts as null.
    {
        let mut objs = base("", "", b"0 0 m 10 10 l S");
        objs.push(stream("/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /ASCIIHexDecode /Note (zz)",
            b"00>\n6 0 obj << /Author (Kari) /Title (Rapport) >> endobj\n"));
        let file = pdf_x(&objs, " /Info 6 0 R", b"", &[(b"6 0 obj << /Author", 0)]);
        report(
            "n5-info-inside-stream-data-scrub",
            &file,
            scrub(ScrubSet::INFO),
            "--forbid-key /Info",
            true,
        );
    }

    // ---- N6: an object stream whose /Type is given by reference; the outline lives in it.
    // N15: the same with /Type /ObjStm, and an update after the end of the file that writes the
    // outline object again as `<< >>` (the scrub must see the old copy).
    report(
        "n6-objstm-type-by-reference-scrub",
        &objstm_file("9 0 R", b""),
        scrub(ScrubSet::OUTLINES),
        "--forbid-key /Outlines",
        true,
    );
    report(
        "n15-update-empties-objstm-object",
        &objstm_file("/ObjStm", b"5 0 obj\n<< >>\nendobj\n"),
        scrub(ScrubSet::OUTLINES),
        "--forbid-key /Outlines",
        false,
    );

    // ---- N7: XMP whose /Length is an object (and right); an `endstream` inside an XML comment.
    // The carver ends the stream there; the rest is never read as XML. The name is split by a
    // character reference, so the bytes do not hold it.
    {
        let xmp = String::from("<?xpacket begin=\"\"?><x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><!-- endstream --><dc>Ola&#32;Nordmann</dc></x:xmpmeta><?xpacket end=\"w\"?>");
        let mut objs = base(" /Metadata 5 0 R", "", b"0 0 m 10 10 l S");
        let mut s = b"<< /Type /Metadata /Subtype /XML /Length 6 0 R >>\nstream\n".to_vec();
        s.extend_from_slice(xmp.as_bytes());
        s.extend_from_slice(b"\nendstream");
        objs.push(s);
        objs.push(format!("{}", xmp.len()).into_bytes());
        let file = pdf(&objs, "", b"");
        report(
            "n7-indirect-length-endstream-in-xmp",
            &file,
            text(NeedleKind::Metadata, SECRET),
            &format!("--metadata '{SECRET}'"),
            true,
        );
    }

    // ---- N8: one ToUnicode object twice: the table names the first (it spells the name), a
    // later unreferenced copy spells nothing. Appearance (N8) and page content control (N8c).
    for (name, as_page) in [
        ("n8-duplicate-tounicode", false),
        ("n8c-control-page-content", true),
    ] {
        let (order, codes) = subset_codes();
        let real: Vec<(String, String)> = order
            .iter()
            .enumerate()
            .map(|(i, c)| (format!("{:04X}", i + 1), format!("{:04X}", *c as u32)))
            .collect();
        let decoy: Vec<(String, String)> = (1..=order.len())
            .map(|i| (format!("{i:04X}"), "0078".to_owned()))
            .collect();
        let shown = format!("BT /F1 12 Tf 2 6 Td <{codes}> Tj ET");
        let mut objs = if as_page {
            base(
                "",
                " /Resources << /Font << /F1 7 0 R >> >>",
                shown.as_bytes(),
            )
        } else {
            base("", " /Annots [5 0 R]", b"0 0 m 10 10 l S")
        };
        objs.push(
            b"<< /Type /Annot /Subtype /Stamp /Rect [72 200 252 224] /F 4 /AP << /N 6 0 R >> >>"
                .to_vec(),
        );
        objs.push(stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 180 24] /Resources << /Font << /F1 7 0 R >> >>",
            shown.as_bytes(),
        ));
        objs.push(b"<< /Type /Font /Subtype /Type0 /BaseFont /ABCDEF+Probe /Encoding /Identity-H /DescendantFonts [8 0 R] /ToUnicode 9 0 R >>".to_vec());
        objs.push(b"<< /Type /Font /Subtype /CIDFontType2 /BaseFont /ABCDEF+Probe /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /DW 600 >>".to_vec());
        objs.push(stream("", cmap(&[("0000", "FFFF")], &real).as_bytes()));
        let mut tail = b"9 0 obj\n".to_vec();
        tail.extend_from_slice(&stream("", cmap(&[("0000", "FFFF")], &decoy).as_bytes()));
        tail.extend_from_slice(b"\nendobj\n");
        let file = pdf(&objs, "", &tail);
        report(
            name,
            &file,
            text(NeedleKind::Text, SECRET),
            &format!("--text '{SECRET}'"),
            true,
        );
    }

    // ---- N9: decompression near the limit: 130 MiB of spaces (over the 128 MiB cap) must be
    // could-not-check; 120 MiB of spaces then the name in a literal must be found.
    for (name, size, tail) in [
        ("n9-bomb-over-cap", 130usize << 20, ""),
        (
            "n9b-bomb-under-cap-then-name",
            120usize << 20,
            " BT /F1 12 Tf (Ola Nordmann) Tj ET",
        ),
    ] {
        let mut data = vec![b' '; size];
        data.extend_from_slice(tail.as_bytes());
        let mut objs = base(
            "",
            " /Resources << /XObject << /Fx 5 0 R >> >>",
            b"0 0 m 10 10 l S",
        );
        objs.push(stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 10 10] /Filter /FlateDecode",
            &kit::flate(&data),
        ));
        drop(data);
        let file = pdf(&objs, "", b"");
        report(
            name,
            &file,
            text(NeedleKind::Text, SECRET),
            &format!("--text '{SECRET}'"),
            false,
        );
    }

    // ---- N10: filter chain ASCII85 + LZW with EarlyChange 0, long enough for 10- and 11-bit codes;
    // the name in a form that is listed and not drawn. Also EarlyChange 1 (default) as a control.
    for (name, early) in [("n10-a85-lzw-early0", 0u32), ("n10b-a85-lzw-early1", 1u32)] {
        let mut content = String::new();
        for i in 0..170u32 {
            content.push_str(&format!(
                "{} {} m {} {} l S\n",
                i * 7 % 997,
                i * 13 % 991,
                i * 31 % 983,
                i * 17 % 977
            ));
        }
        content.push_str("BT /F1 12 Tf 2 6 Td (Ola N\\157rd\\\nmann) Tj ET\n");
        let enc = ascii85(&lzw(content.as_bytes(), early));
        let parms = if early == 0 {
            "/DecodeParms [null << /EarlyChange 0 >>]"
        } else {
            ""
        };
        let mut objs = base(
            "",
            " /Resources << /XObject << /Fx 5 0 R >> /Font << /F1 6 0 R >> >>",
            b"0 0 m 10 10 l S",
        );
        objs.push(stream(&format!("/Type /XObject /Subtype /Form /BBox [0 0 10 10] /Resources << /Font << /F1 6 0 R >> >> /Filter [/ASCII85Decode /LZWDecode] {parms}"), &enc));
        objs.push(
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
                .to_vec(),
        );
        let file = pdf(&objs, "", b"");
        report(
            name,
            &file,
            text(NeedleKind::Text, SECRET),
            &format!("--text '{SECRET}'"),
            true,
        );
    }

    // ---- N11: strings: hex with white space, octal escapes and a line continuation across the
    // needle, UTF-16BE ActualText, in a form listed and not drawn.
    {
        let hexsp: String = SECRET.bytes().map(|b| format!("{b:02x}\n ")).collect();
        let content = format!(
            "/Span << /ActualText <{}> >> BDC BT /F1 12 Tf <{hexsp}> Tj (O\\154a N\\\nord\\155ann) Tj ET EMC",
            hex(&utf16be(SECRET))
        );
        let mut objs = base(
            "",
            " /Resources << /XObject << /Fx 5 0 R >> >>",
            b"0 0 m 10 10 l S",
        );
        objs.push(stream("/Type /XObject /Subtype /Form /BBox [0 0 10 10] /Resources << /Font << /F1 6 0 R >> >>", content.as_bytes()));
        objs.push(b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec());
        let file = pdf(&objs, "", b"");
        report(
            "n11-escaped-strings-in-undrawn-form",
            &file,
            text(NeedleKind::Text, SECRET),
            &format!("--text '{SECRET}'"),
            true,
        );
    }

    // ---- N12: NFKC, UTF-16LE and names: full-width author, ligature in PDFDocEncoding,
    // UTF-16LE with a byte order mark, a key with #xx escapes, a needle given in full width.
    {
        let fullwidth: String = SECRET
            .chars()
            .map(|c| {
                if c == ' ' {
                    ' '
                } else {
                    char::from_u32(c as u32 - 0x21 + 0xFF01).unwrap()
                }
            })
            .collect();
        let le: Vec<u8> = [0xFF, 0xFE]
            .into_iter()
            .chain(SECRET.encode_utf16().flat_map(|u| u.to_le_bytes()))
            .collect();
        let cases: Vec<(&str, String, String)> = vec![
            (
                "n12a-fullwidth-author",
                format!("/Author <{}>", hex(&utf16be(&fullwidth))),
                SECRET.to_owned(),
            ),
            (
                "n12b-ligature-pdfdoc",
                "/Subject (Fra \\223nnmark)".to_owned(),
                "Finnmark".to_owned(),
            ),
            (
                "n12c-utf16le-bom",
                format!("/Title <{}>", hex(&le)),
                SECRET.to_owned(),
            ),
            (
                "n12d-name-escapes",
                "/Keywords /Ola#20Nord#6Dann".to_owned(),
                SECRET.to_owned(),
            ),
            (
                "n12e-needle-fullwidth",
                format!("/Author ({SECRET})"),
                fullwidth.clone(),
            ),
            (
                "n12f-superscript",
                "/Author (Rom 2\\262)".to_owned(),
                "Rom 22".to_owned(),
            ),
        ];
        for (name, entry, needle) in cases {
            let mut objs = base("", "", b"0 0 m 10 10 l S");
            objs.push(format!("<< {entry} >>").into_bytes());
            let file = pdf(&objs, " /Info 5 0 R", b"");
            report(
                name,
                &file,
                text(NeedleKind::Metadata, &needle),
                &format!("--metadata '{needle}'"),
                false,
            );
        }
    }

    // ---- N16: a form appearance whose `stream` keyword has a space before its end of line. The
    // shared reader of fonts finds no stream there (so the text through fonts is never read); the
    // check's own carver and PDFium read it. Appearance (N16) and page content control (N16c).
    for (name, as_page) in [
        ("n16-stream-keyword-space-before-eol", false),
        ("n16c-control-page-content", true),
    ] {
        let (order, codes) = subset_codes();
        let chars: Vec<(String, String)> = order
            .iter()
            .enumerate()
            .map(|(i, c)| (format!("{:04X}", i + 1), format!("{:04X}", *c as u32)))
            .collect();
        let tu = cmap(&[("0000", "FFFF")], &chars);
        let shown = format!("BT /F1 12 Tf 2 6 Td <{codes}> Tj ET");
        let spaced = |dict: &str, data: &[u8]| {
            let mut out = format!("<< {dict} /Length {} >>\nstream \r\n", data.len()).into_bytes();
            out.extend_from_slice(data);
            out.extend_from_slice(b"\nendstream");
            out
        };
        let mut objs = if as_page {
            let mut o = base("", " /Resources << /Font << /F1 7 0 R >> >>", b"");
            o[3] = spaced("", shown.as_bytes());
            o
        } else {
            base("", " /Annots [5 0 R]", b"0 0 m 10 10 l S")
        };
        objs.push(
            b"<< /Type /Annot /Subtype /Stamp /Rect [72 200 252 224] /F 4 /AP << /N 6 0 R >> >>"
                .to_vec(),
        );
        objs.push(spaced(
            "/Type /XObject /Subtype /Form /BBox [0 0 180 24] /Resources << /Font << /F1 7 0 R >> >>",
            shown.as_bytes(),
        ));
        objs.push(b"<< /Type /Font /Subtype /Type0 /BaseFont /ABCDEF+Probe /Encoding /Identity-H /DescendantFonts [8 0 R] /ToUnicode 9 0 R >>".to_vec());
        objs.push(b"<< /Type /Font /Subtype /CIDFontType2 /BaseFont /ABCDEF+Probe /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /DW 600 >>".to_vec());
        objs.push(stream("", tu.as_bytes()));
        let file = pdf(&objs, "", b"");
        report(
            name,
            &file,
            text(NeedleKind::Text, SECRET),
            &format!("--text '{SECRET}'"),
            true,
        );
    }

    // ---- N13: rich text whose character reference has leading zeros (longer than 12 characters).
    {
        let mut objs = base("", " /Annots [5 0 R]", b"0 0 m 10 10 l S");
        objs.push(b"<< /Type /Annot /Subtype /Text /Rect [10 10 30 30] /RC (<?xml version=\"1.0\"?><body xmlns=\"http://www.w3.org/1999/xhtml\"><p>Ola N&#0000000111;rdmann</p></body>) >>".to_vec());
        let file = pdf(&objs, "", b"");
        report(
            "n13-rich-text-long-reference",
            &file,
            text(NeedleKind::Annotation, SECRET),
            &format!("--text '{SECRET}'"),
            true,
        );
    }

    // ---- N14: an image needle that matches only the samples after a PNG predictor.
    {
        let samples: Vec<u8> = (0..16u8).map(|i| i * 13).collect();
        let mut predicted = Vec::new();
        for row in samples.chunks(4) {
            predicted.push(1u8);
            for i in 0..4 {
                let left = if i == 0 { 0 } else { row[i - 1] };
                predicted.push(row[i].wrapping_sub(left));
            }
        }
        let digest = ring_digest(&samples);
        let mut objs = base(
            "",
            " /Resources << /XObject << /Im 5 0 R >> >>",
            b"q 40 0 0 40 10 10 cm /Im Do Q",
        );
        objs.push(stream(
            "/Type /XObject /Subtype /Image /Width 4 /Height 4 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /FlateDecode /DecodeParms << /Predictor 11 /Columns 4 >>",
            &kit::flate(&predicted),
        ));
        let file = pdf(&objs, "", b"");
        let spec = CheckSpec {
            needles: vec![Needle {
                kind: NeedleKind::ImageSha256,
                bytes: digest.clone(),
            }],
            ..CheckSpec::default()
        };
        report(
            "n14-image-needle-after-predictor",
            &file,
            spec,
            &format!("--image-sha256 {}", hex(&digest).to_lowercase()),
            true,
        );
    }

    let clean = CLEAN.lock().unwrap();
    assert!(clean.is_empty(), "called clean: {clean:?}");
}

fn ring_digest(data: &[u8]) -> Vec<u8> {
    let h = partridge_testkit::redact::sha256_hex(data);
    (0..32)
        .map(|i| u8::from_str_radix(&h[2 * i..2 * i + 2], 16).unwrap())
        .collect()
}

/// A file whose outline (5) and its item (7) are in an object stream (6) with `/Type type_value`
/// (9 is the name `/ObjStm`), with a cross-reference stream (10); `tail` is written after it.
fn objstm_file(type_value: &str, tail: &[u8]) -> Vec<u8> {
    let mut body = b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n".to_vec();
    let mut off: HashMap<u32, usize> = HashMap::new();
    let put = |n: u32, b: &[u8], body: &mut Vec<u8>, off: &mut HashMap<u32, usize>| {
        off.insert(n, body.len());
        body.extend_from_slice(format!("{n} 0 obj\n").as_bytes());
        body.extend_from_slice(b);
        body.extend_from_slice(b"\nendobj\n");
    };
    put(
        1,
        b"<< /Type /Catalog /Pages 2 0 R /Outlines 5 0 R /PageMode /UseOutlines >>",
        &mut body,
        &mut off,
    );
    put(
        2,
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        &mut body,
        &mut off,
    );
    put(
        3,
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R >>",
        &mut body,
        &mut off,
    );
    put(4, &stream("", b"0 0 m 10 10 l S"), &mut body, &mut off);
    let o5 = b"<< /Type /Outlines /First 7 0 R /Last 7 0 R /Count 1 >>";
    let o7 = b"<< /Title (Kapittel 1) /Parent 5 0 R /Dest [3 0 R /Fit] >>";
    let head = format!("5 0 7 {} ", o5.len() + 1);
    let mut objstm = head.clone().into_bytes();
    objstm.extend_from_slice(o5);
    objstm.push(b' ');
    objstm.extend_from_slice(o7);
    let fl = kit::flate(&objstm);
    put(
        6,
        &stream(
            &format!(
                "/Type {type_value} /N 2 /First {} /Filter /FlateDecode",
                head.len()
            ),
            &fl,
        ),
        &mut body,
        &mut off,
    );
    put(9, b"/ObjStm", &mut body, &mut off);
    let xref_at = body.len();
    let mut entries = vec![(0u8, 0u32, 65535u16); 11];
    for n in [1u32, 2, 3, 4, 6, 9] {
        entries[n as usize] = (1, off[&n] as u32, 0);
    }
    entries[5] = (2, 6, 0);
    entries[7] = (2, 6, 1);
    entries[8] = (0, 0, 0);
    entries[10] = (1, xref_at as u32, 0);
    let data = xref_stream_data(&entries);
    body.extend_from_slice(b"10 0 obj\n");
    body.extend_from_slice(&stream(
        "/Type /XRef /Size 11 /W [1 4 2] /Root 1 0 R",
        &data,
    ));
    body.extend_from_slice(format!("\nendobj\nstartxref\n{xref_at}\n%%EOF\n").as_bytes());
    body.extend_from_slice(tail);
    body
}
