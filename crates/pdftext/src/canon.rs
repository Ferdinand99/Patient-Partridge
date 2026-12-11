//! The canonical profile: the only files that can be clean.
//!
//! The tool judges what the redaction engine writes, in tests, in CI and on corpus runs. The engine
//! saves with PDFium's full rewrite (`FPDF_SaveAsCopy`, no flags), so its files have one shape:
//! one revision, a classic cross-reference table, every object once, no object that nothing uses,
//! every stream as long as its `/Length` says. A file outside that shape is not one the engine
//! made, and the tool does not try to understand it in full: it is "could not check" (exit status
//! 2), never clean. Exit status 0 needs a file inside the profile, on top of every other check.
//!
//! The profile is an allowlist. Every structure of the file must be on it; anything else is a
//! problem, also when it is harmless:
//!
//! - **The file.** A header, then objects one after the other with nothing but white space
//!   between them (no comment, no stray byte), then one classic cross-reference table, one
//!   trailer (`/Size`, `/Root`, `/Info`, `/ID` and nothing else), one `startxref` that points at
//!   the table, one `%%EOF`, and nothing after it but white space. Every object number once, at
//!   the offset that the table gives, with generation 0, and every reference with generation 0;
//!   no object that nothing refers to (also not the cross-reference stream of an input, which
//!   PDFium keeps: the engine must not write it). Every dictionary names each key once (readers
//!   differ on which of two they take). Outside strings, no comment and no control byte inside an
//!   object.
//! - **Streams.** `/Length` is a direct integer of the stream's own dictionary, read with the
//!   parser of objects, and `endstream` follows that many bytes. The scans of the other layers
//!   (which find streams and objects by their keywords) must find exactly these streams and
//!   objects, with the same filters. Filters: none or Flate (with or without a PNG or TIFF
//!   predictor), and DCT for images. Flate data must end where the stream ends.
//! - **Structure.** Every stream has a role that the walk from the trailer gives it (content,
//!   forms, images, fonts and their programs and maps, functions, metadata), and the dictionaries
//!   that the walk enters (the catalog, the page tree, pages, resources, graphics states,
//!   patterns, shadings of types 1 to 3, functions of types 2 and 3, colour spaces, annotations
//!   of the common types, form fields, actions) are checked against the list of keys of their
//!   role. Dictionaries that the walk does not enter (document data: the Info dictionary, the
//!   outline, the structure tree, destinations, page labels, viewer preferences, optional
//!   content, marked-content properties) are not checked against a list of keys; they may hold no
//!   stream, and the needle layers read their strings and names. Attachments, related
//!   files, 3D, rich media, collections, JavaScript, XFA, thumbnails, private data of
//!   applications, encryption, alternate images: none.
//! - **Content.** Every content stream (pages, forms, appearances, patterns, Type 3 glyphs) holds
//!   operators of the specification only (no `BX`/`EX` section), with the operands it gives, and
//!   every resource that it names is in the resources that it is drawn with. A form, pattern,
//!   appearance or Type 3 font that names a resource has `/Resources` of its own: a form without
//!   them takes the resources of whoever draws it, and one operator could draw another object in
//!   each place.
//! - **Images.** 8 bits per component in `DeviceGray`, `DeviceRGB`, an ICC profile of 1 or 3
//!   components, or the ramp of grays that PDFium writes for a gray image
//!   (`[/Indexed /DeviceRGB 255 ...]` with entry `i` the gray `i`), a 1-bit gray image (a bilevel
//!   scan) with no filter or Flate, or a stencil mask of 1 bit;
//!   no `/Decode`, no colour key mask, a soft mask that is itself such a gray image. The data is
//!   exactly as long as the image (no bytes after the samples), and a JPEG holds the segments of
//!   the image only (no EXIF, ICC or other application segment, which can carry a thumbnail of the
//!   picture, and nothing after its end).
//! - **Data.** No decoded stream and no string holds another file: a PDF, a zip archive, gzip or
//!   zlib data (tried, not guessed), 7-Zip, RAR or xz; and none holds the syntax of a file
//!   (`N G obj`, `endobj`, `stream`, `endstream`, a cross-reference table, a trailer,
//!   `startxref`, `%%EOF`; only one `%%EOF` at the very end of a character map). XMP holds no
//!   thumbnail.
//!
//! The profile says nothing about what is drawn: the regions and the needles are checked as
//! before. It only takes away the structures that those checks would have to understand in full
//! to say "clean".

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::Range;

use crate::carve;
use crate::content::{for_each_op, Operand};
use crate::pdfobj::{self, Doc, Obj};
use crate::shapes;

/// The most problems that are listed; the rest are counted.
const MAX_LISTED: usize = 12;

/// The most bytes a stream may decode to for the profile.
const MAX_DECODED: usize = 256 * 1024 * 1024;

/// The most JPEG samples the profile decodes for one file, all images together (one image is
/// held to its own size, at most 200 M samples, by the rules of images).
pub const MAX_JPEG_SAMPLES: usize = 1 << 30;

/// Keys that are outside the profile wherever they are, and what they are.
const BANNED: [(&str, &str); 22] = [
    ("EmbeddedFiles", "attached files"),
    ("EF", "an attached file"),
    ("AF", "associated files"),
    ("RF", "a related file"),
    ("3DD", "3D content"),
    ("3DA", "3D content"),
    ("RichMediaContent", "rich media"),
    ("RichMediaSettings", "rich media"),
    ("Collection", "a portable collection"),
    ("JavaScript", "JavaScript"),
    ("JS", "JavaScript"),
    ("XFA", "an XFA form"),
    ("PieceInfo", "private data of an application"),
    ("Thumb", "a thumbnail picture of the page"),
    ("OPI", "an alternate image (OPI)"),
    ("Alternates", "alternate images"),
    ("Encrypt", "encryption"),
    ("Perms", "permissions"),
    ("Legal", "a legal attestation"),
    ("DSS", "a document security store"),
    ("SeparationInfo", "separation data"),
    ("SpiderInfo", "web capture data"),
];

/// Actions that are outside the profile wherever they are.
const BANNED_ACTIONS: [&str; 9] = [
    "JavaScript",
    "GoToE",
    "Launch",
    "Rendition",
    "Movie",
    "Sound",
    "ImportData",
    "GoTo3DView",
    "RichMediaExecute",
];

/// One object of the file as the profile reads it.
struct Object {
    /// Offset of `N G obj`.
    start: usize,
    gen: u32,
    value: Obj,
    body: Option<Range<usize>>,
}

/// The ways in which `buf` is outside the canonical profile, one message each (at most
/// [`MAX_LISTED`] and a count of the rest). Empty when the file is inside.
pub fn problems(buf: &[u8]) -> Vec<String> {
    problems_within(buf, MAX_JPEG_SAMPLES)
}

/// [`problems`], with `jpeg_budget` JPEG samples to decode for the whole file.
fn problems_within(buf: &[u8], jpeg_budget: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut problems: Vec<String> = Vec::new();
    let mut lints: Vec<String> = Vec::new();
    let read = read_file(buf, &mut lints);
    problems.append(&mut lints);
    match read {
        Err(why) => problems.push(why),
        Ok((objects, trailer, xref_at)) => {
            let doc = Doc::scan(buf);
            let places = value_places(&objects, &doc);
            let mut c = Checker {
                buf,
                objects: &objects,
                doc: &doc,
                roles: BTreeMap::new(),
                places,
                entered: HashSet::new(),
                seen: HashSet::new(),
                problems: Vec::new(),
                jpeg_left: jpeg_budget,
            };
            c.scans_agree(xref_at);
            c.trailer(&trailer);
            c.banned();
            c.shaped_objects();
            c.positioned(&trailer);
            c.orphans(&trailer);
            c.closed_world(&trailer);
            c.strings();
            problems.extend(c.problems);
        }
    }
    let total = problems.len();
    for p in problems.iter().take(MAX_LISTED) {
        out.push(format!(
            "canonical profile: {p}; the file is not in the shape that the redaction engine writes, so the check cannot vouch for it"
        ));
    }
    if total > MAX_LISTED {
        out.push(format!(
            "canonical profile: {} more way(s) in which the file is outside the profile",
            total - MAX_LISTED
        ));
    }
    out
}

/// Whether a colour space is `[/Indexed /DeviceRGB 255 lookup]` whose entry `i` is the gray
/// `(i, i, i)`: the samples are then gray values, as in `DeviceGray`.
pub fn is_gray_ramp(doc: &Doc, cs: &Obj) -> bool {
    let Some(a) = cs.array() else {
        return false;
    };
    let [kind, base, hival, lookup] = a else {
        return false;
    };
    if !matches!(doc.resolve(kind).name(), Some("Indexed" | "I"))
        || !matches!(doc.resolve(base).name(), Some("DeviceRGB" | "RGB"))
        || doc.resolve(hival).int() != Some(255)
    {
        return false;
    }
    let table: Vec<u8> = match lookup {
        Obj::Str(s) => s.clone(),
        Obj::Ref(n) => match doc.latest(*n) {
            Some(e) if e.stream.is_some() => match doc.stream_data(e) {
                Some(d) if d.problem.is_none() && d.stopped_at.is_none() => d.data,
                _ => return false,
            },
            Some(e) => match &e.value {
                Obj::Str(s) => s.clone(),
                _ => return false,
            },
            None => return false,
        },
        _ => return false,
    };
    table.len() == 768
        && table
            .chunks(3)
            .enumerate()
            .all(|(i, c)| c.iter().all(|v| usize::from(*v) == i))
}

/// The value of an inheritable attribute of the page `page` (from it up its `/Parent`s, at most 40
/// of them), references followed.
fn inherited<'d>(doc: &'d Doc, page: &'d pdfobj::Entry, key: &str) -> &'d Obj {
    let mut cur = &page.value;
    for _ in 0..40 {
        if let Some(v) = cur.get(key) {
            return doc.resolve(v);
        }
        match cur.get("Parent") {
            Some(p) => cur = doc.resolve(p),
            None => break,
        }
    }
    &pdfobj::NULL
}

/// The box of the page `page` as a reader shows it, in its default user space (`[x0, y0, x1, y1]`
/// in order): its crop box within its media box, or the media box when it has no crop box of four
/// numbers. `None` when the page has no media box of four finite numbers with an area, or a crop
/// box of four numbers that does not meet it: readers show such a page each in a way of their own
/// (PDFium a US Letter page for a media box that is missing or empty, and an empty one for a crop
/// box apart from it), so a region on it has no one place. The redaction refuses such a page, and
/// the self-check and the verifier cannot check a region on it; all three read the box here.
pub fn page_box(doc: &Doc, page: &pdfobj::Entry) -> Option<[f64; 4]> {
    let ordered = |b: Vec<f64>| {
        [
            b[0].min(b[2]),
            b[1].min(b[3]),
            b[0].max(b[2]),
            b[1].max(b[3]),
        ]
    };
    let media = ordered(exact_numbers(inherited(doc, page, "MediaBox"), doc, 4)?);
    if !(media[0] < media[2] && media[1] < media[3]) {
        return None;
    }
    let Some(crop) = exact_numbers(inherited(doc, page, "CropBox"), doc, 4).map(ordered) else {
        return Some(media);
    };
    let cut = [
        crop[0].max(media[0]),
        crop[1].max(media[1]),
        crop[2].min(media[2]),
        crop[3].min(media[3]),
    ];
    (cut[0] < cut[2] && cut[1] < cut[3]).then_some(cut)
}

/// The numbers of an array of exactly `n` entries that are all finite numbers (references
/// followed), or `None`.
pub fn exact_numbers(o: &Obj, doc: &Doc, n: usize) -> Option<Vec<f64>> {
    let a = doc.resolve(o).array()?;
    if a.len() != n {
        return None;
    }
    a.iter()
        .map(|x| doc.resolve(x).num().filter(|v| v.is_finite()))
        .collect()
}

// ---------------------------------------------------------------------------------------------
// The file: header, objects, cross-reference table, trailer.

/// White space between tokens of the file: space, carriage return, line feed.
fn skip_ws(buf: &[u8], mut i: usize) -> usize {
    while i < buf.len() && matches!(buf[i], b' ' | b'\r' | b'\n') {
        i += 1;
    }
    i
}

/// One end of line at `i`: the offset after it.
fn eol(buf: &[u8], i: usize) -> Option<usize> {
    match (buf.get(i), buf.get(i + 1)) {
        (Some(b'\r'), Some(b'\n')) => Some(i + 2),
        (Some(b'\r' | b'\n'), _) => Some(i + 1),
        _ => None,
    }
}

/// Digits at `i` (at most 10): the value and the offset after them.
fn uint(buf: &[u8], i: usize) -> Option<(u64, usize)> {
    let mut j = i;
    while j < buf.len() && buf[j].is_ascii_digit() && j - i < 11 {
        j += 1;
    }
    if j == i || j - i > 10 {
        return None;
    }
    let v = std::str::from_utf8(&buf[i..j]).ok()?.parse().ok()?;
    Some((v, j))
}

/// Whether the syntax of an object, outside its strings, has only the bytes that a writer of the
/// profile writes: no comment, no control byte other than the ends of lines.
fn plain_syntax(bytes: &[u8]) -> Result<(), String> {
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'(' => {
                let (_, end, _) =
                    crate::strings::parse_literal(bytes, i).ok_or("a string that does not end")?;
                i = end;
            }
            b'<' if bytes.get(i + 1) != Some(&b'<') => {
                let (_, end) =
                    crate::strings::parse_hex(bytes, i).ok_or("a hex string that does not end")?;
                i = end;
            }
            b'<' => i += 2,
            b'%' => return Err("a comment".to_owned()),
            b'\r' | b'\n' | b' ' => i += 1,
            c if !(0x20..0x7f).contains(&c) => {
                return Err(format!("the byte 0x{c:02X} outside a string"))
            }
            _ => i += 1,
        }
    }
    Ok(())
}

/// The problems of what the parser met in one object (see [`pdfobj::Lint`]).
fn lint_problems(at: &str, lint: &pdfobj::Lint, out: &mut Vec<String>) {
    if !lint.dup_keys.is_empty() {
        let mut keys: Vec<&str> = lint.dup_keys.iter().map(String::as_str).collect();
        keys.dedup();
        out.push(format!(
            "{at} has a dictionary that names the key /{} more than once (PDFium and qpdf read the last, Poppler the first in a large dictionary, so the readers would see other values; PDFium writes every key once)",
            keys.join(", /")
        ));
    }
    if let Some((n, g)) = lint.ref_gens.first() {
        out.push(format!(
            "{at} refers to object {n} with the generation {g}, and PDFium writes 0 for every reference (qpdf and Poppler take a reference whose generation is not the object's for null, PDFium ignores it)"
        ));
    }
    if let Some(name) = lint.bad_escapes.first() {
        out.push(format!(
            "{at} has the name /{name} with a # that is not followed by two hex digits (PDFium reads the two characters after it whatever they are, qpdf and Poppler keep the bytes, so the readers would see other names; PDFium writes every escape with two hex digits)"
        ));
    }
}

/// Reads the file in the order it is written. Returns the objects, the trailer and the offset of
/// the cross-reference table. What the parser met that PDFium never writes (keys named twice,
/// generations other than 0) goes to `lints`.
fn read_file(
    buf: &[u8],
    lints: &mut Vec<String>,
) -> Result<(BTreeMap<u32, Object>, Obj, usize), String> {
    // `%PDF-1.7` and an end of line, and a comment line of high bytes.
    let version_ok = buf.len() > 8
        && buf.starts_with(b"%PDF-")
        && matches!(
            &buf[5..8],
            b"1.0" | b"1.1" | b"1.2" | b"1.3" | b"1.4" | b"1.5" | b"1.6" | b"1.7" | b"2.0"
        );
    let mut i = eol(buf, 8)
        .filter(|_| version_ok)
        .ok_or("the file does not start with a header %PDF-1.x or %PDF-2.0 and an end of line")?;
    if buf.get(i) == Some(&b'%') {
        let mut j = i + 1;
        while j < buf.len() && buf[j] >= 0x80 {
            j += 1;
        }
        i = eol(buf, j)
            .filter(|_| j - i > 4)
            .ok_or("the line after the header is a comment that is not a line of high bytes")?;
    }
    let mut objects: BTreeMap<u32, Object> = BTreeMap::new();
    loop {
        i = skip_ws(buf, i);
        if buf[i..].starts_with(b"xref") {
            break;
        }
        let at = i;
        let bad = |what: &str| format!("at byte {at}: {what}");
        let (num, j) = uint(buf, i).ok_or_else(|| {
            bad("something that is neither an object nor the cross-reference table")
        })?;
        let (gen, j) = match buf.get(j) {
            Some(b' ') => {
                uint(buf, j + 1).ok_or_else(|| bad("an object header that is not N G obj"))?
            }
            _ => return Err(bad("an object header that is not N G obj")),
        };
        if buf.get(j..j + 4) != Some(b" obj") {
            return Err(bad("an object header that is not N G obj"));
        }
        let num = u32::try_from(num).map_err(|_| bad("an object number that is too large"))?;
        let gen = u32::try_from(gen).map_err(|_| bad("a generation that is too large"))?;
        // PDFium's full rewrite numbers every object with generation 0, and refers to it so.
        // qpdf and Poppler take a reference whose generation is not the object's for null, and
        // PDFium ignores the generation: the readers would see other objects.
        if gen != 0 {
            lints.push(format!(
                "object {num} has the generation {gen}, and PDFium writes 0 for every object (readers differ on a reference whose generation is not the object's)"
            ));
        }
        let vstart = j + 4;
        let (value, vend, lint) = pdfobj::parse_lint(buf, vstart)
            .ok_or_else(|| bad(&format!("object {num} cannot be read")))?;
        lint_problems(&format!("object {num}"), &lint, lints);
        plain_syntax(&buf[vstart..vend]).map_err(|why| bad(&format!("object {num} has {why}")))?;
        let mut k = skip_ws(buf, vend);
        let mut body = None;
        if buf[k..].starts_with(b"stream") {
            if !value.is_dict() {
                return Err(bad(&format!(
                    "object {num} is a stream without a dictionary"
                )));
            }
            let s = eol(buf, k + 6)
                .filter(|e| buf[k + 6] == b'\n' || *e == k + 8)
                .ok_or_else(|| {
                    bad(&format!(
                        "the stream of object {num} has no end of line after the keyword stream"
                    ))
                })?;
            let len = match value.get("Length") {
                Some(Obj::Int(n)) if *n >= 0 => *n as usize,
                Some(Obj::Ref(_)) => {
                    return Err(bad(&format!(
                    "the /Length of the stream of object {num} is a reference, not a direct number"
                )))
                }
                _ => {
                    return Err(bad(&format!(
                        "the stream of object {num} has no /Length that is a number"
                    )))
                }
            };
            let end = s
                .checked_add(len)
                .filter(|e| *e <= buf.len())
                .ok_or_else(|| {
                    bad(&format!(
                        "the stream of object {num} runs past the end of the file"
                    ))
                })?;
            let after = eol(buf, end).unwrap_or(end);
            if !buf[after..].starts_with(b"endstream") {
                return Err(bad(&format!(
                    "the stream of object {num} does not end at endstream where its /Length says"
                )));
            }
            body = Some(s..end);
            k = skip_ws(buf, after + 9);
        }
        if !buf[k..].starts_with(b"endobj")
            || !buf
                .get(k + 6)
                .is_none_or(|c| matches!(c, b' ' | b'\r' | b'\n'))
        {
            return Err(bad(&format!("object {num} does not end with endobj")));
        }
        if objects.contains_key(&num) {
            return Err(bad(&format!(
                "object {num} is in the file twice (a reader that rebuilds the cross-reference table takes another one than the table names)"
            )));
        }
        objects.insert(
            num,
            Object {
                start: at,
                gen,
                value,
                body,
            },
        );
        i = k + 6;
    }
    let xref_at = i;
    // The table: `xref`, then sections `first count` with entries of 20 bytes.
    let mut i =
        eol(buf, xref_at + 4).ok_or("the keyword xref is not followed by an end of line")?;
    let mut listed: BTreeMap<u32, (u64, u32, bool)> = BTreeMap::new();
    loop {
        if buf[i..].starts_with(b"trailer") {
            break;
        }
        let bad = || format!("the cross-reference table is not well formed at byte {i}");
        let (first, j) = uint(buf, i).ok_or_else(bad)?;
        let (count, j) = match buf.get(j) {
            Some(b' ') => uint(buf, j + 1).ok_or_else(bad)?,
            _ => return Err(bad()),
        };
        let mut j = eol(buf, j).ok_or_else(bad)?;
        for k in 0..count {
            let e = buf.get(j..j + 20).ok_or_else(bad)?;
            let (off, a) = uint(e, 0).filter(|(_, a)| *a == 10).ok_or_else(bad)?;
            let (g, b) = uint(e, a + 1)
                .filter(|(_, b)| *b == 16 && e[10] == b' ')
                .ok_or_else(bad)?;
            if e[b] != b' ' || !matches!(&e[18..20], b" \r" | b" \n" | b"\r\n") {
                return Err(bad());
            }
            let used = match e[17] {
                b'n' => true,
                b'f' => false,
                _ => return Err(bad()),
            };
            let num = u32::try_from(first + k).map_err(|_| bad())?;
            if listed
                .insert(num, (off, u32::try_from(g).map_err(|_| bad())?, used))
                .is_some()
            {
                return Err(format!(
                    "the cross-reference table lists object {num} more than once"
                ));
            }
            j += 20;
        }
        i = j;
    }
    // Generation 0 for every object in use (an object whose header says otherwise is said above).
    if let Some((num, (_, g, _))) = listed.iter().find(|(_, (_, g, used))| *used && *g != 0) {
        lints.push(format!(
            "the cross-reference table gives object {num} the generation {g}, and PDFium writes 0"
        ));
    }
    match listed.get(&0) {
        Some((0, 65535, false)) => {}
        _ => {
            return Err("the cross-reference table does not start with the free entry 0".to_owned())
        }
    }
    for (num, o) in &objects {
        match listed.get(num) {
            Some((off, g, true)) if *off as usize == o.start && *g == o.gen => {}
            _ => {
                return Err(format!(
                    "object {num} is not in the cross-reference table at the offset where it is"
                ))
            }
        }
    }
    if let Some((num, _)) = listed
        .iter()
        .find(|(n, (_, _, used))| *used && !objects.contains_key(n))
    {
        return Err(format!(
            "the cross-reference table names object {num}, which is not in the file"
        ));
    }
    // The trailer.
    let (trailer, end, lint) = pdfobj::parse_lint(buf, i + 7)
        .filter(|(t, _, _)| t.is_dict())
        .ok_or("the trailer cannot be read")?;
    lint_problems("the trailer", &lint, lints);
    plain_syntax(&buf[i + 7..end]).map_err(|why| format!("the trailer has {why}"))?;
    for (k, _) in trailer.entries() {
        if !matches!(k.as_str(), "Size" | "Root" | "Info" | "ID") {
            let what = BANNED.iter().find(|(b, _)| b == k).map_or_else(
                || "a key of another kind of file".to_owned(),
                |(_, w)| (*w).to_owned(),
            );
            return Err(format!(
                "the trailer has the key /{k} ({what}), and the profile has /Size, /Root, /Info and /ID only (an incremental update has /Prev, a hybrid file /XRefStm)"
            ));
        }
    }
    let size = trailer.get("Size").and_then(Obj::int).unwrap_or(-1);
    if objects.keys().any(|n| i64::from(*n) >= size) || listed.keys().any(|n| i64::from(*n) >= size)
    {
        return Err("the trailer's /Size does not cover every object".to_owned());
    }
    let mut k = skip_ws(buf, end);
    if !buf[k..].starts_with(b"startxref") {
        return Err("the trailer is not followed by startxref".to_owned());
    }
    k = eol(buf, k + 9).ok_or("startxref is not followed by an end of line")?;
    let (at, k) = uint(buf, k).ok_or("startxref has no offset")?;
    if at as usize != xref_at {
        return Err(format!(
            "startxref points at byte {at}, and the cross-reference table is at byte {xref_at}"
        ));
    }
    let k = eol(buf, k).ok_or("the offset of startxref is not followed by an end of line")?;
    if !buf[k..].starts_with(b"%%EOF") {
        return Err("the file does not end with %%EOF after startxref".to_owned());
    }
    if !buf[k + 5..]
        .iter()
        .all(|b| matches!(b, b'\r' | b'\n' | b' '))
    {
        return Err(format!(
            "{} byte(s) follow %%EOF, and the profile allows only an end of line there",
            buf.len() - k - 5
        ));
    }
    Ok((objects, trailer, xref_at))
}

// ---------------------------------------------------------------------------------------------
// Decoding.

/// Inflates zlib data that must end where the data ends (an end of line after it is allowed).
fn inflate_exact(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut d = flate2::Decompress::new(true);
    let mut out: Vec<u8> = Vec::with_capacity(data.len().saturating_mul(3).min(1 << 20));
    loop {
        if out.len() == out.capacity() {
            out.reserve(out.capacity().max(64 * 1024));
        }
        let (in_before, out_before) = (d.total_in(), d.total_out());
        let input = &data[d.total_in() as usize..];
        let status = d
            .decompress_vec(input, &mut out, flate2::FlushDecompress::None)
            .map_err(|e| format!("its Flate data is damaged ({e})"))?;
        if status == flate2::Status::StreamEnd {
            break;
        }
        if out.len() > MAX_DECODED {
            return Err(format!(
                "it decodes to more than {} MB",
                MAX_DECODED / (1024 * 1024)
            ));
        }
        if d.total_in() == in_before && d.total_out() == out_before && out.len() < out.capacity() {
            return Err("its Flate data ends before the end of the compressed stream".to_owned());
        }
    }
    let rest = &data[d.total_in() as usize..];
    if rest.len() > 2 || !rest.iter().all(|b| matches!(b, b'\r' | b'\n')) {
        return Err(format!(
            "{} byte(s) follow the end of its Flate data inside the stream, which no reader decodes",
            rest.len()
        ));
    }
    Ok(out)
}

/// The predictor of a `/DecodeParms` dictionary, checked.
fn predictor(doc: &Doc, parms: &Obj) -> Result<Option<carve::Params>, String> {
    let parms = doc.resolve(parms);
    if matches!(parms, Obj::Null) {
        return Ok(None);
    }
    if !parms.is_dict() {
        return Err("its /DecodeParms is not a dictionary".to_owned());
    }
    for (k, _) in parms.entries() {
        if !matches!(
            k.as_str(),
            "Predictor" | "Colors" | "BitsPerComponent" | "Columns"
        ) {
            return Err(format!("its /DecodeParms has the key /{k}"));
        }
    }
    let int = |k: &str, d: i64| doc.dget(parms, k).int().unwrap_or(d);
    let p = carve::Params {
        predictor: int("Predictor", 1),
        colors: usize::try_from(int("Colors", 1)).unwrap_or(0),
        bits: usize::try_from(int("BitsPerComponent", 8)).unwrap_or(0),
        columns: usize::try_from(int("Columns", 1)).unwrap_or(0),
        early_change: true,
    };
    if !(1..=32).contains(&p.colors) || p.bits != 8 || !(1..=1 << 20).contains(&p.columns) {
        return Err(
            "its predictor has parameters outside the profile (8 bits per component)".to_owned(),
        );
    }
    match p.predictor {
        1 => Ok(None),
        2 | 10..=15 => Ok(Some(p)),
        other => Err(format!(
            "its predictor {other} is not one of the specification"
        )),
    }
}

/// What the filters of a stream are, for the profile.
enum Coding {
    Plain,
    Flate(Option<carve::Params>),
    Dct,
}

fn coding(doc: &Doc, dict: &Obj, allow_dct: bool) -> Result<Coding, String> {
    let filters: Vec<String> = match dict.get("Filter").map(|f| doc.resolve(f)) {
        None => Vec::new(),
        Some(Obj::Name(n)) => vec![n.clone()],
        Some(Obj::Array(a)) => a
            .iter()
            .map(|x| doc.resolve(x).name().map(str::to_owned))
            .collect::<Option<Vec<_>>>()
            .ok_or("its /Filter is not a list of names")?,
        Some(_) => return Err("its /Filter is not a name".to_owned()),
    };
    let parms = match dict.get("DecodeParms").map(|p| doc.resolve(p)) {
        Some(Obj::Array(a)) if a.len() == 1 => a[0].clone(),
        Some(Obj::Array(_)) => return Err("its /DecodeParms is not one dictionary".to_owned()),
        Some(p) => p.clone(),
        None => Obj::Null,
    };
    match filters.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => {
            if !matches!(parms, Obj::Null) {
                return Err("it has /DecodeParms and no filter".to_owned());
            }
            Ok(Coding::Plain)
        }
        ["FlateDecode"] => Ok(Coding::Flate(predictor(doc, &parms)?)),
        ["DCTDecode"] if allow_dct => {
            if let Obj::Dict(d) = &parms {
                if d.iter().any(|(k, _)| k != "ColorTransform") {
                    return Err("its DCT parameters have keys other than /ColorTransform".to_owned());
                }
            }
            Ok(Coding::Dct)
        }
        _ => Err(format!(
            "its filters {} are outside the profile (none, FlateDecode, and DCTDecode for an image)",
            if filters.is_empty() { "-".to_owned() } else { filters.join(" ") }
        )),
    }
}

/// Whether the body of an APP2 segment is a part of an ICC profile: `ICC_PROFILE`, its number
/// and the count of parts, and (in the first part) the header of a profile: its size, and the
/// signature `acsp` at byte 36. A profile is kept for the colours it gives; its text tags (a
/// description, a copyright) name the profile, as an embedded profile of an image does.
pub fn icc_chunk(body: &[u8]) -> bool {
    let Some(rest) = body.strip_prefix(b"ICC_PROFILE\0") else {
        return false;
    };
    let [seq, count, data @ ..] = rest else {
        return false;
    };
    if *seq == 0 || seq > count {
        return false;
    }
    if *seq > 1 {
        return !data.is_empty();
    }
    data.len() >= 128
        && &data[36..40] == b"acsp"
        && u32::from_be_bytes([data[0], data[1], data[2], data[3]]) >= 128
}

/// The JPEG segments of the image only: no application segment other than the bare JFIF header
/// (no thumbnail: its size is 0 by 0 and nothing follows it), Adobe's header of 12 bytes and an ICC
/// profile (`ICC_PROFILE`), no comment, nothing after the end.
fn jpeg_segments(d: &[u8]) -> Result<(), String> {
    if !d.starts_with(&[0xFF, 0xD8]) {
        return Err("its JPEG data does not start with a start-of-image marker".to_owned());
    }
    let mut i = 2;
    loop {
        if d.get(i) != Some(&0xFF) {
            return Err(format!("its JPEG data has no marker at byte {i}"));
        }
        while d.get(i) == Some(&0xFF) {
            i += 1;
        }
        let m = *d
            .get(i)
            .ok_or("its JPEG data ends without an end-of-image marker")?;
        i += 1;
        match m {
            0xD9 => {
                return if d[i..].is_empty() {
                    Ok(())
                } else {
                    Err(format!(
                        "{} byte(s) follow the end of its JPEG data",
                        d.len() - i
                    ))
                };
            }
            0xD0..=0xD7 => continue,
            0xC0 | 0xC1 | 0xC2 | 0xC4 | 0xDB | 0xDD | 0xE0 | 0xE2 | 0xEE | 0xDA => {
                let len = usize::from(*d.get(i).ok_or("its JPEG data ends in a segment")?) << 8
                    | usize::from(*d.get(i + 1).ok_or("its JPEG data ends in a segment")?);
                if len < 2 || i + len > d.len() {
                    return Err("its JPEG data has a segment that runs past its end".to_owned());
                }
                if m == 0xE0 && !d[i + 2..].starts_with(b"JFIF\0") {
                    return Err("its JPEG data has an APP0 segment that is not JFIF".to_owned());
                }
                // A JFIF header of 14 bytes whose thumbnail is 0 by 0: a thumbnail (or anything
                // after the header) can show the picture as it was.
                if m == 0xE0 && (len != 16 || d[i + 14] != 0 || d[i + 15] != 0) {
                    return Err(
                        "its JPEG data has a JFIF header with a thumbnail or more data".to_owned(),
                    );
                }
                if m == 0xEE && (!d[i + 2..].starts_with(b"Adobe") || len != 14) {
                    return Err(
                        "its JPEG data has an APP14 segment that is not Adobe's header alone"
                            .to_owned(),
                    );
                }
                if m == 0xE2 && !icc_chunk(&d[i + 2..i + len]) {
                    return Err(
                        "its JPEG data has an APP2 segment that is not an ICC profile".to_owned(),
                    );
                }
                i += len;
                if m == 0xDA {
                    // The entropy-coded data runs to the next marker that is not a stuffed byte or
                    // a restart.
                    while i + 1 < d.len() {
                        if d[i] == 0xFF && d[i + 1] != 0 && !(0xD0..=0xD7).contains(&d[i + 1]) {
                            break;
                        }
                        i += 1;
                    }
                }
            }
            other => {
                return Err(format!(
                    "its JPEG data has a segment FF{other:02X} (an application segment such as EXIF or ICC, which can hold a thumbnail, a comment, or a kind of JPEG outside the profile)"
                ))
            }
        }
    }
}

/// Another file inside data: what it is, or `None`.
pub fn embedded_container(data: &[u8]) -> Option<&'static str> {
    const MAGIC: [(&[u8], &str); 6] = [
        (b"%PDF-", "a PDF file"),
        (b"PK\x03\x04", "a zip archive"),
        (b"PK\x05\x06", "a zip archive"),
        (b"7z\xBC\xAF\x27\x1C", "a 7-Zip archive"),
        (b"Rar!\x1A\x07", "a RAR archive"),
        (b"\xFD7zXZ\x00", "xz data"),
    ];
    for (m, what) in MAGIC {
        if data.windows(m.len()).any(|w| w == m) {
            return Some(what);
        }
    }
    // zlib and gzip headers are short and turn up by chance; the data after one is tried, and only
    // a stream that decodes to its end with a correct checksum counts.
    for i in 0..data.len().saturating_sub(2) {
        let (a, b) = (data[i], data[i + 1]);
        if a & 0x0F == 8
            && a >> 4 <= 7
            && b & 0x20 == 0
            && (u16::from(a) << 8 | u16::from(b)) % 31 == 0
            && inflates(&data[i..], true)
        {
            return Some("zlib data");
        }
        if a == 0x1F && b == 0x8B && data[i + 2] == 8 && gunzips(&data[i..]) {
            return Some("gzip data");
        }
    }
    None
}

/// Whether zlib data starts here and decodes to its end, with at least 16 bytes.
fn inflates(data: &[u8], zlib: bool) -> bool {
    let mut d = flate2::Decompress::new(zlib);
    let mut out = [0u8; 4096];
    loop {
        let before = (d.total_in(), d.total_out());
        let fed = d.total_in() as usize;
        let Ok(status) = d.decompress(&data[fed..], &mut out, flate2::FlushDecompress::None) else {
            return false;
        };
        if status == flate2::Status::StreamEnd {
            return d.total_out() >= 16;
        }
        // A megabyte of output that decodes without an error is no accident of the bytes.
        if d.total_out() > 1 << 20 {
            return true;
        }
        if (d.total_in(), d.total_out()) == before {
            return false;
        }
    }
}

/// Whether gzip data starts here and decodes to its end.
fn gunzips(data: &[u8]) -> bool {
    use std::io::Read;
    let mut out = Vec::new();
    let mut r = flate2::read::GzDecoder::new(data).take(1 << 20);
    r.read_to_end(&mut out).is_ok() && out.len() >= 16
}

// ---------------------------------------------------------------------------------------------
// The structure.

struct Checker<'a> {
    buf: &'a [u8],
    objects: &'a BTreeMap<u32, Object>,
    doc: &'a Doc<'a>,
    /// The roles that the walk from the trailer gave each object.
    roles: BTreeMap<u32, BTreeSet<&'static str>>,
    /// Where each dictionary and array of the objects is (see [`value_places`]), by its address.
    places: HashMap<usize, (u32, Vec<shapes::Seg>)>,
    /// The dictionaries that a role held to a list of keys, by their place: the object and the
    /// keys and indices down to it (see [`Checker::closed_world`]).
    entered: HashSet<(u32, Vec<shapes::Seg>)>,
    /// Objects already checked in a role.
    seen: HashSet<(u32, &'static str)>,
    problems: Vec<String>,
    /// The samples of JPEG data that may still be decoded for this file.
    jpeg_left: usize,
}

/// The keys that say what kind of dictionary a dictionary is.
pub const KIND_KEYS: [&str; 4] = ["Type", "Subtype", "FT", "S"];

/// Keys of every stream dictionary.
const STREAM_KEYS: [&str; 3] = ["Length", "Filter", "DecodeParms"];

const ANNOT_KEYS: [&str; 58] = [
    "Type",
    "Subtype",
    "Rect",
    "Contents",
    "P",
    "NM",
    "M",
    "F",
    "AP",
    "AS",
    "Border",
    "C",
    "StructParent",
    "OC",
    "BS",
    "BE",
    "IC",
    "CA",
    "ca",
    "T",
    "Popup",
    "RC",
    "CreationDate",
    "IRT",
    "Subj",
    "RT",
    "IT",
    "QuadPoints",
    "InkList",
    "Vertices",
    "L",
    "LE",
    "DA",
    "DS",
    "Q",
    "RD",
    "Dest",
    "A",
    "AA",
    "H",
    "MK",
    "Parent",
    "Open",
    "Name",
    "State",
    "StateModel",
    "CL",
    "LL",
    "LLE",
    "LLO",
    "Cap",
    "CP",
    "CO",
    "Path",
    "PA",
    "BM",
    "Lang",
    "Rotate",
];

/// The keys of a form field. `/DR` (default resources) belongs to the form by the specification,
/// and writers put it on fields too; it is checked as resources wherever it is.
const FIELD_KEYS: [&str; 21] = [
    "FT", "Parent", "Kids", "T", "TU", "TM", "Ff", "V", "DV", "AA", "DA", "Q", "DS", "RV", "Opt",
    "TI", "I", "MaxLen", "Lock", "SV", "DR",
];

impl<'a> Checker<'a> {
    fn problem(&mut self, p: String) {
        if !self.problems.contains(&p) {
            self.problems.push(p);
        }
    }

    /// The scans that the other layers make (streams and objects found by their keywords) find
    /// what the profile read, and read the same filters.
    fn scans_agree(&mut self, xref_at: usize) {
        let ours: BTreeSet<(usize, usize)> = self
            .objects
            .values()
            .filter_map(|o| o.body.as_ref().map(|b| (b.start, b.end)))
            .collect();
        let found = carve::find_streams(self.buf);
        let theirs: BTreeSet<(usize, usize)> =
            found.iter().map(|s| (s.body.start, s.body.end)).collect();
        if ours != theirs || found.iter().any(|s| s.doubt.is_some()) {
            self.problem(format!(
                "the scan for streams finds {} stream(s) and the reading of the file {}, so the layers that scan would not read what a reader reads",
                theirs.len(),
                ours.len()
            ));
        }
        for s in &found {
            let Some(o) = self
                .objects
                .values()
                .find(|o| o.body.as_ref().is_some_and(|b| b.start == s.body.start))
            else {
                continue;
            };
            let parsed = carve::FilterSpec::from_obj(&o.value, self.doc);
            let text = carve::FilterSpec::from_text(&s.dict);
            if parsed.names != text.names || text.unreadable != parsed.unreadable {
                self.problem(format!(
                    "the stream at byte {} has other filters when its dictionary is read as text than when it is parsed",
                    s.body.start
                ));
            }
        }
        let mut scanned: BTreeMap<u32, usize> = BTreeMap::new();
        for e in self.doc.entries() {
            *scanned.entry(e.num).or_default() += 1;
            let ok = !e.in_objstm
                && self
                    .objects
                    .get(&e.num)
                    .is_some_and(|o| e.pos > o.start && e.pos < o.start + 24 && e.stream == o.body);
            if !ok {
                self.problem(format!(
                    "the scan for objects reads object {} at byte {} where the file has no such object",
                    e.num, e.pos
                ));
            }
        }
        if scanned.len() != self.objects.len()
            || scanned.values().any(|c| *c != 1)
            || !self.doc.unparsed.is_empty()
            || self.doc.trailers().len() != 1
        {
            self.problem(
                "the scan for objects does not read each object of the file once (or reads a trailer that is not the one at the end)"
                    .to_owned(),
            );
        }
        let _ = xref_at;
    }

    /// The value of an object number, or a problem.
    /// Whether a value is a reference to an object that the file does not have. Such a reference
    /// is null (the specification says so, and every reader takes it so): it carries nothing, and
    /// it is no problem where null is a value the key may have. Where something must be there (a
    /// stream of the content, a page, the catalog), the caller says so.
    fn dangling(&self, v: &Obj) -> bool {
        matches!(v, Obj::Ref(n) if !self.objects.contains_key(n))
    }

    /// Enters a value in a role: for a reference, the object once per role. Returns where it is
    /// (for messages), the value, and the object number. A reference to an object that is not in
    /// the file is null, like `Obj::Null`: nothing to enter.
    fn enter(
        &mut self,
        v: &'a Obj,
        role: &'static str,
        from: &str,
    ) -> Option<(String, &'a Obj, Option<u32>)> {
        match v {
            Obj::Ref(n) => self.enter_object(*n, role),
            Obj::Null => None,
            other => Some((format!("{role} in {from}"), other, None)),
        }
    }

    /// Enters object `n` in a role (see [`Checker::enter`]).
    fn enter_object(
        &mut self,
        n: u32,
        role: &'static str,
    ) -> Option<(String, &'a Obj, Option<u32>)> {
        let objects = self.objects;
        let value = &objects.get(&n)?.value;
        self.roles.entry(n).or_default().insert(role);
        if !self.seen.insert((n, role)) {
            return None;
        }
        Some((format!("object {n} ({role})"), value, Some(n)))
    }

    fn is_stream(&self, n: Option<u32>) -> bool {
        n.and_then(|n| self.objects.get(&n))
            .is_some_and(|o| o.body.is_some())
    }

    /// Checks the keys of a dictionary against the list of its role.
    fn keys(&mut self, at: &str, d: &'a Obj, allowed: &[&str]) {
        self.enter_dict(d);
        for (k, x) in d.entries() {
            if allowed.contains(&k.as_str()) {
                continue;
            }
            // What a key off the list holds is outside with it: one problem says so (the
            // dictionaries in it are not named again by the closed world).
            self.enter_refused(x);
            // A banned key is reported by the scan of every object (see `banned`).
            if BANNED.iter().any(|(b, _)| b == k) {
                continue;
            }
            self.problem(format!(
                "{at} has the key /{k}, which is not one the profile knows for it"
            ));
        }
    }

    /// Takes every dictionary in a value that a problem already refuses (and in the objects its
    /// references name) for entered: the file is outside the profile for it, and the closed world
    /// does not name each dictionary in it again.
    fn enter_refused(&mut self, v: &'a Obj) {
        let objects = self.objects;
        let mut todo = vec![(v, 0usize)];
        let mut named = HashSet::new();
        while let Some((x, depth)) = todo.pop() {
            if depth > 64 {
                continue;
            }
            match x {
                Obj::Ref(n) => {
                    if named.insert(*n) {
                        if let Some(o) = objects.get(n) {
                            todo.push((&o.value, depth + 1));
                        }
                    }
                }
                Obj::Dict(d) => {
                    self.enter_dict(x);
                    todo.extend(d.iter().map(|(_, y)| (y, depth + 1)));
                }
                Obj::Array(a) => todo.extend(a.iter().map(|y| (y, depth + 1))),
                _ => {}
            }
        }
    }

    /// Takes a dictionary for one that a role entered: its keys are held to a list (or, for a map
    /// such as the fonts of resources, each of its values is read in a role). It is the
    /// dictionary at its own place in the file that is entered (found by its address), not every
    /// dictionary that holds the same.
    fn enter_dict(&mut self, d: &'a Obj) {
        if d.is_dict() {
            self.enter_place(&shapes::Place::of(d));
        }
    }

    /// Takes the dictionary at `p` for entered.
    fn enter_place(&mut self, p: &shapes::Place) {
        if let Some(at) = self.place_in_file(p) {
            self.entered.insert(at);
        }
    }

    /// The object and the steps down to the value at `p`; `None` for a value that is no part of
    /// an object (which no closed world asks about).
    fn place_in_file(&self, p: &shapes::Place) -> Option<(u32, Vec<shapes::Seg>)> {
        let (n, mut path) = match p.base {
            shapes::Base::At(addr) => self.places.get(&addr)?.clone(),
            shapes::Base::Object(n) => (n, Vec::new()),
        };
        path.extend(p.path.iter().cloned());
        Some((n, path))
    }

    /// The value at `p`, in the objects of the file.
    fn at_place(&self, p: &shapes::Place) -> Option<&'a Obj> {
        let objects = self.objects;
        let (n, path) = self.place_in_file(p)?;
        let mut v = &objects.get(&n)?.value;
        for s in &path {
            v = match (s, v) {
                (shapes::Seg::Key(k), Obj::Dict(_)) => v.get(k)?,
                (shapes::Seg::Index(i), Obj::Array(a)) => a.get(*i)?,
                _ => return None,
            };
        }
        Some(v)
    }

    /// The decoded data of a stream object, or a problem.
    fn decoded(&mut self, n: u32, at: &str, allow_dct: bool) -> Option<(Vec<u8>, bool)> {
        let objects = self.objects;
        let o = objects.get(&n)?;
        let Some(body) = o.body.clone() else {
            self.problem(format!("{at} is not a stream"));
            return None;
        };
        let raw = &self.buf[body];
        // The parameters of the filter, whose keys `coding` holds to its list (or refuses).
        let doc = self.doc;
        let parms: Vec<&'a Obj> = match o.value.get("DecodeParms").map(|p| doc.resolve(p)) {
            Some(Obj::Array(a)) => a.iter().map(|p| doc.resolve(p)).collect(),
            Some(p) => vec![p],
            None => Vec::new(),
        };
        let coding = coding(self.doc, &o.value, allow_dct);
        for p in parms {
            self.enter_dict(p);
        }
        let coding = match coding {
            Ok(c) => c,
            Err(why) => {
                self.problem(format!("{at}: {why}"));
                return None;
            }
        };
        let out = match coding {
            Coding::Plain => Ok((raw.to_vec(), false)),
            Coding::Dct => Ok((raw.to_vec(), true)),
            Coding::Flate(p) => inflate_exact(raw).map(|d| match p {
                Some(p) => (carve::predict(d, &p), false),
                None => (d, false),
            }),
        };
        match out {
            Ok(d) => {
                if let Some(what) = embedded_container(&d.0) {
                    self.problem(format!(
                        "{at} holds {what}, which the check does not open and search"
                    ));
                }
                // A character map is a PostScript resource, which ends with the comment `%%EOF`
                // when it is the file of a CMap that a writer embedded as it was. Only that one
                // marker, at the very end, is let through; every other keyword is still looked
                // for (all of them, not only the first that is found).
                let eofs = crate::find::find_all(&d.0, b"%%EOF");
                let ps_eof = at.contains("(a character map)")
                    && eofs.len() == 1
                    && d.0[eofs[0] + 5..]
                        .iter()
                        .all(|b| crate::strings::is_space(*b));
                for what in structure_keywords(&d.0)
                    .into_iter()
                    .filter(|w| !(ps_eof && *w == "an end-of-file marker"))
                {
                    self.problem(format!(
                        "{at} holds {what}, the syntax of a file, which the scans of the other layers could take for a part of this one"
                    ));
                }
                if obj_word(&d.0) {
                    self.problem(format!(
                        "{at} holds the word obj where no object header can be read, which the scans of the other layers cannot place (they read every such word in data as the start of an object)"
                    ));
                }
                Some(d)
            }
            Err(why) => {
                self.problem(format!("{at}: {why}"));
                None
            }
        }
    }

    // --- the roles ----------------------------------------------------------------------------

    fn trailer(&mut self, t: &'a Obj) {
        match t.get("Root") {
            Some(r @ Obj::Ref(_)) if self.dangling(r) => self
                .problem("the trailer's /Root names an object that is not in the file".to_owned()),
            Some(r @ Obj::Ref(_)) => self.catalog(r),
            _ => self.problem("the trailer has no /Root that names an object".to_owned()),
        }
        if let Some(info) = t.get("Info") {
            if !matches!(info, Obj::Ref(_)) {
                self.problem("the trailer's /Info is not a reference".to_owned());
            }
        }
        // PDFium's full rewrite always writes a file identifier.
        let id_ok = matches!(t.get("ID"), Some(Obj::Array(a)) if a.len() == 2 && a.iter().all(|x| matches!(x, Obj::Str(_))));
        if !id_ok {
            self.problem(
                "the trailer has no /ID of two strings, which a full rewrite by PDFium always writes"
                    .to_owned(),
            );
        }
    }

    fn catalog(&mut self, v: &'a Obj) {
        let Some((at, d, _)) = self.enter(v, "the catalog", "the trailer") else {
            return;
        };
        if d.get("Type").and_then(Obj::name) != Some("Catalog") {
            self.problem(format!("{at} is not a /Catalog"));
        }
        self.keys(
            &at,
            d,
            &[
                "Type",
                "Version",
                "Extensions",
                "Pages",
                "PageLabels",
                "Names",
                "Dests",
                "ViewerPreferences",
                "PageLayout",
                "PageMode",
                "Outlines",
                "Threads",
                "OpenAction",
                "AA",
                "URI",
                "AcroForm",
                "Metadata",
                "StructTreeRoot",
                "MarkInfo",
                "Lang",
                "OCProperties",
                "OutputIntents",
            ],
        );
        for (key, schema) in [
            ("ViewerPreferences", &shapes::VIEWER_PREFERENCES),
            ("MarkInfo", &shapes::MARK_INFO),
            ("OCProperties", &shapes::OC_PROPERTIES),
        ] {
            if let Some(x) = d.get(key) {
                self.shaped(x, schema, &format!("{at} /{key}"));
            }
        }
        // The output intents of PDF/A and PDF/X: dictionaries with an ICC profile.
        if let Some(oi) = d.get("OutputIntents") {
            match self.doc.resolve(oi) {
                Obj::Array(list) => {
                    for x in list {
                        if let Some((oat, od, _)) = self.enter(x, "an output intent", &at) {
                            self.keys(
                                &oat,
                                od,
                                &[
                                    "Type",
                                    "S",
                                    "OutputCondition",
                                    "OutputConditionIdentifier",
                                    "RegistryName",
                                    "Info",
                                    "DestOutputProfile",
                                ],
                            );
                            if let Some(p) = od.get("DestOutputProfile") {
                                self.icc(p, &oat);
                            }
                        }
                    }
                }
                _ => self.problem(format!("{at} has /OutputIntents that is not an array")),
            }
        }
        match d.get("Pages") {
            Some(p @ Obj::Ref(_)) => self.page_node(p, &Obj::Null, 0),
            _ => self.problem(format!("{at} has no /Pages that names an object")),
        }
        if let Some(n) = d.get("Names") {
            if let Some((nat, nd, _)) = self.enter(n, "the name dictionary", &at) {
                self.keys(&nat, nd, &["Dests"]);
            }
        }
        if let Some(a) = d.get("OpenAction") {
            match self.doc.resolve(a) {
                Obj::Array(_) => {}
                _ => self.action(a, &at, 0),
            }
        }
        if let Some(aa) = d.get("AA") {
            self.actions(aa, &at);
        }
        if let Some(f) = d.get("AcroForm") {
            self.acroform(f, &at);
        }
        if let Some(m) = d.get("Metadata") {
            self.metadata(m, &at);
        }
    }

    fn page_node(&mut self, v: &'a Obj, inherited: &'a Obj, depth: usize) {
        if depth > 64 {
            self.problem("the page tree is nested more than 64 deep".to_owned());
            return;
        }
        let Obj::Ref(n) = v else {
            self.problem("a /Kids entry of the page tree is not a reference".to_owned());
            return;
        };
        if self.dangling(v) {
            self.problem(format!(
                "the page tree names object {n}, which is not in the file"
            ));
            return;
        }
        let kind = self
            .objects
            .get(n)
            .and_then(|o| o.value.get("Type").and_then(Obj::name).map(str::to_owned));
        let role = if kind.as_deref() == Some("Pages") {
            "a page tree node"
        } else {
            "a page"
        };
        let Some((at, d, _)) = self.enter(v, role, "the page tree") else {
            return;
        };
        let res = match d.get("Resources") {
            Some(r) => self.doc.resolve(r),
            None => inherited,
        };
        if let Some(r) = d.get("Resources") {
            self.resources(r, &at);
        }
        match kind.as_deref() {
            Some("Pages") => {
                self.keys(
                    &at,
                    d,
                    &[
                        "Type",
                        "Kids",
                        "Count",
                        "Parent",
                        "Resources",
                        "MediaBox",
                        "CropBox",
                        "Rotate",
                    ],
                );
                match self.doc.resolve(d.get("Kids").unwrap_or(&Obj::Null)) {
                    Obj::Array(kids) => {
                        for k in kids {
                            self.page_node(k, res, depth + 1);
                        }
                    }
                    _ => self.problem(format!("{at} has no /Kids array")),
                }
            }
            Some("Page") => self.page(&at, d, res),
            _ => self.problem(format!("{at} is neither a /Page nor a /Pages node")),
        }
    }

    fn page(&mut self, at: &str, d: &'a Obj, res: &'a Obj) {
        self.plain_values(at, d, &shapes::PAGE_VALUES);
        if let Some(t) = d.get("Trans") {
            self.shaped(t, &shapes::TRANSITION, &format!("{at} /Trans"));
        }
        self.keys(
            at,
            d,
            &[
                "Type",
                "Parent",
                "LastModified",
                "Resources",
                "MediaBox",
                "CropBox",
                "BleedBox",
                "TrimBox",
                "ArtBox",
                "Contents",
                "Rotate",
                "Group",
                "B",
                "Dur",
                "Trans",
                "Annots",
                "AA",
                "Metadata",
                "StructParents",
                "ID",
                "PZ",
                "Tabs",
                "TemplateInstantiated",
                "PresSteps",
                "UserUnit",
            ],
        );
        // The regions and the content are in units of the default user space; `/UserUnit` only
        // says how large a unit is (see `regions::Geometry`).
        if d.get("UserUnit").is_some_and(|u| {
            !self
                .doc
                .resolve(u)
                .num()
                .is_some_and(|v| v.is_finite() && v > 0.0)
        }) {
            self.problem(format!(
                "{at} has a /UserUnit that is not a positive number"
            ));
        }
        if let Some(g) = d.get("Group") {
            self.group(g, at);
        }
        if let Some(m) = d.get("Metadata") {
            self.metadata(m, at);
        }
        if let Some(aa) = d.get("AA") {
            self.actions(aa, at);
        }
        // The content: one stream, or an array of streams read as one.
        let mut data: Vec<u8> = Vec::new();
        let list: Vec<Obj> = match d.get("Contents") {
            None => Vec::new(),
            Some(c @ Obj::Ref(n)) if self.objects.get(n).is_some_and(|o| o.body.is_some()) => {
                vec![c.clone()]
            }
            // A reference to nothing where the content must be: the content is used as a stream.
            Some(c @ Obj::Ref(n)) if self.dangling(c) => {
                self.problem(format!(
                    "{at}: its /Contents names object {n}, which is not in the file"
                ));
                Vec::new()
            }
            Some(c) => match self.enter(c, "a content array", at) {
                Some((_, Obj::Array(a), _)) => a.clone(),
                Some((cat, _, _)) => {
                    self.problem(format!(
                        "{cat}: /Contents is neither a stream nor an array of streams"
                    ));
                    Vec::new()
                }
                None => {
                    // An array seen before: read it again for this page.
                    match self.doc.resolve(c) {
                        Obj::Array(a) => a.clone(),
                        _ => Vec::new(),
                    }
                }
            },
        };
        for c in list {
            let Obj::Ref(n) = c else {
                self.problem(format!(
                    "{at}: a /Contents entry is not a reference to a stream"
                ));
                continue;
            };
            self.roles.entry(n).or_default().insert("a content stream");
            let cat = format!("object {n} (a content stream)");
            if !self.is_stream(Some(n)) {
                self.problem(format!("{cat} is not a stream"));
                continue;
            }
            let objects = self.objects;
            self.keys(&cat, &objects[&n].value, &STREAM_KEYS);
            if let Some((bytes, _)) = self.decoded(n, &cat, false) {
                data.extend_from_slice(&bytes);
                data.push(b'\n');
            }
        }
        self.content(at, &data, Some(res));
        if let Some(a) = d.get("Annots") {
            match self.doc.resolve(a) {
                Obj::Array(list) => {
                    if let Obj::Ref(n) = a {
                        self.roles
                            .entry(*n)
                            .or_default()
                            .insert("an annotation array");
                    }
                    for x in list {
                        self.annotation(x, at);
                    }
                }
                _ => self.problem(format!("{at}: /Annots is not an array")),
            }
        }
    }

    fn resources(&mut self, v: &'a Obj, from: &str) {
        let Some((at, d, _)) = self.enter(v, "resources", from) else {
            return;
        };
        if !d.is_dict() {
            self.problem(format!("{at} is not a dictionary"));
            return;
        }
        self.keys(
            &at,
            d,
            &[
                "ExtGState",
                "ColorSpace",
                "Pattern",
                "Shading",
                "XObject",
                "Font",
                "ProcSet",
                "Properties",
                // The encodings of the default resources of a form (older writers).
                "Encoding",
            ],
        );
        for (key, role) in [
            ("ExtGState", "graphics states"),
            ("ColorSpace", "colour spaces"),
            ("Pattern", "patterns"),
            ("Shading", "shadings"),
            ("XObject", "XObjects"),
            ("Font", "fonts"),
            ("Properties", "properties"),
        ] {
            let Some(sub) = d.get(key) else { continue };
            let Some((sat, sd, _)) = self.enter(sub, role, &at) else {
                continue;
            };
            if !sd.is_dict() {
                self.problem(format!("{sat} is not a dictionary"));
                continue;
            }
            if key != "Properties" {
                // A map of names: each value is read in its role below.
                self.enter_dict(sd);
            }
            for (_, x) in sd.entries() {
                match key {
                    "ExtGState" => self.ext_gstate(x, &sat),
                    "ColorSpace" => self.colour_space(x, &sat, 0),
                    "Pattern" => self.pattern(x, &sat),
                    "Shading" => self.shading(x, &sat),
                    "XObject" => self.xobject(x, &sat),
                    "Font" => self.font(x, &sat),
                    // Optional content and marked-content properties: held to their lists
                    // where every dictionary named by its place is (see `positioned`).
                    _ => {}
                }
            }
        }
    }

    fn xobject(&mut self, v: &'a Obj, from: &str) {
        // An entry that names no object is null: it draws nothing, and a `Do` of it is refused
        // where the content is read.
        if self.dangling(v) {
            return;
        }
        let Obj::Ref(n) = v else {
            self.problem(format!("{from}: an XObject is not a reference to a stream"));
            return;
        };
        let sub = self.objects.get(n).and_then(|o| {
            o.value
                .get("Subtype")
                .and_then(Obj::name)
                .map(str::to_owned)
        });
        match sub.as_deref() {
            Some("Form") => self.form(v, from),
            Some("Image") => self.image(v, from, ImageUse::Image),
            other => self.problem(format!(
                "{from}: object {n} is an XObject of the subtype {}, which is outside the profile",
                other.unwrap_or("none")
            )),
        }
    }

    fn form(&mut self, v: &'a Obj, from: &str) {
        let Some((at, d, n)) = self.enter(v, "a form", from) else {
            return;
        };
        let Some(n) = n.filter(|_| self.is_stream(n)) else {
            self.problem(format!("{at} is not a stream"));
            return;
        };
        let mut allowed = vec![
            "Type",
            "Subtype",
            "FormType",
            "BBox",
            "Matrix",
            "Resources",
            "Group",
            "OC",
            "Metadata",
            "StructParent",
            "StructParents",
            "Name",
            "LastModified",
        ];
        allowed.extend(STREAM_KEYS);
        self.keys(&at, d, &allowed);
        if d.get("BBox")
            .and_then(|b| exact_numbers(b, self.doc, 4))
            .is_none()
        {
            self.problem(format!("{at} has no /BBox of four numbers"));
        }
        if let Some(r) = d.get("Resources") {
            self.resources(r, &at);
        }
        if let Some(g) = d.get("Group") {
            self.group(g, &at);
        }
        if let Some(m) = d.get("Metadata") {
            self.metadata(m, &at);
        }
        let res = d.get("Resources").map(|r| self.doc.resolve(r));
        if let Some((data, _)) = self.decoded(n, &at, false) {
            self.content(&at, &data, res);
        }
    }

    fn group(&mut self, v: &'a Obj, from: &str) {
        let Some((at, d, _)) = self.enter(v, "a transparency group", from) else {
            return;
        };
        self.keys(&at, d, &["Type", "S", "CS", "I", "K"]);
        if let Some(cs) = d.get("CS") {
            self.colour_space(cs, &at, 0);
        }
    }

    fn metadata(&mut self, v: &'a Obj, from: &str) {
        if let Some(e) = self.enter(v, "XMP metadata", from) {
            self.metadata_in(e);
        }
    }

    /// XMP metadata, entered.
    fn metadata_in(&mut self, (at, d, n): (String, &'a Obj, Option<u32>)) {
        let Some(n) = n.filter(|_| self.is_stream(n)) else {
            self.problem(format!("{at} is not a stream"));
            return;
        };
        let mut allowed = vec!["Type", "Subtype"];
        allowed.extend(STREAM_KEYS);
        self.keys(&at, d, &allowed);
        if let Some((data, _)) = self.decoded(n, &at, false) {
            if std::str::from_utf8(&data).is_err() {
                self.problem(format!("{at} is not text in UTF-8"));
            } else if find(&data, b"xmpGImg:image") || find(&data, b"Thumbnails") {
                self.problem(format!(
                    "{at} holds a thumbnail picture (xmp:Thumbnails), which the check does not compare"
                ));
            }
        }
    }

    /// An image XObject in one of its uses.
    fn image(&mut self, v: &'a Obj, from: &str, use_: ImageUse) {
        let role = match use_ {
            ImageUse::Image => "an image",
            ImageUse::SoftMask => "a soft mask image",
            ImageUse::Stencil => "a stencil mask image",
        };
        let Some((at, d, n)) = self.enter(v, role, from) else {
            return;
        };
        let Some(n) = n.filter(|_| self.is_stream(n)) else {
            self.problem(format!("{at} is not a stream"));
            return;
        };
        let mut allowed = vec![
            "Type",
            "Subtype",
            "Width",
            "Height",
            "ColorSpace",
            "BitsPerComponent",
            "Intent",
            "ImageMask",
            "Mask",
            "SMask",
            "Interpolate",
            "Name",
            "StructParent",
            "ID",
            "Metadata",
            "OC",
        ];
        allowed.extend(STREAM_KEYS);
        self.keys(&at, d, &allowed);
        let doc = self.doc;
        let int = |k: &str| doc.dget(d, k).int();
        let (w, h) = (int("Width").unwrap_or(0), int("Height").unwrap_or(0));
        if w <= 0 || h <= 0 || w > 100_000 || h > 100_000 || w * h > 200_000_000 {
            self.problem(format!(
                "{at} has no size that the profile allows ({w} x {h})"
            ));
            return;
        }
        let stencil = matches!(self.doc.dget(d, "ImageMask"), Obj::Bool(true));
        if use_ == ImageUse::Stencil && !stencil {
            self.problem(format!("{at} is a /Mask that is not a stencil mask"));
        }
        let mut ncomp = 1usize;
        let bits = int("BitsPerComponent");
        if stencil {
            if d.get("ColorSpace").is_some() || !matches!(bits, None | Some(1)) {
                self.problem(format!(
                    "{at} is a stencil mask with a colour space or more than 1 bit"
                ));
            }
            if d.get("SMask").is_some() || d.get("Mask").is_some() {
                self.problem(format!("{at} is a stencil mask with a mask of its own"));
            }
        } else {
            // 8 bits, or 1 bit of gray (a bilevel scan, which the engine writes with Flate). A
            // 1-bit gray image is checked below for its colour space and filter.
            let bilevel = bits == Some(1)
                && d.get("ColorSpace").map(|c| self.doc.resolve(c).name())
                    == Some(Some("DeviceGray"));
            if bilevel
                && !matches!(
                    coding(self.doc, d, true),
                    Ok(Coding::Plain | Coding::Flate(_))
                )
            {
                self.problem(format!(
                    "{at} is a 1-bit image with a filter other than none or Flate (JBIG2 and CCITT data are not decoded, and JBIG2 shares shapes between pages)"
                ));
            }
            if bits != Some(8) && !bilevel {
                self.problem(format!(
                    "{at} has {} bits per component, and the profile has 8, or 1 for a gray image (16 bits are not compared at their full depth)",
                    bits.map_or_else(|| "no".to_owned(), |b| b.to_string())
                ));
            }
            let cs = d.get("ColorSpace").unwrap_or(&pdfobj::NULL);
            match self.image_colour_space(cs, &at) {
                Some(c) => ncomp = c,
                None => return,
            }
            if use_ == ImageUse::SoftMask && ncomp != 1 {
                self.problem(format!("{at} is a soft mask that is not gray"));
            }
        }
        if d.get("Decode").is_some() {
            self.problem(format!(
                "{at} has a /Decode array, which maps its samples to other values"
            ));
        }
        if let Some(m) = d.get("Mask") {
            match m {
                Obj::Ref(_) => self.image(m, &at, ImageUse::Stencil),
                _ => self.problem(format!("{at} has a colour key mask (/Mask array)")),
            }
        }
        if let Some(s) = d.get("SMask") {
            if use_ != ImageUse::Image {
                self.problem(format!("{at} is a mask with a soft mask of its own"));
            } else {
                self.image(s, &at, ImageUse::SoftMask);
            }
        }
        if let Some(m) = d.get("Metadata") {
            self.metadata(m, &at);
        }
        let Some((data, dct)) = self.decoded(n, &at, !stencil) else {
            return;
        };
        let (w, h) = (w as usize, h as usize);
        if dct {
            if let Err(why) = jpeg_segments(&data) {
                self.problem(format!("{at}: {why}"));
                return;
            }
            // The header first: a JPEG whose size or components are not those of the image is
            // refused before any sample is decoded. Then the decode is held to what is left of the
            // budget of the whole file, so that small JPEGs that declare huge images cannot make the
            // check slow or large.
            let mut dec = jpeg_decoder::Decoder::new(data.as_slice());
            let fits = |info: &jpeg_decoder::ImageInfo| {
                let comps = match info.pixel_format {
                    jpeg_decoder::PixelFormat::L8 => 1,
                    jpeg_decoder::PixelFormat::RGB24 => 3,
                    _ => 0,
                };
                usize::from(info.width) == w && usize::from(info.height) == h && comps == ncomp
            };
            match (dec.read_info(), dec.info()) {
                (Ok(()), Some(info)) if fits(&info) => {
                    let samples = w.saturating_mul(h).saturating_mul(ncomp);
                    if samples > self.jpeg_left {
                        self.problem(format!(
                            "{at}: its JPEG data is more than the check decodes for one file (the JPEG images of a file have {MAX_JPEG_SAMPLES} samples in all at most)"
                        ));
                        return;
                    }
                    self.jpeg_left -= samples;
                    dec.set_max_decoding_buffer_size(samples);
                    if dec.decode().is_err() {
                        self.problem(format!("{at}: its JPEG data cannot be decoded"));
                    }
                }
                (Ok(()), Some(_)) => self.problem(format!(
                    "{at}: its JPEG data is not an image of {w} x {h} samples of {ncomp} component(s) of 8 bits"
                )),
                _ => self.problem(format!("{at}: its JPEG data cannot be decoded")),
            }
            return;
        }
        let bits = if stencil || int("BitsPerComponent") == Some(1) {
            1
        } else {
            8
        };
        let want = (w * ncomp * bits).div_ceil(8) * h;
        if data.len() != want {
            self.problem(format!(
                "{at}: its data is {} bytes, and an image of {w} x {h} samples is {want} (bytes after the samples are data that no reader shows)",
                data.len()
            ));
        }
    }

    /// The colour space of an image: its number of components, or `None` (with a problem).
    fn image_colour_space(&mut self, cs: &'a Obj, at: &str) -> Option<usize> {
        let r = self.doc.resolve(cs);
        match &r {
            Obj::Name(n) if n == "DeviceGray" => Some(1),
            Obj::Name(n) if n == "DeviceRGB" => Some(3),
            Obj::Array(a)
                if a.first().and_then(|x| self.doc.resolve(x).name()) == Some("ICCBased") =>
            {
                self.colour_space(cs, at, 0);
                let n = a
                    .get(1)
                    .and_then(|s| self.doc.dget(self.doc.resolve(s), "N").int());
                match n {
                    Some(1) => Some(1),
                    Some(3) => Some(3),
                    _ => {
                        self.problem(format!(
                            "{at} has an ICC colour space of other than 1 or 3 components"
                        ));
                        None
                    }
                }
            }
            Obj::Array(_) if is_gray_ramp(self.doc, r) => {
                if let Obj::Ref(n) = cs {
                    self.roles.entry(*n).or_default().insert("a colour space");
                }
                if let Some(Obj::Ref(n)) = r.array().and_then(|a| a.get(3)) {
                    self.roles.entry(*n).or_default().insert("a colour table");
                    let at = format!("object {n} (a colour table)");
                    let objects = self.objects;
                    let dict = objects.get(n).map_or(&pdfobj::NULL, |o| &o.value);
                    self.keys(&at, dict, &STREAM_KEYS);
                    self.decoded(*n, &at, false);
                }
                Some(1)
            }
            other => {
                let what = match other {
                    Obj::Name(n) => n.clone(),
                    Obj::Array(a) => a
                        .first()
                        .and_then(|x| self.doc.resolve(x).name())
                        .unwrap_or("an array")
                        .to_owned(),
                    _ => "none".to_owned(),
                };
                self.problem(format!(
                    "{at} has the colour space {what}, and the profile has DeviceGray, DeviceRGB, an ICC profile of 1 or 3 components, and PDFium's ramp of grays for images"
                ));
                None
            }
        }
    }

    fn colour_space(&mut self, v: &'a Obj, from: &str, depth: usize) {
        if depth > 4 {
            self.problem(format!("{from}: colour spaces are nested too deep"));
            return;
        }
        let r = self.doc.resolve(v);
        if let Obj::Ref(n) = v {
            self.roles.entry(*n).or_default().insert("a colour space");
        }
        match &r {
            Obj::Name(n)
                if matches!(
                    n.as_str(),
                    "DeviceGray" | "DeviceRGB" | "DeviceCMYK" | "Pattern"
                ) => {}
            Obj::Array(a) => {
                let kind = a
                    .first()
                    .and_then(|x| self.doc.resolve(x).name())
                    .unwrap_or("");
                match (kind, a.len()) {
                    ("CalGray" | "CalRGB" | "Lab", 2) => {}
                    ("ICCBased", 2) => self.icc(&a[1], from),
                    ("Indexed", 4) => {
                        self.colour_space(&a[1], from, depth + 1);
                        match &a[3] {
                            Obj::Str(_) => {}
                            Obj::Ref(n) if self.is_stream(Some(*n)) => {
                                self.roles.entry(*n).or_default().insert("a colour table");
                                let at = format!("object {n} (a colour table)");
                                let objects = self.objects;
                                let dict = &objects[n].value;
                                self.keys(&at, dict, &STREAM_KEYS);
                                self.decoded(*n, &at, false);
                            }
                            _ => self.problem(format!("{from}: an indexed colour space has a table that is neither a string nor a stream")),
                        }
                    }
                    ("Separation", 4) | ("DeviceN", 4) | ("DeviceN", 5) => {
                        self.colour_space(&a[2], from, depth + 1);
                        self.function(&a[3], from, 0);
                    }
                    ("Pattern", 2) => self.colour_space(&a[1], from, depth + 1),
                    _ => self.problem(format!(
                        "{from}: the colour space {kind} is outside the profile"
                    )),
                }
            }
            _ => self.problem(format!(
                "{from}: a colour space that is outside the profile"
            )),
        }
    }

    fn icc(&mut self, v: &'a Obj, from: &str) {
        let Some((at, d, n)) = self.enter(v, "an ICC profile", from) else {
            return;
        };
        let Some(n) = n.filter(|_| self.is_stream(n)) else {
            self.problem(format!("{at} is not a stream"));
            return;
        };
        let mut allowed = vec!["N", "Alternate", "Range", "Metadata"];
        allowed.extend(STREAM_KEYS);
        self.keys(&at, d, &allowed);
        if let Some(a) = d.get("Alternate") {
            self.colour_space(a, &at, 1);
        }
        if let Some(m) = d.get("Metadata") {
            self.metadata(m, &at);
        }
        if let Some((data, _)) = self.decoded(n, &at, false) {
            let size = data
                .get(0..4)
                .map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]) as usize);
            if data.get(36..40) != Some(b"acsp") || size != Some(data.len()) {
                self.problem(format!(
                    "{at} is not an ICC profile as long as its header says"
                ));
            }
        }
    }

    fn ext_gstate(&mut self, v: &'a Obj, from: &str) {
        let Some((at, d, _)) = self.enter(v, "a graphics state", from) else {
            return;
        };
        self.keys(
            &at,
            d,
            &[
                "Type",
                "LW",
                "LC",
                "LJ",
                "ML",
                "D",
                "RI",
                "OP",
                "op",
                "OPM",
                "Font",
                "BG",
                "BG2",
                "UCR",
                "UCR2",
                "TR",
                "TR2",
                "HT",
                "FL",
                "SM",
                "SA",
                "BM",
                "SMask",
                "CA",
                "ca",
                "AIS",
                "TK",
                "UseBlackPtComp",
                "HTO",
            ],
        );
        for key in ["TR", "TR2"] {
            if let Some(t) = d.get(key) {
                if !matches!(self.doc.resolve(t).name(), Some("Identity" | "Default")) {
                    self.problem(format!("{at} has a transfer function (/{key}), which changes what colours are shown"));
                }
            }
        }
        if let Some(t) = d.get("HT") {
            if self.doc.resolve(t).name() != Some("Default") {
                self.problem(format!("{at} has a halftone of its own (/HT)"));
            }
        }
        for key in ["BG", "BG2", "UCR", "UCR2"] {
            if let Some(f) = d.get(key) {
                if self.doc.resolve(f).name() != Some("Default") {
                    self.function(f, &at, 0);
                }
            }
        }
        if let Some(f) = d.get("Font") {
            match self.doc.resolve(f) {
                Obj::Array(a) if a.len() == 2 => self.font(&a[0], &at),
                _ => self.problem(format!("{at} has a /Font that is not a font and a size")),
            }
        }
        if let Some(s) = d.get("SMask") {
            match self.doc.resolve(s) {
                Obj::Name(n) if n == "None" => {}
                Obj::Dict(_) => {
                    if let Some((sat, sd, _)) = self.enter(s, "a soft mask", &at) {
                        self.keys(&sat, sd, &["Type", "S", "G", "BC", "TR"]);
                        if let Some(t) = sd.get("TR") {
                            if self.doc.resolve(t).name() != Some("Identity") {
                                self.problem(format!("{sat} has a transfer function"));
                            }
                        }
                        match sd.get("G") {
                            Some(g @ Obj::Ref(_)) => self.form(g, &sat),
                            _ => self.problem(format!("{sat} has no group /G")),
                        }
                    }
                }
                _ => self.problem(format!(
                    "{at} has a /SMask that is neither /None nor a soft mask"
                )),
            }
        }
    }

    fn function(&mut self, v: &'a Obj, from: &str, depth: usize) {
        if depth > 8 {
            self.problem(format!("{from}: functions are nested too deep"));
            return;
        }
        // An array of functions (one for each colour component).
        if let Obj::Array(list) = self.doc.resolve(v) {
            for f in list {
                self.function(f, from, depth + 1);
            }
            return;
        }
        if let Obj::Name(n) = self.doc.resolve(v) {
            if n == "Identity" {
                return;
            }
        }
        let Some((at, d, n)) = self.enter(v, "a function", from) else {
            return;
        };
        if self.is_stream(n) {
            self.problem(format!(
                "{at} is a function of type {} whose data is a stream (sampled or PostScript), which is outside the profile",
                self.doc.dget(d, "FunctionType").int().unwrap_or(-1)
            ));
            return;
        }
        match self.doc.dget(d, "FunctionType").int() {
            Some(2) => self.keys(
                &at,
                d,
                &["FunctionType", "Domain", "Range", "C0", "C1", "N"],
            ),
            Some(3) => {
                self.keys(
                    &at,
                    d,
                    &[
                        "FunctionType",
                        "Domain",
                        "Range",
                        "Functions",
                        "Bounds",
                        "Encode",
                    ],
                );
                if let Some(fs) = d.get("Functions") {
                    match self.doc.resolve(fs) {
                        Obj::Array(list) => {
                            for f in list {
                                self.function(f, &at, depth + 1);
                            }
                        }
                        _ => self.problem(format!("{at} has /Functions that is not an array")),
                    }
                }
            }
            t => self.problem(format!(
                "{at} is a function of type {}, and the profile has types 2 and 3",
                t.unwrap_or(-1)
            )),
        }
    }

    fn pattern(&mut self, v: &'a Obj, from: &str) {
        let Some((at, d, n)) = self.enter(v, "a pattern", from) else {
            return;
        };
        match self.doc.dget(d, "PatternType").int() {
            Some(1) => {
                let Some(n) = n.filter(|_| self.is_stream(n)) else {
                    self.problem(format!("{at} is a tiling pattern that is not a stream"));
                    return;
                };
                let mut allowed = vec![
                    "Type",
                    "PatternType",
                    "PaintType",
                    "TilingType",
                    "BBox",
                    "XStep",
                    "YStep",
                    "Resources",
                    "Matrix",
                ];
                allowed.extend(STREAM_KEYS);
                self.keys(&at, d, &allowed);
                if let Some(r) = d.get("Resources") {
                    self.resources(r, &at);
                }
                let res = d.get("Resources").map(|r| self.doc.resolve(r));
                if let Some((data, _)) = self.decoded(n, &at, false) {
                    self.content(&at, &data, res);
                }
            }
            Some(2) => {
                self.keys(
                    &at,
                    d,
                    &["Type", "PatternType", "Shading", "Matrix", "ExtGState"],
                );
                if let Some(s) = d.get("Shading") {
                    self.shading(s, &at);
                }
                if let Some(g) = d.get("ExtGState") {
                    self.ext_gstate(g, &at);
                }
            }
            _ => self.problem(format!("{at} has no /PatternType 1 or 2")),
        }
    }

    fn shading(&mut self, v: &'a Obj, from: &str) {
        let Some((at, d, n)) = self.enter(v, "a shading", from) else {
            return;
        };
        let t = self.doc.dget(d, "ShadingType").int();
        if self.is_stream(n) || !matches!(t, Some(1..=3)) {
            self.problem(format!(
                "{at} is a shading of type {}, and the profile has types 1 to 3 (a mesh is data that the check does not read)",
                t.unwrap_or(-1)
            ));
            return;
        }
        self.keys(
            &at,
            d,
            &[
                "ShadingType",
                "ColorSpace",
                "Background",
                "BBox",
                "AntiAlias",
                "Domain",
                "Matrix",
                "Function",
                "Coords",
                "Extend",
            ],
        );
        if let Some(cs) = d.get("ColorSpace") {
            self.colour_space(cs, &at, 0);
        }
        if let Some(f) = d.get("Function") {
            self.function(f, &at, 0);
        }
    }

    fn font(&mut self, v: &'a Obj, from: &str) {
        let Some((at, d, _)) = self.enter(v, "a font", from) else {
            return;
        };
        let sub = self.doc.dget(d, "Subtype").name().unwrap_or("").to_owned();
        match sub.as_str() {
            "Type1" | "TrueType" | "MMType1" => {
                self.keys(
                    &at,
                    d,
                    &[
                        "Type",
                        "Subtype",
                        "Name",
                        "BaseFont",
                        "FirstChar",
                        "LastChar",
                        "Widths",
                        "FontDescriptor",
                        "Encoding",
                        "ToUnicode",
                    ],
                );
                self.simple_encoding(d, &at);
            }
            "Type0" => {
                self.keys(
                    &at,
                    d,
                    &[
                        "Type",
                        "Subtype",
                        "Name",
                        "BaseFont",
                        "Encoding",
                        "DescendantFonts",
                        "ToUnicode",
                    ],
                );
                match d.get("Encoding") {
                    Some(Obj::Name(_)) => {}
                    Some(e @ Obj::Ref(_))
                        if self.is_stream(Some(match e {
                            Obj::Ref(n) => *n,
                            _ => 0,
                        })) =>
                    {
                        self.cmap(e, &at)
                    }
                    _ => self.problem(format!(
                        "{at} has an /Encoding that is neither a name nor a CMap stream"
                    )),
                }
                match d.get("DescendantFonts").map(|x| self.doc.resolve(x)) {
                    Some(Obj::Array(a)) if a.len() == 1 => self.cid_font(&a[0], &at),
                    _ => self.problem(format!("{at} has no single descendant font")),
                }
            }
            "Type3" => {
                self.keys(
                    &at,
                    d,
                    &[
                        "Type",
                        "Subtype",
                        "Name",
                        "BaseFont",
                        "FontBBox",
                        "FontMatrix",
                        "CharProcs",
                        "Encoding",
                        "FirstChar",
                        "LastChar",
                        "Widths",
                        "FontDescriptor",
                        "Resources",
                        "ToUnicode",
                    ],
                );
                self.simple_encoding(d, &at);
                if let Some(r) = d.get("Resources") {
                    self.resources(r, &at);
                }
                let res = d.get("Resources").map(|r| self.doc.resolve(r));
                match d.get("CharProcs").map(|c| self.doc.resolve(c)) {
                    Some(cp @ Obj::Dict(procs)) => {
                        // A map of glyph names: each value is read as a glyph procedure.
                        self.enter_dict(cp);
                        for (_, p) in procs {
                            let Some((pat, pd, n)) = self.enter(p, "a glyph procedure", &at) else {
                                continue;
                            };
                            let Some(n) = n.filter(|_| self.is_stream(n)) else {
                                self.problem(format!("{pat} is not a stream"));
                                continue;
                            };
                            self.keys(&pat, pd, &STREAM_KEYS);
                            if let Some((data, _)) = self.decoded(n, &pat, false) {
                                self.content(&pat, &data, res);
                            }
                        }
                    }
                    _ => self.problem(format!("{at} has no /CharProcs")),
                }
            }
            other => self.problem(format!(
                "{at} is a font of the subtype {other}, which is outside the profile"
            )),
        }
        if let Some(fd) = d.get("FontDescriptor") {
            self.font_descriptor(fd, &at);
        }
        if let Some(t) = d.get("ToUnicode") {
            if !matches!(self.doc.resolve(t), Obj::Name(_)) {
                self.cmap(t, &at);
            }
        }
    }

    fn simple_encoding(&mut self, d: &'a Obj, at: &str) {
        let Some(e) = d.get("Encoding") else { return };
        match self.doc.resolve(e) {
            Obj::Name(_) => {}
            Obj::Dict(_) => {
                if let Some((eat, ed, _)) = self.enter(e, "an encoding", at) {
                    self.keys(&eat, ed, &["Type", "BaseEncoding", "Differences"]);
                }
            }
            _ => self.problem(format!(
                "{at} has an /Encoding that is neither a name nor a dictionary"
            )),
        }
    }

    fn cid_font(&mut self, v: &'a Obj, from: &str) {
        let Some((at, d, _)) = self.enter(v, "a descendant font", from) else {
            return;
        };
        if !matches!(
            self.doc.dget(d, "Subtype").name(),
            Some("CIDFontType0" | "CIDFontType2")
        ) {
            self.problem(format!("{at} is not a CIDFontType0 or CIDFontType2 font"));
        }
        self.keys(
            &at,
            d,
            &[
                "Type",
                "Subtype",
                "BaseFont",
                "CIDSystemInfo",
                "FontDescriptor",
                "DW",
                "W",
                "DW2",
                "W2",
                "CIDToGIDMap",
            ],
        );
        if let Some(fd) = d.get("FontDescriptor") {
            self.font_descriptor(fd, &at);
        }
        if let Some(c) = d.get("CIDSystemInfo") {
            self.shaped(c, &shapes::CID_SYSTEM_INFO, &format!("{at} /CIDSystemInfo"));
        }
        if let Some(m) = d.get("CIDToGIDMap") {
            if !matches!(self.doc.resolve(m), Obj::Name(n) if n == "Identity") {
                self.data_stream(m, "a CID-to-glyph map", &at);
            }
        }
    }

    fn font_descriptor(&mut self, v: &'a Obj, from: &str) {
        let Some((at, d, _)) = self.enter(v, "a font descriptor", from) else {
            return;
        };
        self.keys(
            &at,
            d,
            &[
                "Type",
                "FontName",
                "FontFamily",
                "FontStretch",
                "FontWeight",
                "Flags",
                "FontBBox",
                "ItalicAngle",
                "Ascent",
                "Descent",
                "Leading",
                "CapHeight",
                "XHeight",
                "StemV",
                "StemH",
                "AvgWidth",
                "MaxWidth",
                "MissingWidth",
                "FontFile",
                "FontFile2",
                "FontFile3",
                "CharSet",
                "Style",
                "Lang",
                "FD",
                "CIDSet",
            ],
        );
        if let Some(s) = d.get("CIDSet") {
            self.data_stream(s, "a CID set", &at);
        }
        if let Some(s) = d.get("Style") {
            self.shaped(s, &shapes::FONT_STYLE, &format!("{at} /Style"));
        }
        for key in ["FontFile", "FontFile2", "FontFile3"] {
            let Some(f) = d.get(key) else { continue };
            let Some((fat, fd, n)) = self.enter(f, "a font program", &at) else {
                continue;
            };
            let mut allowed = vec!["Length1", "Length2", "Length3", "Subtype", "Metadata"];
            allowed.extend(STREAM_KEYS);
            self.keys(&fat, fd, &allowed);
            if let Some(m) = fd.get("Metadata") {
                self.metadata(m, &fat);
            }
            let Some(n) = n.filter(|_| self.is_stream(n)) else {
                self.problem(format!("{fat} is not a stream"));
                continue;
            };
            if let Some((data, _)) = self.decoded(n, &fat, false) {
                let sub = self.doc.dget(fd, "Subtype").name().unwrap_or("").to_owned();
                let ok = match (key, sub.as_str()) {
                    ("FontFile", _) => data.starts_with(b"%!"),
                    ("FontFile2", _) => {
                        data.starts_with(&[0, 1, 0, 0]) || data.starts_with(b"true")
                    }
                    ("FontFile3", "Type1C" | "CIDFontType0C") => data.first() == Some(&1),
                    ("FontFile3", "OpenType") => {
                        data.starts_with(b"OTTO") || data.starts_with(&[0, 1, 0, 0])
                    }
                    _ => false,
                };
                if !ok {
                    self.problem(format!(
                        "{fat} does not start like a font program of its kind"
                    ));
                }
            }
        }
    }

    fn cmap(&mut self, v: &'a Obj, from: &str) {
        let Some((at, d, n)) = self.enter(v, "a character map", from) else {
            return;
        };
        let Some(n) = n.filter(|_| self.is_stream(n)) else {
            self.problem(format!("{at} is not a stream"));
            return;
        };
        let mut allowed = vec!["Type", "CMapName", "CIDSystemInfo", "WMode", "UseCMap"];
        allowed.extend(STREAM_KEYS);
        self.keys(&at, d, &allowed);
        if let Some(c) = d.get("CIDSystemInfo") {
            self.shaped_as(
                c,
                &shapes::CID_SYSTEM_INFOS,
                &format!("{at} /CIDSystemInfo"),
            );
        }
        if let Some(u) = d.get("UseCMap") {
            if !matches!(self.doc.resolve(u), Obj::Name(_)) {
                self.cmap(u, &at);
            }
        }
        if let Some((data, _)) = self.decoded(n, &at, false) {
            if !find(&data, b"begincmap")
                && !find(&data, b"beginbfchar")
                && !find(&data, b"beginbfrange")
            {
                self.problem(format!("{at} is not a character map"));
            }
        }
    }

    /// A stream of binary data that a structure names (a CID-to-glyph map, a CID set).
    fn data_stream(&mut self, v: &'a Obj, role: &'static str, from: &str) {
        let Some((at, d, n)) = self.enter(v, role, from) else {
            return;
        };
        let Some(n) = n.filter(|_| self.is_stream(n)) else {
            self.problem(format!("{at} is not a stream"));
            return;
        };
        self.keys(&at, d, &STREAM_KEYS);
        self.decoded(n, &at, false);
    }

    fn annotation(&mut self, v: &'a Obj, from: &str) {
        let Some((at, d, _)) = self.enter(v, "an annotation", from) else {
            return;
        };
        let sub = self.doc.dget(d, "Subtype").name().unwrap_or("").to_owned();
        if !matches!(
            sub.as_str(),
            "Text"
                | "Link"
                | "FreeText"
                | "Line"
                | "Square"
                | "Circle"
                | "Polygon"
                | "PolyLine"
                | "Highlight"
                | "Underline"
                | "Squiggly"
                | "StrikeOut"
                | "Stamp"
                | "Caret"
                | "Ink"
                | "Popup"
                | "Widget"
        ) {
            self.problem(format!(
                "{at} is an annotation of the subtype {}, which is outside the profile",
                if sub.is_empty() { "none" } else { &sub }
            ));
            self.enter_refused(d);
            return;
        }
        let mut allowed: Vec<&str> = ANNOT_KEYS.to_vec();
        if sub == "Widget" {
            allowed.extend(FIELD_KEYS);
        }
        self.keys(&at, d, &allowed);
        self.annotation_parts(&at, d);
        if sub == "Widget" {
            if let Some(p) = d.get("Parent") {
                self.field(p, &at, 0);
            }
            self.field_parts(&at, d);
        } else {
            for key in ["Popup", "IRT", "Parent"] {
                if let Some(p) = d.get(key) {
                    self.annotation(p, &at);
                }
            }
        }
    }

    /// The parts of an annotation: its appearances, actions and data.
    /// The plain values of a page, an annotation or a field held to their shapes (see
    /// [`shapes::PAGE_VALUES`]): text where a reader takes a name or numbers is refused.
    fn plain_values(&mut self, at: &str, d: &'a Obj, schema: &'static shapes::Schema) {
        for (k, x) in d.entries() {
            if let Some(shape) = schema.shape(k) {
                self.shaped_as(x, shape, &format!("{at} /{k}"));
            }
        }
    }

    fn annotation_parts(&mut self, at: &str, d: &'a Obj) {
        self.plain_values(at, d, &shapes::ANNOT_VALUES);
        for (key, schema) in [
            ("BS", &shapes::BORDER_STYLE),
            ("BE", &shapes::BORDER_EFFECT),
        ] {
            if let Some(x) = d.get(key) {
                self.shaped(x, schema, &format!("{at} /{key}"));
            }
        }
        if let Some(ap) = d.get("AP") {
            if let Some((aat, ad, _)) = self.enter(ap, "an appearance dictionary", at) {
                self.keys(&aat, ad, &["N", "R", "D"]);
                for (_, x) in ad.entries() {
                    match x {
                        Obj::Ref(n) if self.is_stream(Some(*n)) => self.form(x, &aat),
                        _ => match self.doc.resolve(x) {
                            sd @ Obj::Dict(states) if matches!(x, Obj::Ref(_)) => {
                                if let Obj::Ref(n) = x {
                                    self.roles
                                        .entry(*n)
                                        .or_default()
                                        .insert("appearance states");
                                }
                                self.enter_dict(sd);
                                for (_, s) in states {
                                    self.form(s, &aat);
                                }
                            }
                            sd @ Obj::Dict(states) => {
                                self.enter_dict(sd);
                                for (_, s) in states {
                                    self.form(s, &aat);
                                }
                            }
                            _ => self.problem(format!(
                                "{aat} holds something that is not an appearance"
                            )),
                        },
                    }
                }
            }
        }
        if let Some(mk) = d.get("MK") {
            if let Some((mat, md, _)) = self.enter(mk, "appearance characteristics", at) {
                self.keys(
                    &mat,
                    md,
                    &[
                        "R", "BC", "BG", "CA", "RC", "AC", "I", "RI", "IX", "IF", "TP",
                    ],
                );
                for key in ["I", "RI", "IX"] {
                    if let Some(f) = md.get(key) {
                        self.form(f, &mat);
                    }
                }
            }
        }
        if let Some(a) = d.get("A") {
            self.action(a, at, 0);
        }
        if let Some(aa) = d.get("AA") {
            self.actions(aa, at);
        }
        if let Some(p) = d.get("P") {
            if !matches!(p, Obj::Ref(_)) {
                self.problem(format!("{at} has a /P that is not a reference to a page"));
            }
        }
    }

    fn field_parts(&mut self, at: &str, d: &'a Obj) {
        self.plain_values(at, d, &shapes::FIELD_VALUES);
        if let Some(r) = d.get("DR") {
            self.resources(r, at);
        }
        if let Some(aa) = d.get("AA") {
            self.actions(aa, at);
        }
    }

    fn field(&mut self, v: &'a Obj, from: &str, depth: usize) {
        if depth > 32 {
            self.problem(format!("{from}: form fields are nested too deep"));
            return;
        }
        let is_widget = self.doc.resolve(v).get("Subtype").and_then(Obj::name) == Some("Widget");
        let Some((at, d, _)) = self.enter(v, "a form field", from) else {
            return;
        };
        let mut allowed: Vec<&str> = FIELD_KEYS.to_vec();
        if is_widget {
            allowed.extend(ANNOT_KEYS);
            self.annotation_parts(&at, d);
        }
        self.keys(&at, d, &allowed);
        self.field_parts(&at, d);
        if let Some(p) = d.get("Parent") {
            self.field(p, &at, depth + 1);
        }
        if let Some(kids) = d.get("Kids") {
            match self.doc.resolve(kids) {
                Obj::Array(list) => {
                    for k in list {
                        self.field(k, &at, depth + 1);
                    }
                }
                _ => self.problem(format!("{at} has /Kids that is not an array")),
            }
        }
    }

    fn acroform(&mut self, v: &'a Obj, from: &str) {
        let Some((at, d, _)) = self.enter(v, "the interactive form", from) else {
            return;
        };
        self.keys(
            &at,
            d,
            &[
                "Fields",
                "NeedAppearances",
                "SigFlags",
                "CO",
                "DR",
                "DA",
                "Q",
            ],
        );
        if let Some(r) = d.get("DR") {
            self.resources(r, &at);
        }
        for key in ["Fields", "CO"] {
            if let Some(f) = d.get(key) {
                match self.doc.resolve(f) {
                    Obj::Array(list) => {
                        for x in list {
                            self.field(x, &at, 0);
                        }
                    }
                    _ => self.problem(format!("{at} has /{key} that is not an array")),
                }
            }
        }
    }

    /// An additional-actions dictionary.
    fn actions(&mut self, v: &'a Obj, from: &str) {
        let Some((at, d, _)) = self.enter(v, "additional actions", from) else {
            return;
        };
        for (_, a) in d.entries() {
            self.action(a, &at, 0);
        }
    }

    fn action(&mut self, v: &'a Obj, from: &str, depth: usize) {
        if depth > 16 {
            self.problem(format!("{from}: actions are chained too deep"));
            return;
        }
        if let Obj::Array(list) = self.doc.resolve(v) {
            for a in list {
                self.action(a, from, depth + 1);
            }
            return;
        }
        let Some((at, d, _)) = self.enter(v, "an action", from) else {
            return;
        };
        let s = self.doc.dget(d, "S").name().unwrap_or("").to_owned();
        let keys: &[&str] = match s.as_str() {
            "GoTo" => &["Type", "S", "Next", "D", "SD"],
            "GoToR" => &["Type", "S", "Next", "F", "D", "NewWindow", "SD"],
            "URI" => &["Type", "S", "Next", "URI", "IsMap"],
            "Named" => &["Type", "S", "Next", "N"],
            "SubmitForm" => &["Type", "S", "Next", "F", "Fields", "Flags", "CharSet"],
            "ResetForm" => &["Type", "S", "Next", "Fields", "Flags"],
            "Hide" => &["Type", "S", "Next", "T", "H"],
            "SetOCGState" => &["Type", "S", "Next", "State", "PreserveRB"],
            other => {
                self.problem(format!(
                    "{at} is an action of the type {}, which is outside the profile",
                    if other.is_empty() { "none" } else { other }
                ));
                self.enter_refused(d);
                return;
            }
        };
        self.keys(&at, d, keys);
        for (k, x) in d.entries() {
            match k.as_str() {
                "Next" => self.action(x, &at, depth + 1),
                "S" | "Type" => {}
                _ => {}
            }
        }
    }

    // --- content --------------------------------------------------------------------------------

    /// A content stream: operators of the specification with their operands, and every resource
    /// it names in the resources it is drawn with.
    fn content(&mut self, at: &str, data: &[u8], res: Option<&Obj>) {
        let mut issues: Vec<String> = Vec::new();
        let mut names: Vec<(&'static str, Vec<u8>)> = Vec::new();
        let mut inline_data: Vec<Range<usize>> = Vec::new();
        // Where the property lists written in place begin (the only dictionaries content has).
        let mut properties: Vec<usize> = Vec::new();
        let base = data.as_ptr() as usize;
        for_each_op(data, &mut |op| {
            if let Some((_, image)) = op.inline {
                let s = (image.as_ptr() as usize).saturating_sub(base);
                inline_data.push(s..s + image.len());
            }
            let name = String::from_utf8_lossy(op.name).into_owned();
            if matches!(op.name, b"BX" | b"EX") {
                issues.push("a compatibility section (BX .. EX), in which a reader skips what it does not know".to_owned());
            } else if !crate::ops::is_known(op.name) {
                issues.push(format!(
                    "the operator {name}, which is not one of the specification"
                ));
            } else if op.bad {
                issues.push(format!(
                    "an operand of {name} that a strict reader does not accept"
                ));
            } else if let Some(p) = crate::ops::operand_problem(op) {
                issues.push(p);
            }
            if op.inline_unsure {
                issues.push("an inline image whose end is in doubt".to_owned());
            }
            // The strings that it shows or names: no other file in them.
            fn strings<'s>(a: &'s Operand, out: &mut Vec<&'s [u8]>) {
                match a {
                    Operand::Str(s) => out.push(s),
                    Operand::Array(items) => items.iter().for_each(|x| strings(x, out)),
                    _ => {}
                }
            }
            let mut list = Vec::new();
            op.args.iter().for_each(|a| strings(a, &mut list));
            for s in list {
                if let Some(what) = embedded_container(s).or_else(|| structure_keyword(s)) {
                    issues.push(format!("a string that holds {what}"));
                }
            }
            let first_name = || op.name_arg().map(<[u8]>::to_vec);
            match op.name {
                b"Do" => names.extend(first_name().map(|n| ("XObject", n))),
                b"Tf" => names.extend(first_name().map(|n| ("Font", n))),
                b"gs" => names.extend(first_name().map(|n| ("ExtGState", n))),
                b"sh" => names.extend(first_name().map(|n| ("Shading", n))),
                b"cs" | b"CS" => {
                    if let Some(n) = first_name() {
                        if !matches!(
                            n.as_slice(),
                            b"DeviceGray" | b"DeviceRGB" | b"DeviceCMYK" | b"Pattern"
                        ) {
                            names.push(("ColorSpace", n));
                        }
                    }
                }
                b"scn" | b"SCN" => {
                    if let Some(Operand::Name(n)) = op.args.last() {
                        names.push(("Pattern", n.clone()));
                    }
                }
                b"BDC" | b"DP" => match (op.args.first(), op.args.get(1)) {
                    (_, Some(Operand::Name(n))) => names.push(("Properties", n.clone())),
                    // A property list written in place is a dictionary of the file like any
                    // other: held to the list of its kind (a layer for `/OC`).
                    (Some(Operand::Name(tag)), Some(Operand::Dict(r))) => {
                        properties.push(r.start);
                        match pdfobj::parse(data, r.start) {
                            Some((d, end)) if end == r.end && d.is_dict() => {
                                let shape = shapes::marked_content(tag, &d);
                                for p in shapes::misfits(&d, shape, &|_| Obj::Null, "it") {
                                    issues.push(format!(
                                        "a property list in place (of /{}): {p}",
                                        String::from_utf8_lossy(tag)
                                    ));
                                }
                            }
                            _ => issues
                                .push("a property list in place that cannot be read".to_owned()),
                        }
                    }
                    _ => {}
                },
                b"BI" => {
                    if let Some((dict, image)) = op.inline {
                        if let Err(why) = inline_image(dict, image) {
                            issues.push(why);
                        }
                    }
                }
                _ => {}
            }
        });
        if let Some(why) = content_dict_lint(data, &inline_data, &properties) {
            issues.push(why);
        }
        if let Some(what) = comment_or_bad_string(data, &inline_data) {
            issues.push(what.to_owned());
        }
        for i in issues {
            self.problem(format!("{at}: its content has {i}"));
        }
        for (kind, name) in names {
            let name: String = name.iter().map(|b| char::from(*b)).collect();
            // A name whose entry is null, or a reference to an object that is not there, names
            // nothing.
            let found = res.is_some_and(|r| {
                !matches!(
                    self.doc
                        .resolve(self.doc.dget(r, kind))
                        .get(&name)
                        .map(|v| self.doc.resolve(v)),
                    None | Some(Obj::Null)
                )
            });
            if !found {
                let p = if res.is_none() {
                    format!(
                        "{at} draws the resource /{name} and has no /Resources of its own (it would take the resources of whoever draws it, so one operator could draw another object in each place)"
                    )
                } else {
                    format!(
                        "{at} draws the {kind} resource /{name}, which its resources do not have"
                    )
                };
                self.problem(p);
            }
        }
    }

    // --- after the structure ----------------------------------------------------------------------

    /// Every dictionary of every object, whatever its role: no banned key and no banned action.
    /// Optional content groups and membership dictionaries hold only the keys of the specification,
    /// at every level (see [`shapes`]).
    fn shaped_objects(&mut self) {
        let doc = self.doc;
        let resolve = |x: &Obj| doc.resolve(x).clone();
        let mut out = Vec::new();
        // Every `/OC` value, in place or by a reference, is a layer dictionary.
        fn oc_values<'v>(o: &'v Obj, depth: usize, out: &mut Vec<&'v Obj>) {
            if depth > 64 {
                return;
            }
            match o {
                Obj::Dict(d) => {
                    for (k, x) in d {
                        if k == "OC" {
                            out.push(x);
                        }
                        oc_values(x, depth + 1, out);
                    }
                }
                Obj::Array(a) => a.iter().for_each(|x| oc_values(x, depth + 1, out)),
                _ => {}
            }
        }
        let mut seen = shapes::Checked::default();
        for (n, o) in self.objects.iter() {
            let mut values = Vec::new();
            oc_values(&o.value, 0, &mut values);
            for x in values {
                out.extend(shapes::misfits_seen(
                    x,
                    &shapes::Shape::Layer,
                    &resolve,
                    &format!("the /OC of object {n}"),
                    &mut seen,
                ));
            }
            if let Some(schema) = shapes::schema_of_type(&o.value) {
                out.extend(shapes::misfits_seen(
                    &o.value,
                    &shapes::Shape::Dict(schema),
                    &resolve,
                    &format!("object {n} ({})", schema.name),
                    &mut seen,
                ));
            }
        }
        for p in out {
            self.problem(p);
        }
        self.went_through(seen, "a layer");
    }

    /// A dictionary held to the keys of the specification at every level (see [`shapes`]).
    fn shaped(&mut self, v: &'a Obj, schema: &'static shapes::Schema, at: &str) {
        self.shaped_as(v, &shapes::Shape::Dict(schema), at);
    }

    /// A value held to a shape (see [`shapes`]): what does not fit is a problem, the dictionaries
    /// it went through are entered, and the values it leaves to roles are read in them.
    fn shaped_as(&mut self, v: &'a Obj, shape: &shapes::Shape, at: &str) {
        let doc = self.doc;
        let resolve = |x: &Obj| doc.resolve(x).clone();
        let mut seen = shapes::Checked::default();
        for p in shapes::misfits_seen(v, shape, &resolve, at, &mut seen) {
            self.problem(p);
        }
        self.went_through(seen, at);
    }

    fn went_through(&mut self, seen: shapes::Checked, at: &str) {
        for p in &seen.dicts {
            self.enter_place(p);
        }
        for (k, _, p) in seen.roles {
            // The value in the file, at its place (so that what the role enters is that one).
            let Some(x) = self.at_place(&p) else {
                self.problem(format!(
                    "{at} has /{k}, which the profile cannot find in the file to read in its role"
                ));
                continue;
            };
            match k.as_str() {
                "A" | "NA" | "PA" => self.action(x, at, 0),
                "Metadata" => self.metadata(x, at),
                _ => self.problem(format!(
                    "{at} has /{k}, which no role of the profile reads there"
                )),
            }
        }
    }

    /// The dictionaries that a reader finds by their place and that hold no drawing (outlines,
    /// threads and beads, page labels, named destinations, the structure, navigation nodes,
    /// developer extensions, the document information, signature locks and seed values, file
    /// specifications of actions, marked-content properties): each held to its list (see
    /// [`shapes`]), in place and as the objects their references name.
    fn positioned(&mut self, trailer: &'a Obj) {
        let doc = self.doc;
        let resolve = |x: &Obj| doc.resolve(x).clone();
        let objects = self.objects;
        let mut roots: Vec<(&'a Obj, &'static shapes::Shape)> = Vec::new();
        shapes::trailer_roots(trailer, &mut roots);
        if let Some(cat) = trailer.get("Root").map(|r| doc.resolve(r)) {
            shapes::catalog_roots(cat, &|x| doc.resolve(x), &mut roots);
        }
        for (n, roles) in &self.roles {
            if roles.contains("a page") {
                shapes::page_roots(&objects[n].value, &mut roots);
            }
        }
        for o in objects.values() {
            shapes::keyed_roots(&o.value, &mut roots);
        }
        for (v, shape) in roots.clone() {
            self.shaped_as(v, shape, "a dictionary named by its place");
        }
        for (n, shape) in shapes::objects(&roots, &resolve) {
            let Some(o) = objects.get(&n) else {
                continue;
            };
            self.roles
                .entry(n)
                .or_default()
                .insert("held to a list by its place");
            self.shaped_as(&o.value, shape, &format!("object {n}"));
        }
    }

    /// The closed world: every dictionary of every object (and every dictionary inside one) is one
    /// that a role entered and held to a list of keys. A dictionary that no role reads could hold
    /// any key, and what a key of no list holds is not what the check reads.
    fn closed_world(&mut self, trailer: &'a Obj) {
        fn first_outside(
            c: &Checker<'_>,
            n: u32,
            o: &Obj,
            at: &mut Vec<shapes::Seg>,
            depth: usize,
        ) -> Option<String> {
            let here = |at: &[shapes::Seg]| {
                at.iter()
                    .map(|s| match s {
                        shapes::Seg::Key(k) => format!(" /{k}"),
                        shapes::Seg::Index(i) => format!(" [{i}]"),
                    })
                    .collect::<String>()
            };
            if depth > 64 {
                return Some(here(at));
            }
            match o {
                Obj::Dict(d) => {
                    // Entered at this place: an equal dictionary elsewhere does not count.
                    if !c.entered.contains(&(n, at.clone())) {
                        return Some(here(at));
                    }
                    for (k, x) in d {
                        at.push(shapes::Seg::Key(k.clone()));
                        let r = first_outside(c, n, x, at, depth + 1);
                        at.pop();
                        if r.is_some() {
                            return r;
                        }
                    }
                    None
                }
                Obj::Array(a) => {
                    for (i, x) in a.iter().enumerate() {
                        at.push(shapes::Seg::Index(i));
                        let r = first_outside(c, n, x, at, depth + 1);
                        at.pop();
                        if r.is_some() {
                            return r;
                        }
                    }
                    None
                }
                _ => None,
            }
        }
        // An object that nothing uses is refused as an orphan (see `orphans`), whatever it holds.
        let reached = reached(self.objects, trailer);
        let mut found = Vec::new();
        for (n, o) in self.objects {
            // A stream that no role explains is refused as such (see `orphans`).
            if !reached.contains(n) || (o.body.is_some() && !self.roles.contains_key(n)) {
                continue;
            }
            if let Some(at) = first_outside(self, *n, &o.value, &mut Vec::new(), 0) {
                found.push((*n, at));
            }
        }
        for (n, at) in found {
            let place = if at.is_empty() {
                String::new()
            } else {
                format!(" (at{at})")
            };
            self.problem(format!(
                "object {n} holds a dictionary{place} that no role of the profile enters, so no list holds its keys"
            ));
        }
    }

    fn banned(&mut self) {
        fn each(o: &Obj, out: &mut Vec<String>) {
            match o {
                Obj::Dict(d) => {
                    for (k, x) in d {
                        if let Some((_, what)) = BANNED.iter().find(|(b, _)| b == k) {
                            out.push(format!("/{k} ({what})"));
                        }
                        // The kind of a dictionary is a name written in place: a reference to a
                        // name would let a reader see a kind that a reader of names alone does
                        // not (read below, where references can be followed).
                        if let (true, Obj::Ref(t)) = (KIND_KEYS.contains(&k.as_str()), x) {
                            out.push(format!("KIND {t} {k}"));
                        }
                        if let (true, Obj::Name(s)) = (k == "S", x) {
                            if BANNED_ACTIONS.contains(&s.as_str()) {
                                out.push(format!("an action of the type {s}"));
                            }
                        }
                        each(x, out);
                    }
                }
                Obj::Array(a) => a.iter().for_each(|x| each(x, out)),
                _ => {}
            }
        }
        let mut found = Vec::new();
        for (n, o) in self.objects {
            let mut list = Vec::new();
            each(&o.value, &mut list);
            found.extend(list.into_iter().map(|w| (*n, w)));
        }
        for (n, what) in found {
            if let Some(rest) = what.strip_prefix("KIND ") {
                let mut parts = rest.split(' ');
                let target = parts.next().and_then(|t| t.parse::<u32>().ok());
                let key = parts.next().unwrap_or("");
                if target.is_some_and(|t| matches!(self.doc.resolve(&Obj::Ref(t)), Obj::Name(_))) {
                    self.problem(format!(
                        "object {n} has its kind /{key} given by a reference to a name, which is outside the profile"
                    ));
                }
                continue;
            }
            self.problem(format!(
                "object {n} has {what}, which is outside the profile"
            ));
        }
    }

    /// Objects that nothing uses, and streams that no structure explains.
    fn orphans(&mut self, trailer: &'a Obj) {
        fn refs(o: &Obj, out: &mut Vec<u32>) {
            match o {
                Obj::Ref(n) => out.push(*n),
                Obj::Dict(d) => d.iter().for_each(|(_, x)| refs(x, out)),
                Obj::Array(a) => a.iter().for_each(|x| refs(x, out)),
                _ => {}
            }
        }
        // Every object that a chain of references from the trailer reaches.
        let mut reached: BTreeSet<u32> = BTreeSet::new();
        let mut todo = Vec::new();
        refs(trailer, &mut todo);
        while let Some(n) = todo.pop() {
            if let Some(o) = self.objects.get(&n) {
                if reached.insert(n) {
                    refs(&o.value, &mut todo);
                }
            }
        }
        // An XMP stream that document data names (the usage of an optional-content group, say) is
        // checked as XMP.
        let xmp: Vec<u32> = self
            .objects
            .iter()
            .filter(|(n, o)| {
                o.body.is_some()
                    && reached.contains(n)
                    && !self.roles.contains_key(n)
                    && o.value.get("Type").and_then(Obj::name) == Some("Metadata")
                    && o.value.get("Subtype").and_then(Obj::name) == Some("XML")
            })
            .map(|(n, _)| *n)
            .collect();
        for n in xmp {
            if let Some(e) = self.enter_object(n, "XMP metadata") {
                self.metadata_in(e);
            }
        }
        let streams: Vec<u32> = self
            .objects
            .iter()
            .filter(|(n, o)| o.body.is_some() && reached.contains(n) && !self.roles.contains_key(n))
            .map(|(n, _)| *n)
            .collect();
        for n in streams {
            self.problem(format!(
                "object {n} is a stream that no structure of the profile explains (data that a key the profile does not read names), so nothing tells what it holds"
            ));
        }
        let unused: Vec<u32> = self
            .objects
            .keys()
            .copied()
            .filter(|n| !reached.contains(n))
            .collect();
        for n in unused {
            // PDFium keeps the cross-reference stream of an input that had one as an object of
            // its own. Its entries are bytes that no role explains (they can hold anything, and
            // they give the sizes of the objects of the input), so it is no more allowed than any
            // other orphan: the engine must not write it.
            let xref = self.objects[&n].body.is_some()
                && self.objects[&n].value.get("Type").and_then(Obj::name) == Some("XRef");
            if xref {
                self.problem(format!(
                    "object {n} is used by nothing in the document; it is a cross-reference stream left from the file that was read (PDFium keeps it), whose entries no role explains and which gives the sizes of the objects of that file"
                ));
            } else {
                self.problem(format!(
                    "object {n} is used by nothing in the document (an orphan): a reader does not show it, and what it holds is not what the regions and pages are checked on"
                ));
            }
        }
    }

    /// Every string of every object: no other file inside it.
    fn strings(&mut self) {
        fn each(o: &Obj, out: &mut Vec<Vec<u8>>) {
            match o {
                Obj::Str(s) if s.len() >= 4 => out.push(s.clone()),
                Obj::Array(a) => a.iter().for_each(|x| each(x, out)),
                Obj::Dict(d) => d.iter().for_each(|(_, x)| each(x, out)),
                _ => {}
            }
        }
        let mut found: Vec<(u32, &'static str)> = Vec::new();
        for (n, o) in self.objects {
            let mut list = Vec::new();
            each(&o.value, &mut list);
            for s in list {
                if let Some(what) = embedded_container(&s).or_else(|| structure_keyword(&s)) {
                    found.push((*n, what));
                }
            }
        }
        for (n, what) in found {
            self.problem(format!(
                "a string of object {n} holds {what}, which the check does not open and search"
            ));
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ImageUse {
    Image,
    SoftMask,
    Stencil,
}

/// The objects that a chain of references from the trailer reaches.
fn reached(objects: &BTreeMap<u32, Object>, trailer: &Obj) -> BTreeSet<u32> {
    fn refs(o: &Obj, out: &mut Vec<u32>) {
        match o {
            Obj::Ref(n) => out.push(*n),
            Obj::Dict(d) => d.iter().for_each(|(_, x)| refs(x, out)),
            Obj::Array(a) => a.iter().for_each(|x| refs(x, out)),
            _ => {}
        }
    }
    let mut reached = BTreeSet::new();
    let mut todo = Vec::new();
    refs(trailer, &mut todo);
    while let Some(n) = todo.pop() {
        if let Some(o) = objects.get(&n) {
            if reached.insert(n) {
                refs(&o.value, &mut todo);
            }
        }
    }
    reached
}

/// Where each dictionary and array of the objects of the file is, by its address: the object and
/// the keys and indices down to it. Both readings of the objects are mapped (the objects the
/// structure is read from, and every copy the scan for objects found, which `Doc::resolve` gives),
/// so that what a role enters is tied to its place whichever reading handed it over.
fn value_places(
    objects: &BTreeMap<u32, Object>,
    doc: &Doc<'_>,
) -> HashMap<usize, (u32, Vec<shapes::Seg>)> {
    fn walk(
        n: u32,
        v: &Obj,
        path: &mut Vec<shapes::Seg>,
        out: &mut HashMap<usize, (u32, Vec<shapes::Seg>)>,
        depth: usize,
    ) {
        if depth > 64 {
            return;
        }
        match v {
            Obj::Dict(d) => {
                out.insert(v as *const Obj as usize, (n, path.clone()));
                for (k, x) in d {
                    path.push(shapes::Seg::Key(k.clone()));
                    walk(n, x, path, out, depth + 1);
                    path.pop();
                }
            }
            Obj::Array(a) => {
                out.insert(v as *const Obj as usize, (n, path.clone()));
                for (i, x) in a.iter().enumerate() {
                    path.push(shapes::Seg::Index(i));
                    walk(n, x, path, out, depth + 1);
                    path.pop();
                }
            }
            _ => {}
        }
    }
    let mut out = HashMap::new();
    for (n, o) in objects {
        walk(*n, &o.value, &mut Vec::new(), &mut out, 0);
    }
    for e in doc.entries() {
        walk(e.num, &e.value, &mut Vec::new(), &mut out, 0);
    }
    out
}

fn find(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

/// Whether a value holds a reference `N G R` anywhere.
fn holds_ref(o: &Obj) -> bool {
    match o {
        Obj::Ref(_) => true,
        Obj::Array(a) => a.iter().any(holds_ref),
        Obj::Dict(d) => d.iter().any(|(_, v)| holds_ref(v)),
        _ => false,
    }
}

/// A dictionary in content (the properties of marked content) that names a key twice, has a name
/// with a bad `#` escape, or a reference: what it is, or `None`. Strings and the data of inline
/// images are skipped; a string that does not end is left to [`comment_or_bad_string`]. A
/// dictionary that does not begin at one of `properties` (the property lists of `BDC` and `DP`) is
/// one that no role of content reads, and is refused too.
fn content_dict_lint(data: &[u8], inline: &[Range<usize>], properties: &[usize]) -> Option<String> {
    // The inline images are in the order of the stream.
    let mut next = 0;
    let mut i = 0;
    while i < data.len() {
        while next < inline.len() && inline[next].end <= i {
            next += 1;
        }
        if let Some(r) = inline.get(next).filter(|r| r.start <= i) {
            i = r.end;
            continue;
        }
        match data[i] {
            b'(' => {
                i = crate::strings::parse_literal(data, i).map_or(i + 1, |(_, end, _)| end);
            }
            b'<' if data.get(i + 1) == Some(&b'<') => match pdfobj::parse_lint(data, i) {
                Some((d, end, lint)) => {
                    if !lint.dup_keys.is_empty() {
                        return Some(format!(
                            "a dictionary that names the key /{} more than once",
                            lint.dup_keys[0]
                        ));
                    }
                    if let Some(n) = lint.bad_escapes.first() {
                        return Some(format!(
                            "a dictionary with the name /{n}, whose # is not followed by two hex digits"
                        ));
                    }
                    if !lint.ref_gens.is_empty() || holds_ref(&d) {
                        return Some("a dictionary with a reference (content has no objects to refer to, and readers take `N G R` there in their own ways)".to_owned());
                    }
                    if !properties.contains(&i) {
                        return Some("a dictionary that is no property list of marked content (BDC, DP), so no role reads it".to_owned());
                    }
                    i = end.max(i + 2);
                }
                None => return Some("a dictionary that cannot be read (readers end it in their own ways, and PDFium may draw what the others take for the dictionary)".to_owned()),
            },
            b'<' => i = crate::strings::parse_hex(data, i).map_or(i + 1, |(_, end)| end),
            // Strings, hex strings and dictionaries are skipped whole, so a `>` here closes nothing.
            b'>' => {
                return Some(
                    "a > that closes no dictionary or hex string (readers end the dictionary before it in their own ways)"
                        .to_owned(),
                )
            }
            _ => i += 1,
        }
    }
    None
}

/// A comment in content (a `%` outside strings and the data of inline images), or a string that
/// does not end (after which a reader may take anything for a comment): what it is, or `None`. The
/// `<<` and `>>` of a dictionary (the properties of marked content, `/P <</MCID 0>> BDC`) are no
/// strings.
fn comment_or_bad_string(data: &[u8], inline: &[Range<usize>]) -> Option<&'static str> {
    let mut next = 0;
    let mut i = 0;
    while i < data.len() {
        while next < inline.len() && inline[next].end <= i {
            next += 1;
        }
        if let Some(r) = inline.get(next).filter(|r| r.start <= i) {
            i = r.end;
            continue;
        }
        match data[i] {
            b'(' => match crate::strings::parse_literal(data, i) {
                Some((_, end, _)) => i = end,
                None => return Some("a string that does not end"),
            },
            b'<' if data.get(i + 1) == Some(&b'<') => i += 2,
            b'<' => match crate::strings::parse_hex(data, i) {
                Some((_, end)) => i = end,
                None => return Some("a hex string that does not end or holds a character that is no hex digit"),
            },
            b'%' => {
                return Some(
                    "a comment, which a reader skips and a scan of the bytes may not (PDFium writes none)",
                )
            }
            _ => i += 1,
        }
    }
    None
}

/// The syntax of a file inside data (an object header `N G obj`, `endobj`, `stream` after a
/// dictionary, `endstream`, a cross-reference table, a trailer, `startxref`, `%%EOF`): what each
/// one that the data holds is, in this order, or `None`. The layers that scan the bytes find
/// objects and streams by these keywords, also inside decoded data.
fn structure_keyword(d: &[u8]) -> Option<&'static str> {
    structure_keywords(d).into_iter().next()
}

/// Every kind of file syntax that `d` holds (see [`structure_keyword`]). All of them, so that a
/// keyword that a place may hold (`%%EOF` at the end of a character map) does not hide another.
fn structure_keywords(d: &[u8]) -> Vec<&'static str> {
    let mut out = Vec::new();
    for (k, what) in [
        (b"endobj".as_slice(), "the keyword endobj"),
        (b"endstream", "the keyword endstream"),
        (b"startxref", "the keyword startxref"),
        (b"%%EOF", "an end-of-file marker"),
    ] {
        if find(d, k) {
            out.push(what);
        }
    }
    let ws = |c: u8| crate::strings::is_space(c);
    let after_ws = |mut j: usize| {
        while j < d.len() && ws(d[j]) {
            j += 1;
        }
        j
    };
    if crate::find::find_all(d, b"trailer")
        .into_iter()
        .any(|p| d[after_ws(p + 7)..].starts_with(b"<<"))
    {
        out.push("a trailer");
    }
    // `>> stream` and an end of line: the start of a stream.
    if crate::find::find_all(d, b">>").into_iter().any(|p| {
        let j = after_ws(p + 2);
        d[j..].starts_with(b"stream") && matches!(d.get(j + 6), Some(b'\r' | b'\n'))
    }) {
        out.push("the keyword stream after a dictionary");
    }
    // `xref`, an end of line and `first count`: a cross-reference table.
    if crate::find::find_all(d, b"xref").into_iter().any(|p| {
        let before_ok = p == 0 || !d[p - 1].is_ascii_alphanumeric();
        let mut j = p + 4;
        if !matches!(d.get(j), Some(b'\r' | b'\n')) {
            return false;
        }
        j = after_ws(j);
        before_ok && d.get(j).is_some_and(u8::is_ascii_digit)
    }) {
        out.push("a cross-reference table");
    }
    for p in crate::find::find_all(d, b"obj") {
        if d.get(p + 3).is_some_and(|c| c.is_ascii_alphanumeric()) {
            continue;
        }
        // `N G obj`, read backwards.
        let mut j = p;
        let mut ok = true;
        for _ in 0..2 {
            let end = j;
            while j > 0 && ws(d[j - 1]) {
                j -= 1;
            }
            let digits_end = j;
            while j > 0 && d[j - 1].is_ascii_digit() {
                j -= 1;
            }
            if j == digits_end || digits_end == end {
                ok = false;
                break;
            }
        }
        if ok && (j == 0 || !d[j - 1].is_ascii_alphanumeric()) {
            out.push("an object header (N G obj)");
            break;
        }
    }
    out
}

/// Whether decoded data holds `obj` as a word (followed by white space, a delimiter or the end, and
/// not the end of `endobj`) that is not the end of an object header [`structure_keywords`] finds.
/// The self-check reads stream data that holds `obj` as a file inside the file, and every such word
/// is to it an object header: one whose number it cannot read leaves the file unchecked.
fn obj_word(d: &[u8]) -> bool {
    if structure_keywords(d).contains(&"an object header (N G obj)") {
        return false;
    }
    crate::find::find_all(d, b"obj").into_iter().any(|p| {
        let word = d
            .get(p + 3)
            .is_none_or(|c| crate::strings::is_space(*c) || crate::strings::is_delim(*c));
        word && !(p >= 3 && &d[p - 3..p] == b"end")
    })
}

/// An inline image inside the profile: 8-bit gray or RGB (or a 1-bit stencil), no `/Decode`, no
/// filter or Flate, data as long as the image.
fn inline_image(dict: &[u8], data: &[u8]) -> Result<(), String> {
    let text = [b"<< ".as_slice(), dict, b" >>"].concat();
    let Some((d, _, lint)) = pdfobj::parse_lint(&text, 0) else {
        return Err("an inline image whose dictionary cannot be read".to_owned());
    };
    if let Some(k) = lint.dup_keys.first() {
        return Err(format!(
            "an inline image whose dictionary names the key /{k} more than once"
        ));
    }
    if let Some(n) = lint.bad_escapes.first() {
        return Err(format!(
            "an inline image whose dictionary has the name /{n}, whose # is not followed by two hex digits"
        ));
    }
    // A reference, of any generation: content has no objects to refer to, and PDFium ends the
    // dictionary at it and reads the samples from there, where Poppler reads them after `ID`.
    if !lint.ref_gens.is_empty() || holds_ref(&d) {
        return Err(
            "an inline image whose dictionary holds a reference (PDFium ends the dictionary there and reads other samples than Poppler)"
                .to_owned(),
        );
    }
    // A key and its abbreviation are one key named twice: readers take one or the other.
    for (a, b) in [
        ("W", "Width"),
        ("H", "Height"),
        ("BPC", "BitsPerComponent"),
        ("CS", "ColorSpace"),
        ("IM", "ImageMask"),
        ("F", "Filter"),
        ("I", "Interpolate"),
        ("L", "Length"),
        ("D", "Decode"),
        ("DP", "DecodeParms"),
    ] {
        if d.get(a).is_some() && d.get(b).is_some() {
            return Err(format!(
                "an inline image whose dictionary has both /{a} and /{b}"
            ));
        }
    }
    let get = |a: &str, b: &str| d.get(a).or_else(|| d.get(b)).cloned();
    for (k, _) in d.entries() {
        if !matches!(
            k.as_str(),
            "W" | "Width"
                | "H"
                | "Height"
                | "BPC"
                | "BitsPerComponent"
                | "CS"
                | "ColorSpace"
                | "IM"
                | "ImageMask"
                | "F"
                | "Filter"
                | "I"
                | "Interpolate"
                | "L"
                | "Length"
        ) {
            return Err(format!("an inline image with the key /{k}"));
        }
    }
    let stencil = matches!(get("IM", "ImageMask"), Some(Obj::Bool(true)));
    let (w, h) = (
        get("W", "Width").and_then(|v| v.int()).unwrap_or(0),
        get("H", "Height").and_then(|v| v.int()).unwrap_or(0),
    );
    if w <= 0 || h <= 0 || w > 10_000 || h > 10_000 {
        return Err("an inline image without a size".to_owned());
    }
    let bits = get("BPC", "BitsPerComponent").and_then(|v| v.int());
    let ncomp = if stencil {
        if !matches!(bits, None | Some(1)) || get("CS", "ColorSpace").is_some() {
            return Err("an inline stencil mask with a colour space or more than 1 bit".to_owned());
        }
        1
    } else {
        if bits != Some(8) {
            return Err("an inline image of other than 8 bits per component".to_owned());
        }
        match get("CS", "ColorSpace").as_ref().and_then(Obj::name) {
            Some("G" | "DeviceGray") => 1,
            Some("RGB" | "DeviceRGB") => 3,
            _ => return Err("an inline image of a colour space other than gray or RGB".to_owned()),
        }
    };
    let want = (w as usize * ncomp * if stencil { 1 } else { 8 }).div_ceil(8) * h as usize;
    let decoded = match get("F", "Filter").as_ref().map(|f| match f {
        Obj::Array(a) if a.len() == 1 => a[0].clone(),
        other => other.clone(),
    }) {
        None => data.to_vec(),
        Some(Obj::Name(n)) if n == "Fl" || n == "FlateDecode" => inflate_exact(data)?,
        Some(_) => return Err("an inline image with a filter other than Flate".to_owned()),
    };
    // The data ends where the image ends, give or take the white space before `EI`.
    let extra = decoded.len().checked_sub(want);
    if !matches!(extra, Some(0..=1)) {
        return Err(format!(
            "an inline image whose data is {} bytes for {want} bytes of samples",
            decoded.len()
        ));
    }
    if let Some(what) = embedded_container(&decoded) {
        return Err(format!("an inline image that holds {what}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_box_of_a_page_is_its_crop_box_within_its_media_box_or_none() {
        let boxes = |pages: &str, page: &str| -> Option<[f64; 4]> {
            let p = format!("<</Type/Page/Parent 2 0 R{page}>>");
            let k = format!("<</Type/Pages/Kids[3 0 R]/Count 1{pages}>>");
            let objs: Vec<(u32, &[u8])> = vec![
                (1, b"<</Type/Catalog/Pages 2 0 R>>"),
                (2, k.as_bytes()),
                (3, p.as_bytes()),
                (4, b"[0 0 300 200]"),
            ];
            let f = file(&objs, "", b"");
            let doc = Doc::scan(&f);
            let pages = doc.pages();
            page_box(&doc, pages[0].0)
        };
        assert_eq!(
            boxes("", "/MediaBox[0 0 612 792]"),
            Some([0.0, 0.0, 612.0, 792.0])
        );
        // In any order, inherited, and through a reference.
        assert_eq!(
            boxes("", "/MediaBox[612 792 0 0]"),
            Some([0.0, 0.0, 612.0, 792.0])
        );
        assert_eq!(
            boxes("/MediaBox[0 0 100 50]", ""),
            Some([0.0, 0.0, 100.0, 50.0])
        );
        assert_eq!(boxes("", "/MediaBox 4 0 R"), Some([0.0, 0.0, 300.0, 200.0]));
        // The crop box within the media box; one of other than four numbers counts as none.
        assert_eq!(
            boxes("", "/MediaBox[0 0 612 792]/CropBox[-10 100 400 900]"),
            Some([0.0, 100.0, 400.0, 792.0])
        );
        assert_eq!(
            boxes("", "/MediaBox[0 0 612 792]/CropBox[0 0 400]"),
            Some([0.0, 0.0, 612.0, 792.0])
        );
        // No media box, one that is empty or not of four numbers, a crop box apart from it or
        // meeting it on an edge only.
        assert_eq!(boxes("", ""), None);
        assert_eq!(boxes("", "/MediaBox null"), None);
        assert_eq!(boxes("", "/MediaBox[0 0 0 0]"), None);
        assert_eq!(boxes("", "/MediaBox[0 0 612 0]"), None);
        assert_eq!(boxes("", "/MediaBox[0 0 0 792]"), None);
        assert_eq!(boxes("", "/MediaBox[0 0 612]"), None);
        assert_eq!(
            boxes("", "/MediaBox[0 0 612 792]/CropBox[700 800 900 900]"),
            None
        );
        assert_eq!(
            boxes("", "/MediaBox[0 0 612 792]/CropBox[612 0 700 792]"),
            None
        );
        assert_eq!(
            boxes("", "/MediaBox[0 0 612 792]/CropBox[0 792 612 900]"),
            None
        );
    }

    fn file(objs: &[(u32, &[u8])], trailer: &str, tail: &[u8]) -> Vec<u8> {
        let mut out = b"%PDF-1.7\r\n%\xA1\xB3\xC5\xD7\r\n".to_vec();
        let mut offs = BTreeMap::new();
        for (n, body) in objs {
            offs.insert(*n, out.len());
            out.extend(format!("{n} 0 obj\r\n").into_bytes());
            out.extend_from_slice(body);
            out.extend_from_slice(b"\r\nendobj\r\n");
        }
        let size = offs.keys().max().unwrap() + 1;
        let x = out.len();
        out.extend(format!("xref\r\n0 {size}\r\n0000000000 65535 f\r\n").into_bytes());
        for i in 1..size {
            match offs.get(&i) {
                Some(o) => out.extend(format!("{o:010} 00000 n\r\n").into_bytes()),
                None => out.extend(b"0000000000 65535 f\r\n"),
            }
        }
        out.extend(format!("trailer\r\n<</Root 1 0 R /Size {size}{trailer}/ID[<01><01>]>>\r\nstartxref\r\n{x}\r\n%%EOF\r\n").into_bytes());
        out.extend_from_slice(tail);
        out
    }

    fn page(content: &[u8]) -> Vec<(u32, Vec<u8>)> {
        let mut s = format!("<</Length {}>>stream\r\n", content.len()).into_bytes();
        s.extend_from_slice(content);
        s.extend_from_slice(b"\r\nendstream");
        vec![
            (1, b"<</Pages 2 0 R /Type/Catalog>>".to_vec()),
            (2, b"<</Count 1/Kids[ 3 0 R ]/Type/Pages>>".to_vec()),
            (3, b"<</Contents 4 0 R /MediaBox[ 0 0 612 792]/Parent 2 0 R /Resources<<>>/Type/Page>>".to_vec()),
            (4, s),
        ]
    }

    fn build(objs: &[(u32, Vec<u8>)], trailer: &str, tail: &[u8]) -> Vec<u8> {
        let v: Vec<(u32, &[u8])> = objs.iter().map(|(n, b)| (*n, b.as_slice())).collect();
        file(&v, trailer, tail)
    }

    #[test]
    fn a_file_in_the_shape_that_pdfium_writes_is_inside() {
        let p = problems(&build(&page(b"0 g 72 400 50 50 re f"), "", b""));
        assert!(p.is_empty(), "{p:?}");
        // Marked content with inline property lists, as a tagged page has it: no comment.
        let p = problems(&build(
            &page(b"/P <</MCID 0>> BDC 0 g 72 400 50 50 re f EMC /Artifact <</Type /Pagination>> BDC EMC"),
            "",
            b"",
        ));
        assert!(p.is_empty(), "{p:?}");
    }

    #[test]
    fn each_thing_outside_the_shape_is_a_problem() {
        let base = page(b"0 g 72 400 50 50 re f");
        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("garbage after %%EOF", build(&base, "", b"\x00junk")),
            ("prev", build(&base, " /Prev 10", b"")),
            ("orphan", {
                let mut o = base.clone();
                o.push((5, b"<</Length 3>>stream\r\nabc\r\nendstream".to_vec()));
                build(&o, "", b"")
            }),
            ("comment", {
                let mut o = base.clone();
                o[0].1 = b"<</Pages 2 0 R % hi\r\n/Type/Catalog>>".to_vec();
                build(&o, "", b"")
            }),
            (
                "operator",
                build(&page(b"0 g 72 400 50 50 re f BX zork EX"), "", b""),
            ),
            ("unknown resource", build(&page(b"/X0 Do"), "", b"")),
            ("length in a string", {
                let mut o = base.clone();
                o[3].1 =
                    b"<</A (/Length 1)/Length 21>>stream\r\n0 g 72 400 50 50 re f\r\nendstream"
                        .to_vec();
                build(&o, "", b"")
            }),
            ("a header of no version of PDF", {
                let mut f = build(&base, "", b"");
                f[5..8].copy_from_slice(b"1.9");
                f
            }),
            ("a comment line after the header that is not high bytes", {
                let f = build(&base, "", b"");
                let text = String::from_utf8_lossy(&f).into_owned();
                let at = text.find("1 0 obj").unwrap();
                let mut g = b"%PDF-1.7\r\n%comment\r\n".to_vec();
                g.extend_from_slice(&f[at..]);
                g
            }),
            ("a key twice", {
                let mut o = base.clone();
                o[0].1 = b"<</PageMode/UseNone/Pages 2 0 R /PageMode/UseOutlines/Type/Catalog>>"
                    .to_vec();
                build(&o, "", b"")
            }),
            (
                "a key twice in the trailer",
                build(&base, " /Root 1 0 R", b""),
            ),
            ("a name with a bad # escape", {
                let mut o = base.clone();
                o[0].1 = b"<</PageMode/Use#4GNone/Pages 2 0 R /Type/Catalog>>".to_vec();
                build(&o, "", b"")
            }),
            (
                "marked-content properties that do not end",
                build(
                    &page(b"/P <</MCID 0 BDC 0 g 72 400 50 50 re f EMC"),
                    "",
                    b"",
                ),
            ),
            (
                "a >> that closes nothing",
                build(
                    &page(b"/P <</MCID 0>>>> BDC 0 g 72 400 50 50 re f EMC"),
                    "",
                    b"",
                ),
            ),
            (
                "a reference in an inline image",
                build(
                    &page(b"BI /W 1 /H 1 /BPC 8 /CS /G /I 5 0 R ID \x00 EI"),
                    "",
                    b"",
                ),
            ),
            (
                "a reference in marked-content properties",
                build(
                    &page(b"/P <</X 5 0 R>> BDC EMC 0 g 72 400 50 50 re f"),
                    "",
                    b"",
                ),
            ),
            (
                "a name with a bad # escape in marked-content properties",
                build(
                    &page(b"/P <</Alt /Ola#2GNordmann>> BDC EMC 0 g 72 400 50 50 re f"),
                    "",
                    b"",
                ),
            ),
            ("a reference of generation 1", {
                let mut o = base.clone();
                o[0].1 = b"<</Pages 2 1 R /Type/Catalog>>".to_vec();
                build(&o, "", b"")
            }),
            ("a key twice in marked-content properties", {
                build(
                    &page(b"/P <</MCID 0 /MCID 1>> BDC EMC 0 g 72 400 50 50 re f"),
                    "",
                    b"",
                )
            }),
            ("an inline image with /W and /Width", {
                build(
                    &page(b"BI /W 1 /Width 1 /H 1 /BPC 8 /CS /G ID \x00 EI"),
                    "",
                    b"",
                )
            }),
            ("a leftover cross-reference stream", {
                let mut o = base.clone();
                o.push((
                    5,
                    b"<</Type/XRef/W[1 1 1]/Size 1/Index[0 1]/Length 3>>stream\r\n\x00\x00\x00\r\nendstream"
                        .to_vec(),
                ));
                build(&o, "", b"")
            }),
        ];
        for (what, f) in cases {
            assert!(
                !problems(&f).is_empty(),
                "{what} must be outside the profile"
            );
        }
        // An object of generation 1, and the table that says so.
        let f = build(&page(b"0 g 72 400 50 50 re f"), "", b"");
        let text = String::from_utf8_lossy(&f).into_owned();
        let at = text.find("2 0 obj").unwrap();
        let entry = format!("{at:010} 00000 n");
        let gen1 = text
            .replacen("2 0 obj", "2 1 obj", 1)
            .replacen("/Pages 2 0 R", "/Pages 2 1 R", 1)
            .replacen(&entry, &format!("{at:010} 00001 n"), 1);
        let p = problems(gen1.as_bytes());
        assert!(p.iter().any(|x| x.contains("generation 1")), "{p:?}");
    }

    #[test]
    fn property_lists_in_content_and_plain_values_are_held_to_their_shapes() {
        let inside = |content: &[u8]| {
            let p = problems(&build(&page(content), "", b""));
            assert!(p.is_empty(), "{}: {p:?}", String::from_utf8_lossy(content));
        };
        let outside = |content: &[u8], what: &str| {
            let p = problems(&build(&page(content), "", b""));
            assert!(
                p.iter().any(|x| x.contains(what)),
                "{}: expected {what:?} in {p:?}",
                String::from_utf8_lossy(content)
            );
        };
        inside(b"/Span <</ActualText (Hello)/Lang (en)>> BDC 0 g 72 400 50 50 re f EMC");
        inside(b"/Artifact <</Type /Pagination/Subtype /Header/Attached [/Top]/BBox [0 0 10 10]>> BDC EMC");
        inside(b"/OC <</Type /OCG/Name (Layer)>> BDC 0 g 72 400 50 50 re f EMC");
        for (content, what) in [
            (
                &b"/Span <</ActualText (Hello)/AcmeNote (Secret)>> BDC EMC"[..],
                "/AcmeNote",
            ),
            (b"/Acme <</AcmeNote (Secret)>> DP", "/AcmeNote"),
            (
                b"/OC <</Type /OCG/Name (Layer)/AcmeNote (Secret)>> BDC EMC",
                "/AcmeNote",
            ),
            (b"/OC <</Name (Layer)/Usage <</Acme 1>>>> BDC EMC", "/Acme"),
            (b"/Artifact <</Type /Secret>> BDC EMC", "/Type"),
            // A dictionary that no operator takes as its property list.
            (
                b"0 g 72 400 50 50 re f <</AcmeNote (Secret)>>",
                "no property list",
            ),
        ] {
            outside(content, what);
        }
        // Plain values of pages and annotations: text where a reader takes a name or numbers.
        let mut o = page(b"0 g 72 400 50 50 re f");
        o[2].1 = b"<</Contents 4 0 R /MediaBox[ 0 0 612 792]/Parent 2 0 R /Resources<<>>/Tabs(SecretTabs)/Type/Page>>".to_vec();
        let p = problems(&build(&o, "", b""));
        assert!(p.iter().any(|x| x.contains("/Tabs")), "{p:?}");
        // LibreOffice writes the tab order as a string: one of the names, no other text.
        o[2].1 = b"<</Contents 4 0 R /MediaBox[ 0 0 612 792]/Parent 2 0 R /Resources<<>>/Tabs(S)/Type/Page>>".to_vec();
        assert!(problems(&build(&o, "", b"")).is_empty());
        o[2].1 = b"<</Annots[ 5 0 R]/Contents 4 0 R /MediaBox[ 0 0 612 792]/Parent 2 0 R /Resources<<>>/Tabs/S/Type/Page>>".to_vec();
        for (c, ok) in [
            ("/C[ 1 0 0]/IC[]", true),
            ("/C(SecretColour)", false),
            ("/C[ 1 0]", false),
            ("/IC[(x)]", false),
            ("/Type/Annotation", false),
        ] {
            let mut o = o.clone();
            o.push((
                5,
                format!("<</Rect[ 0 0 10 10]/Subtype/Square/Type/Annot{c}>>").into_bytes(),
            ));
            let p = problems(&build(&o, "", b""));
            assert_eq!(p.is_empty(), ok, "{c}: {p:?}");
        }
    }

    #[test]
    fn every_dictionary_is_one_a_role_enters() {
        let with = |catalog: &str, page_extra: &str, more: &[(u32, &str)], trailer: &str| {
            let mut o = page(b"0 g 72 400 50 50 re f");
            o[0].1 = format!("<</Pages 2 0 R /Type/Catalog{catalog}>>").into_bytes();
            o[2].1 = format!(
                "<</Contents 4 0 R /MediaBox[ 0 0 612 792]/Parent 2 0 R /Resources<<>>/Type/Page{page_extra}>>"
            )
            .into_bytes();
            for (n, t) in more {
                o.push((*n, t.as_bytes().to_vec()));
            }
            problems(&build(&o, trailer, b""))
        };
        let outside = |p: &[String], what: &str| {
            assert!(
                p.iter().any(|x| x.contains(what)),
                "expected {what:?} in {p:?}"
            )
        };
        // Inside: each dictionary that a reader finds by its place, held to its list.
        for (catalog, page_extra, more, trailer) in [
            (
                "/Extensions<</ADBE<</BaseVersion/1.7/ExtensionLevel 3>>>>",
                "",
                vec![],
                "",
            ),
            (
                "/Outlines 5 0 R",
                "",
                vec![
                    (5, "<</Count 1/First 6 0 R/Last 6 0 R/Type/Outlines>>"),
                    (6, "<</Dest[ 3 0 R/Fit]/Parent 5 0 R/Title(Intro)>>"),
                ],
                "",
            ),
            (
                "",
                "/PresSteps<</Dur 1/Type/NavNode>>",
                vec![],
                "",
            ),
            (
                "",
                "",
                vec![(5, "<</Author(A)/Title(T)>>")],
                " /Info 5 0 R",
            ),
            (
                "/StructTreeRoot 5 0 R",
                "",
                vec![
                    (5, "<</K 6 0 R/ParentTree<</Nums[ 0[ 6 0 R]]>>/Type/StructTreeRoot>>"),
                    (6, "<</A<</O/Layout/Placement/Block>>/K 0/P 5 0 R/Pg 3 0 R/S/P/Type/StructElem>>"),
                ],
                "",
            ),
        ] {
            let p = with(catalog, page_extra, &more, trailer);
            assert!(p.is_empty(), "{catalog} {page_extra}: {p:?}");
        }
        // A signed signature field: its signature (with the build properties of the program).
        let mut o = page(b"0 g 72 400 50 50 re f");
        o[0].1 = b"<</AcroForm<</Fields[ 5 0 R]/SigFlags 3>>/Pages 2 0 R /Type/Catalog>>".to_vec();
        o[2].1 = b"<</Annots[ 5 0 R]/Contents 4 0 R /MediaBox[ 0 0 612 792]/Parent 2 0 R /Resources<<>>/Type/Page>>".to_vec();
        o.push((
            5,
            b"<</FT/Sig/P 3 0 R/Rect[ 0 0 0 0]/Subtype/Widget/T(s)/Type/Annot/V 6 0 R>>".to_vec(),
        ));
        o.push((
            6,
            b"<</ByteRange[ 0 1 2 3]/Contents<00>/Filter/Adobe.PPKLite/M(D:20260101000000Z)/Prop_Build<</App<</Name/Acme/R 1>>>>/SubFilter/adbe.pkcs7.detached/Type/Sig>>".to_vec(),
        ));
        let p = problems(&build(&o, "", b""));
        assert!(p.is_empty(), "{p:?}");
        // Outside: a key of no list in each of them, and a dictionary that no role reads.
        outside(
            &with(
                "/Extensions<</ADBE<</BaseVersion/1.7/ExtensionLevel 3/Acme(x)>>>>",
                "",
                &[],
                "",
            ),
            "/ADBE",
        );
        outside(
            &with(
                "/Outlines 5 0 R",
                "",
                &[
                    (5, "<</Count 1/First 6 0 R/Last 6 0 R/Type/Outlines>>"),
                    (6, "<</Acme(x)/Parent 5 0 R/Title(Intro)>>"),
                ],
                "",
            ),
            "/Acme",
        );
        // A dictionary that no role reads is refused alone, and also when an equal one sits where
        // a role reads it (here the document information): what was entered is tied to its place.
        for trailer in ["", " /Info 5 0 R"] {
            outside(
                &with(
                    "/URI<</Base(TwinText)>>",
                    "",
                    &[(5, "<</Base(TwinText)>>")],
                    trailer,
                ),
                "no role of the profile enters",
            );
        }
        // An outline item that only `/Last` names (no chain reaches it) is entered by no role.
        outside(
            &with(
                "/Outlines 5 0 R",
                "",
                &[
                    (5, "<</Count 1/Last 6 0 R/Type/Outlines>>"),
                    (6, "<</Parent 5 0 R/Title(Intro)>>"),
                ],
                "",
            ),
            "no role of the profile enters",
        );
        outside(
            &with("", "/PresSteps<</Acme(x)/Type/NavNode>>", &[], ""),
            "/Acme",
        );
        outside(
            &with("/URI<</Base(x)>>", "", &[], ""),
            "no role of the profile enters",
        );
        outside(
            &with(
                "/StructTreeRoot 5 0 R",
                "",
                &[
                    (5, "<</K 6 0 R/Type/StructTreeRoot>>"),
                    (
                        6,
                        "<</A<</O/UserProperties/P[<</N(n)/V(x)>>]>>/K 0/P 5 0 R/S/P>>",
                    ),
                ],
                "",
            ),
            "object 6 /A",
        );
    }

    #[test]
    fn every_keyword_of_a_file_in_data_is_found_and_a_map_ends_with_one_eof_only() {
        let all = structure_keywords(
            b"x %%EOF 3 0 obj << /Type /Page >> trailer << /Root 1 0 R >> <</A 1>> stream\nxref\n0 1\n",
        );
        for want in [
            "an end-of-file marker",
            "a trailer",
            "the keyword stream after a dictionary",
            "a cross-reference table",
            "an object header (N G obj)",
        ] {
            assert!(all.contains(&want), "{want}: {all:?}");
        }
        assert!(structure_keywords(b"0 g 1 0 0 1 0 0 cm (upstream) Tj").is_empty());
        // The word `obj` with no header that can be read: the self-check cannot place it.
        assert!(obj_word(b"\x02G\0 0 obj\n"));
        assert!(obj_word(b"obj"));
        assert!(!obj_word(b"(upstream objects) Tj endobj"));
        assert!(!obj_word(b"3 0 obj << >>"));
        // A character map with %%EOF in the middle, and the syntax of objects after it.
        let cmap = b"begincmap 1 beginbfchar <01> <0041> endbfchar endcmap\n%%EOF\n3 0 obj << >>\ntrailer << /Root 1 0 R >>\n";
        let mut objs = page(b"BT /F2 12 Tf 300 500 Td <01> Tj ET");
        objs[2].1 = b"<</Contents 4 0 R /MediaBox[ 0 0 612 792]/Parent 2 0 R /Resources<</Font<</F2 5 0 R>>>>/Type/Page>>".to_vec();
        objs.push((
            5,
            b"<</BaseFont/Helvetica/Encoding/WinAnsiEncoding/Subtype/Type1/ToUnicode 6 0 R/Type/Font>>"
                .to_vec(),
        ));
        let mut s = format!("<</Length {}>>stream\r\n", cmap.len()).into_bytes();
        s.extend_from_slice(cmap);
        s.extend_from_slice(b"\r\nendstream");
        objs.push((6, s));
        let p = problems(&build(&objs, "", b""));
        assert!(p.iter().any(|x| x.contains("a trailer")), "{p:?}");
        assert!(p.iter().any(|x| x.contains("object header")), "{p:?}");
        // The same map with %%EOF at its end only is inside.
        let good = b"begincmap 1 beginbfchar <01> <0041> endbfchar endcmap\n%%EOF\n";
        let mut s = format!("<</Length {}>>stream\r\n", good.len()).into_bytes();
        s.extend_from_slice(good);
        s.extend_from_slice(b"\r\nendstream");
        objs[5].1 = s;
        let p = problems(&build(&objs, "", b""));
        assert!(p.is_empty(), "{p:?}");
    }

    #[test]
    fn another_file_inside_data_is_found_and_noise_is_not() {
        assert_eq!(embedded_container(b"xx%PDF-1.7 yy"), Some("a PDF file"));
        let mut z = vec![1u8, 2, 3];
        let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut e, b"a secret that is long enough to count").unwrap();
        z.extend(e.finish().unwrap());
        z.extend([9u8, 9, 9]);
        assert_eq!(embedded_container(&z), Some("zlib data"));
        // Bytes that only look like a zlib header.
        assert_eq!(
            embedded_container(&[0x78, 0x9C, 0xFF, 0x00, 0x12, 0x34, 0x56]),
            None
        );
        let noise: Vec<u8> = (0..200_000u32)
            .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
            .collect();
        assert_eq!(embedded_container(&noise), None);
    }

    #[test]
    fn jpeg_segments_of_the_image_only() {
        let ok = [0xFF, 0xD8, 0xFF, 0xDB, 0x00, 0x04, 0x00, 0x00, 0xFF, 0xD9];
        assert!(jpeg_segments(&ok).is_ok());
        let exif = [0xFF, 0xD8, 0xFF, 0xE1, 0x00, 0x04, 0x00, 0x00, 0xFF, 0xD9];
        assert!(jpeg_segments(&exif).is_err());
        let tail = [0xFF, 0xD8, 0xFF, 0xD9, 0x00];
        assert!(jpeg_segments(&tail).is_err());
        let with = |seg: &[u8]| {
            let mut j = vec![0xFF, 0xD8];
            j.extend_from_slice(seg);
            j.extend_from_slice(&[0xFF, 0xD9]);
            j
        };
        // The bare JFIF header passes; one with a thumbnail, or longer, does not.
        let bare = b"\xFF\xE0\x00\x10JFIF\x00\x01\x01\x00\x00\x01\x00\x01\x00\x00";
        assert!(jpeg_segments(&with(bare)).is_ok());
        let thumb = b"\xFF\xE0\x00\x13JFIF\x00\x01\x01\x00\x00\x01\x00\x01\x01\x01ABC";
        assert!(jpeg_segments(&with(thumb)).is_err());
        let declared = b"\xFF\xE0\x00\x10JFIF\x00\x01\x01\x00\x00\x01\x00\x01\x01\x01";
        assert!(jpeg_segments(&with(declared)).is_err());
        let jfxx = b"\xFF\xE0\x00\x08JFXX\x00\x13";
        assert!(jpeg_segments(&with(jfxx)).is_err());
        // Adobe's header alone; an ICC profile.
        let adobe = b"\xFF\xEE\x00\x0EAdobe\x00\x64\x00\x00\x00\x00\x01";
        assert!(jpeg_segments(&with(adobe)).is_ok());
        let adobe_more = b"\xFF\xEE\x00\x10Adobe\x00\x64\x00\x00\x00\x00\x01ab";
        assert!(jpeg_segments(&with(adobe_more)).is_err());
        assert!(jpeg_segments(&with(b"\xFF\xE2\x00\x10ICC_PROFILE\x00\x01\x01")).is_err());
        let mut icc = b"\xFF\xE2\x00\x90ICC_PROFILE\x00\x01\x01".to_vec();
        let mut header = vec![0u8; 128];
        header[..4].copy_from_slice(&128u32.to_be_bytes());
        header[36..40].copy_from_slice(b"acsp");
        icc.extend(&header);
        assert!(jpeg_segments(&with(&icc)).is_ok());
        assert!(jpeg_segments(&with(b"\xFF\xE2\x00\x06MPF\x00")).is_err());
    }
    /// A JPEG of 150 bytes or so that declares `w` x `h` samples of `comps` components: one table,
    /// one-bit Huffman codes, and the scan cut short by its end (a decoder fills the rest).
    fn tiny_huge_jpeg(w: u16, h: u16, comps: u8) -> Vec<u8> {
        let mut j = vec![0xFF, 0xD8, 0xFF, 0xDB, 0x00, 0x43, 0x00];
        j.extend([1u8; 64]);
        j.extend([0xFF, 0xC0, 0x00, 8 + 3 * comps, 0x08]);
        j.extend(h.to_be_bytes());
        j.extend(w.to_be_bytes());
        j.push(comps);
        for c in 1..=comps {
            j.extend([c, 0x11, 0x00]);
        }
        for class in [0x00u8, 0x10] {
            j.extend([0xFF, 0xC4, 0x00, 0x14, class]);
            let mut counts = [0u8; 16];
            counts[0] = 1;
            j.extend(counts);
            j.push(0x00);
        }
        j.extend([0xFF, 0xDA, 0x00, 6 + 2 * comps, comps]);
        for c in 1..=comps {
            j.extend([c, 0x00]);
        }
        j.extend([0x00, 0x3F, 0x00, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xD9]);
        j
    }

    /// A page that draws two DCT images of `w` x `h` (as their dictionaries say) with this data.
    fn jpeg_page(w: u32, h: u32, data: &[u8]) -> Vec<u8> {
        let content = b"q 10 0 0 10 0 0 cm /Im1 Do Q q 10 0 0 10 20 0 cm /Im2 Do Q";
        let mut c = format!("<</Length {}>>stream\r\n", content.len()).into_bytes();
        c.extend_from_slice(content);
        c.extend_from_slice(b"\r\nendstream");
        let mut im = format!(
            "<</BitsPerComponent 8/ColorSpace/DeviceGray/Filter/DCTDecode/Height {h}/Length {}/Subtype/Image/Type/XObject/Width {w}>>stream\r\n",
            data.len()
        )
        .into_bytes();
        im.extend_from_slice(data);
        im.extend_from_slice(b"\r\nendstream");
        build(
            &[
                (1, b"<</Pages 2 0 R /Type/Catalog>>".to_vec()),
                (2, b"<</Count 1/Kids[ 3 0 R ]/Type/Pages>>".to_vec()),
                (3, b"<</Contents 4 0 R /MediaBox[ 0 0 612 792]/Parent 2 0 R /Resources<</XObject<</Im1 5 0 R /Im2 6 0 R >>>>/Type/Page>>".to_vec()),
                (4, c),
                (5, im.clone()),
                (6, im),
            ],
            "",
            b"",
        )
    }

    #[test]
    fn a_jpeg_that_declares_a_huge_image_is_refused_before_it_is_decoded() {
        // The header does not match the dictionary: refused from the header alone.
        let t = std::time::Instant::now();
        let p = problems(&jpeg_page(100, 100, &tiny_huge_jpeg(14_000, 14_000, 1)));
        assert!(
            p.iter().any(|p| p.contains("is not an image of 100 x 100")),
            "{p:?}"
        );
        // Two images that match their dictionaries: within the budget both are decoded and
        // pass; with room for one only, the second is refused without being decoded.
        let file = jpeg_page(64, 64, &tiny_huge_jpeg(64, 64, 1));
        let p = problems_within(&file, 2 * 64 * 64);
        assert!(p.is_empty(), "{p:?}");
        let p = problems_within(&file, 64 * 64 + 10);
        assert!(
            p.iter()
                .any(|p| p.contains("more than the check decodes for one file")),
            "{p:?}"
        );
        assert!(
            t.elapsed() < std::time::Duration::from_secs(2),
            "{:?}",
            t.elapsed()
        );
    }
}
