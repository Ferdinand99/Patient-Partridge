//! Writing the scrubbed document: one full rewrite, in the shape of the canonical profile.
//!
//! The objects that a chain of references from the new trailer reaches are written, numbered from
//! 1 in the order they are reached, each with generation 0; nothing else is (no object of an older
//! revision, no object that nothing uses, no cross-reference stream). Then one classic
//! cross-reference table, a trailer of `/Size`, `/Root`, `/Info` (when it is kept) and `/ID`,
//! `startxref` and `%%EOF`.
//!
//! Every stream is written with its filters undone and Flate alone put on (no ASCII85 or other
//! chains), but for the data of an image codec (JPEG, JPEG 2000, JBIG2, CCITT), which is written
//! as it is with that one filter. A JPEG loses its thumbnails, application segments (EXIF, XMP,
//! private ones) and comments; it keeps the bare JFIF header, Adobe's header and an ICC profile,
//! which say how its colours are coded (see [`clean_jpeg`]). A content stream loses its comments,
//! and its tags when the structure is scrubbed (see `content`).
//!
//! A reference to an object that is not written is null, and an entry of a dictionary whose value
//! is null is left out (the specification makes the two the same).

use std::collections::{HashMap, VecDeque};
use std::io::Write as _;

use flate2::write::ZlibEncoder;
use flate2::Compression;
use partridge_pdftext::carve::{self, FilterSpec, Params};
use partridge_pdftext::pdfobj::Obj;
use partridge_protocol::{ScrubSet, MAX_SAVE_BYTES};

use super::content;
use super::keys::{Graph, Scrubber, FLAT, SYNTHETIC};
use super::read::Source;
use super::ScrubError;

/// The keys of a stream dictionary that the writer sets itself.
const STREAM_KEYS: [&str; 7] = [
    "Length",
    "Filter",
    "DecodeParms",
    "DL",
    "F",
    "FFilter",
    "FDecodeParms",
];

/// The filters of a stream: their names, their parameters as the decoder reads them, and their
/// parameters as they are written.
type Filters = (Vec<String>, Vec<Params>, Vec<Obj>);

/// The data of a stream with its filters undone up to an image codec, and the filters (with their
/// parameters) that are left.
type Decoded = (Vec<u8>, Vec<(String, Obj)>);

/// What the writer made.
pub struct Written {
    pub bytes: Vec<u8>,
    /// How many tags of the structure the content streams lost.
    pub marks: u32,
    /// How many property lists written in place in content lost keys of other programs.
    pub private: u32,
}

struct Writer<'a> {
    src: &'a Source<'a>,
    g: &'a Graph,
    s: &'a Scrubber<'a>,
    /// Old number (or synthetic) to new number.
    map: HashMap<u32, u32>,
    order: Vec<u32>,
    marks: u32,
    private: u32,
    strip_marks: bool,
}

/// Whether a reference is to an object that is written.
pub(super) fn kept(s: &Scrubber<'_>, n: u32) -> bool {
    if n >= FLAT {
        return (((n - FLAT) / 2) as usize) < s.flats.len();
    }
    if n >= SYNTHETIC {
        return ((n - SYNTHETIC) as usize) < s.merged.len();
    }
    s.out.contains_key(&n) && !s.dropped.contains(&n)
}

fn collect_refs(v: &Obj, out: &mut Vec<u32>) {
    match v {
        Obj::Ref(n) => out.push(*n),
        Obj::Array(a) => a.iter().for_each(|x| collect_refs(x, out)),
        Obj::Dict(d) => d.iter().for_each(|(_, x)| collect_refs(x, out)),
        _ => {}
    }
}

/// The document information that is written (an object of its own), if any.
pub(super) fn info_object(g: &Graph, s: &Scrubber<'_>, set: ScrubSet) -> Option<u32> {
    match g.trailer.get("Info") {
        Some(Obj::Ref(n)) if !set.contains(ScrubSet::INFO) && kept(s, *n) => {
            s.out.get(n).filter(|v| v.is_dict()).map(|_| *n)
        }
        _ => None,
    }
}

/// Writes the scrubbed document. With pages made flat, what is to be written is held to the last
/// check of a flatten first (see `gate`): when `leftovers` is given, what that check finds is put
/// there instead of refusing the write.
pub fn write(
    src: &Source<'_>,
    g: &Graph,
    s: &Scrubber<'_>,
    set: ScrubSet,
    progress: &mut dyn FnMut(u32),
    leftovers: Option<&mut Vec<u32>>,
) -> Result<Written, ScrubError> {
    let info = info_object(g, s, set);
    let mut w = Writer {
        src,
        g,
        s,
        map: HashMap::new(),
        order: Vec::new(),
        marks: 0,
        private: 0,
        strip_marks: set.contains(ScrubSet::STRUCTURE),
    };
    // Number what is reached, breadth first from the catalog (and the document information).
    let mut todo: VecDeque<u32> = VecDeque::new();
    todo.push_back(g.root);
    todo.extend(info);
    while let Some(n) = todo.pop_front() {
        if w.map.contains_key(&n) || !kept(s, n) {
            continue;
        }
        w.order.push(n);
        w.map.insert(n, w.order.len() as u32);
        if n < SYNTHETIC {
            let mut found = Vec::new();
            collect_refs(&s.out[&n], &mut found);
            todo.extend(found);
        }
    }
    // An owner of resources whose content could not be read for sure (pages were made flat, and
    // what it uses of its resources is not known): its resources may hold what only a flat page
    // drew, so the file is not written.
    if !s.flats.is_empty() && s.unknown_use.iter().any(|n| w.map.contains_key(n)) {
        return Err(ScrubError::Unreadable(
            "content whose use of its resources cannot be read",
        ));
    }
    // Nothing that only a flat page used may be written, by whatever way it is still reached.
    if !s.flats.is_empty() {
        let found = super::gate::leftovers(src, g, s, &w.map, info);
        match leftovers {
            Some(out) => *out = found,
            None if !found.is_empty() => {
                return Err(ScrubError::Unreadable(
                    "something only a flat page used would be written",
                ))
            }
            None => {}
        }
    }
    let mut out: Vec<u8> = Vec::new();
    out.extend_from_slice(format!("%PDF-{}\n", src.version).as_bytes());
    // A line of high bytes, as PDFium writes it: the file is binary.
    out.extend_from_slice(&[b'%', 0xE2, 0xE3, 0xCF, 0xD3, b'\n']);
    let mut offsets = Vec::with_capacity(w.order.len());
    for i in 0..w.order.len() {
        let n = w.order[i];
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        if n >= FLAT {
            w.flat(&mut out, n - FLAT);
        } else if n >= SYNTHETIC {
            let parts = &s.merged[(n - SYNTHETIC) as usize];
            let mut data = Vec::new();
            for p in parts {
                let (decoded, rest) = w.decoded(*p)?;
                if !rest.is_empty() {
                    return Err(ScrubError::Unreadable("page content in an image codec"));
                }
                data.extend_from_slice(&decoded);
                data.push(b'\n');
            }
            let data = w.content(data)?;
            w.put_flate(&mut out, &[], &data);
        } else if g.is_stream(n) {
            w.stream(&mut out, n)?;
        } else {
            w.put(&mut out, &s.out[&n]);
            out.push(b'\n');
        }
        out.extend_from_slice(b"endobj\n");
        if out.len() > MAX_SAVE_BYTES {
            return Err(ScrubError::TooLarge);
        }
        if n >= FLAT || i % 1024 == 1023 {
            progress(i as u32 + 1);
        }
    }
    let xref = out.len();
    out.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1).as_bytes(),
    );
    for o in &offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    // A file identifier of its own, not the one of the input (whose first part ties a file to the
    // one it was made from): both parts from the digest of the bytes written, so that the same
    // input always gives the same file. A save puts fresh random parts in their place (see
    // [`fresh_id`]).
    let digest = ring::digest::digest(&ring::digest::SHA256, &out);
    let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02X}")).collect::<String>();
    let id = format!(
        "[<{}> <{}>]",
        hex(&digest.as_ref()[..16]),
        hex(&digest.as_ref()[16..32])
    );
    out.extend_from_slice(
        format!("trailer\n<< /Size {} /Root 1 0 R", offsets.len() + 1).as_bytes(),
    );
    if let Some(i) = info.and_then(|n| w.map.get(&n)) {
        out.extend_from_slice(format!(" /Info {i} 0 R").as_bytes());
    }
    out.extend_from_slice(b" /ID ");
    out.extend_from_slice(id.as_bytes());
    out.extend_from_slice(format!(" >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    if out.len() > MAX_SAVE_BYTES {
        return Err(ScrubError::TooLarge);
    }
    Ok(Written {
        bytes: out,
        marks: w.marks,
        private: w.private,
    })
}

/// The bytes of a file this writer wrote with both parts of its `/ID` replaced by `random` (32 bytes),
/// in place (the length stays, so no offset moves). `None` when the trailer is not the writer's.
pub fn fresh_id(mut file: Vec<u8>, random: &[u8; 32]) -> Option<Vec<u8>> {
    let tail = file.len().saturating_sub(512);
    let at = file[tail..]
        .windows(6)
        .rposition(|w| w == b"/ID [<")
        .map(|p| p + tail + 6)?;
    let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02X}")).collect::<String>();
    let new = format!("{}> <{}", hex(&random[..16]), hex(&random[16..]));
    if file.len() < at + new.len() || file[at + 32..at + 35] != *b"> <" {
        return None;
    }
    file[at..at + new.len()].copy_from_slice(new.as_bytes());
    Some(file)
}

/// Whether a byte may stand in a name as it is.
fn regular(b: u8) -> bool {
    (0x21..=0x7e).contains(&b)
        && !matches!(
            b,
            b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%' | b'#'
        )
}

pub(super) fn put_name(out: &mut Vec<u8>, name: &str) {
    out.push(b'/');
    for c in name.chars() {
        let b = c as u32 as u8;
        if regular(b) {
            out.push(b);
        } else {
            out.extend_from_slice(format!("#{b:02X}").as_bytes());
        }
    }
}

pub(super) fn put_string(out: &mut Vec<u8>, s: &[u8]) {
    let plain = s
        .iter()
        .filter(|b| (0x20..0x7f).contains(*b) || matches!(b, b'\n' | b'\t'))
        .count();
    if s.len() < 30_000 && plain * 4 >= s.len() * 3 {
        out.push(b'(');
        for &b in s {
            match b {
                b'(' | b')' | b'\\' => {
                    out.push(b'\\');
                    out.push(b);
                }
                b'\r' => out.extend_from_slice(b"\\r"),
                b'\n' => out.extend_from_slice(b"\\n"),
                b if b < 0x20 || b == 0x7f => {
                    out.extend_from_slice(format!("\\{b:03o}").as_bytes())
                }
                b => out.push(b),
            }
        }
        out.push(b')');
    } else {
        out.push(b'<');
        for b in s {
            out.extend_from_slice(format!("{b:02X}").as_bytes());
        }
        out.push(b'>');
    }
}

pub(super) fn put_real(out: &mut Vec<u8>, r: f64) {
    // The shortest form that reads back as the same number, never with an exponent.
    let mut text = format!("{r}");
    if text == "-0" {
        text = "0".to_owned();
    }
    out.extend_from_slice(text.as_bytes());
}

/// The longest JPEG that is cleaned of its application segments (bigger ones are left as they
/// are, for the profile to judge).
const MAX_JPEG: usize = 256 * 1024 * 1024;

/// A JPEG without its thumbnails, application segments and comments, and without what follows its
/// end. What stays: the JFIF header cut to its 14 bytes with a thumbnail of 0 by 0 (a JFXX extension,
/// which holds a thumbnail, goes), Adobe's header cut to its 12 bytes (it says how the colours are
/// coded), and an ICC profile. Data that does not read as a JPEG is given back as it is: the profile
/// then says what is wrong with it.
pub fn clean_jpeg(d: &[u8]) -> Vec<u8> {
    if d.len() > MAX_JPEG || !d.starts_with(&[0xFF, 0xD8]) {
        return d.to_vec();
    }
    let mut out = vec![0xFF, 0xD8];
    let mut i = 2;
    loop {
        if d.get(i) != Some(&0xFF) {
            return d.to_vec();
        }
        while d.get(i) == Some(&0xFF) {
            i += 1;
        }
        let Some(&m) = d.get(i) else {
            return d.to_vec();
        };
        i += 1;
        match m {
            0xD9 => {
                out.extend_from_slice(&[0xFF, 0xD9]);
                return out;
            }
            0xD0..=0xD7 | 0x01 => {
                out.extend_from_slice(&[0xFF, m]);
            }
            _ => {
                let (Some(&hi), Some(&lo)) = (d.get(i), d.get(i + 1)) else {
                    return d.to_vec();
                };
                let len = usize::from(hi) << 8 | usize::from(lo);
                if len < 2 || i + len > d.len() {
                    return d.to_vec();
                }
                let body = &d[i + 2..i + len];
                let kept: Option<Vec<u8>> = match m {
                    // Version, units and density; the thumbnail goes.
                    0xE0 if body.starts_with(b"JFIF\0") && body.len() >= 12 => {
                        let mut b = body[..12].to_vec();
                        b.extend_from_slice(&[0, 0]);
                        Some(b)
                    }
                    0xEE if body.starts_with(b"Adobe") && body.len() >= 12 => {
                        Some(body[..12].to_vec())
                    }
                    // An ICC profile, when it is one (see `canon::icc_chunk`).
                    0xE2 if partridge_pdftext::canon::icc_chunk(body) => Some(body.to_vec()),
                    0xE0..=0xEF | 0xFE => None,
                    _ => Some(body.to_vec()),
                };
                if let Some(b) = kept {
                    out.extend_from_slice(&[0xFF, m]);
                    out.extend_from_slice(&((b.len() + 2) as u16).to_be_bytes());
                    out.extend_from_slice(&b);
                }
                i += len;
                if m == 0xDA {
                    let start = i;
                    while i + 1 < d.len() {
                        if d[i] == 0xFF && d[i + 1] != 0 && !(0xD0..=0xD7).contains(&d[i + 1]) {
                            break;
                        }
                        i += 1;
                    }
                    if i + 1 >= d.len() {
                        return d.to_vec();
                    }
                    out.extend_from_slice(&d[start..i]);
                }
            }
        }
    }
}

fn flate(data: &[u8]) -> Vec<u8> {
    let mut e = ZlibEncoder::new(Vec::with_capacity(data.len() / 2 + 64), Compression::new(6));
    // Writing to a vector does not fail.
    let _ = e.write_all(data);
    e.finish().unwrap_or_default()
}

fn is_image_filter(name: &str) -> bool {
    carve::is_image_filter(name)
}

/// The filters of a stream of the file and their parameters.
fn filters(g: &Graph, dict: &Obj) -> Result<Filters, ScrubError> {
    let bad = || ScrubError::Unreadable("a stream whose filters cannot be read");
    let names: Vec<String> = match dict.get("Filter").map(|f| g.resolve(f)) {
        None | Some(Obj::Null) => Vec::new(),
        Some(Obj::Name(n)) => vec![n.clone()],
        Some(Obj::Array(a)) => a
            .iter()
            .map(|x| g.resolve(x).name().map(str::to_owned))
            .collect::<Option<Vec<_>>>()
            .ok_or_else(bad)?,
        Some(_) => return Err(bad()),
    };
    let raw: Vec<Obj> = match dict.get("DecodeParms").map(|p| g.resolve(p)) {
        None | Some(Obj::Null) => vec![Obj::Null; names.len()],
        Some(d @ Obj::Dict(_)) => vec![d.clone(); names.len()],
        Some(Obj::Array(a)) => {
            let mut v: Vec<Obj> = a.iter().map(|x| g.resolve(x).clone()).collect();
            v.resize(names.len(), Obj::Null);
            v
        }
        Some(_) => return Err(bad()),
    };
    let params = raw
        .iter()
        .map(|d| {
            let n = |k: &str, default: i64| {
                g.get(d, k).int().unwrap_or(default).clamp(1, 1 << 20) as usize
            };
            Params {
                predictor: g.get(d, "Predictor").int().unwrap_or(1),
                colors: n("Colors", 1),
                bits: n("BitsPerComponent", 8),
                columns: n("Columns", 1),
                early_change: g.get(d, "EarlyChange").int().unwrap_or(1) != 0,
            }
        })
        .collect();
    Ok((names, params, raw))
}

/// The data of stream `n` with every filter undone up to an image codec, and the filters (with
/// their parameters) that are left.
pub(super) fn decoded(src: &Source<'_>, g: &Graph, n: u32) -> Result<Decoded, ScrubError> {
    // A reference to an object the file does not have (a glyph procedure, a part of a page's
    // content) is no stream.
    let l = g
        .objs
        .get(&n)
        .ok_or(ScrubError::Unreadable("not a stream"))?;
    let range = l
        .data
        .clone()
        .ok_or(ScrubError::Unreadable("not a stream"))?;
    if ["F", "FFilter", "FDecodeParms"]
        .iter()
        .any(|k| l.value.get(k).is_some())
    {
        return Err(ScrubError::Unreadable(
            "a stream whose data is in another file",
        ));
    }
    let (names, params, raw) = filters(g, &l.value)?;
    let spec = FilterSpec {
        names: names.clone(),
        params,
        unreadable: false,
    };
    let d = carve::decode_spec(&src.bytes[range], &spec);
    if d.problem.is_some() {
        return Err(ScrubError::Unreadable("a stream that cannot be decoded"));
    }
    let rest: Vec<(String, Obj)> = names.into_iter().zip(raw).skip(d.applied.len()).collect();
    if rest.first().is_some_and(|(f, _)| !is_image_filter(f)) {
        return Err(ScrubError::Unreadable(
            "a stream with a filter that is not undone",
        ));
    }
    Ok((d.data, rest))
}

/// The content of a page made flat: its image, drawn with `matrix` (the unit square of the image
/// to the page).
pub(super) fn flat_content(matrix: &[f64; 6]) -> Vec<u8> {
    let mut out = b"q ".to_vec();
    for v in matrix {
        put_real(&mut out, *v);
        out.push(b' ');
    }
    out.extend_from_slice(
        b"cm /Im0 Do Q
",
    );
    out
}

impl Writer<'_> {
    /// One object of a page made flat (`k` from [`FLAT`]): its content, or its image (eight bits a
    /// sample, in RGB or in grey, Flate: the data was compressed when the page was drawn, and was
    /// checked to inflate to exactly the samples of the image).
    fn flat(&self, out: &mut Vec<u8>, k: u32) {
        let f = &self.s.flats[(k / 2) as usize];
        if k.is_multiple_of(2) {
            self.put_flate(out, &[], &flat_content(&f.matrix));
        } else {
            let name = |s: &str| Obj::Name(s.to_owned());
            let entries = vec![
                ("Type".to_owned(), name("XObject")),
                ("Subtype".to_owned(), name("Image")),
                ("Width".to_owned(), Obj::Int(i64::from(f.width))),
                ("Height".to_owned(), Obj::Int(i64::from(f.height))),
                (
                    "ColorSpace".to_owned(),
                    name(if f.gray { "DeviceGray" } else { "DeviceRGB" }),
                ),
                ("BitsPerComponent".to_owned(), Obj::Int(8)),
            ];
            self.put_raw_stream(
                out,
                &entries,
                &f.data,
                vec![("Filter".to_owned(), Obj::Name("FlateDecode".to_owned()))],
            );
        }
    }

    /// Writes a value, with references renumbered and null entries left out.
    fn put(&self, out: &mut Vec<u8>, v: &Obj) {
        match v {
            Obj::Null => out.extend_from_slice(b"null"),
            Obj::Bool(b) => out.extend_from_slice(if *b { b"true" } else { b"false" }),
            Obj::Int(i) => out.extend_from_slice(i.to_string().as_bytes()),
            Obj::Real(r) => put_real(out, *r),
            Obj::Name(n) => put_name(out, n),
            Obj::Str(s) => put_string(out, s),
            Obj::Array(a) => {
                out.push(b'[');
                for (i, x) in a.iter().enumerate() {
                    if i > 0 {
                        out.push(b' ');
                    }
                    self.put(out, x);
                }
                out.push(b']');
            }
            Obj::Dict(d) => {
                out.extend_from_slice(b"<<");
                for (k, x) in d {
                    if self.is_null(x) {
                        continue;
                    }
                    put_name(out, k);
                    out.push(b' ');
                    self.put(out, x);
                }
                out.extend_from_slice(b">>");
            }
            Obj::Ref(n) => match self.map.get(n) {
                Some(m) => out.extend_from_slice(format!("{m} 0 R").as_bytes()),
                None => out.extend_from_slice(b"null"),
            },
        }
    }

    fn is_null(&self, v: &Obj) -> bool {
        match v {
            Obj::Null => true,
            Obj::Ref(n) => !self.map.contains_key(n),
            _ => false,
        }
    }

    fn decoded(&self, n: u32) -> Result<Decoded, ScrubError> {
        decoded(self.src, self.g, n)
    }

    /// Content data cleaned: comments out, tags out when the structure is scrubbed, and the
    /// property lists written in place that stay cut to the keys of their kind.
    fn content(&mut self, data: Vec<u8>) -> Result<Vec<u8>, ScrubError> {
        let mut data = content::strip_comments(&data)?;
        if self.strip_marks {
            let (stripped, n) = content::strip_marks(&data);
            self.marks += n;
            data = stripped;
        }
        let (data, n) = content::shape_properties(&data);
        self.private += n;
        Ok(data)
    }

    fn stream(&mut self, out: &mut Vec<u8>, n: u32) -> Result<(), ScrubError> {
        let dict = &self.s.out[&n];
        let (data, rest) = self.decoded(n)?;
        let is_content = self.s.content.contains(&n)
            || matches!(dict.get("Subtype"), Some(Obj::Name(s)) if s == "Form")
            || matches!(dict.get("PatternType"), Some(Obj::Int(1)));
        let entries: Vec<(String, Obj)> = dict
            .entries()
            .iter()
            .filter(|(k, _)| !STREAM_KEYS.contains(&k.as_str()))
            .cloned()
            .collect();
        if rest.is_empty() {
            let data = if is_content {
                self.content(data)?
            } else {
                data
            };
            self.put_flate(out, &entries, &data);
        } else {
            // An image codec: its data as it is, with that filter alone.
            let data = match rest[0].0.as_str() {
                "DCTDecode" | "DCT" if rest.len() == 1 => clean_jpeg(&data),
                _ => data,
            };
            let filters: Vec<(String, Obj)> = rest
                .into_iter()
                .map(|(f, p)| {
                    let f = match f.as_str() {
                        "DCT" => "DCTDecode".to_owned(),
                        "CCF" => "CCITTFaxDecode".to_owned(),
                        _ => f,
                    };
                    (f, p)
                })
                .collect();
            let mut tail = Vec::new();
            if filters.len() == 1 {
                tail.push(("Filter".to_owned(), Obj::Name(filters[0].0.clone())));
                if filters[0].1 != Obj::Null {
                    tail.push(("DecodeParms".to_owned(), filters[0].1.clone()));
                }
            } else {
                tail.push((
                    "Filter".to_owned(),
                    Obj::Array(filters.iter().map(|(f, _)| Obj::Name(f.clone())).collect()),
                ));
                if filters.iter().any(|(_, p)| *p != Obj::Null) {
                    tail.push((
                        "DecodeParms".to_owned(),
                        Obj::Array(filters.iter().map(|(_, p)| p.clone()).collect()),
                    ));
                }
            }
            self.put_raw_stream(out, &entries, &data, tail);
        }
        Ok(())
    }

    /// A stream of `data`, Flate compressed.
    fn put_flate(&self, out: &mut Vec<u8>, entries: &[(String, Obj)], data: &[u8]) {
        self.put_raw_stream(
            out,
            entries,
            &flate(data),
            vec![("Filter".to_owned(), Obj::Name("FlateDecode".to_owned()))],
        );
    }

    fn put_raw_stream(
        &self,
        out: &mut Vec<u8>,
        entries: &[(String, Obj)],
        data: &[u8],
        tail: Vec<(String, Obj)>,
    ) {
        let mut d: Vec<(String, Obj)> = entries.to_vec();
        d.push(("Length".to_owned(), Obj::Int(data.len() as i64)));
        d.extend(tail);
        self.put(out, &Obj::Dict(d));
        out.extend_from_slice(b"\nstream\n");
        out.extend_from_slice(data);
        out.extend_from_slice(b"\nendstream\n");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_strings_are_written_so_that_they_read_back() {
        let mut out = Vec::new();
        put_name(&mut out, "A B#(\u{e6}");
        assert_eq!(out, b"/A#20B#23#28#E6".to_vec());
        let mut out = Vec::new();
        put_string(&mut out, b"a (b) \\ c\r\n");
        assert_eq!(out, b"(a \\(b\\) \\\\ c\\r\\n)".to_vec());
        let mut out = Vec::new();
        put_string(&mut out, &[0, 1, 2, 0xFF]);
        assert_eq!(out, b"<000102FF>".to_vec());
        for (r, text) in [
            (0.1, "0.1"),
            (1e21, "1000000000000000000000"),
            (-0.0, "0"),
            (2.5e-7, "0.00000025"),
        ] {
            let mut out = Vec::new();
            put_real(&mut out, r);
            assert_eq!(String::from_utf8(out).unwrap(), text);
        }
    }

    #[test]
    fn a_jpeg_keeps_its_image_and_loses_the_rest() {
        let seg = |m: u8, body: &[u8]| {
            let mut v = vec![0xFF, m];
            let len = body.len() + 2;
            v.push((len >> 8) as u8);
            v.push(len as u8);
            v.extend_from_slice(body);
            v
        };
        let mut jpeg = vec![0xFF, 0xD8];
        // A JFIF header with a 1 x 1 thumbnail ("TMB").
        jpeg.extend(seg(0xE0, b"JFIF\0\x01\x01\0\0\x01\0\x01\x01\x01TMB"));
        jpeg.extend(seg(0xE0, b"JFXX\0\x13thumbnail"));
        let mut icc = b"ICC_PROFILE\0\x01\x01".to_vec();
        let mut header = vec![0u8; 128];
        header[..4].copy_from_slice(&128u32.to_be_bytes());
        header[36..40].copy_from_slice(b"acsp");
        header[100..107].copy_from_slice(b"profile");
        icc.extend(&header);
        jpeg.extend(seg(0xE2, &icc));
        jpeg.extend(seg(0xE2, b"ICC_PROFILE\0\x01\x01notaprofile"));
        jpeg.extend(seg(0xEE, b"Adobe\0\x64\0\0\0\0\x01extra"));
        jpeg.extend(seg(0xE1, b"Exif\0\0thumbnail"));
        jpeg.extend(seg(0xFE, b"a comment"));
        jpeg.extend(seg(0xDB, &[0; 65]));
        jpeg.extend(seg(0xDA, &[1, 1, 0, 0, 63, 0]));
        jpeg.extend_from_slice(&[0x12, 0xFF, 0x00, 0x34]);
        jpeg.extend_from_slice(&[0xFF, 0xD9]);
        jpeg.extend_from_slice(b"trailing");
        let clean = clean_jpeg(&jpeg);
        assert!(!clean.windows(4).any(|w| w == b"Exif"));
        assert!(!clean.windows(7).any(|w| w == b"comment"));
        assert!(!clean.ends_with(b"trailing"));
        assert!(clean.windows(4).any(|w| w == b"JFIF"));
        assert!(!clean.windows(3).any(|w| w == b"TMB"));
        assert!(!clean.windows(4).any(|w| w == b"JFXX"));
        assert!(!clean.windows(5).any(|w| w == b"extra"));
        assert!(clean.windows(7).any(|w| w == b"profile"));
        assert!(!clean.windows(11).any(|w| w == b"notaprofile"));
        // The JFIF header is 16 bytes with a thumbnail of 0 by 0.
        let at = clean.windows(4).position(|w| w == b"JFIF").unwrap();
        assert_eq!(&clean[at - 2..at], &[0, 16]);
        assert_eq!(&clean[at + 12..at + 14], &[0, 0]);
        assert!(clean.windows(4).any(|w| w == [0x12, 0xFF, 0x00, 0x34]));
        assert!(clean.ends_with(&[0xFF, 0xD9]));
        // Not a JPEG: as it is.
        assert_eq!(clean_jpeg(b"not a jpeg"), b"not a jpeg".to_vec());
    }
}
