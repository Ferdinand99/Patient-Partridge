//! The structure of a file, read with the check's own reader (see `bytes`): every object that can
//! be carved out of the bytes and every object of an object stream, their strings, names and keys,
//! the decoded data of their streams (and the strings shown in content streams), the hashes of
//! images (also inline images), the trailers and the revisions, and the places a scrub empties.
//!
//! What cannot be read is "could not check" and the reading goes on where it can: a finding is
//! never lost because another part of the file could not be read.

use std::collections::{HashMap, HashSet};

use partridge_protocol::{CheckSpec, Place, ScrubSet, Unchecked};

use super::bytes::{
    carve, decode, find, fold, literal_string, parse_value, pdfdoc_decode, Budget, Carved, Decoded,
    Dict, Needles, Obj,
};
use super::Report;
use crate::metadata::{is_space, skip_space, token};

/// How deep files inside files are followed (an attached PDF inside an attached PDF...).
const MAX_NESTING: usize = 3;

/// What the reading found out about the file, for the other layers.
#[derive(Debug, Default, Clone)]
pub(crate) struct Facts {
    /// A trailer names an `/Encrypt` dictionary: strings and streams are not readable here.
    pub encrypted: bool,
    /// The SHA-256 of the stored data of every image that has a mask (`/SMask`, `/Mask`,
    /// `/SMaskInData`) or is one (`/ImageMask`): PDFium hands out the samples of an image without
    /// its mask, so the regions cannot compare such an image with a colour.
    pub masked: HashSet<Vec<u8>>,
}

/// Reads `file` and reports what it finds into `report`.
pub(crate) fn read(
    file: &[u8],
    needles: &Needles,
    spec: &CheckSpec,
    report: &mut Report,
    budget: &mut Budget,
) -> Facts {
    let mut facts = Facts::default();
    // The bytes as they are.
    match needles.find_bytes(file, budget) {
        Ok(found) => {
            for i in found {
                report.found(Place::Bytes, Some(needles.texts[i].kind));
            }
        }
        Err(why) => report.stop(why),
    }
    let carving = match carve(file, budget) {
        Ok(c) => c,
        Err(why) => {
            report.stop(why);
            return facts;
        }
    };
    let mut reader = Reader {
        needles,
        spec,
        report,
        budget,
        index: HashMap::new(),
        masked: HashSet::new(),
    };
    // Every object, also those inside object streams, by number (the last one read wins, as in
    // a file that was updated). The index resolves references of the scrub's rules.
    let mut inner: Vec<Obj> = Vec::new();
    for object in &carving.objects {
        if let (Some((s, e)), Obj::Dict(dict)) = (object.data, &object.value) {
            if dict.is_name(b"Type", b"ObjStm") {
                match decode(dict, &file[s..e], reader.budget) {
                    Ok(Decoded::Data(data)) => match object_stream(dict, &data, reader.budget) {
                        Ok(objects) => inner.extend(objects),
                        Err(why) => reader.report.stop(why),
                    },
                    Ok(Decoded::Picture(_)) => reader.report.stop(Unchecked::BadStructure),
                    Err(why) => reader.report.stop(why),
                }
            }
        }
    }
    for object in &carving.objects {
        reader.index.insert(object.num, object.value.clone());
    }
    for value in &inner {
        reader.walk(value, 0);
    }
    for object in &carving.objects {
        reader.object(file, object, 0);
    }
    // The trailers: the dictionaries after `trailer`, and those of cross-reference streams.
    let mut trailers: Vec<Dict> = Vec::new();
    let mut from = 0;
    while let Some(at) = find(file, b"trailer", from) {
        from = at + 7;
        if carving.covers(at) {
            continue;
        }
        let mut pos = at + 7;
        match parse_value(file, &mut pos, reader.budget) {
            Some(Obj::Dict(d)) => trailers.push(d),
            _ => reader.report.stop(Unchecked::BadStructure),
        }
    }
    let xref_streams: Vec<&Dict> = carving
        .objects
        .iter()
        .filter_map(|o| match &o.value {
            Obj::Dict(d) if o.data.is_some() && d.is_name(b"Type", b"XRef") => Some(d),
            _ => None,
        })
        .collect();
    let all_trailers: Vec<&Dict> = trailers
        .iter()
        .chain(xref_streams.iter().copied())
        .collect();
    if all_trailers.is_empty() {
        reader.report.stop(Unchecked::BadStructure);
    }
    for t in &all_trailers {
        if t.get(b"Encrypt").is_some_and(|v| *v != Obj::Null) {
            facts.encrypted = true;
        }
        if spec.scrub.contains(ScrubSet::INFO)
            && t.get(b"Info").is_some_and(|v| !reader.is_empty(v))
        {
            reader.report.found(Place::Scrub, None);
        }
        reader.walk_dict(t, 0);
    }
    if facts.encrypted {
        reader.report.stop(Unchecked::Encrypted);
    }
    facts.masked = std::mem::take(&mut reader.masked);
    if spec.scrub.contains(ScrubSet::ONE_REVISION) {
        let outside = |word: &[u8]| {
            let mut n = 0;
            let mut from = 0;
            while let Some(at) = find(file, word, from) {
                from = at + word.len();
                if !carving.covers(at) {
                    n += 1;
                }
            }
            n
        };
        let startxrefs = outside(b"startxref");
        let ends = outside(b"%%EOF");
        let prev = all_trailers.iter().any(|t| t.get(b"Prev").is_some());
        if startxrefs > 1 || ends > 1 || all_trailers.len() > 1 || prev {
            reader.report.found(Place::Revision, None);
        }
    }
    facts
}

/// The objects of an object stream, in its order.
fn object_stream(dict: &Dict, data: &[u8], budget: &mut Budget) -> Result<Vec<Obj>, Unchecked> {
    let n = dict.int(b"N").ok_or(Unchecked::BadStructure)?;
    let first = dict.int(b"First").ok_or(Unchecked::BadStructure)?;
    let (Ok(n), Ok(first)) = (usize::try_from(n), usize::try_from(first)) else {
        return Err(Unchecked::BadStructure);
    };
    if first > data.len() || n > data.len() {
        return Err(Unchecked::BadStructure);
    }
    let mut pos = 0;
    let mut offsets = Vec::with_capacity(n);
    for _ in 0..n {
        let _num = token(data, &mut pos).ok_or(Unchecked::BadStructure)?;
        let off: usize = token(data, &mut pos)
            .and_then(|t| std::str::from_utf8(t).ok()?.parse().ok())
            .ok_or(Unchecked::BadStructure)?;
        offsets.push(off);
    }
    let mut out = Vec::with_capacity(n);
    for off in offsets {
        let mut pos = first.checked_add(off).ok_or(Unchecked::BadStructure)?;
        if pos > data.len() {
            return Err(Unchecked::BadStructure);
        }
        out.push(parse_value(data, &mut pos, budget).ok_or(Unchecked::BadStructure)?);
    }
    Ok(out)
}

struct Reader<'a> {
    needles: &'a Needles,
    spec: &'a CheckSpec,
    report: &'a mut Report,
    budget: &'a mut Budget,
    index: HashMap<u32, Obj>,
    masked: HashSet<Vec<u8>>,
}

/// True for the dictionary of an image that has a mask or is one.
fn has_mask(dict: &Dict) -> bool {
    let set = |key: &[u8]| {
        dict.get(key)
            .is_some_and(|v| *v != Obj::Null && *v != Obj::Bool(false) && *v != Obj::Int(0))
    };
    set(b"SMask") || set(b"Mask") || set(b"SMaskInData") || set(b"ImageMask") || set(b"IM")
}

fn sha256(data: &[u8]) -> Vec<u8> {
    ring::digest::digest(&ring::digest::SHA256, data)
        .as_ref()
        .to_vec()
}

/// The keys a scrub empties, and the part of the scrub each belongs to. `/V` and `/DV` count in
/// form fields only (see [`is_field`]).
const SCRUB_KEYS: [(&[u8], ScrubSet); 13] = [
    (b"Metadata", ScrubSet::METADATA),
    (b"Outlines", ScrubSet::OUTLINES),
    (b"StructTreeRoot", ScrubSet::STRUCTURE),
    (b"Thumb", ScrubSet::THUMBNAILS),
    (b"PieceInfo", ScrubSet::PIECE_INFO),
    (b"EmbeddedFiles", ScrubSet::ATTACHMENTS),
    (b"AF", ScrubSet::ATTACHMENTS),
    (b"JavaScript", ScrubSet::SCRIPTS),
    (b"JS", ScrubSet::SCRIPTS),
    (b"AA", ScrubSet::SCRIPTS),
    (b"OpenAction", ScrubSet::SCRIPTS),
    (b"RC", ScrubSet::RICH_TEXT),
    (b"V", ScrubSet::FIELD_VALUES),
];

/// A dictionary of a form field: it has a field type, a parent, or a name and kids.
fn is_field(dict: &Dict) -> bool {
    dict.get(b"FT").is_some()
        || dict.get(b"Parent").is_some()
        || (dict.get(b"T").is_some() && dict.get(b"Kids").is_some())
}

impl Reader<'_> {
    /// True for a value that holds nothing: null, an empty string, array or dictionary, a
    /// reference to one of them or to an object the file does not have.
    fn is_empty(&self, value: &Obj) -> bool {
        let resolved = match value {
            Obj::Ref(n, _) => match self.index.get(n) {
                Some(v) => v,
                None => return true,
            },
            v => v,
        };
        match resolved {
            Obj::Null => true,
            Obj::Str(s) => s.is_empty(),
            Obj::Array(a) => a.is_empty(),
            Obj::Dict(d) => d.0.is_empty(),
            _ => false,
        }
    }

    fn object(&mut self, file: &[u8], object: &Carved, depth: usize) {
        self.walk(&object.value, 0);
        let (Some((s, e)), Obj::Dict(dict)) = (object.data, &object.value) else {
            return;
        };
        let stored = &file[s..e];
        let image = dict.is_name(b"Subtype", b"Image");
        if image {
            if has_mask(dict) {
                self.masked.insert(sha256(stored));
            }
            self.image(stored, None);
        }
        let decoded = match decode(dict, stored, self.budget) {
            Ok(d) => d,
            Err(why) => {
                self.report.stop(why);
                return;
            }
        };
        match decoded {
            Decoded::Picture(before) => {
                if image {
                    self.picture(stored, &before);
                } else {
                    // A picture filter on a stream that is no image: what it holds is unknown.
                    self.report.stop(Unchecked::UnknownFilter);
                }
            }
            Decoded::Data(data) => {
                self.search_bytes(&data, Place::Stream);
                if image {
                    self.image(stored, Some(&data));
                } else if dict.is_name(b"Type", b"XRef") || dict.is_name(b"Type", b"ObjStm") {
                    // Read above; their data is numbers and objects.
                } else if dict.is_name(b"Type", b"Metadata") || looks_like_xml(&data) {
                    self.xml(&data);
                } else {
                    self.content(&data);
                }
                if depth < MAX_NESTING && find(&data, b"obj", 0).is_some() {
                    self.nested(&data, depth + 1);
                }
            }
        }
    }

    /// A file inside a stream (an attached PDF): its objects and streams are read in the same way.
    fn nested(&mut self, data: &[u8], depth: usize) {
        let carving = match carve(data, self.budget) {
            Ok(c) => c,
            Err(why) => {
                self.report.stop(why);
                return;
            }
        };
        for object in &carving.objects {
            self.object(data, object, depth);
        }
    }

    /// An image whose data is `stored` in the file and `decoded` when its filters were undone.
    fn image(&mut self, stored: &[u8], decoded: Option<&[u8]>) {
        if self.needles.images.is_empty() {
            return;
        }
        for data in [Some(stored), decoded].into_iter().flatten() {
            let digest = ring::digest::digest(&ring::digest::SHA256, data);
            for i in self.needles.find_digest(digest.as_ref()) {
                self.report
                    .found(Place::Image, Some(self.needles.images[i].kind));
            }
        }
    }

    /// An image that ends in a picture filter: its samples are not decoded here, so with image
    /// needles to look for, an image whose stored bytes are none of them could not be checked.
    fn picture(&mut self, stored: &[u8], before: &[u8]) {
        if self.needles.images.is_empty() {
            return;
        }
        let mut matched = false;
        for data in [stored, before] {
            let digest = ring::digest::digest(&ring::digest::SHA256, data);
            for i in self.needles.find_digest(digest.as_ref()) {
                matched = true;
                self.report
                    .found(Place::Image, Some(self.needles.images[i].kind));
            }
        }
        if !matched {
            self.report.stop(Unchecked::Image);
        }
    }

    fn search_bytes(&mut self, hay: &[u8], place: Place) {
        match self.needles.find_bytes(hay, self.budget) {
            Ok(found) => {
                for i in found {
                    self.report.found(place, Some(self.needles.texts[i].kind));
                }
            }
            Err(why) => self.report.stop(why),
        }
    }

    fn search_text(&mut self, text: &str, place: Place) {
        if self.needles.texts.is_empty() {
            return;
        }
        let folded = fold(text);
        if self.budget.spend(folded.len() as u64).is_err() {
            self.report.stop(Unchecked::TooMuchWork);
            return;
        }
        for i in self.needles.find_folded(&folded) {
            self.report.found(place, Some(self.needles.texts[i].kind));
        }
    }

    /// The bytes of a string or a name, as text in every way a reader may take them.
    fn search_forms(&mut self, bytes: &[u8], place: Place) {
        self.search_bytes(bytes, place);
        for text in text_forms(bytes) {
            self.search_text(&text, place);
            if text.contains('%') {
                let undone = percent_decode(&text);
                self.search_text(&undone, place);
            }
        }
    }

    fn walk(&mut self, value: &Obj, depth: usize) {
        if depth > 64 {
            self.report.stop(Unchecked::TooDeep);
            return;
        }
        match value {
            Obj::Str(s) => self.search_forms(s, Place::String),
            Obj::Name(n) => self.search_forms(n, Place::Name),
            Obj::Array(items) => {
                let mut joined = String::new();
                let mut strings = 0;
                for item in items {
                    self.walk(item, depth + 1);
                    if let Obj::Str(s) = item {
                        joined.push_str(&pdfdoc_decode(s));
                        strings += 1;
                    }
                }
                if strings > 1 {
                    self.search_text(&joined, Place::String);
                }
            }
            Obj::Dict(d) => self.walk_dict(d, depth + 1),
            _ => {}
        }
    }

    fn walk_dict(&mut self, dict: &Dict, depth: usize) {
        let field = is_field(dict);
        for (key, value) in &dict.0 {
            self.search_forms(key, Place::Name);
            for (name, part) in SCRUB_KEYS {
                if key.as_slice() == name
                    && self.spec.scrub.contains(part)
                    && (part != ScrubSet::FIELD_VALUES || field)
                    && !self.is_empty(value)
                {
                    self.report.found(Place::Scrub, None);
                }
            }
            if key.as_slice() == b"DV"
                && field
                && self.spec.scrub.contains(ScrubSet::FIELD_VALUES)
                && !self.is_empty(value)
            {
                self.report.found(Place::Scrub, None);
            }
            self.walk(value, depth);
        }
    }

    /// XMP and other XML: the text with character references undone, with and without the tags.
    fn xml(&mut self, data: &[u8]) {
        let text = String::from_utf8_lossy(data);
        let undone = xml_entities(&text);
        self.search_text(&undone, Place::Stream);
        let mut bare = String::with_capacity(undone.len());
        let mut in_tag = false;
        for c in undone.chars() {
            match c {
                '<' => in_tag = true,
                '>' => in_tag = false,
                c if !in_tag => bare.push(c),
                _ => {}
            }
        }
        self.search_text(&bare, Place::Stream);
    }

    /// A content stream (or any other data that is not an image or XML): the strings it shows,
    /// one by one and joined in their order, and its inline images.
    fn content(&mut self, data: &[u8]) {
        let mut joined = String::new();
        let mut pos = 0;
        while pos < data.len() {
            if self.budget.spend(1).is_err() {
                self.report.stop(Unchecked::TooMuchWork);
                return;
            }
            skip_space(data, &mut pos);
            if pos >= data.len() {
                break;
            }
            let at = pos;
            match data[pos] {
                b'(' => match literal_string(data, &mut pos) {
                    Some(s) => {
                        joined.push_str(&pdfdoc_decode(&s));
                        self.search_forms(&s, Place::Stream);
                    }
                    None => break,
                },
                b'<' | b'[' | b'/' => match parse_value(data, &mut pos, self.budget) {
                    Some(value) => self.content_value(&value, &mut joined, 0),
                    None => pos = at + 1,
                },
                b'%' => {
                    while pos < data.len() && data[pos] != b'\n' && data[pos] != b'\r' {
                        pos += 1;
                    }
                }
                _ => match token(data, &mut pos) {
                    Some(b"BI") => {
                        if !self.inline_image(data, &mut pos) {
                            self.report.stop(Unchecked::BadStream);
                            return;
                        }
                    }
                    Some(_) => {}
                    None => pos = at + 1,
                },
            }
        }
        if !joined.is_empty() {
            self.search_text(&joined, Place::Stream);
        }
    }

    /// A value of a content stream (an array of `TJ`, the properties of marked content, a name):
    /// its strings and names, searched as text of the stream.
    fn content_value(&mut self, value: &Obj, joined: &mut String, depth: usize) {
        if depth > 64 {
            self.report.stop(Unchecked::TooDeep);
            return;
        }
        match value {
            Obj::Str(s) => {
                joined.push_str(&pdfdoc_decode(s));
                self.search_forms(s, Place::Stream);
            }
            Obj::Name(n) => self.search_forms(n, Place::Stream),
            Obj::Array(items) => {
                for item in items {
                    self.content_value(item, joined, depth + 1);
                }
            }
            Obj::Dict(d) => {
                for (k, v) in &d.0 {
                    self.search_forms(k, Place::Stream);
                    self.content_value(v, joined, depth + 1);
                }
            }
            _ => {}
        }
    }

    /// An inline image after `BI`: its dictionary up to `ID`, its data up to `EI`. False when its
    /// end cannot be told.
    fn inline_image(&mut self, data: &[u8], pos: &mut usize) -> bool {
        let mut dict = Dict::default();
        loop {
            skip_space(data, pos);
            if data[*pos..].starts_with(b"ID") {
                *pos += 2;
                break;
            }
            let Some(Obj::Name(key)) = parse_value(data, pos, self.budget) else {
                return false;
            };
            let Some(value) = parse_value(data, pos, self.budget) else {
                return false;
            };
            dict.0.push((key, value));
        }
        // One white-space byte after `ID`.
        if data.get(*pos).is_some_and(|b| is_space(*b)) {
            *pos += 1;
        }
        let start = *pos;
        let end = match inline_length(&dict) {
            Some(len) if start + len <= data.len() && ends_with_ei(data, start + len) => {
                start + len
            }
            _ => {
                // The first `EI` that white space comes before and after.
                let mut from = start;
                loop {
                    let Some(at) = find(data, b"EI", from) else {
                        return false;
                    };
                    let before = at > start && is_space(data[at - 1]);
                    let after = data.get(at + 2).is_none_or(|b| is_space(*b));
                    if before && after {
                        break at - 1;
                    }
                    from = at + 2;
                }
            }
        };
        let stored = &data[start..end];
        if has_mask(&dict) {
            self.masked.insert(sha256(stored));
        }
        self.search_bytes(stored, Place::Stream);
        match decode(&dict, stored, self.budget) {
            Ok(Decoded::Data(samples)) => self.image(stored, Some(&samples)),
            Ok(Decoded::Picture(before)) => self.picture(stored, &before),
            Err(why) => self.report.stop(why),
        }
        *pos = end;
        skip_space(data, pos);
        if data[*pos..].starts_with(b"EI") {
            *pos += 2;
        }
        true
    }
}

/// The bytes of the samples of an inline image with no filter, from its width, height, bits and
/// colour space.
fn inline_length(dict: &Dict) -> Option<usize> {
    if dict.get(b"F").or_else(|| dict.get(b"Filter")).is_some() {
        return None;
    }
    let w = dict.int(b"W").or_else(|| dict.int(b"Width"))?;
    let h = dict.int(b"H").or_else(|| dict.int(b"Height"))?;
    let mask = matches!(
        dict.get(b"IM").or_else(|| dict.get(b"ImageMask")),
        Some(Obj::Bool(true))
    );
    let bpc = if mask {
        1
    } else {
        dict.int(b"BPC").or_else(|| dict.int(b"BitsPerComponent"))?
    };
    let comps = if mask {
        1
    } else {
        match dict.get(b"CS").or_else(|| dict.get(b"ColorSpace")) {
            Some(Obj::Name(n)) => match n.as_slice() {
                b"G" | b"DeviceGray" | b"I" | b"Indexed" => 1,
                b"RGB" | b"DeviceRGB" => 3,
                b"CMYK" | b"DeviceCMYK" => 4,
                _ => return None,
            },
            Some(Obj::Array(a)) if matches!(a.first(), Some(Obj::Name(n)) if n == b"I" || n == b"Indexed") => {
                1
            }
            _ => return None,
        }
    };
    let (w, h, bpc) = (
        usize::try_from(w).ok()?,
        usize::try_from(h).ok()?,
        usize::try_from(bpc).ok()?,
    );
    let row = w.checked_mul(bpc)?.checked_mul(comps)?.div_ceil(8);
    row.checked_mul(h)
}

fn ends_with_ei(data: &[u8], at: usize) -> bool {
    let mut k = at;
    skip_space(data, &mut k);
    data[k..].starts_with(b"EI") && data.get(k + 2).is_none_or(|b| is_space(*b))
}

fn looks_like_xml(data: &[u8]) -> bool {
    let mut k = 0;
    skip_space(data, &mut k);
    data[k..].starts_with(b"<?xpacket") || data[k..].starts_with(b"<x:xmpmeta")
}

/// The ways a reader may take the bytes of a string or a name as text: by its byte order mark as
/// UTF-16 (either order) or UTF-8, else as PDFDocEncoding, and as UTF-8 when it is that. The
/// language codes of a UTF-16 string (between two escape characters) are taken out.
pub(crate) fn text_forms(bytes: &[u8]) -> Vec<String> {
    let utf16 = |rest: &[u8], be: bool| -> String {
        let units: Vec<u16> = rest
            .chunks(2)
            .map(|c| {
                let pair = [c[0], *c.get(1).unwrap_or(&0)];
                if be {
                    u16::from_be_bytes(pair)
                } else {
                    u16::from_le_bytes(pair)
                }
            })
            .collect();
        without_language(&String::from_utf16_lossy(&units))
    };
    let mut out = Vec::new();
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        out.push(utf16(rest, true));
    } else if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        out.push(utf16(rest, false));
    } else if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        out.push(String::from_utf8_lossy(rest).into_owned());
    }
    out.push(pdfdoc_decode(bytes));
    if let Ok(t) = std::str::from_utf8(bytes) {
        out.push(t.to_owned());
    }
    out
}

fn without_language(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut inside = false;
    for c in text.chars() {
        if c == '\u{1B}' {
            inside = !inside;
            continue;
        }
        if !inside {
            out.push(c);
        }
    }
    out
}

/// `%xx` escapes undone, read as UTF-8 (bytes that are not are replaced), with `+` as a space.
fn percent_decode(text: &str) -> String {
    let b = text.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (
                (b[i + 1] as char).to_digit(16),
                (b[i + 2] as char).to_digit(16),
            ) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The character references and the five named entities of XML undone.
fn xml_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        // The `;` is looked for in the bytes: a cut of the text at a fixed length could fall inside
        // a character.
        let Some(end) = rest.as_bytes()[..rest.len().min(12)]
            .iter()
            .position(|b| *b == b';')
        else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let entity = &rest[1..end];
        let ch = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            e if e.starts_with("#x") || e.starts_with("#X") => u32::from_str_radix(&e[2..], 16)
                .ok()
                .and_then(char::from_u32),
            e if e.starts_with('#') => e[1..].parse().ok().and_then(char::from_u32),
            _ => None,
        };
        match ch {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_forms_read_every_encoding() {
        let utf16: Vec<u8> = [0xFE, 0xFF]
            .into_iter()
            .chain("Ola".encode_utf16().flat_map(|u| u.to_be_bytes()))
            .collect();
        assert!(text_forms(&utf16).contains(&"Ola".to_string()));
        let tagged: Vec<u8> = [
            0xFE, 0xFF, 0, b'O', 0, 0x1B, 0, b'e', 0, b'n', 0, 0x1B, 0, b'l',
        ]
        .to_vec();
        assert!(text_forms(&tagged).contains(&"Ol".to_string()));
        assert!(text_forms(b"\x80 x").contains(&"\u{2022} x".to_string()));
        assert_eq!(percent_decode("Ola%20Nord+mann%zz"), "Ola Nord mann%zz");
        assert_eq!(xml_entities("O&#108;a &amp; &#x4E;ord"), "Ola & Nord");
        // A character of several bytes after an `&` (found by the corpus: PDFium's XMP without its
        // filter, read as text) is no place to cut the text.
        assert_eq!(
            xml_entities("a&bc\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}d"),
            "a&bc\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}d"
        );
        assert_eq!(
            xml_entities("&\u{e6}\u{e6}\u{e6}\u{e6}\u{e6}\u{e6};"),
            "&\u{e6}\u{e6}\u{e6}\u{e6}\u{e6}\u{e6};"
        );
    }
}
