//! Carving: every `stream .. endstream` in the bytes of a file is found by scanning, without the
//! cross-reference table, and its filters are undone. This reaches what a reader never shows:
//! old revisions (incremental updates), objects that nothing refers to, object streams, and
//! attachments, also when they are compressed.
//!
//! Filters that are undone: Flate (also a damaged stream, as far as it goes), LZW, ASCII85,
//! ASCIIHex, RunLength, and the PNG and TIFF (8 bit) predictors. Filters that make images
//! (DCT, JPX, CCITT, JBIG2) and encryption stop the chain; the bytes are searched as they are.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::ops::Range;

use flate2::read::{DeflateDecoder, ZlibDecoder};
use sha2::{Digest, Sha256};

use crate::pdfobj::{Doc, Entry, Obj};
use crate::search::find_all;
use crate::strings::{is_delim, is_space};

/// The most bytes one stream may inflate to.
const MAX_OUTPUT: usize = 256 * 1024 * 1024;
/// How far back from `stream` the dictionary is looked for.
const MAX_DICT: usize = 64 * 1024;
/// How deep a stream inside a decoded stream (an attached PDF) is looked into. A file nested
/// deeper is "could not check" (see [`Carved::too_deep`]), never left out in silence.
pub const MAX_DEPTH: usize = 8;

/// A stream found in a buffer.
#[derive(Debug, Clone)]
pub struct Stream {
    /// Object number and generation, if the text before the dictionary reads `N G obj`.
    pub obj: Option<(u32, u32)>,
    /// The bytes between `stream` and `endstream`, without the end of line before `endstream`.
    pub body: Range<usize>,
    /// The bytes between `obj` and `stream`.
    pub dict: Vec<u8>,
    /// Why where the body ends is in doubt: the stream has no `/Length` that can be read, or the
    /// `/Length` does not end at an `endstream` keyword. Readers then search for the end in their
    /// own ways, so what one reader takes as the stream another may not. `None` when the body is
    /// `/Length` bytes long and `endstream` follows it.
    pub doubt: Option<String>,
}

impl Stream {
    pub fn has_filter(&self) -> bool {
        key_pos(&self.dict, "/Filter").is_some()
    }
}

fn find_from(hay: &[u8], pat: &[u8], from: usize) -> Option<usize> {
    if from >= hay.len() || hay.len() - from < pat.len() {
        return None;
    }
    let last = hay.len() - pat.len();
    let mut i = from;
    while i <= last {
        let p = hay[i..=last].iter().position(|&b| b == pat[0])?;
        i += p;
        if &hay[i..i + pat.len()] == pat {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Finds all streams, in file order. The body of a stream is `/Length` bytes long when `endstream`
/// follows that many bytes (after an end of line), as every reader takes it, whatever the body
/// holds (the bytes `endstream` in a comment, say). Without a `/Length` that can be read, or with
/// one that does not end at `endstream`, the body ends at the first `endstream` and the stream is
/// marked as in doubt ([`Stream::doubt`]).
pub fn find_streams(buf: &[u8]) -> Vec<Stream> {
    let lengths = integer_objects(buf);
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(kw) = find_from(buf, b"stream", from) {
        from = kw + 6;
        if kw >= 3 && &buf[kw - 3..kw] == b"end" {
            continue;
        }
        let body_start = match buf.get(kw + 6) {
            Some(b'\n') => kw + 7,
            Some(b'\r') if buf.get(kw + 7) == Some(&b'\n') => kw + 8,
            Some(b'\r') => kw + 7,
            _ => continue,
        };
        let (obj, dict) = dictionary_before(buf, kw);
        let by_length = declared_length(&dict, &lengths).and_then(|len| {
            body_start
                .checked_add(len)
                .filter(|end| *end <= buf.len() && ends_at_endstream(buf, *end))
                .ok_or_else(|| format!("its /Length {len} does not end at an endstream keyword"))
        });
        let (body_end, next, doubt) = match by_length {
            Ok(end) => {
                let after = find_from(buf, b"endstream", end).map_or(buf.len(), |e| e + 9);
                (end, after, None)
            }
            Err(why) => {
                let (end, next) = match find_from(buf, b"endstream", body_start) {
                    Some(e) => (e, e + 9),
                    None => (buf.len(), buf.len()),
                };
                let mut body_end = end;
                if body_end > body_start && buf[body_end - 1] == b'\n' {
                    body_end -= 1;
                    if body_end > body_start && buf[body_end - 1] == b'\r' {
                        body_end -= 1;
                    }
                } else if body_end > body_start && buf[body_end - 1] == b'\r' {
                    body_end -= 1;
                }
                (body_end, next, Some(why))
            }
        };
        out.push(Stream {
            obj,
            body: body_start..body_end,
            dict,
            doubt,
        });
        from = next;
    }
    out
}

/// Whether the bytes at `at` are white space (an end of line) and then `endstream`.
fn ends_at_endstream(buf: &[u8], at: usize) -> bool {
    let mut j = at;
    while j < buf.len() && j < at + 64 && is_space(buf[j]) {
        j += 1;
    }
    buf.get(j..j + 9) == Some(b"endstream")
}

/// The digits from `from` on, as a range.
fn digits(b: &[u8], from: usize) -> Range<usize> {
    let mut j = from;
    while j < b.len() && b[j].is_ascii_digit() {
        j += 1;
    }
    from..j
}

/// The `/Length` of a stream dictionary: a number, or a reference to an object that holds one.
/// It is the `/Length` key of the dictionary itself, read with the parser of objects: a `/Length`
/// inside a string or inside a dictionary nested in it is no key of the stream, and a dictionary
/// that cannot be parsed has no `/Length` that can be read.
fn declared_length(dict: &[u8], lengths: &HashMap<u32, Option<usize>>) -> Result<usize, String> {
    let Some(start) = dict.windows(2).position(|w| w == b"<<") else {
        return Err("it has no dictionary that can be read".to_owned());
    };
    let parsed = match crate::pdfobj::parse(dict, start) {
        // Only white space may follow the dictionary before `stream`.
        Some((d, end)) if d.is_dict() && dict[end..].iter().all(|b| is_space(*b)) => d,
        _ => return Err("its dictionary cannot be read".to_owned()),
    };
    match parsed.get("Length") {
        None => Err("it has no /Length".to_owned()),
        Some(Obj::Int(v)) => usize::try_from(*v).map_err(|_| "its /Length is negative".to_owned()),
        Some(Obj::Ref(n)) => match lengths.get(n) {
            Some(Some(v)) => Ok(*v),
            Some(None) => Err(format!(
                "its /Length is object {n}, which the file holds more than once with other values"
            )),
            None => Err(format!(
                "its /Length is object {n}, which is not a number object of the file"
            )),
        },
        Some(_) => Err("its /Length is not a number".to_owned()),
    }
}

/// The objects of a buffer that are one non-negative integer (`N G obj 123 endobj`), as stream
/// lengths are written. A number that the buffer defines twice with other values is `None`.
fn integer_objects(buf: &[u8]) -> HashMap<u32, Option<usize>> {
    let mut out: HashMap<u32, Option<usize>> = HashMap::new();
    for p in find_all(buf, b"obj") {
        if p == 0 || !is_space(buf[p - 1]) {
            continue;
        }
        let mut j = p + 3;
        while j < buf.len() && is_space(buf[j]) {
            j += 1;
        }
        let v = digits(buf, j);
        if v.is_empty() {
            continue;
        }
        let Some(value) = std::str::from_utf8(&buf[v.clone()])
            .ok()
            .and_then(|t| t.parse::<usize>().ok())
        else {
            continue;
        };
        let mut k = v.end;
        while k < buf.len() && is_space(buf[k]) {
            k += 1;
        }
        if buf.get(k..k + 6) != Some(b"endobj") {
            continue;
        }
        // `N G ` before the keyword.
        let mut i = p;
        while i > 0 && is_space(buf[i - 1]) {
            i -= 1;
        }
        let gen_end = i;
        while i > 0 && buf[i - 1].is_ascii_digit() {
            i -= 1;
        }
        if i == gen_end {
            continue;
        }
        while i > 0 && is_space(buf[i - 1]) {
            i -= 1;
        }
        let num_end = i;
        while i > 0 && buf[i - 1].is_ascii_digit() {
            i -= 1;
        }
        let Some(num) = std::str::from_utf8(&buf[i..num_end])
            .ok()
            .and_then(|t| t.parse::<u32>().ok())
        else {
            continue;
        };
        out.entry(num)
            .and_modify(|x| {
                if *x != Some(value) {
                    *x = None;
                }
            })
            .or_insert(Some(value));
    }
    out
}

/// The dictionary text before the `stream` keyword at `kw` and the object id before it.
fn dictionary_before(buf: &[u8], kw: usize) -> (Option<(u32, u32)>, Vec<u8>) {
    let lo = kw.saturating_sub(MAX_DICT);
    let window = &buf[lo..kw];
    let mut pos = None;
    let mut search_end = window.len();
    while let Some(p) = window[..search_end].windows(3).rposition(|w| w == b"obj") {
        if p >= 3 && &window[p - 3..p] == b"end" {
            search_end = p;
            continue;
        }
        pos = Some(p);
        break;
    }
    let Some(p) = pos else {
        return (None, window.to_vec());
    };
    let dict = window[p + 3..].to_vec();
    // Read "N G " backwards.
    let mut j = p;
    let skip_space = |j: &mut usize| {
        while *j > 0 && is_space(window[*j - 1]) {
            *j -= 1;
        }
    };
    let read_num = |j: &mut usize| -> Option<u32> {
        let end = *j;
        while *j > 0 && window[*j - 1].is_ascii_digit() {
            *j -= 1;
        }
        std::str::from_utf8(&window[*j..end]).ok()?.parse().ok()
    };
    skip_space(&mut j);
    let generation = read_num(&mut j);
    skip_space(&mut j);
    let number = read_num(&mut j);
    (number.zip(generation), dict)
}

// ---------------------------------------------------------------------------------------------
// Dictionary reading. A stream dictionary is read as text; there is no full parser, because the
// verifier must also work on files that no parser accepts.

/// Position just after `key` and its white space, if `key` is a key of the dictionary text.
pub fn key_pos(dict: &[u8], key: &str) -> Option<usize> {
    let k = key.as_bytes();
    for p in find_all(dict, k) {
        let after = p + k.len();
        if after >= dict.len() || is_space(dict[after]) || is_delim(dict[after]) {
            let mut v = after;
            while v < dict.len() && is_space(dict[v]) {
                v += 1;
            }
            return Some(v);
        }
    }
    None
}

fn name_at(dict: &[u8], pos: usize) -> Option<String> {
    if dict.get(pos) != Some(&b'/') {
        return None;
    }
    let mut j = pos + 1;
    while j < dict.len() && !is_space(dict[j]) && !is_delim(dict[j]) {
        j += 1;
    }
    Some(unescape_name(&dict[pos + 1..j]))
}

/// A name with its `#xx` escapes undone, bytes as Latin-1 characters.
fn unescape_name(raw: &[u8]) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut j = 0;
    while j < raw.len() {
        if raw[j] == b'#' && j + 2 < raw.len() {
            if let Some(v) = std::str::from_utf8(&raw[j + 1..j + 3])
                .ok()
                .and_then(|h| u8::from_str_radix(h, 16).ok())
            {
                out.push(v as char);
                j += 3;
                continue;
            }
        }
        out.push(raw[j] as char);
        j += 1;
    }
    out
}

/// The name that is the value of `key`, without the slash.
pub fn name_value(dict: &[u8], key: &str) -> Option<String> {
    name_at(dict, key_pos(dict, key)?)
}

fn int_value(dict: &[u8], key: &str) -> Option<i64> {
    let p = key_pos(dict, key)?;
    let mut j = p;
    if dict.get(j) == Some(&b'-') {
        j += 1;
    }
    while j < dict.len() && dict[j].is_ascii_digit() {
        j += 1;
    }
    std::str::from_utf8(&dict[p..j]).ok()?.parse().ok()
}

/// `<< .. >>` that starts at `pos`, nested pairs counted.
fn dict_at(dict: &[u8], pos: usize) -> Option<Range<usize>> {
    if dict.get(pos..pos + 2)? != b"<<" {
        return None;
    }
    let mut depth = 0usize;
    let mut j = pos;
    while j + 1 < dict.len() {
        if &dict[j..j + 2] == b"<<" {
            depth += 1;
            j += 2;
        } else if &dict[j..j + 2] == b">>" {
            depth -= 1;
            j += 2;
            if depth == 0 {
                return Some(pos..j);
            }
        } else {
            j += 1;
        }
    }
    None
}

fn filter_names(dict: &[u8]) -> Vec<String> {
    let Some(p) = key_pos(dict, "/Filter") else {
        return Vec::new();
    };
    match dict.get(p) {
        Some(b'/') => name_at(dict, p).into_iter().collect(),
        Some(b'[') => {
            let mut out = Vec::new();
            let mut j = p + 1;
            while j < dict.len() && dict[j] != b']' {
                if dict[j] == b'/' {
                    if let Some(n) = name_at(dict, j) {
                        j += n.len();
                        out.push(n);
                    }
                }
                j += 1;
            }
            out
        }
        _ => Vec::new(),
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Params {
    pub predictor: i64,
    pub colors: usize,
    pub bits: usize,
    pub columns: usize,
    pub early_change: bool,
}

impl Default for Params {
    fn default() -> Self {
        Params {
            predictor: 1,
            colors: 1,
            bits: 8,
            columns: 1,
            early_change: true,
        }
    }
}

fn read_params(d: &[u8]) -> Params {
    let n = |k: &str, default: i64| int_value(d, k).unwrap_or(default).clamp(1, 1 << 20) as usize;
    Params {
        predictor: int_value(d, "/Predictor").unwrap_or(1),
        colors: n("/Colors", 1),
        bits: n("/BitsPerComponent", 8),
        columns: n("/Columns", 1),
        early_change: int_value(d, "/EarlyChange").unwrap_or(1) != 0,
    }
}

/// One parameter set for each filter.
fn filter_params(dict: &[u8], count: usize) -> Vec<Params> {
    let key = key_pos(dict, "/DecodeParms").or_else(|| key_pos(dict, "/DP"));
    let mut out = vec![Params::default(); count];
    let Some(p) = key else {
        return out;
    };
    match dict.get(p) {
        Some(b'<') => {
            if let Some(r) = dict_at(dict, p) {
                let one = read_params(&dict[r]);
                out.iter_mut().for_each(|o| *o = one);
            }
        }
        Some(b'[') => {
            let mut j = p + 1;
            let mut idx = 0;
            while j < dict.len() && dict[j] != b']' && idx < count {
                if dict[j] == b'<' {
                    if let Some(r) = dict_at(dict, j) {
                        out[idx] = read_params(&dict[r.clone()]);
                        j = r.end;
                        idx += 1;
                        continue;
                    }
                } else if dict[j..].starts_with(b"null") {
                    idx += 1;
                    j += 4;
                    continue;
                }
                j += 1;
            }
        }
        _ => {}
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Filters.

/// The result of undoing the filters of one stream.
#[derive(Debug, Clone)]
pub struct Decoded {
    pub data: Vec<u8>,
    /// The filters that were undone, in order.
    pub applied: Vec<String>,
    /// A filter that was not undone (images, encryption); `data` is what it would read.
    pub stopped_at: Option<String>,
    /// Why the stream is not fully decoded, if it is not: a `/Filter` that cannot be read, a filter
    /// that is not an image codec and is not undone, or damaged Flate data. A caller that must not
    /// miss anything reports this.
    pub problem: Option<String>,
}

/// The filters of a stream and their parameters.
#[derive(Debug, Clone, Default)]
pub struct FilterSpec {
    pub names: Vec<String>,
    pub params: Vec<Params>,
    /// There is a `/Filter` entry that could not be read.
    pub unreadable: bool,
}

impl FilterSpec {
    /// From the text of a stream dictionary. An indirect `/Filter` cannot be read this way.
    pub fn from_text(dict: &[u8]) -> Self {
        let names = filter_names(dict);
        FilterSpec {
            unreadable: key_pos(dict, "/Filter").is_some() && names.is_empty(),
            params: filter_params(dict, names.len()),
            names,
        }
    }

    /// From a parsed stream dictionary; indirect values are followed.
    pub fn from_obj(dict: &Obj, doc: &Doc) -> Self {
        let mut names = Vec::new();
        let mut unreadable = false;
        let raw = dict.get("Filter").or_else(|| dict.get("F"));
        match doc.resolve(raw.unwrap_or(&Obj::Null)) {
            Obj::Name(n) => names.push(n.clone()),
            Obj::Array(a) => {
                for x in a {
                    match doc.resolve(x) {
                        Obj::Name(n) => names.push(n.clone()),
                        _ => unreadable = true,
                    }
                }
            }
            Obj::Null => unreadable = matches!(raw, Some(Obj::Ref(_))),
            _ => unreadable = true,
        }
        let parms = dict.get("DecodeParms").or_else(|| dict.get("DP"));
        let read = |d: &Obj| -> Params {
            let d = doc.resolve(d);
            let n = |k: &str, default: i64| {
                doc.dget(d, k).int().unwrap_or(default).clamp(1, 1 << 20) as usize
            };
            Params {
                predictor: doc.dget(d, "Predictor").int().unwrap_or(1),
                colors: n("Colors", 1),
                bits: n("BitsPerComponent", 8),
                columns: n("Columns", 1),
                early_change: doc.dget(d, "EarlyChange").int().unwrap_or(1) != 0,
            }
        };
        let mut params = vec![Params::default(); names.len()];
        match parms.map(|p| doc.resolve(p)) {
            Some(d @ Obj::Dict(_)) => params.iter_mut().for_each(|p| *p = read(d)),
            Some(Obj::Array(a)) => {
                for (i, x) in a.iter().enumerate().take(names.len()) {
                    if doc.resolve(x).is_dict() {
                        params[i] = read(x);
                    }
                }
            }
            _ => {}
        }
        FilterSpec {
            names,
            params,
            unreadable,
        }
    }
}

/// Filters that make images. A stream that stops at one of these is an image the carver does not
/// open.
pub fn is_image_filter(name: &str) -> bool {
    matches!(
        name,
        "DCTDecode" | "DCT" | "JPXDecode" | "CCITTFaxDecode" | "CCF" | "JBIG2Decode"
    )
}

pub fn decode(raw: &[u8], dict: &[u8]) -> Decoded {
    decode_spec(raw, &FilterSpec::from_text(dict))
}

pub fn decode_spec(raw: &[u8], spec: &FilterSpec) -> Decoded {
    let mut names = spec.names.clone();
    if names.is_empty() && spec.unreadable && raw.first() == Some(&0x78) {
        // A filter entry that cannot be read. A zlib header says Flate.
        names.push("FlateDecode".into());
    }
    let mut params = spec.params.clone();
    params.resize(names.len(), Params::default());
    let mut data = raw.to_vec();
    let mut applied = Vec::new();
    let mut stopped_at = None;
    let mut damaged = false;
    let mut too_large = false;
    for (name, p) in names.iter().zip(params) {
        match name.as_str() {
            "FlateDecode" | "Fl" => {
                let (d, end) = inflate(&data);
                damaged |= end == End::Damaged;
                too_large |= end == End::TooLarge;
                data = predict(d, &p);
            }
            "LZWDecode" | "LZW" => {
                let d = lzw(&data, p.early_change);
                too_large |= d.len() > MAX_OUTPUT;
                data = predict(d, &p);
            }
            "ASCIIHexDecode" | "AHx" => data = ascii_hex(&data),
            "ASCII85Decode" | "A85" => data = ascii85(&data),
            "RunLengthDecode" | "RL" => data = run_length(&data),
            other => {
                stopped_at = Some(other.to_owned());
                break;
            }
        }
        applied.push(name.clone());
    }
    let problem = if spec.unreadable {
        Some("its /Filter entry cannot be read".to_owned())
    } else if let Some(s) = stopped_at.as_deref().filter(|s| !is_image_filter(s)) {
        Some(format!("filter {s} is not undone"))
    } else if too_large {
        Some(format!(
            "it decodes to more than {} MB, which is more than the check reads, so the rest of it was not looked at",
            MAX_OUTPUT / (1024 * 1024)
        ))
    } else if damaged {
        Some("Flate data is damaged".to_owned())
    } else {
        None
    };
    Decoded {
        data,
        applied,
        stopped_at,
        problem,
    }
}

/// How the reading of a decoder ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    /// At the end of the data.
    Done,
    /// On an error in the data.
    Damaged,
    /// At [`MAX_OUTPUT`] bytes: the rest was not read.
    TooLarge,
}

/// Reads all that the decoder gives, up to [`MAX_OUTPUT`] bytes.
fn read_partial<R: Read>(mut r: R) -> (Vec<u8>, End) {
    let mut out = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match r.read(&mut chunk) {
            Ok(0) => return (out, End::Done),
            Err(_) => return (out, End::Damaged),
            Ok(n) => {
                out.extend_from_slice(&chunk[..n]);
                if out.len() > MAX_OUTPUT {
                    return (out, End::TooLarge);
                }
            }
        }
    }
}

/// Inflates as far as the data goes: a damaged stream gives what could be read.
fn inflate(data: &[u8]) -> (Vec<u8>, End) {
    let (out, end) = read_partial(ZlibDecoder::new(data));
    if out.is_empty() && end == End::Damaged {
        let (raw, raw_end) = read_partial(DeflateDecoder::new(data));
        if !raw.is_empty() {
            return (raw, raw_end);
        }
    }
    (out, end)
}

fn ascii_hex(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut high: Option<u8> = None;
    for &c in data {
        let v = match c {
            b'0'..=b'9' => c - b'0',
            b'a'..=b'f' => c - b'a' + 10,
            b'A'..=b'F' => c - b'A' + 10,
            b'>' => break,
            _ => continue,
        };
        match high.take() {
            Some(h) => out.push(h << 4 | v),
            None => high = Some(v),
        }
    }
    if let Some(h) = high {
        out.push(h << 4);
    }
    out
}

fn ascii85(data: &[u8]) -> Vec<u8> {
    let data = data
        .iter()
        .position(|c| !is_space(*c))
        .map_or(data, |p| &data[p..]);
    let data = data.strip_prefix(b"<~").unwrap_or(data);
    let mut out = Vec::new();
    let mut group = [0u32; 5];
    let mut n = 0;
    for &c in data {
        match c {
            b'~' => break,
            b'z' if n == 0 => out.extend_from_slice(&[0, 0, 0, 0]),
            b'!'..=b'u' => {
                group[n] = u32::from(c - b'!');
                n += 1;
                if n == 5 {
                    let v = group
                        .iter()
                        .fold(0u32, |a, &d| a.wrapping_mul(85).wrapping_add(d));
                    out.extend_from_slice(&v.to_be_bytes());
                    n = 0;
                }
            }
            _ => {}
        }
    }
    if n >= 2 {
        for g in group.iter_mut().skip(n) {
            *g = 84;
        }
        let v = group
            .iter()
            .fold(0u32, |a, &d| a.wrapping_mul(85).wrapping_add(d));
        out.extend_from_slice(&v.to_be_bytes()[..n - 1]);
    }
    out
}

fn run_length(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < data.len() {
        let len = data[i];
        i += 1;
        match len {
            128 => break,
            0..=127 => {
                let end = (i + usize::from(len) + 1).min(data.len());
                out.extend_from_slice(&data[i..end]);
                i = end;
            }
            _ => {
                if let Some(&b) = data.get(i) {
                    out.extend(std::iter::repeat_n(b, 257 - usize::from(len)));
                }
                i += 1;
            }
        }
    }
    out
}

fn lzw(data: &[u8], early_change: bool) -> Vec<u8> {
    let early = usize::from(early_change);
    let fresh = || -> Vec<Vec<u8>> {
        let mut t: Vec<Vec<u8>> = (0..=255u8).map(|b| vec![b]).collect();
        t.push(Vec::new());
        t.push(Vec::new());
        t
    };
    let mut table = fresh();
    let mut out = Vec::new();
    let mut prev: Option<Vec<u8>> = None;
    let mut bits = 9usize;
    let mut acc: u32 = 0;
    let mut have = 0usize;
    let mut bytes = data.iter();
    loop {
        while have < bits {
            match bytes.next() {
                Some(&b) => {
                    acc = acc << 8 | u32::from(b);
                    have += 8;
                }
                None => return out,
            }
        }
        let code = ((acc >> (have - bits)) & ((1 << bits) - 1)) as usize;
        have -= bits;
        acc &= (1 << have) - 1;
        match code {
            256 => {
                table = fresh();
                bits = 9;
                prev = None;
                continue;
            }
            257 => break,
            _ => {}
        }
        let entry = if code < table.len() {
            table[code].clone()
        } else if let (true, Some(p)) = (code == table.len(), &prev) {
            let mut e = p.clone();
            e.push(p[0]);
            e
        } else {
            break;
        };
        out.extend_from_slice(&entry);
        if out.len() > MAX_OUTPUT {
            break;
        }
        if let Some(p) = &prev {
            if table.len() < 4096 {
                let mut e = p.clone();
                e.push(entry[0]);
                table.push(e);
            }
        }
        prev = Some(entry);
        let size = table.len() + early;
        bits = if size >= 2048 {
            12
        } else if size >= 1024 {
            11
        } else if size >= 512 {
            10
        } else {
            9
        };
    }
    out
}

pub(crate) fn predict(data: Vec<u8>, p: &Params) -> Vec<u8> {
    match p.predictor {
        2 if p.bits == 8 => {
            let row = p.colors * p.columns;
            let mut data = data;
            for chunk in data.chunks_mut(row) {
                for i in p.colors..chunk.len() {
                    chunk[i] = chunk[i].wrapping_add(chunk[i - p.colors]);
                }
            }
            data
        }
        10..=15 => {
            let bpp = (p.colors * p.bits).div_ceil(8).max(1);
            let row = (p.colors * p.bits * p.columns).div_ceil(8);
            let mut out: Vec<u8> = Vec::with_capacity(data.len());
            let mut prev = vec![0u8; row];
            for chunk in data.chunks(row + 1) {
                let tag = chunk[0];
                let mut cur = chunk[1..].to_vec();
                for i in 0..cur.len() {
                    let a = if i >= bpp { cur[i - bpp] } else { 0 };
                    let b = prev.get(i).copied().unwrap_or(0);
                    let c = if i >= bpp {
                        prev.get(i - bpp).copied().unwrap_or(0)
                    } else {
                        0
                    };
                    cur[i] = cur[i].wrapping_add(match tag {
                        1 => a,
                        2 => b,
                        3 => ((u16::from(a) + u16::from(b)) / 2) as u8,
                        4 => paeth(a, b, c),
                        _ => 0,
                    });
                }
                out.extend_from_slice(&cur);
                cur.resize(row, 0);
                prev = cur;
            }
            out
        }
        _ => data,
    }
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let (ia, ib, ic) = (i32::from(a), i32::from(b), i32::from(c));
    let p = ia + ib - ic;
    let (pa, pb, pc) = ((p - ia).abs(), (p - ib).abs(), (p - ic).abs());
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

// ---------------------------------------------------------------------------------------------
// Carving.

/// A stream with its filters undone.
pub struct Carved<'a> {
    pub obj: Option<(u32, u32)>,
    /// Where it was found: empty for the file, or the chain of streams it sits in.
    pub within: String,
    /// Offset of the stream body in the buffer it was found in (the file, or a decoded stream).
    pub body_offset: usize,
    pub dict: &'a [u8],
    pub raw: &'a [u8],
    pub decoded: &'a Decoded,
    pub is_image: bool,
    /// The stream is an attached file (`/Type /EmbeddedFile`, or named by an `/EF` dictionary).
    /// It is never taken for an image, whatever keys it has.
    pub embedded: bool,
    /// The decoded stream holds streams of its own, and it is nested [`MAX_DEPTH`] deep, so they
    /// were not looked into.
    pub too_deep: bool,
    /// The objects of the buffer the stream was found in.
    pub doc: &'a Doc<'a>,
    /// The object the stream belongs to, if its header was read.
    pub entry: Option<&'a Entry>,
}

impl Carved<'_> {
    pub fn describe(&self) -> String {
        let obj = self
            .obj
            .map_or_else(|| "stream".to_owned(), |(n, g)| format!("object {n} {g}"));
        let filters = if self.decoded.applied.is_empty() {
            "none".to_owned()
        } else {
            self.decoded.applied.join("+")
        };
        let mut s = format!(
            "{}{} (body at {}, filters {})",
            self.within, obj, self.body_offset, filters
        );
        if let Some(stop) = &self.decoded.stopped_at {
            s.push_str(&format!(", not undone: {stop}"));
        }
        s
    }
}

/// What to do with the streams of a buffer. `begin` and `end` bracket the buffer (the file, and
/// each decoded stream that holds streams); `stream` is called for each stream in it.
pub trait Visitor {
    fn begin(&mut self, _doc: &Doc, _within: &str) {}
    fn stream(&mut self, _c: &Carved) {}
    fn end(&mut self, _doc: &Doc, _within: &str) {}
}

/// Visits every stream of `buf` and of the streams inside decoded streams.
pub fn carve(buf: &[u8], v: &mut dyn Visitor) {
    carve_in(buf, 0, "", v);
}

fn carve_in(buf: &[u8], depth: usize, within: &str, v: &mut dyn Visitor) {
    let doc = Doc::scan(buf);
    v.begin(&doc, within);
    let attached = embedded_files(&doc);
    for s in find_streams(buf) {
        let raw = &buf[s.body.clone()];
        let entry = doc.at_body(s.body.start);
        let spec = match entry {
            Some(e) => FilterSpec::from_obj(&e.value, &doc),
            None => FilterSpec::from_text(&s.dict),
        };
        let decoded = decode_spec(raw, &spec);
        // What the structure says comes first: an attached file is carved whatever keys it has.
        let embedded = name_value(&s.dict, "/Type").as_deref() == Some("EmbeddedFile")
            || entry.is_some_and(|e| attached.contains(&e.num))
            || s.obj.is_some_and(|(n, _)| attached.contains(&n));
        let is_image = !embedded && looks_like_image(&s.dict);
        let holds_streams = !is_image && find_from(&decoded.data, b"stream", 0).is_some();
        v.stream(&Carved {
            obj: s.obj,
            within: within.to_owned(),
            body_offset: s.body.start,
            dict: &s.dict,
            raw,
            decoded: &decoded,
            is_image,
            embedded,
            too_deep: holds_streams && depth >= MAX_DEPTH,
            doc: &doc,
            entry,
        });
        if depth < MAX_DEPTH && holds_streams {
            let label = s.obj.map_or_else(
                || format!("{within}stream at {} > ", s.body.start),
                |(n, g)| format!("{within}object {n} {g} > "),
            );
            carve_in(&decoded.data, depth + 1, &label, v);
        }
    }
    v.end(&doc, within);
}

/// The object numbers of the streams that an `/EF` dictionary names: the attached files.
fn embedded_files(doc: &Doc) -> HashSet<u32> {
    fn walk(doc: &Doc, o: &Obj, depth: usize, out: &mut HashSet<u32>) {
        if depth > 32 {
            return;
        }
        match o {
            Obj::Dict(d) => {
                for (k, v) in d {
                    if k == "EF" {
                        for (_, f) in doc.resolve(v).entries() {
                            if let Obj::Ref(n) = f {
                                out.insert(*n);
                            }
                        }
                    }
                    walk(doc, v, depth + 1, out);
                }
            }
            Obj::Array(a) => a.iter().for_each(|x| walk(doc, x, depth + 1, out)),
            _ => {}
        }
    }
    let mut out = HashSet::new();
    for e in doc.entries() {
        walk(doc, &e.value, 0, &mut out);
    }
    out
}

/// Whether the dictionary text is that of an image: an image XObject, or a stream that has the
/// size and sample entries of one (a thumbnail may leave out `/Subtype`).
pub fn looks_like_image(dict: &[u8]) -> bool {
    name_value(dict, "/Subtype").as_deref() == Some("Image")
        || (key_pos(dict, "/Width").is_some()
            && key_pos(dict, "/Height").is_some()
            && (key_pos(dict, "/BitsPerComponent").is_some()
                || key_pos(dict, "/ColorSpace").is_some()
                || key_pos(dict, "/ImageMask").is_some()))
}

pub fn sha256_hex(data: &[u8]) -> String {
    use std::fmt::Write as _;
    Sha256::digest(data)
        .iter()
        .fold(String::with_capacity(64), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::ZlibEncoder;
    use flate2::Compression;
    use std::io::Write;

    fn flate(data: &[u8]) -> Vec<u8> {
        let mut e = ZlibEncoder::new(Vec::new(), Compression::default());
        e.write_all(data).unwrap();
        e.finish().unwrap()
    }

    #[test]
    fn finds_streams_with_object_ids_and_ignores_endstream() {
        let mut f = b"4 0 obj\n<< /Length 5 /Filter /FlateDecode >>\nstream\n".to_vec();
        f.extend(flate(b"hello"));
        f.extend(b"\nendstream\nendobj\n");
        let s = find_streams(&f);
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].obj, Some((4, 0)));
        assert!(s[0].has_filter());
        let d = decode(&f[s[0].body.clone()], &s[0].dict);
        assert_eq!(d.data, b"hello");
        assert_eq!(d.applied, ["FlateDecode"]);
    }

    #[test]
    fn a_stream_is_as_long_as_its_length_says_and_in_doubt_when_that_is_not_where_it_ends() {
        // `endstream` in a comment: the body is /Length bytes, as readers take it.
        let body = b"%endstream\nBT (secret) Tj ET";
        let mut f = format!("4 0 obj\n<< /Length {} >>\nstream\n", body.len()).into_bytes();
        f.extend_from_slice(body);
        f.extend_from_slice(b"\nendstream\nendobj\n");
        let s = find_streams(&f);
        assert_eq!(s.len(), 1);
        assert_eq!(&f[s[0].body.clone()], body);
        assert!(s[0].doubt.is_none());
        // An indirect length, as qpdf writes it in QDF mode.
        let mut g = b"4 0 obj\n<< /Length 5 0 R >>\nstream\n".to_vec();
        g.extend_from_slice(body);
        g.extend_from_slice(
            format!("\nendstream\nendobj\n5 0 obj\n{}\nendobj\n", body.len()).as_bytes(),
        );
        let s = find_streams(&g);
        assert_eq!(&g[s[0].body.clone()], body);
        assert!(s[0].doubt.is_none());
        // A length that does not end at endstream, and none at all: in doubt.
        let mut h = b"4 0 obj\n<< /Length 3 >>\nstream\n".to_vec();
        h.extend_from_slice(body);
        h.extend_from_slice(b"\nendstream\nendobj\n");
        assert!(find_streams(&h)[0].doubt.is_some());
        let mut k = b"4 0 obj\n<< >>\nstream\n".to_vec();
        k.extend_from_slice(b"abc\nendstream\nendobj\n");
        assert!(find_streams(&k)[0].doubt.is_some());
    }

    #[test]
    fn a_stream_that_decodes_past_the_limit_says_so() {
        let big = flate(&vec![b' '; MAX_OUTPUT + 1024]);
        let d = decode(&big, b"<< /Filter /FlateDecode >>");
        let p = d.problem.unwrap_or_default();
        assert!(p.contains("more than 256 MB"), "{p}");
        // Damaged data is damaged.
        let d = decode(
            &[0x78, 0x9c, 0xff, 0xff, 0xff],
            b"<< /Filter /FlateDecode >>",
        );
        assert_eq!(d.problem.as_deref(), Some("Flate data is damaged"));
    }

    #[test]
    fn filter_chain_hex_then_flate() {
        let packed = flate(b"chain");
        let hex: String = packed.iter().map(|b| format!("{b:02x}")).collect();
        let dict = b"<< /Filter [/ASCIIHexDecode /FlateDecode] >>";
        let d = decode(format!("{hex}>").as_bytes(), dict);
        assert_eq!(d.data, b"chain");
        assert!(d.stopped_at.is_none());
    }

    #[test]
    fn ascii85_runlength_and_lzw() {
        // "Man " is 9jqo^ in ASCII85.
        assert_eq!(ascii85(b"<~9jqo^~>"), b"Man ");
        assert_eq!(
            run_length(&[2, b'a', b'b', b'c', 254, b'z', 128]),
            b"abczzz"
        );
        // The example in the PDF reference: 45 45 45 45 45 65 45 45 45 66.
        let lz = [0x80, 0x0B, 0x60, 0x50, 0x22, 0x0C, 0x0C, 0x85, 0x01];
        assert_eq!(lzw(&lz, true), [45, 45, 45, 45, 45, 65, 45, 45, 45, 66]);
    }

    #[test]
    fn png_up_predictor() {
        // Two rows of 3 bytes, filter tag 2 (Up).
        let raw = [2, 1, 2, 3, 2, 1, 1, 1];
        let p = Params {
            predictor: 12,
            columns: 3,
            ..Params::default()
        };
        assert_eq!(predict(raw.to_vec(), &p), [1, 2, 3, 2, 3, 4]);
    }

    #[test]
    fn carves_a_stream_inside_a_stream() {
        let inner = b"9 0 obj\n<< >>\nstream\nsecret\nendstream\nendobj\n";
        let mut f = b"4 0 obj\n<< /Filter /FlateDecode >>\nstream\n".to_vec();
        f.extend(flate(inner));
        f.extend(b"\nendstream\nendobj\n");
        struct Seen(Vec<(String, Vec<u8>)>);
        impl Visitor for Seen {
            fn stream(&mut self, c: &Carved) {
                self.0.push((c.within.clone(), c.decoded.data.clone()));
            }
        }
        let mut seen = Seen(Vec::new());
        carve(&f, &mut seen);
        let seen = seen.0;
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[1].1, b"secret");
        assert!(seen[1].0.starts_with("object 4 0"));
    }
}
