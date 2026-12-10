//! The structure of a file, read with the check's own reader (see `bytes`): every object that can
//! be carved out of the bytes and every object of an object stream, their strings, names and keys,
//! the decoded data of their streams (and the strings shown in content streams), the hashes of
//! images (also inline images), the trailers and the revisions, and the places a scrub empties.
//! Then the text that content streams show is read through their fonts (with the reader of
//! `partridge_pdftext`, shared with the verifier, and the roles it gives every stream), also where
//! PDFium's page text does not look: appearances in every state, forms that are listed and not
//! drawn, streams that nothing uses, files inside streams.
//!
//! What cannot be read is "could not check" and the reading goes on where it can: a finding is
//! never lost because another part of the file could not be read.

use std::collections::{HashMap, HashSet};

use partridge_pdftext::carve as pcarve;
use partridge_pdftext::fold as pfold;
use partridge_pdftext::fold::{could_match, strip_markup, Segment};
use partridge_pdftext::strings as pstrings;
use partridge_pdftext::{classify, content, fonts, form, pdfobj, roles, textdec};
use partridge_protocol::{CheckSpec, Place, ScrubSet, Unchecked};

use super::bytes::{
    carve, decode, find, fold, fold_gaps, fold_read, literal_string, parse_value, pdfdoc_decode,
    Budget, Carved, Decoded, Dict, Needles, Obj, SecretChars, GAP_MARK,
};
use super::Report;
use crate::metadata::{is_space, skip_space, token};

/// How deep files inside files are followed (an attached PDF inside an attached PDF...).
const MAX_NESTING: usize = 3;

/// The most candidates for the end of one inline image whose end the check cannot tell.
const MAX_INLINE_ENDS: usize = 16;

/// What the reading found out about the file, for the other layers.
#[derive(Debug, Default, Clone)]
pub(crate) struct Facts {
    /// A trailer names an `/Encrypt` dictionary: strings and streams are not readable here.
    pub encrypted: bool,
    /// The SHA-256 of the stored data of every image that is known to have no mask (no `/SMask`,
    /// `/Mask`, `/SMaskInData`, and not a stencil). Only such an image may be compared with the
    /// fill colour by its samples (PDFium hands out the samples without the mask); any other image
    /// in a region could not be checked.
    pub unmasked: HashSet<Vec<u8>>,
}

/// Every object by its number: all the copies the file holds (in its body and in its object
/// streams), so that a rule holds for every copy and none is picked.
type Index = HashMap<u32, Vec<Obj>>;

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
        index: Index::new(),
        objstm_failed: false,
        unmasked: HashSet::new(),
        kinds: HashMap::new(),
        threads: HashSet::new(),
        current: None,
    };
    // Every object of the body by its number, first; the object streams are decoded with that
    // index (their filters and parameters may be references), and their objects are added to it.
    for object in &carving.objects {
        reader
            .index
            .entry(object.num)
            .or_default()
            .push(object.value.clone());
    }
    let mut inner: Vec<(u32, Obj)> = Vec::new();
    for object in &carving.objects {
        if let (Some((s, e)), Obj::Dict(dict)) = (object.data, &object.value) {
            if dict.is_name(b"Type", b"ObjStm") {
                let decoded = reader
                    .resolved_filters(dict, 0)
                    .and_then(|d| decode(&d, &file[s..e], reader.budget));
                match decoded {
                    Ok(Decoded::Data(data)) => match object_stream(dict, &data, reader.budget) {
                        Ok(objects) => inner.extend(objects),
                        Err(why) => {
                            reader.objstm_failed = true;
                            reader.report.stop(why);
                        }
                    },
                    Ok(Decoded::Picture(_)) => {
                        reader.objstm_failed = true;
                        reader.report.stop(Unchecked::BadStructure);
                    }
                    Err(why) => {
                        reader.objstm_failed = true;
                        reader.report.stop(why);
                    }
                }
            }
        }
    }
    for (num, value) in &inner {
        reader.index.entry(*num).or_default().push(value.clone());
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
    facts.encrypted = all_trailers
        .iter()
        .any(|t| t.get(b"Encrypt").is_some_and(|v| *v != Obj::Null));
    // What the structure says each stream is (shared with the verifier: `roles`), and the text
    // that content streams show, read through their fonts.
    let streams: HashSet<u32> = carving
        .objects
        .iter()
        .filter(|o| o.data.is_some())
        .map(|o| o.num)
        .collect();
    let read_text = !facts.encrypted && !needles.texts.is_empty();
    reader.kinds = through_fonts(file, &streams, &mut reader, read_text);
    let direct_info = thread_rules(&mut reader, &all_trailers);
    if direct_info > 0 && spec.scrub.contains(ScrubSet::INFO) {
        reader.report.found(Place::Scrub, None);
    }
    for (num, value) in &inner {
        reader.current = Some(*num);
        reader.walk(value, 0);
    }
    for object in &carving.objects {
        reader.current = Some(object.num);
        reader.object(file, object, 0);
    }
    reader.current = None;
    form_rules(&mut reader, &all_trailers);
    for t in &all_trailers {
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
    facts.unmasked = std::mem::take(&mut reader.unmasked);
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
        // An object number that the body holds twice is an earlier version of the object.
        let mut seen = HashSet::new();
        let twice = carving.objects.iter().any(|o| !seen.insert(o.num));
        if startxrefs > 1 || ends > 1 || all_trailers.len() > 1 || prev || twice {
            reader.report.found(Place::Revision, None);
        }
    }
    facts
}

/// The text that content streams show, read through their fonts, with the reader the verifier
/// uses (`partridge_pdftext`): every stream of the file (and of the files inside it) is given its
/// role by the structure (`roles`: page contents, forms, appearances in every state with or without
/// `/Subtype`, the icons of widgets, tiling patterns, the glyph procedures of Type 3 fonts), and a
/// stream that nothing points to is read as content when it parses as content. A content stream
/// whose data cannot be read, a stream that may be content and does not parse as content, a font
/// that cannot be read, and codes a font cannot map where the needle could be are "could not
/// check": nothing is passed over in silence. The streams the check's own reader carved
/// (`carved`) must all be streams that this reader found too: where the two readers disagree on
/// what is a stream, the check could not check.
///
/// The text is read only when `read_text`; the roles are found either way. The kind of every
/// stream of the file itself is returned by where its data starts, for the check's own reader:
/// only a stream that is content is parsed as content there (see [`Reader::object`]).
fn through_fonts(
    file: &[u8],
    carved: &HashSet<u32>,
    reader: &mut Reader<'_>,
    read_text: bool,
) -> HashMap<usize, roles::Kind> {
    let keep = reader.needles.longest();
    let mut pass = FontPass {
        reader,
        read_text,
        resolvers: Vec::new(),
        roles: Vec::new(),
        seen: HashSet::new(),
        kinds: HashMap::new(),
        pooled: Vec::new(),
        keep,
        out_of_work: false,
    };
    pcarve::carve(file, &mut pass);
    if read_text && carved.iter().any(|n| !pass.seen.contains(n)) {
        pass.reader.report.stop(Unchecked::BadStream);
    }
    pass.kinds
}

/// Where the text of a content stream was read from: a stream, or the streams of the contents of a
/// page read as one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Source {
    Stream(u32),
    Page(u32),
}

/// The cells and lines of every reading of one content stream, folded and trimmed (see
/// [`folded_segments`]), kept to search them together with the streams drawn on the same page and
/// the page after it.
#[derive(Default)]
struct Pooled {
    segs: Vec<Segment>,
    /// The number of their places (one more than the highest `at`).
    places: usize,
    /// Every reading is without gaps.
    cleared: bool,
}

/// The reading of [`through_fonts`], stream by stream.
struct FontPass<'p, 'r> {
    reader: &'p mut Reader<'r>,
    /// The text is read through fonts (else only the roles of the streams are found).
    read_text: bool,
    /// The fonts of each buffer being read (the file, a file inside one of its streams).
    resolvers: Vec<textdec::Resolver>,
    /// What the structure of each buffer says its streams are.
    roles: Vec<roles::Roles>,
    /// The object numbers of the streams of the file itself that were visited.
    seen: HashSet<u32>,
    /// The kind of each stream of the file itself, by where its data starts.
    kinds: HashMap<usize, roles::Kind>,
    /// The runs and lines of the content streams of each buffer being read, by where they come
    /// from.
    pooled: Vec<HashMap<Source, Pooled>>,
    /// The longest needle (folded characters): what a segment is trimmed to.
    keep: usize,
    out_of_work: bool,
}

impl pcarve::Visitor for FontPass<'_, '_> {
    fn begin(&mut self, doc: &pdfobj::Doc, _within: &str) {
        if self.read_text {
            self.resolvers.push(textdec::Resolver::new(doc));
        }
        self.roles.push(roles::of(doc));
        self.pooled.push(HashMap::new());
    }

    fn stream(&mut self, c: &pcarve::Carved) {
        let none = roles::Roles::default();
        let kind = roles::classify(c, self.roles.last().unwrap_or(&none));
        if c.within.is_empty() {
            if let Some((n, _)) = c.obj {
                self.seen.insert(n);
            }
            self.kinds.insert(c.body_offset, kind.clone());
        }
        if !self.read_text || c.is_image || self.out_of_work {
            return;
        }
        if self.reader.budget.spend(1).is_err() {
            self.reader.report.stop(Unchecked::TooMuchWork);
            self.out_of_work = true;
            return;
        }
        match kind {
            // Samples, font programs, character maps, metadata and other data, and streams that
            // show no string: the check's own reader searched their bytes.
            roles::Kind::Image | roles::Kind::Data | roles::Kind::Other => {}
            // It shows strings and does not parse as content: its text was not read.
            roles::Kind::Unsure(_) => self.reader.report.stop(Unchecked::Font),
            roles::Kind::Content => {
                if c.decoded.problem.is_some() || c.decoded.stopped_at.is_some() {
                    self.reader.report.stop(Unchecked::Font);
                    return;
                }
                let source = c.entry.map(|e| Source::Stream(e.num));
                self.read(c.doc, c.entry, &c.decoded.data, source);
            }
        }
    }

    fn end(&mut self, doc: &pdfobj::Doc, _within: &str) {
        // A page whose contents are several streams: a text object may run over them.
        if self.read_text && !self.out_of_work {
            for (page, _) in doc.pages() {
                let pdfobj::Obj::Array(parts) = doc.dget(&page.value, "Contents") else {
                    continue;
                };
                if parts.len() < 2 {
                    continue;
                }
                let mut data = Vec::new();
                for part in parts {
                    let pdfobj::Obj::Ref(n) = part else {
                        continue;
                    };
                    match doc.latest(*n).and_then(|e| doc.stream_data(e)) {
                        Some(d) if d.problem.is_none() && d.stopped_at.is_none() => {
                            data.extend_from_slice(&d.data);
                            data.push(b'\n');
                        }
                        _ => self.reader.report.stop(Unchecked::Font),
                    }
                }
                self.read(doc, Some(page), &data, Some(Source::Page(page.num)));
            }
            self.across_streams(doc);
        }
        self.resolvers.pop();
        self.roles.pop();
        self.pooled.pop();
    }
}

impl FontPass<'_, '_> {
    /// Reads the text of one content stream through its fonts, and keeps its runs and lines by
    /// `source` for [`FontPass::across_streams`].
    fn read(
        &mut self,
        doc: &pdfobj::Doc,
        entry: Option<&pdfobj::Entry>,
        data: &[u8],
        source: Option<Source>,
    ) {
        // Content that readers may read in more than one way (an inline image whose end is not
        // certain, an operand that is not a clean token): what is drawn may not be what was read.
        if content::has_unsure_inline_image(data) || content::has_bad_operand(data) {
            self.reader.report.stop(Unchecked::BadStream);
        }
        let Some(resolver) = self.resolvers.last() else {
            self.reader.report.stop(Unchecked::Font);
            return;
        };
        let pieces = textdec::pieces_in(doc, resolver, entry, data);
        if !pieces
            .iter()
            .any(|p| matches!(p, textdec::Piece::Show { .. }))
        {
            return;
        }
        let read = textdec::decode(doc, resolver, entry, &pieces);
        if !read.problems.is_empty() {
            self.reader.report.stop(Unchecked::Font);
        }
        let mut pooled = Pooled {
            cleared: true,
            ..Pooled::default()
        };
        let mut seen: HashSet<(usize, Vec<char>, bool, Vec<usize>)> = HashSet::new();
        for variant in &read.variants {
            let mut texts: Vec<&[char]> = vec![&variant.text];
            if let Some(o) = &variant.ordered {
                texts.push(o);
            }
            for text in texts {
                self.reader.search_gapped(text, variant.cleared);
            }
            let size: usize = variant.segments.iter().map(|s| s.chars.len()).sum();
            if self.reader.budget.spend(size as u64).is_err() {
                self.reader.report.stop(Unchecked::TooMuchWork);
                continue;
            }
            let segs = folded_segments(&variant.segments);
            self.reader.search_segments(&segs, variant.cleared);
            if source.is_none() || self.reader.needles.texts.is_empty() {
                continue;
            }
            pooled.cleared &= variant.cleared;
            for mut s in segs {
                pooled.places = pooled.places.max(s.at + 1);
                if seen.insert((s.at, s.chars.clone(), s.hyphen, s.next.clone())) {
                    s.trim(self.keep);
                    pooled.segs.push(s);
                }
            }
        }
        if let (Some(source), Some(map)) = (source, self.pooled.last_mut()) {
            if !pooled.segs.is_empty() {
                let slot = map.entry(source).or_insert_with(|| Pooled {
                    cleared: true,
                    ..Pooled::default()
                });
                // Another copy of the same object (an older revision): read beside it.
                let base = slot.places;
                slot.segs.extend(pooled.segs.into_iter().map(|mut s| {
                    s.shift(base);
                    s
                }));
                slot.places += pooled.places;
                slot.cleared &= pooled.cleared;
            }
        }
    }

    /// A phrase may run from one content stream into another drawn on the same page (the streams
    /// of its contents, the forms it draws) and from the end of a page to the start of the next:
    /// the cells and lines of all the streams of a page and of the page after it are searched
    /// together, each stream in its own reading order, where a stream ends (the bottom of its last
    /// column) followed by where another stream of the page starts (the top of its first column),
    /// and where a stream of the page ends followed by where a stream of the next page starts.
    fn across_streams(&mut self, doc: &pdfobj::Doc) {
        if self.reader.needles.texts.is_empty() {
            return;
        }
        let Some(map) = self.pooled.last() else {
            return;
        };
        if map.is_empty() {
            return;
        }
        let pages: Vec<Vec<Source>> = doc
            .pages()
            .iter()
            .map(|(page, inherited)| {
                page_sources(doc, page, inherited)
                    .into_iter()
                    .filter(|s| map.contains_key(s))
                    .collect()
            })
            .collect();
        // Each pool: the streams of a page, then those of the next page (`true`).
        let mut pools: Vec<Vec<(Source, bool)>> = Vec::new();
        for (i, own) in pages.iter().enumerate() {
            let mut pool: Vec<(Source, bool)> = own.iter().map(|s| (*s, false)).collect();
            if let Some(next) = pages.get(i + 1) {
                for s in next {
                    if !pool.iter().any(|(p, _)| p == s) {
                        pool.push((*s, true));
                    }
                }
            }
            if pool.len() >= 2 {
                pools.push(pool);
            }
        }
        for pool in pools {
            let Some(map) = self.pooled.last() else {
                return;
            };
            let mut segs: Vec<Segment> = Vec::new();
            // For each stream: on the next page, where it ends, where it starts.
            let mut parts: Vec<(bool, Vec<usize>, Vec<usize>)> = Vec::new();
            let (mut base, mut cleared) = (0usize, true);
            for (source, later) in &pool {
                let Some(p) = map.get(source) else {
                    continue;
                };
                let (ends, starts) = pfold::ends_and_starts(&p.segs);
                parts.push((
                    *later,
                    ends.into_iter().map(|a| a + base).collect(),
                    starts.into_iter().map(|a| a + base).collect(),
                ));
                segs.extend(p.segs.iter().map(|s| {
                    let mut s = s.clone();
                    s.shift(base);
                    s
                }));
                base += p.places;
                cleared &= p.cleared;
            }
            join_ends(&mut segs, &parts);
            self.reader.search_segments(&segs, cleared);
        }
    }
}

/// Links the end of each part of `segs` to the start of every other part that a reader may read
/// after it: another stream of the same page, a stream of the next page (`parts`: whether the part
/// is on the next page, where it ends, where it starts).
pub(crate) fn join_ends(segs: &mut [Segment], parts: &[(bool, Vec<usize>, Vec<usize>)]) {
    let mut add: HashMap<usize, Vec<usize>> = HashMap::new();
    for (i, (later_a, ends, _)) in parts.iter().enumerate() {
        for (j, (later_b, _, starts)) in parts.iter().enumerate() {
            if i == j || *later_a && !*later_b {
                continue;
            }
            for e in ends {
                add.entry(*e).or_default().extend(starts.iter().copied());
            }
        }
    }
    for s in segs.iter_mut() {
        if let Some(more) = add.get(&s.at) {
            s.next.extend(more.iter().copied());
        }
    }
}

/// The content streams a page draws: its contents (one stream, or its streams read as one) and the
/// forms of its resources and of theirs, as far as [`MAX_FORM_DEPTH`] down.
fn page_sources(doc: &pdfobj::Doc, page: &pdfobj::Entry, inherited: &pdfobj::Obj) -> Vec<Source> {
    let mut out = Vec::new();
    match doc.dget(&page.value, "Contents") {
        pdfobj::Obj::Array(parts) if parts.len() >= 2 => out.push(Source::Page(page.num)),
        pdfobj::Obj::Array(parts) => {
            if let Some(pdfobj::Obj::Ref(n)) = parts.first() {
                out.push(Source::Stream(*n));
            }
        }
        _ => {
            if let Some(pdfobj::Obj::Ref(n)) = page.value.get("Contents") {
                out.push(Source::Stream(*n));
            }
        }
    }
    let res = page.value.get("Resources").unwrap_or(inherited).clone();
    let mut todo: Vec<(pdfobj::Obj, usize)> = vec![(res, 0)];
    let mut seen: HashSet<u32> = HashSet::new();
    while let Some((res, depth)) = todo.pop() {
        if depth > MAX_FORM_DEPTH {
            continue;
        }
        let rd = doc.resolve(&res);
        for (_, v) in doc.dget(rd, "XObject").entries() {
            let pdfobj::Obj::Ref(n) = v else {
                continue;
            };
            if !seen.insert(*n) {
                continue;
            }
            let Some(e) = doc.latest(*n) else {
                continue;
            };
            if e.value.get("Subtype").and_then(pdfobj::Obj::name) != Some("Form") {
                continue;
            }
            out.push(Source::Stream(*n));
            if let Some(r) = e.value.get("Resources") {
                todo.push((r.clone(), depth + 1));
            }
        }
    }
    out
}

/// How deep forms inside forms are followed when the streams of a page are joined.
const MAX_FORM_DEPTH: usize = 8;

/// The cells and lines of a reading (see `textdec::Variant::segments`) folded as the needles are (a
/// gap kept as `fonts::GAP`), each at its index, followed by the ones a reader reads after it.
fn folded_segments(segments: &[pfold::Span]) -> Vec<Segment> {
    let fold_one = |raw: &[char]| -> Vec<char> {
        fold_gaps(raw)
            .into_iter()
            .map(|c| if c == GAP_MARK { fonts::GAP } else { c })
            .collect()
    };
    segments
        .iter()
        .enumerate()
        .map(|(at, s)| Segment::of(&s.chars, at, &s.next, &fold_one))
        .collect()
}

/// The objects of an object stream, by their numbers, in its order.
fn object_stream(
    dict: &Dict,
    data: &[u8],
    budget: &mut Budget,
) -> Result<Vec<(u32, Obj)>, Unchecked> {
    let n = dict.int(b"N").ok_or(Unchecked::BadStructure)?;
    let first = dict.int(b"First").ok_or(Unchecked::BadStructure)?;
    let (Ok(n), Ok(first)) = (usize::try_from(n), usize::try_from(first)) else {
        return Err(Unchecked::BadStructure);
    };
    if first > data.len() || n > data.len() {
        return Err(Unchecked::BadStructure);
    }
    let mut pos = 0;
    let mut heads = Vec::with_capacity(n);
    let number = |t: Option<&[u8]>| -> Option<u64> { std::str::from_utf8(t?).ok()?.parse().ok() };
    for _ in 0..n {
        let num = number(token(data, &mut pos)).ok_or(Unchecked::BadStructure)?;
        let off = number(token(data, &mut pos)).ok_or(Unchecked::BadStructure)?;
        let (Ok(num), Ok(off)) = (u32::try_from(num), usize::try_from(off)) else {
            return Err(Unchecked::BadStructure);
        };
        heads.push((num, off));
    }
    let mut out = Vec::with_capacity(n);
    for (num, off) in heads {
        let mut pos = first.checked_add(off).ok_or(Unchecked::BadStructure)?;
        if pos > data.len() {
            return Err(Unchecked::BadStructure);
        }
        out.push((
            num,
            parse_value(data, &mut pos, budget).ok_or(Unchecked::BadStructure)?,
        ));
    }
    Ok(out)
}

struct Reader<'a> {
    needles: &'a Needles,
    spec: &'a CheckSpec,
    report: &'a mut Report,
    budget: &'a mut Budget,
    index: Index,
    /// An object stream could not be read: an object that is not in the index may be in it.
    objstm_failed: bool,
    unmasked: HashSet<Vec<u8>>,
    /// What the structure says each stream of the file is (`roles`), by where its data starts.
    kinds: HashMap<usize, roles::Kind>,
    /// The article threads named by the catalog's `/Threads` (by reference): the `/I` of one is the
    /// thread's information. A thread written in place there is read where it is (see `read`).
    threads: HashSet<u32>,
    /// The object being read, while its own dictionary is walked.
    current: Option<u32>,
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
const SCRUB_KEYS: [(&[u8], ScrubSet); 15] = [
    (b"Metadata", ScrubSet::METADATA),
    (b"Outlines", ScrubSet::OUTLINES),
    (b"StructTreeRoot", ScrubSet::STRUCTURE),
    (b"Thumb", ScrubSet::THUMBNAILS),
    (b"PieceInfo", ScrubSet::PIECE_INFO),
    (b"EmbeddedFiles", ScrubSet::ATTACHMENTS),
    (b"AF", ScrubSet::ATTACHMENTS),
    (b"EF", ScrubSet::ATTACHMENTS),
    (b"JavaScript", ScrubSet::SCRIPTS),
    (b"JS", ScrubSet::SCRIPTS),
    (b"AA", ScrubSet::SCRIPTS),
    (b"OpenAction", ScrubSet::SCRIPTS),
    (b"RC", ScrubSet::RICH_TEXT),
    (b"V", ScrubSet::FIELD_VALUES),
    (b"DV", ScrubSet::FIELD_VALUES),
];

/// The keys whose string is markup (rich text): compared with the tags taken out and the
/// references undone too.
const MARKUP_KEYS: [&[u8]; 3] = [b"RC", b"RV", b"DS"];

impl classify::DictView for Dict {
    fn name_of(&self, key: &str) -> Option<&[u8]> {
        match self.get(key.as_bytes()) {
            Some(Obj::Name(n)) => Some(n),
            _ => None,
        }
    }

    fn has(&self, key: &str) -> bool {
        self.get(key.as_bytes()).is_some_and(|v| *v != Obj::Null)
    }
}

/// A dictionary of a form field or of a widget, as the scrub reads it (shared code).
fn is_field(dict: &Dict) -> bool {
    classify::is_field(dict)
}

/// A dictionary of an annotation, as the scrub reads it (shared code).
fn is_annotation(dict: &Dict) -> bool {
    classify::is_annotation(dict)
}

/// The scrubs that a dictionary itself is a place of: an action that launches a program, runs a
/// script, plays media or follows a thread; an attachment (a file attachment annotation, an
/// embedded file); a pop-up, a widget of the form, a multimedia annotation.
fn scrubbed_kinds(dict: &Dict) -> Vec<ScrubSet> {
    let mut out = Vec::new();
    let s = |v: &str| classify::action_type(dict) == Some(v) || dict.is_name(b"S", v.as_bytes());
    if s("Launch") || s("JavaScript") {
        out.push(ScrubSet::SCRIPTS);
    }
    if s("Rendition") || s("Movie") || s("Sound") || s("GoTo3DView") || s("RichMediaExecute") {
        out.push(ScrubSet::MEDIA);
    }
    if s("Thread") {
        out.push(ScrubSet::THREADS);
    }
    // An action that names form fields goes with the whole form.
    if classify::action_type(dict).is_some_and(|a| classify::FIELD_ACTIONS.contains(&a)) {
        out.push(ScrubSet::FORM);
    }
    if dict.is_name(b"Subtype", b"FileAttachment") || dict.is_name(b"Type", b"EmbeddedFile") {
        out.push(ScrubSet::ATTACHMENTS);
    }
    if is_annotation(dict) {
        let sub = |v: &[u8]| dict.is_name(b"Subtype", v);
        if sub(b"Popup") {
            out.push(ScrubSet::POPUPS);
        }
        if sub(b"Widget") {
            out.push(ScrubSet::FORM);
        }
        if sub(b"Screen") || sub(b"Movie") || sub(b"Sound") || sub(b"RichMedia") || sub(b"3D") {
            out.push(ScrubSet::MEDIA);
        }
        // A free text comment draws the text of the comment.
        if sub(b"FreeText") {
            out.push(ScrubSet::ANNOT_CONTENTS);
        }
    }
    if dict.is_name(b"FT", b"Sig") {
        out.push(ScrubSet::SIGNATURES);
    }
    out
}

/// The part of the scrub that the entry `key` of `dict` belongs to, for the places that depend on
/// what the dictionary is (protocol 15): the author and text of an annotation (not of a form
/// field, whose `/T` is its name), its pop-up, the threads of a page.
fn scrubbed_entry(dict: &Dict, key: &[u8]) -> Option<ScrubSet> {
    let annot = is_annotation(dict);
    let widget = annot && dict.is_name(b"Subtype", b"Widget");
    Some(match key {
        b"Dests" => ScrubSet::DESTINATIONS,
        b"PageLabels" => ScrubSet::PAGE_LABELS,
        b"Threads" => ScrubSet::THREADS,
        b"B" if dict.is_name(b"Type", b"Page") => ScrubSet::THREADS,
        b"T" | b"CreationDate" if annot && !widget => ScrubSet::ANNOT_AUTHORS,
        b"M" if annot => ScrubSet::ANNOT_AUTHORS,
        b"Contents" if annot => ScrubSet::ANNOT_CONTENTS,
        // The rich text of a comment is its text.
        b"RC" if annot && !widget => ScrubSet::ANNOT_CONTENTS,
        // Who made a layer, and the names of the people it is for.
        b"User" | b"CreatorInfo" => ScrubSet::PIECE_INFO,
        b"Subj" if annot && !widget => ScrubSet::ANNOT_CONTENTS,
        b"Popup" if annot => ScrubSet::POPUPS,
        b"AcroForm" => ScrubSet::FORM,
        b"SigFlags" => ScrubSet::SIGNATURES,
        b"3DD" | b"3DA" | b"RichMediaContent" | b"RichMediaSettings" => ScrubSet::MEDIA,
        _ => return None,
    })
}

/// The objects of the file (every copy of each, from every revision) as the shared reading of
/// the form sees them.
struct IndexGraph<'a> {
    index: &'a Index,
    trailers: &'a [&'a Dict],
}

impl IndexGraph<'_> {
    fn refs_of(&self, v: &Obj) -> Vec<u32> {
        let refs = |list: &[Obj]| -> Vec<u32> {
            list.iter()
                .filter_map(|x| match x {
                    Obj::Ref(n, _) => Some(*n),
                    _ => None,
                })
                .collect()
        };
        match v {
            Obj::Array(a) => refs(a),
            Obj::Ref(n, _) => {
                let arrays: Vec<u32> = self
                    .index
                    .get(n)
                    .into_iter()
                    .flatten()
                    .filter_map(|o| match o {
                        Obj::Array(a) => Some(refs(a)),
                        _ => None,
                    })
                    .flatten()
                    .collect();
                if arrays.is_empty() {
                    vec![*n]
                } else {
                    arrays
                }
            }
            _ => Vec::new(),
        }
    }
}

impl form::FormGraph for IndexGraph<'_> {
    type D = Dict;

    fn dicts(&self, n: u32) -> Vec<&Dict> {
        self.index
            .get(&n)
            .into_iter()
            .flatten()
            .filter_map(|o| match o {
                Obj::Dict(d) => Some(d),
                _ => None,
            })
            .collect()
    }

    fn refs(&self, d: &Dict, key: &str) -> Vec<u32> {
        d.get(key.as_bytes())
            .map(|v| self.refs_of(v))
            .unwrap_or_default()
    }

    fn dicts_at<'a>(&'a self, d: &'a Dict, key: &str) -> Vec<&'a Dict> {
        match d.get(key.as_bytes()) {
            Some(Obj::Dict(x)) => vec![x],
            Some(Obj::Ref(n, _)) => self.dicts(*n),
            _ => Vec::new(),
        }
    }

    fn int(&self, d: &Dict, key: &str) -> Option<i64> {
        match d.get(key.as_bytes()) {
            Some(Obj::Int(i)) => Some(*i),
            Some(Obj::Ref(n, _)) => self
                .index
                .get(n)
                .into_iter()
                .flatten()
                .find_map(|o| match o {
                    Obj::Int(i) => Some(*i),
                    _ => None,
                }),
            _ => None,
        }
    }

    fn each_dict(&self, f: &mut dyn FnMut(Option<u32>, &Dict)) {
        fn walk(o: &Obj, depth: usize, f: &mut dyn FnMut(Option<u32>, &Dict)) {
            if depth > 64 {
                return;
            }
            match o {
                Obj::Dict(d) => {
                    f(None, d);
                    for (_, v) in &d.0 {
                        walk(v, depth + 1, f);
                    }
                }
                Obj::Array(a) => a.iter().for_each(|x| walk(x, depth + 1, f)),
                _ => {}
            }
        }
        for (&n, copies) in self.index {
            for o in copies {
                match o {
                    Obj::Dict(d) => {
                        f(Some(n), d);
                        for (_, v) in &d.0 {
                            walk(v, 1, f);
                        }
                    }
                    o => walk(o, 1, f),
                }
            }
        }
    }

    fn catalogs(&self) -> Vec<&Dict> {
        self.trailers
            .iter()
            .flat_map(|t| self.dicts_at(t, "Root"))
            .collect()
    }
}

/// The article threads of the catalog: those named by a reference go into `reader.threads` (their
/// `/I` is read where the object is walked); the number of threads written in place in the list
/// whose `/I` holds something is returned.
fn thread_rules(reader: &mut Reader<'_>, trailers: &[&Dict]) -> u32 {
    let g = IndexGraph {
        index: &reader.index,
        trailers,
    };
    let mut threads = HashSet::new();
    let mut direct = 0;
    for cat in form::FormGraph::catalogs(&g) {
        let Some(list) = cat.get(b"Threads") else {
            continue;
        };
        threads.extend(g.refs_of(list));
        let lists: Vec<&Obj> = match list {
            Obj::Ref(n, _) => g.index.get(n).into_iter().flatten().collect(),
            other => vec![other],
        };
        for l in lists {
            if let Obj::Array(items) = l {
                for item in items {
                    if let Obj::Dict(d) = item {
                        if d.get(b"I").is_some_and(|i| match i {
                            Obj::Dict(x) => !x.0.is_empty(),
                            Obj::Ref(..) => true,
                            _ => false,
                        }) {
                            direct += 1;
                        }
                    }
                }
            }
        }
    }
    reader.threads = threads;
    direct
}

/// The rules of the form, read as a tree with the shared reading of the form (as the scrub reads
/// it): with "what was typed or chosen", a value on any node of the tree, or an appearance on a
/// node that is not a button by every reading of it; with "signature fields", a node that any
/// reading makes a signature; with "the whole form", any node.
fn form_rules(reader: &mut Reader<'_>, trailers: &[&Dict]) {
    let set = reader.spec.scrub;
    if !(set.contains(ScrubSet::FIELD_VALUES)
        || set.contains(ScrubSet::SIGNATURES)
        || set.contains(ScrubSet::FORM))
    {
        return;
    }
    let g = IndexGraph {
        index: &reader.index,
        trailers,
    };
    let tree = form::Form::read(&g);
    let mut found = u32::from(!tree.complete());
    let nonempty = |v: Option<&Obj>| match v {
        None | Some(Obj::Null) => false,
        Some(Obj::Dict(x)) => !x.0.is_empty(),
        Some(Obj::Array(a)) => !a.is_empty(),
        Some(Obj::Str(s)) => !s.is_empty(),
        Some(_) => true,
    };
    for n in tree.numbers() {
        let Some(node) = tree.node(n) else { continue };
        for d in form::FormGraph::dicts(&g, n) {
            if set.contains(ScrubSet::FIELD_VALUES) {
                // Not `/SV` and `/Lock`: what a signature field asks of a signature stays with
                // the field (it goes with the signature fields).
                for key in [&b"V"[..], b"DV", b"RV", b"I"] {
                    if nonempty(d.get(key)) {
                        found += 1;
                    }
                }
                if nonempty(d.get(b"AP")) && !node.is_button() {
                    found += 1;
                }
            }
            if set.contains(ScrubSet::SIGNATURES) && node.is_signature() {
                found += 1;
            }
            if set.contains(ScrubSet::FORM) {
                found += 1;
            }
        }
    }
    for _ in 0..found.min(1_000) {
        reader.report.found(Place::Scrub, None);
    }
}

fn is_empty_direct(value: &Obj) -> bool {
    match value {
        Obj::Null => true,
        Obj::Str(s) => s.is_empty(),
        Obj::Array(a) => a.is_empty(),
        Obj::Dict(d) => d.0.is_empty(),
        _ => false,
    }
}

impl Reader<'_> {
    /// True for a value that holds nothing: null, an empty string, array or dictionary, or a
    /// reference whose every copy is one of them. A reference to an object the file does not have
    /// is null; one the check cannot tell (an object stream could not be read) is not empty.
    fn is_empty(&self, value: &Obj) -> bool {
        match value {
            Obj::Ref(n, _) => match self.index.get(n) {
                Some(copies) => copies.iter().all(is_empty_direct),
                None => !self.objstm_failed,
            },
            v => is_empty_direct(v),
        }
    }

    /// Whether a value is a dictionary, or a reference to an object some copy of which is one.
    fn is_dict(&self, value: &Obj) -> bool {
        match value {
            Obj::Dict(_) => true,
            Obj::Ref(n, _) => self
                .index
                .get(n)
                .is_some_and(|copies| copies.iter().any(|c| matches!(c, Obj::Dict(_)))),
            _ => false,
        }
    }

    /// The value a reference stands for in the filters of a stream: the one copy of the object, or
    /// null when the file has none. Copies that differ, or an object stream that could not be
    /// read, are a filter the check does not know. In a file inside a stream (`nested` > 0) the
    /// references are not this file's: they are not known either.
    fn resolve_for_filters(&self, value: &Obj, nested: usize) -> Result<Obj, Unchecked> {
        let Obj::Ref(n, _) = value else {
            return Ok(value.clone());
        };
        if nested > 0 {
            return Err(Unchecked::UnknownFilter);
        }
        match self.index.get(n) {
            None if self.objstm_failed => Err(Unchecked::UnknownFilter),
            None => Ok(Obj::Null),
            Some(copies) if copies.windows(2).all(|w| w[0] == w[1]) => {
                let v = copies[0].clone();
                if matches!(v, Obj::Ref(..)) {
                    // A reference to a reference: no reader follows that for a filter.
                    Err(Unchecked::UnknownFilter)
                } else {
                    Ok(v)
                }
            }
            Some(_) => Err(Unchecked::UnknownFilter),
        }
    }

    /// The dictionary of a stream with its `/Filter` and `/DecodeParms` (and their entries, and the
    /// entries of the parameter dictionaries) resolved.
    fn resolved_filters(&self, dict: &Dict, nested: usize) -> Result<Dict, Unchecked> {
        let mut out = dict.clone();
        for (key, value) in out.0.iter_mut() {
            if !matches!(key.as_slice(), b"Filter" | b"F" | b"DecodeParms" | b"DP") {
                continue;
            }
            let mut v = self.resolve_for_filters(value, nested)?;
            match &mut v {
                Obj::Array(items) => {
                    for item in items.iter_mut() {
                        *item = self.resolve_for_filters(item, nested)?;
                        if let Obj::Dict(d) = item {
                            for (_, pv) in d.0.iter_mut() {
                                *pv = self.resolve_for_filters(pv, nested)?;
                            }
                        }
                    }
                }
                Obj::Dict(d) => {
                    for (_, pv) in d.0.iter_mut() {
                        *pv = self.resolve_for_filters(pv, nested)?;
                    }
                }
                _ => {}
            }
            *value = v;
        }
        Ok(out)
    }

    fn object(&mut self, file: &[u8], object: &Carved, depth: usize) {
        self.walk(&object.value, 0);
        let (Some((s, e)), Obj::Dict(dict)) = (object.data, &object.value) else {
            return;
        };
        let stored = &file[s..e];
        let image = dict.is_name(b"Subtype", b"Image");
        if image {
            if !has_mask(dict) {
                self.unmasked.insert(sha256(stored));
            }
            self.image(stored, None);
        }
        let decoded = self
            .resolved_filters(dict, depth)
            .and_then(|d| decode(&d, stored, self.budget));
        let decoded = match decoded {
            Ok(d) => d,
            Err(why) => {
                self.report.stop(why);
                return;
            }
        };
        // An attached file is a place of the document, not of its pages (and so is everything
        // inside it); the metadata is, by its text (see `xml`).
        let outer = self.report.document_stream;
        self.report.document_stream = outer || dict.is_name(b"Type", b"EmbeddedFile");
        self.object_data(dict, stored, decoded, image, s, depth);
        self.report.document_stream = outer;
    }

    /// The decoded data of a stream object (see [`Reader::object`]).
    fn object_data(
        &mut self,
        dict: &Dict,
        stored: &[u8],
        decoded: Decoded,
        image: bool,
        s: usize,
        depth: usize,
    ) {
        match decoded {
            Decoded::Picture(before) => {
                // The bytes of the picture (a JPEG behind the filters ahead of it) hold its comment,
                // EXIF and XMP segments as they are.
                self.search_bytes(&before, Place::Stream);
                if let Some(at) =
                    find(&before, b"<x:xmpmeta", 0).or_else(|| find(&before, b"<?xpacket", 0))
                {
                    self.xml(&before[at..]);
                }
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
                } else if depth == 0 && self.is_not_content(s) {
                    // A font program, a character map, an ICC profile, an attached file or other
                    // data (by its role in the structure, or for a stream nothing points to, by
                    // what it looks like): no reader draws it as content, so it is not parsed as
                    // content. Its bytes were searched above, and its strings are searched here.
                    self.strings_of_data(&data);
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

    /// Text read through fonts, whose codes a font could not map are gaps: a needle found as it is
    /// is a finding; one that could be there behind gaps is "could not check". (`cleared` is a
    /// reading without a gap; no reading clears the gaps of another.)
    fn search_gapped(&mut self, text: &[char], cleared: bool) {
        let folded = fold_gaps(text);
        if self.budget.spend(folded.len() as u64).is_err() {
            self.report.stop(Unchecked::TooMuchWork);
            return;
        }
        let plain: String = folded.iter().filter(|c| **c != GAP_MARK).collect();
        let exact: String = folded.iter().collect();
        // The reading without diacritics, where an accent is drawn as a glyph of its own.
        let read = SecretChars(fold_read(text));
        let mut found_any = self.needles.find_folded(&exact);
        found_any.extend(self.needles.find_read(&read.0, false));
        for i in &found_any {
            self.report
                .found(Place::FontText, Some(self.needles.texts[*i].kind));
        }
        if cleared || !folded.contains(&GAP_MARK) {
            return;
        }
        let gapped: Vec<char> = folded
            .iter()
            .map(|c| if *c == GAP_MARK { fonts::GAP } else { *c })
            .collect();
        let wild = self.needles.find_read(&read.0, true);
        for (i, needle) in self.needles.texts.iter().enumerate() {
            if found_any.contains(&i) {
                continue;
            }
            if could_match(&gapped, &needle.folded_chars.0)
                || plain.contains(needle.folded.0.as_str())
                || wild.contains(&i)
            {
                self.report.stop(Unchecked::Font);
            }
        }
    }

    /// Text read through fonts as cells and lines, folded already, each with the ones a reader
    /// reads after it: a needle that runs from the end of one to the start of the next (a line, a
    /// column or a page break between its words, a word broken with a hyphen, a word with digits or
    /// punctuation broken anywhere) is a finding; one that could run so behind gaps is "could not
    /// check".
    fn search_segments(&mut self, segs: &[Segment], cleared: bool) {
        if self.needles.texts.is_empty() || segs.len() < 2 {
            return;
        }
        let needles = self.needles;
        let words = (needles.longest() / 64 + 1) as u64;
        let work: u64 = segs
            .iter()
            .map(|s| s.chars.len() as u64 + 1)
            .sum::<u64>()
            .saturating_mul(words)
            .saturating_mul(needles.texts.len() as u64 * 2);
        if self.budget.spend(work).is_err() {
            self.report.stop(Unchecked::TooMuchWork);
            return;
        }
        let (found, possible) = needles.find_split(segs);
        for i in found {
            self.report
                .found(Place::FontText, Some(needles.texts[i].kind));
        }
        if !possible.is_empty() && !cleared {
            self.report.stop(Unchecked::Font);
        }
    }

    /// The strings of a stream that is not content (a font program, a character map, an attached
    /// file, other data), read as the verifier reads every stream: every literal and hex string
    /// that can be read in its bytes, one by one, and the strings of each text object joined.
    /// Nothing here stops the check: such a stream is not drawn as content, so a string in it that
    /// does not end is only bytes.
    fn strings_of_data(&mut self, data: &[u8]) {
        if self.needles.texts.is_empty() {
            return;
        }
        if self.budget.spend(data.len() as u64).is_err() {
            self.report.stop(Unchecked::TooMuchWork);
            return;
        }
        for s in pstrings::extract(data, &[]) {
            self.search_forms(&s.bytes, Place::Stream);
        }
        for chain in content::text_chains(data) {
            for joined in [&chain.joined, &chain.spaced] {
                self.search_bytes(joined, Place::Stream);
                self.search_text(&pdfdoc_decode(joined), Place::Stream);
            }
        }
    }

    /// Whether the stream whose data starts at `at` in the file is known not to be content: the
    /// roles say it is data (or, for a stream nothing points to, it does not look like content).
    /// A stream the roles do not know is taken as content.
    fn is_not_content(&self, at: usize) -> bool {
        self.kinds
            .get(&at)
            .is_some_and(|k| !matches!(k, roles::Kind::Content))
    }

    /// The bytes of a string or a name, as text in every way a reader may take them.
    fn search_forms(&mut self, bytes: &[u8], place: Place) {
        self.search_bytes(bytes, place);
        for text in text_forms(bytes) {
            self.search_text(&text, place);
            // An address: its escapes undone (`+` as a space), and again for escapes of escapes;
            // the bytes of each round read in every way a reader may take them (UTF-8, Latin-1,
            // Windows-1252, PDFDocEncoding), a superset of the verifier's readings.
            if text.contains(['%', '+']) {
                let mut undone = text.as_bytes().to_vec();
                for _ in 0..MAX_PERCENT_ROUNDS {
                    let next = percent_decode(&undone);
                    if next == undone {
                        break;
                    }
                    for reading in byte_readings(&next) {
                        self.search_text(&reading, place);
                    }
                    undone = next;
                }
            }
        }
    }

    /// A string that is markup (rich text): also with its tags out and its references undone.
    fn search_markup(&mut self, bytes: &[u8]) {
        for text in text_forms(bytes) {
            let bare = strip_markup(&text, "");
            self.search_text(&bare, Place::String);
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
        let thread = dict.is_name(b"Type", b"Thread")
            || (depth == 1 && self.current.is_some_and(|n| self.threads.contains(&n)));
        for part in scrubbed_kinds(dict) {
            if self.spec.scrub.contains(part) {
                self.report.found(Place::Scrub, None);
            }
        }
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
            // The information of an article thread goes with the document's properties: the `/I`
            // of a thread (by its type, or the object the catalog's `/Threads` names), not the
            // icon of a button (`/MK /I`).
            if key.as_slice() == b"I"
                && thread
                && !field
                && self.spec.scrub.contains(ScrubSet::INFO)
                && self.is_dict(value)
                && !self.is_empty(value)
            {
                self.report.found(Place::Scrub, None);
            }
            if let Some(part) = scrubbed_entry(dict, key) {
                if self.spec.scrub.contains(part) && !self.is_empty(value) {
                    self.report.found(Place::Scrub, None);
                }
            }
            if MARKUP_KEYS.contains(&key.as_slice()) {
                if let Obj::Str(s) = value {
                    self.search_markup(s);
                }
            }
            if key.as_slice() == b"Differences" {
                self.differences(value);
            }
            self.walk(value, depth);
        }
    }

    /// The glyph names of a `/Differences` array, read as the characters they stand for and joined
    /// in their order: a font that nothing draws with still names them.
    fn differences(&mut self, value: &Obj) {
        let Obj::Array(items) = value else {
            return;
        };
        let text: String = items
            .iter()
            .filter_map(|i| match i {
                Obj::Name(n) => std::str::from_utf8(n).ok().and_then(fonts::glyph_chars),
                _ => None,
            })
            .flatten()
            .collect();
        if !text.is_empty() {
            self.search_text(&text, Place::Name);
        }
    }

    /// XMP, XFA and other XML (in UTF-8 or, by its byte order mark, UTF-16): the text as it is,
    /// and with its tags out and its references undone.
    fn xml(&mut self, data: &[u8]) {
        let text = match data {
            [0xFE, 0xFF, rest @ ..] | [0xFF, 0xFE, rest @ ..] => {
                let be = data[0] == 0xFE;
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
                String::from_utf16_lossy(&units)
            }
            _ => String::from_utf8_lossy(data).into_owned(),
        };
        self.search_text(&text, Place::Stream);
        // The text of the markup (its values) is a place of the document outside its pages; its
        // tags are syntax.
        let outer = self.report.document_stream;
        self.report.document_stream = true;
        self.search_text(&strip_markup(&text, ""), Place::Stream);
        self.report.document_stream = outer;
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
                    None => {
                        // A string that does not end: what follows cannot be read as content.
                        self.report.stop(Unchecked::BadStream);
                        break;
                    }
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
    /// end cannot be told. When the end is in doubt (a filtered image without a length), every
    /// place where it could end is hashed, so that an image needle is found whichever it is.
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
        let given = dict
            .int(b"L")
            .or_else(|| dict.int(b"Length"))
            .and_then(|l| usize::try_from(l).ok())
            .or_else(|| inline_length(&dict));
        let ends: Vec<usize> = match given {
            Some(len) if start + len <= data.len() && ends_with_ei(data, start + len) => {
                vec![start + len]
            }
            _ => {
                // Every `EI` that white space comes before and after.
                let mut ends = Vec::new();
                let mut from = start;
                while let Some(at) = find(data, b"EI", from) {
                    let before = at > start && is_space(data[at - 1]);
                    let after = data.get(at + 2).is_none_or(|b| is_space(*b));
                    if before && after {
                        ends.push(at - 1);
                        if ends.len() >= MAX_INLINE_ENDS {
                            break;
                        }
                    }
                    from = at + 2;
                }
                ends
            }
        };
        let Some(&end) = ends.first() else {
            return false;
        };
        let stored = &data[start..end];
        if !has_mask(&dict) {
            self.unmasked.insert(sha256(stored));
        }
        self.search_bytes(stored, Place::Stream);
        for (i, &candidate) in ends.iter().enumerate() {
            let stored = &data[start..candidate];
            match decode(&dict, stored, self.budget) {
                Ok(Decoded::Data(samples)) => self.image(stored, Some(&samples)),
                Ok(Decoded::Picture(before)) => {
                    if i == 0 {
                        self.picture(stored, &before);
                    } else {
                        self.image(stored, Some(&before));
                    }
                }
                // Only the first end must decode; the others are guesses.
                Err(why) if i == 0 => self.report.stop(why),
                Err(_) => self.image(stored, None),
            }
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

/// Data that starts like markup: `<` after white space or a byte order mark (UTF-8, and UTF-16 in
/// either order). XMP, XFA and other XML are read as text with their tags and references.
fn looks_like_xml(data: &[u8]) -> bool {
    let data = data.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(data);
    if let [0xFE, 0xFF, 0, b'<', ..] | [0xFF, 0xFE, b'<', 0, ..] = data {
        return true;
    }
    let mut k = 0;
    skip_space(data, &mut k);
    data.get(k) == Some(&b'<') && data.get(k + 1) != Some(&b'<')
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
    // Latin-1, as some readers take a string without a byte order mark: its C1 controls are
    // invisible characters (folded out), where PDFDocEncoding draws them as marks, and 0xA0 is a
    // no-break space, where PDFDocEncoding draws a euro sign. Windows-1252 too, which gives the C1
    // bytes the quotes and dashes of a word processor.
    if bytes.iter().any(|b| *b >= 0x80) {
        out.push(latin1_decode(bytes));
        if bytes.iter().any(|b| (0x80..0xA0).contains(b)) {
            out.push(cp1252_decode(bytes));
        }
    }
    out
}

/// Bytes as text in every reading a reader may take: UTF-8 (bytes that are not replaced), and, when
/// any byte is not ASCII, Latin-1, Windows-1252 and PDFDocEncoding.
fn byte_readings(bytes: &[u8]) -> Vec<String> {
    let mut out = vec![String::from_utf8_lossy(bytes).into_owned()];
    if bytes.iter().any(|b| *b >= 0x80) {
        out.push(latin1_decode(bytes));
        out.push(cp1252_decode(bytes));
        out.push(pdfdoc_decode(bytes));
        out.dedup();
    }
    out
}

fn latin1_decode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| char::from(*b)).collect()
}

/// The characters Windows-1252 gives the bytes 0x80 to 0x9F (the five it leaves undefined are read
/// as Latin-1).
const CP1252_80: [char; 32] = [
    '\u{20AC}', '\u{81}', '\u{201A}', '\u{192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{2C6}', '\u{2030}', '\u{160}', '\u{2039}', '\u{152}', '\u{8D}', '\u{17D}', '\u{8F}',
    '\u{90}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{2DC}', '\u{2122}', '\u{161}', '\u{203A}', '\u{153}', '\u{9D}', '\u{17E}', '\u{178}',
];

fn cp1252_decode(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| match b {
            0x80..=0x9F => CP1252_80[usize::from(b - 0x80)],
            _ => char::from(*b),
        })
        .collect()
}

/// How many times the escapes of an address are undone (an escape of an escape of an escape, and
/// more: the verifier undoes them six times).
const MAX_PERCENT_ROUNDS: usize = 8;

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

/// `%xx` escapes undone, with `+` as a space (the bytes, to be read in every way, see
/// [`byte_readings`]).
fn percent_decode(b: &[u8]) -> Vec<u8> {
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
        assert_eq!(percent_decode(b"Ola%20Nord+mann%zz"), b"Ola Nord mann%zz");
        assert!(text_forms(b"Nord\x81mann").contains(&"Nord\u{81}mann".to_string()));
        // Latin-1 for every byte past ASCII (a no-break space), Windows-1252 for the C1 bytes.
        assert!(text_forms(b"Ola\xA0Nordmann").contains(&"Ola\u{A0}Nordmann".to_string()));
        assert!(text_forms(b"O\x92Brien").contains(&"O\u{2019}Brien".to_string()));
        let readings = byte_readings(b"K\xE5re O\x92Brien");
        for want in ["K\u{e5}re O\u{92}Brien", "K\u{e5}re O\u{2019}Brien"] {
            assert!(readings.contains(&want.to_string()), "{want}");
        }
        assert_eq!(byte_readings(b"plain"), vec!["plain".to_string()]);
        assert_eq!(text_forms(b"plain").len(), 2);
        assert_eq!(strip_markup("O&#108;a &amp; &#x4E;ord", ""), "Ola & Nord");
        // A character of several bytes after an `&` (found by the corpus: PDFium's XMP without its
        // filter, read as text) is no place to cut the text.
        assert_eq!(
            strip_markup("a&bc\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}d", ""),
            "a&bc\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}d"
        );
        assert_eq!(
            strip_markup("&\u{e6}\u{e6}\u{e6}\u{e6}\u{e6}\u{e6};", ""),
            "&\u{e6}\u{e6}\u{e6}\u{e6}\u{e6}\u{e6};"
        );
        assert!(looks_like_xml(b"  <?xml version='1.0'?>"));
        assert!(looks_like_xml(&[0xFE, 0xFF, 0, b'<', 0, b'x']));
        assert!(!looks_like_xml(b"<< /A 1 >>"));
        assert!(!looks_like_xml(b"BT ET"));
    }
}
