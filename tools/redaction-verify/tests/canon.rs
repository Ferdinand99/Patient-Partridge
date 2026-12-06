//! The canonical profile (`partridge_pdftext::canon`): exit status 0 is only for a file in the
//! shape that the redaction engine writes, a full rewrite by PDFium.
//!
//! The positive cases are made by PDFium itself, through `pdfium-render` with the PDFium build of
//! the app, with the calls of the engine's save path (`save_to_writer`, which is `FPDF_SaveAsCopy`
//! with no flags, as `crates/engine/src/save.rs` calls it): the objects that meet the region are
//! removed, the samples of a picture that runs across the region are blanked, a black rectangle is
//! added, the content of the page is made again, and the file is written. Each one is clean.
//!
//! The negative cases take such a file and change one thing in it; each is "could not check" (or a
//! leak, where that is what it is), never 0.

mod common;

use std::collections::BTreeMap;
use std::sync::OnceLock;

use common::jpeg::*;
use common::*;
use pdfium_render::prelude::*;
use redaction_verify::pdfobj::{Doc, Obj};

const REGION: &str = "1:72,400,122,450:0:000000";
const TEXT: &str = "BT /F1 12 Tf 72 700 Td (Kept line at the top) Tj ET\n\
                    BT /F1 12 Tf 75 420 Td (Ola Nordmann) Tj ET\n\
                    BT /F1 12 Tf 72 300 Td (Another kept line) Tj ET\n";
const HELV: &str =
    "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>";

// ---------------------------------------------------------------------------------------------
// The inputs, and what the engine makes of them.

/// A page with this content and these resources, and these objects (from 6 on).
fn input(content: &str, res: &str, page_res: bool, extra: &[(u32, Vec<u8>)]) -> Bytes {
    let mut pdf = Pdf::new("1.7");
    pdf.obj(1, b"<< /Type /Catalog /Pages 2 0 R >>");
    if page_res {
        pdf.obj(2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        pdf.obj(
            3,
            format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << {res} >> /Contents 4 0 R >>")
                .as_bytes(),
        );
    } else {
        pdf.obj(
            2,
            format!("<< /Type /Pages /Kids [3 0 R] /Count 1 /Resources << {res} >> >>").as_bytes(),
        );
        pdf.obj(
            3,
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R >>",
        );
    }
    pdf.stream(4, "/Filter /FlateDecode", &flate(content.as_bytes()));
    pdf.obj(5, HELV.as_bytes());
    for (n, b) in extra {
        pdf.obj(*n, b);
    }
    pdf.xref("/Root 1 0 R");
    pdf.finish()
}

/// 100 x 100 samples of noise, 1 or 3 components.
fn noise(comps: usize) -> Vec<u8> {
    (0..100 * 100 * comps as u32)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
        .collect()
}

fn image_obj(dict: &str, data: &[u8]) -> Vec<u8> {
    let mut b = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
    b.extend_from_slice(data);
    b.extend_from_slice(b"\nendstream");
    b
}

/// A picture over 110 x 110 points at (42, 370), across the region, and the text.
fn picture_input(dict: &str, data: &[u8]) -> Bytes {
    input(
        &format!("q 110 0 0 110 42 370 cm /Im0 Do Q\n{TEXT}"),
        "/Font << /F1 5 0 R >> /XObject << /Im0 6 0 R >>",
        true,
        &[(6, image_obj(dict, data))],
    )
}

/// The same file with object streams and a cross-reference stream (qpdf writes them).
fn with_object_streams(bytes: &[u8]) -> Bytes {
    let dir = Dir::new();
    let input = dir.put("in.pdf", bytes);
    let out = dir.0.path().join("out.pdf");
    let s = std::process::Command::new("qpdf")
        .arg("--object-streams=generate")
        .arg(&input)
        .arg(&out)
        .status()
        .expect("qpdf runs");
    assert!(s.success());
    std::fs::read(out).unwrap()
}

/// What the engine writes for an input: the region of page 1 redacted, or the file saved as it is.
struct Engine {
    text: Bytes,
    rgb: Bytes,
    gray: Bytes,
    jpeg: Bytes,
    object_streams: Bytes,
    inherited: Bytes,
    office: Bytes,
    /// A tagged page: marked content with inline property lists (`/P <</MCID 0>> BDC`).
    tagged: Bytes,
    /// The text input saved with no change: the name is still there.
    saved: Bytes,
}

/// The engine's redaction of `[72 400 122 450]` on page 1, with PDFium: every page object whose
/// bounds meet the region widened by 1 point is removed, except a picture that holds the region,
/// whose samples that meet it are set to black (V5 of the plan); then a black rectangle is added,
/// the content is made again, and the document is written as the engine writes it.
fn redact(pdfium: &Pdfium, bytes: &[u8], change: bool) -> Bytes {
    let doc = pdfium
        .load_pdf_from_byte_vec(bytes.to_vec(), None)
        .expect("PDFium opens the input");
    if change {
        let (x0, y0, x1, y1) = (72.0f32, 400.0f32, 122.0f32, 450.0f32);
        let mut page = doc.pages().get(0).unwrap();
        for i in (0..page.objects().len()).rev() {
            let o = page.objects().get(i).unwrap();
            let b = o.bounds().unwrap().to_rect();
            let (l, bo, r, t) = (
                b.left().value,
                b.bottom().value,
                b.right().value,
                b.top().value,
            );
            if !(r > x0 - 1.0 && l < x1 + 1.0 && t > y0 - 1.0 && bo < y1 + 1.0) {
                continue;
            }
            let holds = l <= x0 && r >= x1 && bo <= y0 && t >= y1;
            if o.as_image_object().is_some() && holds {
                drop(o);
                let mut o = page.objects().get(i).unwrap();
                let im = o.as_image_object_mut().unwrap();
                let bm = im.get_raw_bitmap().unwrap();
                let (w, h, f) = (
                    bm.width() as usize,
                    bm.height() as usize,
                    bm.format().unwrap(),
                );
                let mut px = bm.as_raw_bytes().to_vec();
                drop(bm);
                let bpp = px.len() / (w * h);
                for y in 0..h {
                    for x in 0..w {
                        let sx0 = l + (r - l) * x as f32 / w as f32;
                        let sx1 = l + (r - l) * (x + 1) as f32 / w as f32;
                        let sy1 = t - (t - bo) * y as f32 / h as f32;
                        let sy0 = t - (t - bo) * (y + 1) as f32 / h as f32;
                        if sx1 > x0 - 1.0 && sx0 < x1 + 1.0 && sy1 > y0 - 1.0 && sy0 < y1 + 1.0 {
                            let p = (y * w + x) * bpp;
                            for k in 0..bpp.min(3) {
                                px[p + k] = 0;
                            }
                        }
                    }
                }
                let nb = PdfBitmap::from_bytes(w as _, h as _, f, &mut px).unwrap();
                im.set_bitmap(&nb).unwrap();
            } else {
                drop(o);
                page.objects_mut().remove_object_at_index(i).unwrap();
            }
        }
        page.objects_mut()
            .create_path_object_rect(
                PdfRect::new_from_values(y0, x0, y1, x1),
                None,
                None,
                Some(PdfColor::BLACK),
            )
            .unwrap();
        page.regenerate_content().unwrap();
    }
    let mut out = Vec::new();
    doc.save_to_writer(&mut out)
        .expect("PDFium writes the file");
    out
}

/// The files of the engine, made once for all the tests of this file (PDFium is bound once in a
/// process).
fn engine() -> &'static Engine {
    static ENGINE: OnceLock<Engine> = OnceLock::new();
    ENGINE.get_or_init(|| {
        let dir = redaction_verify::tools::default_pdfium_dir()
            .expect("the PDFium library: run scripts/fetch-pdfium.mjs or set VERIFIER_PDFIUM_DIR");
        let pdfium = Pdfium::new(
            Pdfium::bind_to_library(Pdfium::pdfium_platform_library_name_at_path(&dir))
                .expect("PDFium binds"),
        );
        let text = input(TEXT, "/Font << /F1 5 0 R >>", true, &[]);
        let rgb = picture_input(
            "/Type /XObject /Subtype /Image /Width 100 /Height 100 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode",
            &flate(&noise(3)),
        );
        let gray = picture_input(
            "/Type /XObject /Subtype /Image /Width 100 /Height 100 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /FlateDecode",
            &flate(&noise(1)),
        );
        let jpeg = picture_input(
            "/Type /XObject /Subtype /Image /Width 48 /Height 48 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode",
            &unhex(Q75_420_ORIGINAL_HEX),
        );
        let inherited = input(TEXT, "/Font << /F1 5 0 R >>", false, &[]);
        let xmp = "<?xpacket begin=\"\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?><x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description rdf:about=\"\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\"><dc:title><rdf:Alt><rdf:li xml:lang=\"x-default\">Report</rdf:li></rdf:Alt></dc:title></rdf:Description></rdf:RDF></x:xmpmeta><?xpacket end=\"w\"?>";
        let office = {
            let mut pdf = Pdf::new("1.7");
            pdf.obj(1, b"<< /Type /Catalog /Pages 2 0 R /Metadata 7 0 R /Outlines 8 0 R /PageMode /UseOutlines >>");
            pdf.obj(2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
            pdf.obj(3, b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 5 0 R >> /XObject << /Fm0 10 0 R >> >> /Contents 4 0 R /Annots [11 0 R] >>");
            pdf.stream(4, "/Filter /FlateDecode", &flate(format!("q 1 0 0 1 0 0 cm /Fm0 Do Q\n{TEXT}").as_bytes()));
            pdf.obj(5, HELV.as_bytes());
            pdf.obj(6, b"<< /Title (Report) /Author (Finance) /Producer (a writer) >>");
            pdf.stream(7, "/Type /Metadata /Subtype /XML", xmp.as_bytes());
            pdf.obj(8, b"<< /Type /Outlines /First 9 0 R /Last 9 0 R /Count 1 >>");
            pdf.obj(9, b"<< /Title (Start) /Parent 8 0 R /Dest [3 0 R /XYZ 0 792 0] >>");
            pdf.stream(10, "/Type /XObject /Subtype /Form /BBox [0 0 612 792] /Resources << /Font << /F1 5 0 R >> >>", b"BT /F1 10 Tf 300 600 Td (Form text) Tj ET\n");
            pdf.obj(11, b"<< /Type /Annot /Subtype /Link /Rect [300 100 400 120] /Border [0 0 0] /A << /S /URI /URI (https://example.org/) >> >>");
            pdf.xref("/Root 1 0 R /Info 6 0 R");
            pdf.finish()
        };
        // A tagged document, as a word processor exports one with accessibility tags: each line is
        // marked content with an inline property list, and the structure tree names them.
        let tagged = {
            let mut pdf = Pdf::new("1.7");
            pdf.obj(1, b"<< /Type /Catalog /Pages 2 0 R /MarkInfo << /Marked true >> /StructTreeRoot 6 0 R >>");
            pdf.obj(2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
            pdf.obj(3, b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R /StructParents 0 >>");
            let content = concat!(
                "/P <</MCID 0>> BDC BT /F1 12 Tf 72 700 Td (Kept line at the top) Tj ET EMC\n",
                "/P <</MCID 1>> BDC BT /F1 12 Tf 75 420 Td (Ola Nordmann) Tj ET EMC\n",
                "/P <</MCID 2>> BDC BT /F1 12 Tf 72 300 Td (Another kept line) Tj ET EMC\n",
                "/Artifact <</Type /Pagination>> BDC BT /F1 9 Tf 300 40 Td (1) Tj ET EMC\n",
            );
            pdf.stream(4, "/Filter /FlateDecode", &flate(content.as_bytes()));
            pdf.obj(5, HELV.as_bytes());
            pdf.obj(6, b"<< /Type /StructTreeRoot /K [7 0 R 8 0 R 9 0 R] >>");
            pdf.obj(7, b"<< /Type /StructElem /S /P /P 6 0 R /Pg 3 0 R /K 0 >>");
            pdf.obj(8, b"<< /Type /StructElem /S /P /P 6 0 R /Pg 3 0 R /K 1 >>");
            pdf.obj(9, b"<< /Type /StructElem /S /P /P 6 0 R /Pg 3 0 R /K 2 >>");
            pdf.xref("/Root 1 0 R");
            pdf.finish()
        };
        Engine {
            text: redact(&pdfium, &text, true),
            rgb: redact(&pdfium, &rgb, true),
            gray: redact(&pdfium, &gray, true),
            jpeg: redact(&pdfium, &jpeg, true),
            object_streams: redact(&pdfium, &with_object_streams(&rgb), true),
            inherited: redact(&pdfium, &inherited, true),
            office: redact(&pdfium, &office, true),
            tagged: redact(&pdfium, &tagged, true),
            saved: redact(&pdfium, &text, false),
        }
    })
}

fn run(bytes: &[u8], args: &[&str]) -> Run {
    cli(bytes, None, args, &[])
}

/// The region and the name, as the tests of the engine check a redaction.
fn checked(bytes: &[u8]) -> Run {
    run(bytes, &["--text", "Ola Nordmann", "--region", REGION])
}

#[test]
fn what_the_engine_writes_is_inside_the_profile_and_clean() {
    let e = engine();
    for (name, bytes) in [
        ("a line of text removed", &e.text),
        ("an RGB picture blanked under the region", &e.rgb),
        (
            "a gray picture blanked (PDFium writes a ramp of grays)",
            &e.gray,
        ),
        (
            "a JPEG blanked (PDFium writes it again with Flate)",
            &e.jpeg,
        ),
        ("resources inherited from the page tree", &e.inherited),
        (
            "Info, XMP, an outline, a link and a form elsewhere",
            &e.office,
        ),
    ] {
        // PDFium's writer: its header, a classic table with lines that end in CR LF.
        assert!(
            bytes.starts_with(b"%PDF-1.7\r\n%\xA1\xB3\xC5\xD7\r\n"),
            "{name}"
        );
        let r = checked(bytes);
        assert_eq!(r.code, 0, "{name}: not clean\n{}", r.out);
        assert!(!r.out.contains("PROBLEM"), "{name}\n{}", r.out);
    }
    // A tagged page: PDFium writes the marked content back with its inline property lists
    // (`/P <</MCID 0>> BDC`), which are dictionaries, not comments (re-review 10, I58).
    let r = checked(&e.tagged);
    assert_eq!(r.code, 0, "a tagged page: not clean\n{}", r.out);
    assert!(!r.out.contains("PROBLEM"), "{}", r.out);
    let doc = Doc::scan(&e.tagged);
    let content: Vec<u8> = doc
        .entries()
        .filter_map(|x| doc.stream_data(x))
        .flat_map(|d| d.data)
        .collect();
    let text = String::from_utf8_lossy(&content);
    assert!(
        text.contains("BDC") && text.contains("/MCID"),
        "PDFium kept no marked content with a property list, so the case does not test it\n{text}"
    );
    // A scrub of the document-level places is clean too where there are none.
    for bytes in [&e.text, &e.rgb, &e.gray] {
        let r = run(
            bytes,
            &["--scrubbed", "--text", "Ola Nordmann", "--region", REGION],
        );
        assert_eq!(r.code, 0, "{}", r.out);
    }
    // An input with object streams: PDFium writes them as plain objects, and keeps the input's
    // cross-reference stream as an object that nothing uses. Its entries are bytes that no role
    // explains, so the file is outside the profile (exit 2, no leak): the engine must not write it
    // (an engine requirement, like the scrub of compressed XMP).
    let r = checked(&e.object_streams);
    assert_eq!(r.code, 2, "{}", r.out);
    assert!(!r.out.contains("LEAK"), "{}", r.out);
    let profile: Vec<&str> = r
        .problems()
        .into_iter()
        .filter(|p| p.starts_with(PROFILE))
        .collect();
    assert!(
        !profile.is_empty()
            && profile
                .iter()
                .all(|p| p.contains("a cross-reference stream left from the file that was read")),
        "{}",
        r.out
    );
    // Without that object it is inside and clean.
    let mut p = parts(&e.object_streams);
    p.objs
        .retain(|_, (v, _)| v.get("Type").and_then(Obj::name) != Some("XRef"));
    let r = checked(&write(&p));
    assert_eq!(r.code, 0, "{}", r.out);
    // The same input saved with no redaction: the name is found.
    let r = checked(&e.saved);
    assert_eq!(r.code, 1, "{}", r.out);
}

// ---------------------------------------------------------------------------------------------
// One thing changed at a time.

/// The objects of a file and its trailer, to be written again in the shape that PDFium writes.
#[derive(Clone)]
struct Parts {
    objs: BTreeMap<u32, (Obj, Option<Vec<u8>>)>,
    trailer: Obj,
}

fn parts(bytes: &[u8]) -> Parts {
    let doc = Doc::scan(bytes);
    let mut objs = BTreeMap::new();
    for n in doc.nums() {
        let e = doc.latest(n).unwrap();
        let data = e.stream.clone().map(|r| bytes[r].to_vec());
        objs.insert(n, (e.value.clone(), data));
    }
    Parts {
        objs,
        trailer: doc.trailers()[0].clone(),
    }
}

fn write_name(out: &mut Vec<u8>, n: &str) {
    out.push(b'/');
    for c in n.chars() {
        let b = c as u32 as u8;
        if (0x21..0x7f).contains(&b) && !b"()<>[]{}/%#".contains(&b) {
            out.push(b);
        } else {
            out.extend(format!("#{b:02X}").into_bytes());
        }
    }
}

fn write_obj(out: &mut Vec<u8>, v: &Obj) {
    match v {
        Obj::Null => out.extend(b"null"),
        Obj::Bool(b) => out.extend(if *b { b"true".as_slice() } else { b"false" }),
        Obj::Int(i) => out.extend(i.to_string().into_bytes()),
        Obj::Real(r) => out.extend(r.to_string().into_bytes()),
        Obj::Name(n) => write_name(out, n),
        Obj::Str(s) => {
            out.push(b'<');
            for b in s {
                out.extend(format!("{b:02X}").into_bytes());
            }
            out.push(b'>');
        }
        Obj::Array(a) => {
            out.push(b'[');
            for x in a {
                out.push(b' ');
                write_obj(out, x);
            }
            out.extend(b" ]");
        }
        Obj::Dict(d) => {
            out.extend(b"<<");
            for (k, x) in d {
                write_name(out, k);
                out.push(b' ');
                write_obj(out, x);
            }
            out.extend(b">>");
        }
        Obj::Ref(n) => out.extend(format!("{n} 0 R ").into_bytes()),
    }
}

/// Sets `key` of a dictionary.
fn set(d: &mut Obj, key: &str, v: Obj) {
    if let Obj::Dict(entries) = d {
        entries.retain(|(k, _)| k != key);
        entries.push((key.to_owned(), v));
    }
}

fn name(n: &str) -> Obj {
    Obj::Name(n.to_owned())
}

/// The file in the shape that PDFium writes: header, objects in order, a classic table, the
/// trailer, CR LF at the end of each line. `/Length` is written from the data.
fn write(p: &Parts) -> Bytes {
    let mut out = b"%PDF-1.7\r\n%\xA1\xB3\xC5\xD7\r\n".to_vec();
    let mut offs: BTreeMap<u32, usize> = BTreeMap::new();
    for (n, (v, data)) in &p.objs {
        offs.insert(*n, out.len());
        out.extend(format!("{n} 0 obj\r\n").into_bytes());
        let mut v = v.clone();
        if let Some(d) = data {
            set(&mut v, "Length", Obj::Int(d.len() as i64));
        }
        write_obj(&mut out, &v);
        if let Some(d) = data {
            out.extend(b"stream\r\n");
            out.extend_from_slice(d);
            out.extend(b"\r\nendstream");
        }
        out.extend(b"\r\nendobj\r\n");
    }
    let size = offs.keys().max().map_or(1, |m| m + 1);
    let x = out.len();
    out.extend(b"xref\r\n");
    let mut entries: Vec<(u32, String)> = vec![(0, "0000000000 65535 f\r\n".to_owned())];
    entries.extend(
        offs.iter()
            .map(|(n, o)| (*n, format!("{o:010} 00000 n\r\n"))),
    );
    let mut i = 0;
    while i < entries.len() {
        let mut j = i;
        while j + 1 < entries.len() && entries[j + 1].0 == entries[j].0 + 1 {
            j += 1;
        }
        out.extend(format!("{} {}\r\n", entries[i].0, j - i + 1).into_bytes());
        for e in &entries[i..=j] {
            out.extend(e.1.as_bytes());
        }
        i = j + 1;
    }
    let mut t = p.trailer.clone();
    set(&mut t, "Size", Obj::Int(i64::from(size)));
    out.extend(b"trailer\r\n");
    write_obj(&mut out, &t);
    out.extend(format!("\r\nstartxref\r\n{x}\r\n%%EOF\r\n").into_bytes());
    out
}

/// The page object, the content array or stream and the first free object number of the text
/// redaction.
fn page_of(p: &Parts) -> u32 {
    *p.objs
        .iter()
        .find(|(_, (v, _))| v.get("Type").and_then(Obj::name) == Some("Page"))
        .unwrap()
        .0
}

fn next(p: &Parts) -> u32 {
    p.objs.keys().max().unwrap() + 1
}

/// Adds an object; returns its number.
fn add(p: &mut Parts, v: Obj, data: Option<Vec<u8>>) -> u32 {
    let n = next(p);
    p.objs.insert(n, (v, data));
    n
}

fn dict(entries: &[(&str, Obj)]) -> Obj {
    Obj::Dict(
        entries
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.clone()))
            .collect(),
    )
}

/// Adds `content` as one more content stream of the page (after the others), with these
/// resources added to the page.
fn add_content(p: &mut Parts, content: &[u8], res: &[(&str, &str, Obj)]) {
    let page = page_of(p);
    let s = add(
        p,
        dict(&[("Filter", name("FlateDecode"))]),
        Some(flate(content)),
    );
    let mut pv = p.objs[&page].0.clone();
    let list = match pv.get("Contents").cloned() {
        Some(Obj::Ref(a)) if p.objs[&a].1.is_none() => {
            let mut arr = p.objs[&a].0.clone();
            if let Obj::Array(items) = &mut arr {
                items.push(Obj::Ref(s));
            }
            p.objs.get_mut(&a).unwrap().0 = arr;
            None
        }
        Some(c) => Some(Obj::Array(vec![c, Obj::Ref(s)])),
        None => Some(Obj::Array(vec![Obj::Ref(s)])),
    };
    if let Some(l) = list {
        set(&mut pv, "Contents", l);
    }
    let mut r = pv
        .get("Resources")
        .cloned()
        .unwrap_or(Obj::Dict(Vec::new()));
    for (kind, key, v) in res {
        let mut sub = r.get(kind).cloned().unwrap_or(Obj::Dict(Vec::new()));
        set(&mut sub, key, v.clone());
        set(&mut r, kind, sub);
    }
    set(&mut pv, "Resources", r);
    p.objs.get_mut(&page).unwrap().0 = pv;
}

fn base() -> Parts {
    parts(&engine().text)
}

/// Outside the profile: exit status 2 (or 1 where a leak is seen as well), and a problem of the
/// profile that says `msg`.
#[track_caller]
fn outside(name: &str, bytes: &[u8], msg: &str) {
    let r = checked(bytes);
    assert!(
        r.code == 1 || r.code == 2,
        "{name}: exit {}\n{}",
        r.code,
        r.out
    );
    assert!(
        r.problems()
            .iter()
            .any(|p| p.starts_with(PROFILE) && p.contains(msg)),
        "{name}: no profile problem with \"{msg}\"\n{}",
        r.out
    );
}

#[test]
fn the_engine_file_written_again_in_its_shape_is_clean() {
    // The control of the cases below: the writer of this test keeps the file inside the profile.
    let r = checked(&write(&base()));
    assert_eq!(r.code, 0, "{}", r.out);
}

#[test]
fn the_file_is_one_revision_of_objects_in_order_with_nothing_after_the_end() {
    let good = write(&base());
    // An update appended: a second table, a /Prev.
    let mut two = good.clone();
    let at = two.len();
    two.extend(b"5 0 obj\r\n<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>\r\nendobj\r\n");
    let x = two.len();
    let prev = String::from_utf8_lossy(&good)
        .rsplit("startxref\r\n")
        .next()
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .to_owned();
    two.extend(
        format!("xref\r\n5 1\r\n{at:010} 00000 n\r\ntrailer\r\n<</Root 1 0 R /Size 20/Prev {prev}/ID[<01><01>]>>\r\nstartxref\r\n{x}\r\n%%EOF\r\n")
            .into_bytes(),
    );
    outside("an incremental update", &two, "");
    // Garbage after %%EOF.
    let mut junk = good.clone();
    junk.extend(b"\x00\x00some bytes after the end\r\n");
    outside("bytes after %%EOF", &junk, "follow %%EOF");
    // A cross-reference stream and object streams instead of the table.
    outside("object streams", &with_object_streams(&good), "");
    // One object twice: the table names the second.
    let mut p = base();
    let page = page_of(&p);
    let dup = {
        let mut s = write(&p);
        let text = String::from_utf8_lossy(&s).into_owned();
        let at = text.find(&format!("{page} 0 obj")).unwrap();
        let mut copy = format!("{page} 0 obj\r\n<</Type/Page>>\r\nendobj\r\n").into_bytes();
        copy.extend_from_slice(&s[at..]);
        s.truncate(at);
        s.extend(copy);
        s
    };
    outside("an object twice", &dup, "");
    // An object that nothing uses.
    add(
        &mut p,
        dict(&[("Filter", name("FlateDecode"))]),
        Some(flate(b"BT /F1 12 Tf 75 420 Td (Old text) Tj ET")),
    );
    outside("an orphan", &write(&p), "used by nothing");
    // No file identifier.
    let mut p = base();
    if let Obj::Dict(d) = &mut p.trailer {
        d.retain(|(k, _)| k != "ID");
    }
    outside("no /ID", &write(&p), "no /ID");
    // Encryption named in the trailer.
    let mut p = base();
    set(
        &mut p.trailer,
        "Encrypt",
        dict(&[("Filter", name("Standard"))]),
    );
    outside("/Encrypt", &write(&p), "/Encrypt");
    // A comment inside an object.
    let s = write(&base());
    let text = String::from_utf8_lossy(&s).replacen("<</Pages", "<<%\r\n/Pages", 1);
    outside("a comment in an object", text.as_bytes(), "comment");
}

#[test]
fn a_stream_is_as_long_as_its_direct_length_with_filters_of_the_profile() {
    let s = write(&base());
    let text = String::from_utf8_lossy(&s).into_owned();
    // /Length as a reference.
    let at = text.find("/Length ").unwrap();
    let end = at + text[at..].find('>').unwrap();
    let mut by_ref = s[..at].to_vec();
    by_ref.extend(b"/Length 999 0 R");
    by_ref.extend_from_slice(&s[end..]);
    outside("/Length by reference", &by_ref, "");
    // A filter outside the profile: ASCII hex of the content.
    let mut p = base();
    add_content(&mut p, b"", &[]);
    let last = next(&p) - 1;
    p.objs.insert(
        last,
        (
            dict(&[("Filter", name("ASCIIHexDecode"))]),
            Some(b"30206720>".to_vec()),
        ),
    );
    outside("ASCIIHexDecode", &write(&p), "filters");
    // Bytes after the end of the Flate data, inside the stream.
    let mut p = base();
    add_content(&mut p, b"", &[]);
    let last = next(&p) - 1;
    let mut data = flate(b"0 g");
    data.extend(flate(b"BT /F1 12 Tf 75 420 Td (Ola Nordmann) Tj ET"));
    p.objs.get_mut(&last).unwrap().1 = Some(data);
    outside(
        "data after the Flate data",
        &write(&p),
        "follow the end of its Flate data",
    );
}

#[test]
fn content_has_operators_of_the_specification_and_named_resources_only() {
    let mut p = base();
    add_content(&mut p, b"BX 1 2 zork EX", &[]);
    outside("a compatibility section", &write(&p), "BX .. EX");
    let mut p = base();
    add_content(&mut p, b"1 2 zork", &[]);
    outside("an unknown operator", &write(&p), "zork");
    let mut p = base();
    add_content(&mut p, b"0 g % a comment\n", &[]);
    outside("a comment in content", &write(&p), "comment");
    let mut p = base();
    add_content(&mut p, b"q /Nope Do Q", &[]);
    outside("a resource that is not there", &write(&p), "/Nope");
    // A form without resources of its own that draws a named resource (re-review 8, C11).
    let mut p = base();
    let form = add(
        &mut p,
        dict(&[
            ("Type", name("XObject")),
            ("Subtype", name("Form")),
            (
                "BBox",
                Obj::Array(vec![Obj::Int(0), Obj::Int(0), Obj::Int(612), Obj::Int(792)]),
            ),
            ("Filter", name("FlateDecode")),
        ]),
        Some(flate(b"BT /FXF1 10 Tf 300 600 Td (x) Tj ET")),
    );
    add_content(
        &mut p,
        b"q /Fm9 Do Q",
        &[("XObject", "Fm9", Obj::Ref(form))],
    );
    outside(
        "a form without resources",
        &write(&p),
        "no /Resources of its own",
    );
    // The syntax of a file in a string of the content.
    let mut p = base();
    add_content(
        &mut p,
        b"BT /FXF1 1 Tf 500 50 Td (4 0 obj << >> endobj) Tj ET",
        &[],
    );
    outside(
        "an object header in a string",
        &write(&p),
        "the syntax of a file",
    );
}

/// An image object of the text redaction, drawn far from the region.
fn with_image(dict_entries: &[(&str, Obj)], data: Vec<u8>) -> Bytes {
    let mut p = base();
    let mut entries = vec![
        ("Type", name("XObject")),
        ("Subtype", name("Image")),
        ("Width", Obj::Int(4)),
        ("Height", Obj::Int(4)),
        ("Filter", name("FlateDecode")),
    ];
    entries.extend_from_slice(dict_entries);
    let im = add(&mut p, dict(&entries), Some(flate(&data)));
    add_content(
        &mut p,
        b"q 40 0 0 40 400 600 cm /Im9 Do Q",
        &[("XObject", "Im9", Obj::Ref(im))],
    );
    write(&p)
}

#[test]
fn images_are_eight_bit_gray_or_rgb_with_no_decode_colour_key_or_extra_data() {
    let gray = |bits: i64| {
        [
            ("ColorSpace", name("DeviceGray")),
            ("BitsPerComponent", Obj::Int(bits)),
        ]
    };
    // The control: a gray image of 4 x 4 samples far from the region is clean.
    let r = checked(&with_image(&gray(8), vec![128; 16]));
    assert_eq!(r.code, 0, "{}", r.out);
    outside("16 bits", &with_image(&gray(16), vec![128; 32]), "16");
    let mut d = gray(8).to_vec();
    d.push(("Decode", Obj::Array(vec![Obj::Int(1), Obj::Int(0)])));
    outside("/Decode", &with_image(&d, vec![128; 16]), "/Decode");
    let mut d = gray(8).to_vec();
    d.push(("Mask", Obj::Array(vec![Obj::Int(0), Obj::Int(0)])));
    outside("a colour key", &with_image(&d, vec![128; 16]), "colour key");
    let indexed = Obj::Array(vec![
        name("Indexed"),
        name("DeviceRGB"),
        Obj::Int(1),
        Obj::Str(vec![0, 0, 0, 255, 0, 0]),
    ]);
    outside(
        "an indexed image that is not the ramp of grays",
        &with_image(
            &[("ColorSpace", indexed), ("BitsPerComponent", Obj::Int(8))],
            vec![1; 16],
        ),
        "Indexed",
    );
    outside(
        "CMYK",
        &with_image(
            &[
                ("ColorSpace", name("DeviceCMYK")),
                ("BitsPerComponent", Obj::Int(8)),
            ],
            vec![0; 64],
        ),
        "DeviceCMYK",
    );
    // More data than the samples: a file can hide after them (re-review 8, I52, img1).
    let mut data = vec![128; 16];
    data.extend(b"%PDF-1.7 a whole file after the samples");
    outside("data after the samples", &with_image(&gray(8), data), "");
}

#[test]
fn a_jpeg_holds_the_segments_of_the_picture_only() {
    let mut p = base();
    // The gray 16 x 16 JPEG with an EXIF segment after its start.
    let mut jpeg = unhex(SECRET_HEX);
    let exif = [0xFF, 0xE1, 0x00, 0x08, b'E', b'x', b'i', b'f', 0, 0];
    jpeg.splice(2..2, exif);
    let im = add(
        &mut p,
        dict(&[
            ("Type", name("XObject")),
            ("Subtype", name("Image")),
            ("Width", Obj::Int(16)),
            ("Height", Obj::Int(16)),
            ("ColorSpace", name("DeviceGray")),
            ("BitsPerComponent", Obj::Int(8)),
            ("Filter", name("DCTDecode")),
        ]),
        Some(jpeg),
    );
    add_content(
        &mut p,
        b"q 40 0 0 40 400 600 cm /Im9 Do Q",
        &[("XObject", "Im9", Obj::Ref(im))],
    );
    outside("a JPEG with EXIF", &write(&p), "FFE1");
}

#[test]
fn a_stencil_mask_that_meets_a_region_is_never_like_a_background() {
    // Re-review 8, C12: a stencil of one sample over the region, painted with the colour of the
    // moment. Inside the profile otherwise; the region check says so.
    let mut p = base();
    let im = add(
        &mut p,
        dict(&[
            ("Type", name("XObject")),
            ("Subtype", name("Image")),
            ("Width", Obj::Int(1)),
            ("Height", Obj::Int(1)),
            ("ImageMask", Obj::Bool(true)),
            ("Filter", name("FlateDecode")),
        ]),
        Some(vec![0]),
    );
    p.objs.get_mut(&im).unwrap().1 = Some(flate(&[0]));
    add_content(
        &mut p,
        b"q 0 g 60 0 0 60 67 395 cm /Im9 Do Q",
        &[("XObject", "Im9", Obj::Ref(im))],
    );
    let r = checked(&write(&p));
    assert!(r.code == 1 || r.code == 2, "{}", r.out);
    assert!(r.out.contains("stencil mask"), "{}", r.out);
}

/// An annotation added to the page of the text redaction.
fn with_annotation(a: Obj, extra: &[(u32, Obj, Option<Vec<u8>>)]) -> Bytes {
    let mut p = base();
    for (n, v, d) in extra {
        p.objs.insert(*n, (v.clone(), d.clone()));
    }
    let n = add(&mut p, a, None);
    let page = page_of(&p);
    let mut pv = p.objs[&page].0.clone();
    set(&mut pv, "Annots", Obj::Array(vec![Obj::Ref(n)]));
    p.objs.get_mut(&page).unwrap().0 = pv;
    write(&p)
}

fn rect(r: [i64; 4]) -> Obj {
    Obj::Array(r.iter().map(|v| Obj::Int(*v)).collect())
}

#[test]
fn annotations_are_of_the_common_kinds_and_only_an_empty_widget_lies_over_a_region() {
    let over = rect([72, 400, 122, 450]);
    let far = rect([300, 600, 350, 650]);
    // A blank appearance (object 100).
    let blank = (
        100,
        dict(&[
            ("Type", name("XObject")),
            ("Subtype", name("Form")),
            ("BBox", rect([0, 0, 50, 50])),
        ]),
        Some(Vec::new()),
    );
    let ap = dict(&[("N", Obj::Ref(100))]);
    let annot = |sub: &str, r: &Obj, more: &[(&str, Obj)]| {
        let mut e = vec![
            ("Type", name("Annot")),
            ("Subtype", name(sub)),
            ("Rect", r.clone()),
            ("AP", ap.clone()),
        ];
        e.extend_from_slice(more);
        dict(&e)
    };
    // An empty widget over the region: the one annotation that may lie there.
    let r = checked(&with_annotation(
        annot("Widget", &over, &[("FT", name("Tx"))]),
        std::slice::from_ref(&blank),
    ));
    assert_eq!(r.code, 0, "{}", r.out);
    // A link elsewhere is in the profile.
    let link = annot(
        "Link",
        &far,
        &[(
            "A",
            dict(&[
                ("S", name("URI")),
                ("URI", Obj::Str(b"https://example.org/".to_vec())),
            ]),
        )],
    );
    let r = checked(&with_annotation(link, std::slice::from_ref(&blank)));
    assert_eq!(r.code, 0, "{}", r.out);
    // Over the region: a widget with a tooltip, a link with a URI, a square with no text.
    let tu = annot(
        "Widget",
        &over,
        &[
            ("FT", name("Btn")),
            ("TU", Obj::Str(b"Ola Nordmann".to_vec())),
        ],
    );
    let r = checked(&with_annotation(tu, std::slice::from_ref(&blank)));
    assert_eq!(r.code, 1, "{}", r.out);
    let uri = annot(
        "Link",
        &over,
        &[(
            "A",
            dict(&[
                ("S", name("URI")),
                ("URI", Obj::Str(b"mailto:ola@example.org".to_vec())),
            ]),
        )],
    );
    let r = checked(&with_annotation(uri, std::slice::from_ref(&blank)));
    assert_eq!(r.code, 1, "{}", r.out);
    let r = checked(&with_annotation(
        annot("Square", &over, &[]),
        std::slice::from_ref(&blank),
    ));
    assert_eq!(r.code, 2, "{}", r.out);
    assert!(
        r.out.contains("only a widget with no text and no action"),
        "{}",
        r.out
    );
    // A kind of annotation outside the profile, far from the region.
    outside(
        "a file attachment annotation",
        &with_annotation(
            annot("FileAttachment", &far, &[]),
            std::slice::from_ref(&blank),
        ),
        "FileAttachment",
    );
    outside(
        "a 3D annotation",
        &with_annotation(annot("3D", &far, &[]), std::slice::from_ref(&blank)),
        "3D",
    );
    // A script on a link far from the region.
    let js = annot(
        "Link",
        &far,
        &[(
            "A",
            dict(&[
                ("S", name("JavaScript")),
                ("JS", Obj::Str(b"app.alert(1)".to_vec())),
            ]),
        )],
    );
    outside("a script", &with_annotation(js, &[blank]), "JavaScript");
}

#[test]
fn attachments_scripts_thumbnails_and_unknown_keys_are_outside() {
    let catalog_with = |key: &str, v: Obj| {
        let mut p = base();
        let root = match p.trailer.get("Root") {
            Some(Obj::Ref(n)) => *n,
            _ => unreachable!(),
        };
        let mut c = p.objs[&root].0.clone();
        set(&mut c, key, v);
        p.objs.get_mut(&root).unwrap().0 = c;
        write(&p)
    };
    outside(
        "an attached file",
        &catalog_with(
            "Names",
            dict(&[("EmbeddedFiles", dict(&[("Names", Obj::Array(Vec::new()))]))]),
        ),
        "attached files",
    );
    outside(
        "a JavaScript name tree",
        &catalog_with(
            "Names",
            dict(&[("JavaScript", dict(&[("Names", Obj::Array(Vec::new()))]))]),
        ),
        "JavaScript",
    );
    outside(
        "an open action that runs a script",
        &catalog_with(
            "OpenAction",
            dict(&[("S", name("JavaScript")), ("JS", Obj::Str(b"1".to_vec()))]),
        ),
        "JavaScript",
    );
    outside(
        "a collection",
        &catalog_with("Collection", dict(&[])),
        "collection",
    );
    outside(
        "an unknown key",
        &catalog_with("Zork", Obj::Int(1)),
        "/Zork",
    );
    // A thumbnail of the page.
    let mut p = base();
    let th = add(
        &mut p,
        dict(&[
            ("Width", Obj::Int(1)),
            ("Height", Obj::Int(1)),
            ("ColorSpace", name("DeviceGray")),
            ("BitsPerComponent", Obj::Int(8)),
            ("Filter", name("FlateDecode")),
        ]),
        Some(flate(&[0])),
    );
    let page = page_of(&p);
    let mut pv = p.objs[&page].0.clone();
    set(&mut pv, "Thumb", Obj::Ref(th));
    p.objs.get_mut(&page).unwrap().0 = pv;
    outside("a thumbnail", &write(&p), "thumbnail");
}

#[test]
fn shadings_and_functions_with_data_streams_are_outside() {
    let mut p = base();
    let sh = add(
        &mut p,
        dict(&[
            ("ShadingType", Obj::Int(4)),
            ("ColorSpace", name("DeviceGray")),
            ("BitsPerCoordinate", Obj::Int(8)),
            ("BitsPerComponent", Obj::Int(8)),
            ("BitsPerFlag", Obj::Int(8)),
            (
                "Decode",
                Obj::Array(vec![
                    Obj::Int(0),
                    Obj::Int(1),
                    Obj::Int(0),
                    Obj::Int(1),
                    Obj::Int(0),
                    Obj::Int(1),
                ]),
            ),
            ("Filter", name("FlateDecode")),
        ]),
        Some(flate(&[0; 12])),
    );
    add_content(
        &mut p,
        b"q 300 600 10 10 re W n /Sh9 sh Q",
        &[("Shading", "Sh9", Obj::Ref(sh))],
    );
    outside("a mesh shading", &write(&p), "type 4");
    let mut p = base();
    let f = add(
        &mut p,
        dict(&[
            ("FunctionType", Obj::Int(0)),
            ("Domain", Obj::Array(vec![Obj::Int(0), Obj::Int(1)])),
            ("Range", Obj::Array(vec![Obj::Int(0), Obj::Int(1)])),
            ("Size", Obj::Array(vec![Obj::Int(2)])),
            ("BitsPerSample", Obj::Int(8)),
            ("Filter", name("FlateDecode")),
        ]),
        Some(flate(&[0, 255])),
    );
    let sh = dict(&[
        ("ShadingType", Obj::Int(2)),
        ("ColorSpace", name("DeviceGray")),
        (
            "Coords",
            Obj::Array(vec![Obj::Int(0), Obj::Int(0), Obj::Int(1), Obj::Int(0)]),
        ),
        ("Function", Obj::Ref(f)),
    ]);
    add_content(
        &mut p,
        b"q 300 600 10 10 re W n /Sh9 sh Q",
        &[("Shading", "Sh9", sh)],
    );
    outside("a sampled function", &write(&p), "type 0");
}

#[test]
fn another_file_inside_a_string_or_data_is_outside() {
    // A zip archive in a string of the Info dictionary.
    let mut p = base();
    let info = add(
        &mut p,
        dict(&[("Title", Obj::Str(b"PK\x03\x04 a zip archive".to_vec()))]),
        None,
    );
    set(&mut p.trailer, "Info", Obj::Ref(info));
    outside("a zip archive in a string", &write(&p), "zip archive");
    // zlib data in a string that the content shows.
    let mut p = base();
    let mut content = b"BT /FXF1 1 Tf 500 50 Td <".to_vec();
    for b in flate(b"Ola Nordmann, Ola Nordmann, Ola Nordmann") {
        content.extend(format!("{b:02X}").into_bytes());
    }
    content.extend(b"> Tj ET");
    add_content(&mut p, &content, &[]);
    outside("zlib data in content", &write(&p), "zlib data");
    // XMP with a thumbnail.
    let mut p = base();
    let xmp = add(
        &mut p,
        dict(&[("Type", name("Metadata")), ("Subtype", name("XML"))]),
        Some(b"<x:xmpmeta><xmp:Thumbnails>...</xmp:Thumbnails></x:xmpmeta>".to_vec()),
    );
    let root = match p.trailer.get("Root") {
        Some(Obj::Ref(n)) => *n,
        _ => unreachable!(),
    };
    let mut c = p.objs[&root].0.clone();
    set(&mut c, "Metadata", Obj::Ref(xmp));
    p.objs.get_mut(&root).unwrap().0 = c;
    outside("XMP with a thumbnail", &write(&p), "thumbnail");
}

#[test]
fn output_intents_with_an_icc_profile_and_xmp_anywhere_are_inside() {
    // PDF/A files keep their output intent through PDFium's rewrite.
    let mut p = base();
    let mut icc = vec![0u8; 132];
    icc[0..4].copy_from_slice(&132u32.to_be_bytes());
    icc[36..40].copy_from_slice(b"acsp");
    let profile = add(
        &mut p,
        dict(&[("N", Obj::Int(3)), ("Filter", name("FlateDecode"))]),
        Some(flate(&icc)),
    );
    let intent = dict(&[
        ("Type", name("OutputIntent")),
        ("S", name("GTS_PDFA1")),
        ("OutputConditionIdentifier", Obj::Str(b"sRGB".to_vec())),
        ("DestOutputProfile", Obj::Ref(profile)),
    ]);
    let root = match p.trailer.get("Root") {
        Some(Obj::Ref(n)) => *n,
        _ => unreachable!(),
    };
    let mut c = p.objs[&root].0.clone();
    set(&mut c, "OutputIntents", Obj::Array(vec![intent]));
    p.objs.get_mut(&root).unwrap().0 = c;
    let r = checked(&write(&p));
    assert_eq!(r.code, 0, "{}", r.out);
    // An ICC profile that is not one is outside.
    p.objs.get_mut(&profile).unwrap().1 = Some(flate(&[0u8; 132]));
    outside("not an ICC profile", &write(&p), "ICC profile");
}

// ---------------------------------------------------------------------------------------------
// Rulings after round 9: bilevel scans, /UserUnit, references to nothing.

/// The text redaction of the engine with a 1-bit gray picture of 80 x 80 samples over the page
/// at (60, 390)-(140, 470), which holds the region: `under(x, y)` gives the bit of each sample
/// whose square meets the region widened by 1 point, the others are a pattern.
fn bilevel(filter: Option<&str>, under: impl Fn(usize, usize) -> u8) -> Bytes {
    let n = 80usize;
    let row = n.div_ceil(8);
    let mut data = vec![0u8; row * n];
    for y in 0..n {
        for x in 0..n {
            // One point per sample; rows from the top (y = 470).
            let (px, py) = (60.0 + x as f64, 470.0 - y as f64);
            let meets = px + 1.0 > 71.0 && px < 123.0 && py > 399.0 && py - 1.0 < 451.0;
            let bit = if meets {
                under(x, y)
            } else {
                ((x / 3 + y / 5) % 2) as u8
            };
            if bit == 1 {
                data[y * row + x / 8] |= 0x80 >> (x % 8);
            }
        }
    }
    let mut p = base();
    let mut entries = vec![
        ("Type", name("XObject")),
        ("Subtype", name("Image")),
        ("Width", Obj::Int(n as i64)),
        ("Height", Obj::Int(n as i64)),
        ("ColorSpace", name("DeviceGray")),
        ("BitsPerComponent", Obj::Int(1)),
    ];
    let stored = match filter {
        Some(f) => {
            entries.push(("Filter", name(f)));
            if f == "FlateDecode" {
                flate(&data)
            } else {
                data
            }
        }
        None => data,
    };
    let im = add(&mut p, dict(&entries), Some(stored));
    add_content(
        &mut p,
        b"q 80 0 0 80 60 390 cm /Im9 Do Q",
        &[("XObject", "Im9", Obj::Ref(im))],
    );
    write(&p)
}

#[test]
fn a_bilevel_scan_is_inside_and_judged_by_its_samples() {
    // Redacted: every sample under the region is black (0), the fill. Clean, stored with Flate
    // and with no filter.
    for filter in [Some("FlateDecode"), None] {
        let r = run(&bilevel(filter, |_, _| 0), &["--region", REGION]);
        assert_eq!(r.code, 0, "{filter:?}\n{}", r.out);
    }
    // The picture is still under the region: a leak.
    let r = run(
        &bilevel(Some("FlateDecode"), |x, y| ((x + y) % 2) as u8),
        &["--region", REGION],
    );
    assert_eq!(r.code, 1, "{}", r.out);
    assert!(r.out.contains("not blank"), "{}", r.out);
    // A white region (1) where the fill is black: a leak too.
    let r = run(
        &bilevel(Some("FlateDecode"), |_, _| 1),
        &["--region", REGION],
    );
    assert_eq!(r.code, 1, "{}", r.out);
    // JBIG2 is not decoded, and its global data can share shapes between pages: outside.
    let r = run(
        &bilevel(Some("JBIG2Decode"), |_, _| 0),
        &["--region", REGION],
    );
    assert_eq!(r.code, 2, "{}", r.out);
    assert!(r.out.contains("JBIG2"), "{}", r.out);
}

/// The text redaction with this /UserUnit and /Rotate on its page, and this content added.
fn unit_page(unit: f64, rotate: i64, content: &[u8]) -> Bytes {
    let mut p = base();
    if !content.is_empty() {
        add_content(&mut p, content, &[]);
    }
    let page = page_of(&p);
    let mut pv = p.objs[&page].0.clone();
    set(&mut pv, "UserUnit", Obj::Real(unit));
    set(&mut pv, "Rotate", Obj::Int(rotate));
    p.objs.get_mut(&page).unwrap().0 = pv;
    write(&p)
}

#[test]
fn a_page_with_a_user_unit_is_checked_in_units_of_its_user_space() {
    // Invisible text inside the region, on top of the box: neither the render of the page nor a
    // viewer shows it; the x-ray render and the text positions must find it where the region is,
    // whatever the unit and the turn.
    let hidden = b"BT 3 Tr /FXF1 12 Tf 80 420 Td (Ola) Tj ET";
    for unit in [2.0, 0.5] {
        for rotate in [0, 90, 180, 270] {
            let r = run(&unit_page(unit, rotate, b""), &["--region", REGION]);
            assert_eq!(r.code, 0, "clean, unit {unit}, turned {rotate}\n{}", r.out);
            let r = run(&unit_page(unit, rotate, hidden), &["--region", REGION]);
            assert_eq!(r.code, 1, "leak, unit {unit}, turned {rotate}\n{}", r.out);
            assert!(
                r.out.contains("text inside a redaction region"),
                "{}",
                r.out
            );
        }
    }
    // A unit that is no positive number is outside.
    let mut p = base();
    let page = page_of(&p);
    let mut pv = p.objs[&page].0.clone();
    set(&mut pv, "UserUnit", Obj::Int(0));
    p.objs.get_mut(&page).unwrap().0 = pv;
    outside("/UserUnit 0", &write(&p), "/UserUnit");
}

/// The page drawn by Poppler at 72 dpi.
fn drawn(bytes: &[u8]) -> Vec<u8> {
    let dir = Dir::new();
    let f = dir.put("f.pdf", bytes);
    let out = dir.0.path().join("p");
    let s = std::process::Command::new("pdftoppm")
        .args(["-r", "72", "-f", "1", "-l", "1"])
        .arg(&f)
        .arg(&out)
        .status()
        .expect("pdftoppm runs");
    assert!(s.success());
    let file = std::fs::read_dir(dir.0.path())
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .find(|p| p.extension().is_some_and(|x| x == "ppm"))
        .unwrap();
    std::fs::read(file).unwrap()
}

#[test]
fn a_reference_to_nothing_is_null() {
    // An object number that the file does not have, below /Size: an object with that number is
    // added to the table as free by leaving a gap.
    let mut p = base();
    let gap = next(&p);
    let keep = gap + 1;
    // An object after the gap that the page uses, so that the number is inside the table.
    p.objs.insert(
        keep,
        (
            dict(&[("Type", name("ExtGState")), ("CA", Obj::Int(1))]),
            None,
        ),
    );
    let page = page_of(&p);
    let mut pv = p.objs[&page].0.clone();
    let mut res = pv.get("Resources").cloned().unwrap();
    let mut gs = res
        .get("ExtGState")
        .cloned()
        .unwrap_or(Obj::Dict(Vec::new()));
    set(&mut gs, "GSkeep", Obj::Ref(keep));
    set(&mut res, "ExtGState", gs);
    // The reference to nothing, in the resources, used by nothing.
    set(&mut res, "XObject", dict(&[("Im9", Obj::Ref(gap))]));
    set(&mut pv, "Resources", res);
    p.objs.get_mut(&page).unwrap().0 = pv;
    let with_null = write(&p);
    let r = checked(&with_null);
    assert_eq!(
        r.code, 0,
        "a reference to nothing in the resources\n{}",
        r.out
    );
    // The page draws what it drew without it.
    assert_eq!(drawn(&with_null), drawn(&engine().text));
    // Drawn as an XObject: what it draws is not known.
    let mut q = p.clone();
    add_content(&mut q, b"q /Im9 Do Q", &[]);
    let r = checked(&write(&q));
    assert_eq!(
        r.code, 2,
        "a reference to nothing drawn as a stream\n{}",
        r.out
    );
    // As a content stream of the page.
    let mut q = p.clone();
    let mut pv = q.objs[&page].0.clone();
    let contents = pv.get("Contents").cloned().unwrap();
    let list = match contents {
        Obj::Ref(a) if q.objs[&a].1.is_none() => match q.objs[&a].0.clone() {
            Obj::Array(mut items) => {
                items.push(Obj::Ref(gap));
                Obj::Array(items)
            }
            _ => unreachable!(),
        },
        c => Obj::Array(vec![c, Obj::Ref(gap)]),
    };
    set(&mut pv, "Contents", list);
    q.objs.get_mut(&page).unwrap().0 = pv;
    let r = checked(&write(&q));
    assert_eq!(r.code, 2, "a reference to nothing as content\n{}", r.out);
    assert!(
        r.out.contains("is not a stream") || r.out.contains("not in the file"),
        "{}",
        r.out
    );
}

// ---------------------------------------------------------------------------------------------
// Re-review 9: XObjects, fonts and graphics states (rules R5 to R7), keys named twice,
// generations, the leftover cross-reference stream, and the syntax of a file in a character map.

/// A form XObject far from the region, drawn by the page: these entries, and data that draws.
fn form_obj(p: &mut Parts, entries: &[(&str, Obj)]) -> u32 {
    let mut e = vec![
        ("Type", name("XObject")),
        ("Subtype", name("Form")),
        ("BBox", rect([0, 0, 50, 50])),
        ("Resources", dict(&[])),
        ("Filter", name("FlateDecode")),
    ];
    e.extend_from_slice(entries);
    add(p, dict(&e), Some(flate(b"0 g 0 0 10 10 re f")))
}

#[test]
fn xobjects_are_forms_or_images_only() {
    // The control: a form far from the region.
    let mut p = base();
    let f = form_obj(&mut p, &[]);
    add_content(
        &mut p,
        b"q 1 0 0 1 300 600 cm /Fm9 Do Q",
        &[("XObject", "Fm9", Obj::Ref(f))],
    );
    let r = checked(&write(&p));
    assert_eq!(r.code, 0, "{}", r.out);
    // A PostScript XObject.
    let mut p = base();
    let ps = add(
        &mut p,
        dict(&[
            ("Type", name("XObject")),
            ("Subtype", name("PS")),
            ("Filter", name("FlateDecode")),
        ]),
        Some(flate(b"%!PS (Ola Nordmann) show")),
    );
    add_content(&mut p, b"q /PS9 Do Q", &[("XObject", "PS9", Obj::Ref(ps))]);
    outside("a PostScript XObject", &write(&p), "subtype PS");
    // A reference XObject: a form that names a page of another file.
    let mut p = base();
    let f = form_obj(
        &mut p,
        &[(
            "Ref",
            dict(&[
                ("F", Obj::Str(b"other.pdf".to_vec())),
                ("Page", Obj::Int(0)),
            ]),
        )],
    );
    add_content(
        &mut p,
        b"q 1 0 0 1 300 600 cm /Fm9 Do Q",
        &[("XObject", "Fm9", Obj::Ref(f))],
    );
    outside("a reference XObject", &write(&p), "/Ref");
    // A form without a box.
    let mut p = base();
    let f = form_obj(&mut p, &[]);
    if let Obj::Dict(d) = &mut p.objs.get_mut(&f).unwrap().0 {
        d.retain(|(k, _)| k != "BBox");
    }
    add_content(
        &mut p,
        b"q 1 0 0 1 300 600 cm /Fm9 Do Q",
        &[("XObject", "Fm9", Obj::Ref(f))],
    );
    outside("a form without /BBox", &write(&p), "/BBox");
}

/// The text redaction with a font `/F9` that shows one letter far from the region.
fn with_font(font: Obj, extra: &[(Obj, Option<Vec<u8>>)]) -> Bytes {
    let mut p = base();
    // The extra objects are numbered from the next free number on, in order; the font names them
    // as `Ref(1000 + i)`, which is mapped here.
    let first = next(&p);
    for (i, (v, d)) in extra.iter().enumerate() {
        p.objs.insert(first + i as u32, (v.clone(), d.clone()));
    }
    fn renumber(o: &Obj, first: u32) -> Obj {
        match o {
            Obj::Ref(n) if *n >= 1000 => Obj::Ref(first + n - 1000),
            Obj::Array(a) => Obj::Array(a.iter().map(|x| renumber(x, first)).collect()),
            Obj::Dict(d) => Obj::Dict(
                d.iter()
                    .map(|(k, x)| (k.clone(), renumber(x, first)))
                    .collect(),
            ),
            other => other.clone(),
        }
    }
    for i in 0..extra.len() {
        let n = first + i as u32;
        let v = renumber(&p.objs[&n].0, first);
        p.objs.get_mut(&n).unwrap().0 = v;
    }
    let f = add(&mut p, renumber(&font, first), None);
    add_content(
        &mut p,
        b"BT /F9 12 Tf 300 600 Td (x) Tj ET",
        &[("Font", "F9", Obj::Ref(f))],
    );
    write(&p)
}

#[test]
fn fonts_are_of_the_known_kinds_with_programs_and_maps_of_their_kind() {
    let helv = || {
        vec![
            ("Type", name("Font")),
            ("Subtype", name("Type1")),
            ("BaseFont", name("Helvetica")),
            ("Encoding", name("WinAnsiEncoding")),
        ]
    };
    // The control: Helvetica far from the region.
    let r = checked(&with_font(dict(&helv()), &[]));
    assert_eq!(r.code, 0, "{}", r.out);
    // A font of a kind outside the profile.
    let mut d = helv();
    d[1] = ("Subtype", name("Type42"));
    outside(
        "a font of the kind Type42",
        &with_font(dict(&d), &[]),
        "Type42",
    );
    // A TrueType font whose program is not a TrueType program.
    let descriptor = dict(&[
        ("Type", name("FontDescriptor")),
        ("FontName", name("Zork")),
        ("Flags", Obj::Int(32)),
        ("FontBBox", rect([0, 0, 1000, 1000])),
        ("ItalicAngle", Obj::Int(0)),
        ("Ascent", Obj::Int(800)),
        ("Descent", Obj::Int(-200)),
        ("CapHeight", Obj::Int(700)),
        ("StemV", Obj::Int(80)),
        ("FontFile2", Obj::Ref(1001)),
    ]);
    let mut d = helv();
    d[1] = ("Subtype", name("TrueType"));
    d[2] = ("BaseFont", name("Zork"));
    d.push(("FontDescriptor", Obj::Ref(1000)));
    outside(
        "a font program that is no TrueType program",
        &with_font(
            dict(&d),
            &[
                (descriptor, None),
                (
                    dict(&[("Filter", name("FlateDecode"))]),
                    Some(flate(b"PK\x03\x04 not a font at all")),
                ),
            ],
        ),
        "does not start like a font program",
    );
    // A ToUnicode map that is no character map.
    let mut d = helv();
    d.push(("ToUnicode", Obj::Ref(1000)));
    outside(
        "a ToUnicode that is no character map",
        &with_font(
            dict(&d),
            &[(
                dict(&[("Filter", name("FlateDecode"))]),
                Some(flate(b"(Ola Nordmann) show")),
            )],
        ),
        "is not a character map",
    );
}

/// The text redaction with a graphics state `/GS9` that the content sets far from the region.
fn with_gstate(gs: Obj, extra: Vec<(Obj, Option<Vec<u8>>)>) -> Bytes {
    let mut p = base();
    let mut refs = Vec::new();
    for (v, d) in extra {
        refs.push(add(&mut p, v, d));
    }
    // `Ref(i)` names the i-th extra object.
    fn renumber(o: Obj, refs: &[u32]) -> Obj {
        match o {
            Obj::Ref(i) if (i as usize) < refs.len() => Obj::Ref(refs[i as usize]),
            Obj::Array(a) => Obj::Array(a.into_iter().map(|x| renumber(x, refs)).collect()),
            Obj::Dict(d) => Obj::Dict(d.into_iter().map(|(k, x)| (k, renumber(x, refs))).collect()),
            other => other,
        }
    }
    let gs = renumber(gs, &refs);
    add_content(
        &mut p,
        b"q /GS9 gs 0 g 300 600 10 10 re f Q",
        &[("ExtGState", "GS9", gs)],
    );
    write(&p)
}

#[test]
fn graphics_states_have_no_transfer_function_halftone_or_other_soft_mask() {
    // The control: an opacity.
    let r = checked(&with_gstate(
        dict(&[("Type", name("ExtGState")), ("CA", Obj::Real(0.5))]),
        Vec::new(),
    ));
    assert_eq!(r.code, 0, "{}", r.out);
    let function = || {
        dict(&[
            ("FunctionType", Obj::Int(2)),
            ("Domain", Obj::Array(vec![Obj::Int(0), Obj::Int(1)])),
            ("C0", Obj::Array(vec![Obj::Int(1)])),
            ("C1", Obj::Array(vec![Obj::Int(0)])),
            ("N", Obj::Int(1)),
        ])
    };
    outside(
        "a transfer function",
        &with_gstate(
            dict(&[("Type", name("ExtGState")), ("TR", function())]),
            Vec::new(),
        ),
        "transfer function",
    );
    outside(
        "a halftone",
        &with_gstate(
            dict(&[
                ("Type", name("ExtGState")),
                (
                    "HT",
                    dict(&[
                        ("Type", name("Halftone")),
                        ("HalftoneType", Obj::Int(1)),
                        ("Frequency", Obj::Int(60)),
                        ("Angle", Obj::Int(45)),
                        ("SpotFunction", name("Round")),
                    ]),
                ),
            ]),
            Vec::new(),
        ),
        "halftone",
    );
    outside(
        "a soft mask that is neither /None nor a mask",
        &with_gstate(
            dict(&[("Type", name("ExtGState")), ("SMask", Obj::Int(1))]),
            Vec::new(),
        ),
        "/SMask",
    );
    outside(
        "a soft mask without a group",
        &with_gstate(
            dict(&[
                ("Type", name("ExtGState")),
                (
                    "SMask",
                    dict(&[("Type", name("Mask")), ("S", name("Luminosity"))]),
                ),
            ]),
            Vec::new(),
        ),
        "no group /G",
    );
    outside(
        "a soft mask with a transfer function",
        &with_gstate(
            dict(&[
                ("Type", name("ExtGState")),
                (
                    "SMask",
                    dict(&[
                        ("Type", name("Mask")),
                        ("S", name("Luminosity")),
                        ("G", Obj::Ref(0)),
                        ("TR", function()),
                    ]),
                ),
            ]),
            vec![(
                dict(&[
                    ("Type", name("XObject")),
                    ("Subtype", name("Form")),
                    ("BBox", rect([0, 0, 612, 792])),
                    ("Resources", dict(&[])),
                    ("Group", dict(&[("S", name("Transparency"))])),
                ]),
                Some(b"1 g 0 0 612 792 re f".to_vec()),
            )],
        ),
        "transfer function",
    );
}

#[test]
fn a_key_named_twice_is_outside_and_read_as_the_viewers_read_it() {
    // A catalog with /PageMode twice: PDFium reads the last.
    let mut p = base();
    let root = match p.trailer.get("Root") {
        Some(Obj::Ref(n)) => *n,
        _ => unreachable!(),
    };
    if let Obj::Dict(d) = &mut p.objs.get_mut(&root).unwrap().0 {
        d.push(("PageMode".to_owned(), name("UseNone")));
        d.push(("PageMode".to_owned(), name("UseOutlines")));
    }
    let twice = write(&p);
    outside("a key twice", &twice, "/PageMode more than once");
    // Also when only the byte layers run: the profile is checked for every spec.
    let r = run(
        &twice,
        &[
            "--only",
            "raw,qdf,carve,decode,text",
            "--text",
            "Ola Nordmann",
        ],
    );
    assert_eq!(r.code, 2, "{}", r.out);
    // A font whose /Encoding is named twice: the decode layer reads the last one, as PDFium
    // does, and finds the name that it spells (a decoy first, the name last).
    let diff = |names: &[&str]| {
        let mut a = vec![Obj::Int(1)];
        a.extend(names.iter().map(|n| name(n)));
        dict(&[("Type", name("Encoding")), ("Differences", Obj::Array(a))])
    };
    let decoy = diff(&[
        "X", "y", "z", "space", "Q", "u", "u", "x", "k", "k", "w", "w",
    ]);
    let real = diff(&[
        "O", "l", "a", "space", "N", "o", "r", "d", "m", "a", "n", "n",
    ]);
    let font = Obj::Dict(vec![
        ("Type".to_owned(), name("Font")),
        ("Subtype".to_owned(), name("Type1")),
        ("BaseFont".to_owned(), name("Helvetica")),
        ("Encoding".to_owned(), decoy),
        ("Encoding".to_owned(), real),
    ]);
    let mut p = base();
    let f = add(&mut p, font, None);
    add_content(
        &mut p,
        b"BT /F9 12 Tf 300 600 Td <0102030405060708090A0B0C> Tj ET",
        &[("Font", "F9", Obj::Ref(f))],
    );
    let bytes = write(&p);
    for only in ["raw,qdf,carve,decode,text", "decode"] {
        let r = run(&bytes, &["--only", only, "--text", "Ola Nordmann"]);
        assert_eq!(r.code, 1, "{only}\n{}", r.out);
        assert!(r.out.contains("LEAK layer=decode"), "{only}\n{}", r.out);
        assert!(r.out.contains("/Encoding more than once"), "{}", r.out);
    }
}

#[test]
fn every_object_and_reference_has_generation_zero() {
    let good = write(&base());
    let text = String::from_utf8_lossy(&good).into_owned();
    // The font of the page as generation 1, its reference and its table entry too: a file
    // that every reader reads alike, but not one that PDFium writes.
    let p = base();
    let font = *p
        .objs
        .iter()
        .find(|(_, (v, _))| v.get("Type").and_then(Obj::name) == Some("Font"))
        .unwrap()
        .0;
    let at = text.find(&format!("\r\n{font} 0 obj")).unwrap() + 2;
    let gen1 = text
        .replacen(&format!("{font} 0 obj"), &format!("{font} 1 obj"), 1)
        .replace(&format!(" {font} 0 R"), &format!(" {font} 1 R"))
        .replacen(
            &format!("{at:010} 00000 n"),
            &format!("{at:010} 00001 n"),
            1,
        );
    assert_ne!(gen1, text);
    outside("generation 1", gen1.as_bytes(), "generation 1");
    // Only the references of generation 1 (to an object of generation 0).
    let s = text.replace(&format!(" {font} 0 R"), &format!(" {font} 1 R"));
    assert_ne!(s, text);
    outside("a reference of generation 1", s.as_bytes(), "generation 1");
}

#[test]
fn a_stream_that_nothing_uses_is_outside_also_a_cross_reference_stream() {
    let mut p = base();
    add(
        &mut p,
        dict(&[
            ("Type", name("XRef")),
            ("W", Obj::Array(vec![Obj::Int(1), Obj::Int(4), Obj::Int(4)])),
            ("Size", Obj::Int(2)),
            ("Index", Obj::Array(vec![Obj::Int(0), Obj::Int(2)])),
            ("Filter", name("FlateDecode")),
        ]),
        Some(flate(&[0u8; 18])),
    );
    outside(
        "a leftover cross-reference stream",
        &write(&p),
        "a cross-reference stream left from the file that was read",
    );
}

#[test]
fn a_character_map_holds_one_end_of_file_marker_at_its_end_and_no_other_file_syntax() {
    let map = |tail: &str| {
        let cmap = format!(
            "/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CMapName /X def 1 begincodespacerange <00> <FF> endcodespacerange 1 beginbfchar <78> <0078> endbfchar endcmap CMapName currentdict /CMap defineresource pop end end\n{tail}"
        );
        let d = vec![
            ("Type", name("Font")),
            ("Subtype", name("Type1")),
            ("BaseFont", name("Helvetica")),
            ("Encoding", name("WinAnsiEncoding")),
            ("ToUnicode", Obj::Ref(1000)),
        ];
        with_font(
            dict(&d),
            &[(
                dict(&[("Filter", name("FlateDecode"))]),
                Some(flate(cmap.as_bytes())),
            )],
        )
    };
    // As an embedded CMap file ends: inside.
    let r = checked(&map("%%EOF\n"));
    assert_eq!(r.code, 0, "{}", r.out);
    // %%EOF, then the syntax of objects and of a trailer: each one is found.
    let bad = map("%%EOF\n3 0 obj << /Type /Page >>\ntrailer << /Root 1 0 R >>\n");
    outside("an object header after %%EOF", &bad, "an object header");
    outside("a trailer after %%EOF", &bad, "a trailer");
    outside("%%EOF not at the end", &bad, "an end-of-file marker");
}
