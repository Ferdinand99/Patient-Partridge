//! The messages of redaction. For now one request: `Check`, the self-check of a file before it is
//! put in place. The plan and the apply of a redaction come with the redaction engine and take the
//! next tags of the range.
//!
//! A check is told what must be gone from a file (the needles: the texts, field values, contents of
//! annotations and hashes of images that were redacted), which regions of which pages were
//! redacted, and which parts of the document a scrub emptied. It answers with a verdict that names
//! only kinds and counts: `Clean`, `Found` (what kind of thing was found where, and how often) or
//! `CouldNotCheck` (why). A save that does not get `Clean` does not put the file in place.
//!
//! The needles are secrets. They travel only between the app and the engine (never to the window),
//! their `Debug` form shows their kind and length and never their bytes, and their bytes are
//! overwritten with zeros when a needle is dropped. The encoded frame of a request that carries them
//! is overwritten after it is written (see [`crate::write_request`]).
//!
//! Every list has a cap that the encoder and the decoder both hold.

use std::fmt;

use super::{put_f32, put_u32, ProtocolError, Reader};

/// Most needles in one check.
pub const MAX_NEEDLES: usize = 256;

/// Longest needle, in bytes (a text in UTF-8, or the 32 bytes of a SHA-256).
pub const MAX_NEEDLE_LEN: usize = 1_024;

/// Most regions in one check.
pub const MAX_CHECK_REGIONS: usize = 1_000;

/// Most findings in one verdict: one per kind of finding and kind of needle at most.
pub const MAX_FINDINGS: usize = 128;

/// The length of an image hash needle (SHA-256).
pub const IMAGE_HASH_LEN: usize = 32;

pub(crate) const FIRST_REQUEST_TAG: u8 = 120;
pub(crate) const LAST_REQUEST_TAG: u8 = 120;
pub(crate) const FIRST_RESPONSE_TAG: u8 = 230;
pub(crate) const LAST_RESPONSE_TAG: u8 = 230;

const TAG_CHECK: u8 = 120;
const TAG_CHECKED: u8 = 230;

const VERDICT_CLEAN: u8 = 0;
const VERDICT_FOUND: u8 = 1;
const VERDICT_UNCHECKED: u8 = 2;

// The tags of redaction are not the tags of the page tools, the form designer or signing.
const _: () = assert!(
    LAST_REQUEST_TAG < crate::pages::FIRST_REQUEST_TAG
        || FIRST_REQUEST_TAG > crate::pages::LAST_REQUEST_TAG
);
const _: () = assert!(
    LAST_REQUEST_TAG < crate::author::FIRST_REQUEST_TAG
        || FIRST_REQUEST_TAG > crate::author::LAST_REQUEST_TAG
);
const _: () = assert!(
    LAST_REQUEST_TAG < crate::sign::FIRST_REQUEST_TAG
        || FIRST_REQUEST_TAG > crate::sign::LAST_REQUEST_TAG
);
const _: () = assert!(
    LAST_RESPONSE_TAG < crate::pages::FIRST_RESPONSE_TAG
        || FIRST_RESPONSE_TAG > crate::pages::LAST_RESPONSE_TAG
);
const _: () = assert!(
    LAST_RESPONSE_TAG < crate::author::FIRST_RESPONSE_TAG
        || FIRST_RESPONSE_TAG > crate::author::LAST_RESPONSE_TAG
);
const _: () = assert!(
    LAST_RESPONSE_TAG < crate::sign::FIRST_RESPONSE_TAG
        || FIRST_RESPONSE_TAG > crate::sign::LAST_RESPONSE_TAG
);

/// Overwrites bytes with zeros in a way the compiler does not remove.
pub fn wipe_bytes(bytes: &mut [u8]) {
    for byte in bytes.iter_mut() {
        // SAFETY: `byte` is a valid, aligned, exclusive reference to a `u8`.
        unsafe { std::ptr::write_volatile(byte, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

/// What a needle is. The check looks for every kind everywhere; the kind is what a finding names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum NeedleKind {
    /// Text of a page.
    Text = 1,
    /// Text of the document data (Info, XMP).
    Metadata = 2,
    /// The value of a form field.
    Field = 3,
    /// The contents of an annotation.
    Annotation = 4,
    /// The title of a bookmark.
    Bookmark = 5,
    /// An attached file's name, description or contents.
    Attachment = 6,
    /// The SHA-256 of an image: of its data as stored, or of its samples.
    ImageSha256 = 7,
}

impl NeedleKind {
    pub const ALL: [NeedleKind; 7] = [
        NeedleKind::Text,
        NeedleKind::Metadata,
        NeedleKind::Field,
        NeedleKind::Annotation,
        NeedleKind::Bookmark,
        NeedleKind::Attachment,
        NeedleKind::ImageSha256,
    ];

    pub fn from_u8(v: u8) -> Result<NeedleKind, ProtocolError> {
        NeedleKind::ALL
            .into_iter()
            .find(|k| *k as u8 == v)
            .ok_or(ProtocolError::UnknownValue(v))
    }

    pub fn name(self) -> &'static str {
        match self {
            NeedleKind::Text => "text",
            NeedleKind::Metadata => "metadata",
            NeedleKind::Field => "field",
            NeedleKind::Annotation => "annotation",
            NeedleKind::Bookmark => "bookmark",
            NeedleKind::Attachment => "attachment",
            NeedleKind::ImageSha256 => "image",
        }
    }

    /// True for the kinds whose bytes are text (UTF-8).
    pub fn is_text(self) -> bool {
        self != NeedleKind::ImageSha256
    }
}

/// One thing that must be gone from the file. `bytes` is UTF-8 text for every kind but
/// [`NeedleKind::ImageSha256`], which holds the 32 bytes of a digest. The bytes are overwritten
/// when the needle is dropped, and `Debug` never shows them.
#[derive(Clone, PartialEq, Eq)]
pub struct Needle {
    pub kind: NeedleKind,
    pub bytes: Vec<u8>,
}

impl Needle {
    /// A text needle.
    pub fn text(kind: NeedleKind, text: &str) -> Needle {
        Needle {
            kind,
            bytes: text.as_bytes().to_vec(),
        }
    }

    /// The text of a text needle (`None` for an image hash or bytes that are not UTF-8).
    pub fn as_text(&self) -> Option<&str> {
        if self.kind.is_text() {
            std::str::from_utf8(&self.bytes).ok()
        } else {
            None
        }
    }

    /// Whether the needle can be sent: not empty, not too long, text that is UTF-8, a digest of the
    /// right length.
    pub fn is_valid(&self) -> bool {
        if self.bytes.is_empty() || self.bytes.len() > MAX_NEEDLE_LEN {
            return false;
        }
        match self.kind {
            NeedleKind::ImageSha256 => self.bytes.len() == IMAGE_HASH_LEN,
            _ => std::str::from_utf8(&self.bytes).is_ok_and(|t| !t.trim().is_empty()),
        }
    }
}

impl Drop for Needle {
    fn drop(&mut self) {
        wipe_bytes(&mut self.bytes);
    }
}

impl fmt::Debug for Needle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Needle({}, {} bytes)",
            self.kind.name(),
            self.bytes.len()
        )
    }
}

/// The parts of a document that a scrub emptied, and so must be empty in the file. The set of
/// Task 5 (`scrub::apply`) uses this type; it starts with the places of the verifier's
/// `scrubbed` spec and one revision, and grows with the scrub (a new place is a new bit and a new
/// protocol version).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct ScrubSet(u32);

impl ScrubSet {
    /// The document information dictionary (`/Info` of the trailer).
    pub const INFO: ScrubSet = ScrubSet(1 << 0);
    /// XMP metadata streams, of the catalog and of any object (`/Metadata`).
    pub const METADATA: ScrubSet = ScrubSet(1 << 1);
    /// Bookmarks (`/Outlines`).
    pub const OUTLINES: ScrubSet = ScrubSet(1 << 2);
    /// The structure tree (`/StructTreeRoot`).
    pub const STRUCTURE: ScrubSet = ScrubSet(1 << 3);
    /// Page thumbnails (`/Thumb`).
    pub const THUMBNAILS: ScrubSet = ScrubSet(1 << 4);
    /// Private data of applications (`/PieceInfo`).
    pub const PIECE_INFO: ScrubSet = ScrubSet(1 << 5);
    /// Attached files (`/EmbeddedFiles`, `/AF`).
    pub const ATTACHMENTS: ScrubSet = ScrubSet(1 << 6);
    /// Scripts and automatic actions (`/JavaScript`, `/AA`, `/OpenAction`).
    pub const SCRIPTS: ScrubSet = ScrubSet(1 << 7);
    /// Rich text of annotations and fields (`/RC`).
    pub const RICH_TEXT: ScrubSet = ScrubSet(1 << 8);
    /// The values and defaults of form fields (`/V`, `/DV` of a field).
    pub const FIELD_VALUES: ScrubSet = ScrubSet(1 << 9);
    /// One revision: one cross-reference section, one `startxref`, one `%%EOF`, no `/Prev`.
    pub const ONE_REVISION: ScrubSet = ScrubSet(1 << 10);

    /// Nothing scrubbed.
    pub const NONE: ScrubSet = ScrubSet(0);
    /// Everything above: what the verifier's `scrubbed: true` asks for.
    pub const ALL: ScrubSet = ScrubSet((1 << 11) - 1);

    pub fn bits(self) -> u32 {
        self.0
    }

    /// The set of these bits, or `None` when a bit is not one of the places above.
    pub fn from_bits(bits: u32) -> Option<ScrubSet> {
        (bits & !ScrubSet::ALL.0 == 0).then_some(ScrubSet(bits))
    }

    pub fn contains(self, other: ScrubSet) -> bool {
        self.0 & other.0 == other.0
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub fn union(self, other: ScrubSet) -> ScrubSet {
        ScrubSet(self.0 | other.0)
    }
}

/// A redacted rectangle of a page, in the page's default user space (points, y up, before the
/// crop box, the rotation of the page and `/UserUnit`), and the colour it was filled with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CheckRegion {
    /// From 0.
    pub page: u32,
    /// `[x0, y0, x1, y1]` with `x0 < x1` and `y0 < y1`.
    pub rect: [f32; 4],
    /// Red, green, blue.
    pub fill: [u8; 3],
}

/// What must be gone from a file.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CheckSpec {
    pub scrub: ScrubSet,
    pub needles: Vec<Needle>,
    pub regions: Vec<CheckRegion>,
}

impl CheckSpec {
    /// True when there is nothing to check: such a spec is refused (a check that looks for nothing
    /// would say `Clean` of anything).
    pub fn is_empty(&self) -> bool {
        self.scrub.is_empty() && self.needles.is_empty() && self.regions.is_empty()
    }
}

/// Where a check found something.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum Place {
    /// The bytes of the file as they are, in one of the encodings of a needle.
    Bytes = 1,
    /// The decoded data of a stream.
    Stream = 2,
    /// A string of an object, decoded (escapes, hex, PDFDocEncoding, UTF-16).
    String = 3,
    /// A name of an object, its `#xx` escapes undone.
    Name = 4,
    /// The text PDFium reads from a page.
    PageText = 5,
    /// The contents of an annotation as PDFium reads them.
    Annotation = 6,
    /// The value of a form field as PDFium reads it.
    FormField = 7,
    /// The data or the samples of an image (a hash needle).
    Image = 8,
    /// A character whose box meets a region.
    RegionText = 9,
    /// An image sample under a region that is not the fill colour.
    RegionImage = 10,
    /// An annotation that meets a region.
    RegionAnnotation = 11,
    /// A drawing (a path or a shading) that meets a region and is not the box that covers it.
    RegionDrawing = 12,
    /// The page drawn as it is is not the fill colour inside a region.
    RegionNotCovered = 13,
    /// A place that the scrub emptied holds something.
    Scrub = 14,
    /// The file has more than one revision, where the scrub asked for one.
    Revision = 15,
    /// Text that a content stream shows, read through its fonts (ToUnicode, the simple encodings,
    /// `/Differences`), outside what PDFium reads as page text: appearances, forms, unused fonts.
    FontText = 16,
    /// The text of a page as PDFium reads it once the annotations are flattened into the page (as
    /// a viewer that prints or flattens draws them).
    FlattenedText = 17,
}

impl Place {
    pub const ALL: [Place; 17] = [
        Place::Bytes,
        Place::Stream,
        Place::String,
        Place::Name,
        Place::PageText,
        Place::Annotation,
        Place::FormField,
        Place::Image,
        Place::RegionText,
        Place::RegionImage,
        Place::RegionAnnotation,
        Place::RegionDrawing,
        Place::RegionNotCovered,
        Place::Scrub,
        Place::Revision,
        Place::FontText,
        Place::FlattenedText,
    ];

    pub fn from_u8(v: u8) -> Result<Place, ProtocolError> {
        Place::ALL
            .into_iter()
            .find(|p| *p as u8 == v)
            .ok_or(ProtocolError::UnknownValue(v))
    }

    pub fn name(self) -> &'static str {
        match self {
            Place::Bytes => "bytes",
            Place::Stream => "stream",
            Place::String => "string",
            Place::Name => "name",
            Place::PageText => "page_text",
            Place::Annotation => "annotation",
            Place::FormField => "form_field",
            Place::Image => "image",
            Place::RegionText => "region_text",
            Place::RegionImage => "region_image",
            Place::RegionAnnotation => "region_annotation",
            Place::RegionDrawing => "region_drawing",
            Place::RegionNotCovered => "region_not_covered",
            Place::Scrub => "scrub",
            Place::Revision => "revision",
            Place::FontText => "font_text",
            Place::FlattenedText => "flattened_text",
        }
    }
}

/// One kind of finding and how often it was seen. `needle` is the kind of needle for a place
/// that holds one, `None` for the rules of the regions and the scrub.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Finding {
    pub place: Place,
    pub needle: Option<NeedleKind>,
    pub count: u32,
}

/// Why a file could not be checked. Each is a reason to keep the file from being put in place.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum Unchecked {
    /// The file is encrypted: its strings and streams cannot be read without the key.
    Encrypted = 1,
    /// A stream has a filter the check does not decode.
    UnknownFilter = 2,
    /// A stream could not be decoded, or does not end where its length says.
    BadStream = 3,
    /// The structure of the file could not be read (an object, a dictionary, the cross-reference
    /// data, the trailer).
    BadStructure = 4,
    /// The file, or the decoded data of its streams, is bigger than the check reads.
    TooLarge = 5,
    /// Streams or objects are nested deeper than the check follows.
    TooDeep = 6,
    /// The bytes of the file could not be read.
    Unreadable = 7,
    /// PDFium could not load the file or a page of it.
    Pdfium = 8,
    /// The text of a page could not be read in full.
    PageText = 9,
    /// An image that meets a region could not be compared with the fill colour.
    Image = 10,
    /// A region names a page that the file does not have, or a page whose objects could not be
    /// placed.
    Region = 11,
    /// The work had no end within the limits of the check.
    TooMuchWork = 12,
    /// Text in a font that cannot be read (no ToUnicode and an encoding that is not known, or codes
    /// a font cannot map where the needle could be).
    Font = 13,
    /// The file is not in the shape that the engine writes (the canonical profile that the
    /// verifier holds files to): the check does not try to understand such a file in full.
    Profile = 14,
}

impl Unchecked {
    pub const ALL: [Unchecked; 14] = [
        Unchecked::Encrypted,
        Unchecked::UnknownFilter,
        Unchecked::BadStream,
        Unchecked::BadStructure,
        Unchecked::TooLarge,
        Unchecked::TooDeep,
        Unchecked::Unreadable,
        Unchecked::Pdfium,
        Unchecked::PageText,
        Unchecked::Image,
        Unchecked::Region,
        Unchecked::TooMuchWork,
        Unchecked::Font,
        Unchecked::Profile,
    ];

    pub fn from_u8(v: u8) -> Result<Unchecked, ProtocolError> {
        Unchecked::ALL
            .into_iter()
            .find(|u| *u as u8 == v)
            .ok_or(ProtocolError::UnknownValue(v))
    }

    pub fn name(self) -> &'static str {
        match self {
            Unchecked::Encrypted => "encrypted",
            Unchecked::UnknownFilter => "unknown_filter",
            Unchecked::BadStream => "bad_stream",
            Unchecked::BadStructure => "bad_structure",
            Unchecked::TooLarge => "too_large",
            Unchecked::TooDeep => "too_deep",
            Unchecked::Unreadable => "unreadable",
            Unchecked::Pdfium => "pdfium",
            Unchecked::PageText => "page_text",
            Unchecked::Image => "image",
            Unchecked::Region => "region",
            Unchecked::TooMuchWork => "too_much_work",
            Unchecked::Font => "font",
            Unchecked::Profile => "profile",
        }
    }
}

/// The answer of a check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Nothing that must be gone was found, and everything was read.
    Clean,
    /// Something that must be gone is there. Never empty.
    Found(Vec<Finding>),
    /// The file could not be checked in full.
    CouldNotCheck(Unchecked),
}

impl Verdict {
    pub fn is_clean(&self) -> bool {
        matches!(self, Verdict::Clean)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum RedactRequest {
    /// Check the file the document was opened from (the bytes the engine read, not the document
    /// with its changes) against `spec`. The engine reads the whole file into memory (it pins it,
    /// see `PinState`), so the request may take long and reports its progress.
    Check { doc: u32, spec: CheckSpec },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RedactResponse {
    /// The answer to `Check`.
    Checked(Verdict),
}

/// The fewest bytes one needle takes on the wire: its kind and its length.
const NEEDLE_MIN: usize = 1 + 4;
/// The bytes of one region on the wire: the page, four numbers and a colour.
const REGION_LEN: usize = 4 + 16 + 3;
/// The bytes of one finding on the wire.
const FINDING_LEN: usize = 1 + 1 + 4;

fn put_spec(out: &mut Vec<u8>, spec: &CheckSpec) {
    put_u32(out, spec.scrub.bits());
    let needles: Vec<&Needle> = spec
        .needles
        .iter()
        .filter(|n| n.is_valid())
        .take(MAX_NEEDLES)
        .collect();
    put_u32(out, needles.len() as u32);
    for n in needles {
        out.push(n.kind as u8);
        put_u32(out, n.bytes.len() as u32);
        out.extend_from_slice(&n.bytes);
    }
    let regions: Vec<&CheckRegion> = spec
        .regions
        .iter()
        .filter(|r| region_is_valid(r))
        .take(MAX_CHECK_REGIONS)
        .collect();
    put_u32(out, regions.len() as u32);
    for r in regions {
        put_u32(out, r.page);
        for v in r.rect {
            put_f32(out, v);
        }
        out.extend_from_slice(&r.fill);
    }
}

fn region_is_valid(r: &CheckRegion) -> bool {
    r.rect
        .iter()
        .all(|v| v.is_finite() && v.abs() <= crate::annots::MAX_COORDINATE)
        && r.rect[0] < r.rect[2]
        && r.rect[1] < r.rect[3]
}

fn get_spec(r: &mut Reader<'_>) -> Result<CheckSpec, ProtocolError> {
    let scrub = ScrubSet::from_bits(r.u32()?).ok_or(ProtocolError::InvalidLength)?;
    let count = r.u32()? as usize;
    if count > MAX_NEEDLES || count > r.remaining() / NEEDLE_MIN {
        return Err(ProtocolError::InvalidLength);
    }
    let mut needles = Vec::with_capacity(count);
    for _ in 0..count {
        let kind = NeedleKind::from_u8(r.u8()?)?;
        let len = r.u32()? as usize;
        if len > MAX_NEEDLE_LEN {
            return Err(ProtocolError::InvalidLength);
        }
        let needle = Needle {
            kind,
            bytes: r.take(len)?.to_vec(),
        };
        if !needle.is_valid() {
            return Err(ProtocolError::InvalidLength);
        }
        needles.push(needle);
    }
    let count = r.u32()? as usize;
    if count > MAX_CHECK_REGIONS || count > r.remaining() / REGION_LEN {
        return Err(ProtocolError::InvalidLength);
    }
    let mut regions = Vec::with_capacity(count);
    for _ in 0..count {
        let page = r.u32()?;
        let rect = [
            r.coordinate()?,
            r.coordinate()?,
            r.coordinate()?,
            r.coordinate()?,
        ];
        let fill = r.color3()?;
        let region = CheckRegion { page, rect, fill };
        if !region_is_valid(&region) {
            return Err(ProtocolError::InvalidLength);
        }
        regions.push(region);
    }
    let spec = CheckSpec {
        scrub,
        needles,
        regions,
    };
    if spec.is_empty() {
        return Err(ProtocolError::InvalidLength);
    }
    Ok(spec)
}

fn put_verdict(out: &mut Vec<u8>, verdict: &Verdict) {
    match verdict {
        Verdict::Clean => out.push(VERDICT_CLEAN),
        Verdict::Found(findings) if findings.is_empty() => {
            // A finding of nothing is not a clean file: it is written as one that could not be
            // checked, so that the reader never takes it for `Clean`.
            out.push(VERDICT_UNCHECKED);
            out.push(Unchecked::BadStructure as u8);
        }
        Verdict::Found(findings) => {
            out.push(VERDICT_FOUND);
            let findings = &findings[..findings.len().min(MAX_FINDINGS)];
            put_u32(out, findings.len() as u32);
            for f in findings {
                out.push(f.place as u8);
                out.push(f.needle.map_or(0, |k| k as u8));
                put_u32(out, f.count);
            }
        }
        Verdict::CouldNotCheck(why) => {
            out.push(VERDICT_UNCHECKED);
            out.push(*why as u8);
        }
    }
}

fn get_verdict(r: &mut Reader<'_>) -> Result<Verdict, ProtocolError> {
    Ok(match r.u8()? {
        VERDICT_CLEAN => Verdict::Clean,
        VERDICT_FOUND => {
            let count = r.u32()? as usize;
            if count == 0 || count > MAX_FINDINGS || count > r.remaining() / FINDING_LEN {
                return Err(ProtocolError::InvalidLength);
            }
            let mut findings = Vec::with_capacity(count);
            for _ in 0..count {
                let place = Place::from_u8(r.u8()?)?;
                let needle = match r.u8()? {
                    0 => None,
                    v => Some(NeedleKind::from_u8(v)?),
                };
                let count = r.u32()?;
                if count == 0 {
                    return Err(ProtocolError::InvalidLength);
                }
                findings.push(Finding {
                    place,
                    needle,
                    count,
                });
            }
            Verdict::Found(findings)
        }
        VERDICT_UNCHECKED => Verdict::CouldNotCheck(Unchecked::from_u8(r.u8()?)?),
        other => return Err(ProtocolError::UnknownValue(other)),
    })
}

impl RedactRequest {
    pub(crate) fn encode(&self, id: u32, out: &mut Vec<u8>) {
        match self {
            RedactRequest::Check { doc, spec } => {
                out.push(TAG_CHECK);
                put_u32(out, id);
                put_u32(out, *doc);
                put_spec(out, spec);
            }
        }
    }

    /// Reads the fields after the tag and the id.
    pub(crate) fn decode(tag: u8, r: &mut Reader<'_>) -> Result<RedactRequest, ProtocolError> {
        Ok(match tag {
            TAG_CHECK => RedactRequest::Check {
                doc: r.u32()?,
                spec: get_spec(r)?,
            },
            other => return Err(ProtocolError::UnknownTag(other)),
        })
    }

    /// The length of the encoded request (tag and id included), at most: the encoder makes room
    /// for all of it at once.
    pub(crate) fn encoded_len(&self) -> usize {
        match self {
            RedactRequest::Check { spec, .. } => {
                let needles: usize = spec
                    .needles
                    .iter()
                    .map(|n| NEEDLE_MIN + n.bytes.len())
                    .sum();
                1 + 4 + 4 + 4 + 4 + needles + 4 + spec.regions.len() * REGION_LEN
            }
        }
    }

    /// True when the request carries needles, so that its encoded frame is a secret.
    pub fn carries_secrets(&self) -> bool {
        match self {
            RedactRequest::Check { spec, .. } => !spec.needles.is_empty(),
        }
    }
}

impl RedactResponse {
    pub(crate) fn encode(&self, id: u32, out: &mut Vec<u8>) {
        match self {
            RedactResponse::Checked(verdict) => {
                out.push(TAG_CHECKED);
                put_u32(out, id);
                put_verdict(out, verdict);
            }
        }
    }

    pub(crate) fn decode(tag: u8, r: &mut Reader<'_>) -> Result<RedactResponse, ProtocolError> {
        Ok(match tag {
            TAG_CHECKED => RedactResponse::Checked(get_verdict(r)?),
            other => return Err(ProtocolError::UnknownTag(other)),
        })
    }
}

#[cfg(test)]
#[path = "redact_tests.rs"]
mod tests;
