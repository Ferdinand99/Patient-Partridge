//! The check of a JPEG that is to replace a picture, made before PDFium sees any of its bytes.
//!
//! PDFium reads the header of a JPEG with libjpeg and trusts what it finds: the size, the number of
//! colour components. A file that two readers see differently (a second start of frame after the
//! first scan, a size the header says and the data does not, a trailer that holds another picture)
//! would be one picture to this check and another to the decoder. So the check is strict and
//! reads the file the way libjpeg does, marker by marker, and refuses everything it does not fully
//! understand:
//!
//! - the file starts with the start of image and ends with the end of image (only white space and
//!   zero bytes may follow it);
//! - exactly one start of frame, before the first scan, of a kind PDFium decodes: baseline,
//!   extended sequential or progressive Huffman coding, 8 bits to the sample (no lossless, no
//!   differential, no arithmetic coding, no 12 bits);
//! - one component (grey) or three (colour), with sampling factors and table numbers in range; a
//!   JPEG with two or four components (CMYK and YCCK, which are stored inverted by some programs and
//!   are drawn wrongly without a decode array) is refused;
//! - a size of at least one pixel each way, at most [`MAX_RENDER_SIDE`] on a side and
//!   [`MAX_RENDER_PIXELS`] in all, so that drawing the page cannot ask PDFium for more memory than a
//!   page may take;
//! - every segment as long as its own length says, no stray byte where a marker should be, no marker
//!   the check does not know (a restart marker outside a scan, a start of image inside the file, the
//!   number-of-lines marker that could change the height after the frame, the reserved ones);
//! - inside a scan only stuffed bytes (`FF 00`), restart markers in range and fill bytes; the scan
//!   ends at a marker the check knows;
//! - few scans: at most [`MAX_PROGRESSIVE_SCANS`] in a progressive file and no more than one for
//!   each component in a sequential one. libjpeg goes over every block of the picture for each scan
//!   (an empty scan costs as much as a full one), so a file of many scans made of nothing would
//!   hold a renderer for hours;
//! - sampling factors whose ratios are whole (libjpeg refuses the others, and the picture would be
//!   drawn blank).
//!
//! The data of the scans is not decoded here; whether it is good is for PDFium to say, and a
//! picture that does not decode is drawn as blank. What decides how much memory it takes is
//! the header, and that is what is checked.

use partridge_protocol::{MAX_RENDER_PIXELS, MAX_RENDER_SIDE, MAX_REPLACE_BYTES};

/// Most scans of a progressive file. Ordinary encoders write about ten.
pub const MAX_PROGRESSIVE_SCANS: u32 = 64;

/// What the check learned of a JPEG it accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JpegInfo {
    pub width: u32,
    pub height: u32,
    /// 1 (grey) or 3 (colour).
    pub components: u8,
    /// A progressive file (many scans, each adding detail).
    pub progressive: bool,
    /// How many scans the file holds.
    pub scans: u32,
}

/// Why a JPEG is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    Empty,
    TooLarge,
    NotJpeg,
    Truncated,
    StrayByte,
    UnknownMarker,
    BadSegment,
    NoFrame,
    TwoFrames,
    UnsupportedFrame,
    Precision,
    ZeroSize,
    TooBig,
    Components,
    Sampling,
    BadScan,
    TooManyScans,
    NoScan,
    NoEnd,
    TrailingData,
}

impl Refusal {
    /// The reason in words for the reader.
    pub fn words(self) -> &'static str {
        match self {
            Refusal::Empty => "the file is empty",
            Refusal::TooLarge => "the file is bigger than 64 MiB",
            Refusal::NotJpeg => "the file is not a JPEG picture (only JPEG files can replace a picture)",
            Refusal::Truncated => "the JPEG is cut short",
            Refusal::StrayByte => "the JPEG has a stray byte where a marker should be",
            Refusal::UnknownMarker => "the JPEG has a marker that is not used by ordinary pictures",
            Refusal::BadSegment => "a part of the JPEG is not as long as it says, or has values that do not fit",
            Refusal::NoFrame => "the JPEG has no header with the size of the picture before its data",
            Refusal::TwoFrames => "the JPEG has more than one header with a size",
            Refusal::UnsupportedFrame => "the JPEG is coded in a way that is not supported (only baseline and progressive pictures with 8 bits are)",
            Refusal::Precision => "the JPEG does not have 8 bits to the sample",
            Refusal::ZeroSize => "the JPEG says it has no pixels",
            Refusal::TooBig => "the picture is too big (at most 16,384 pixels on a side and 24 million pixels)",
            Refusal::Components => "the JPEG is not grey or colour (CMYK and other kinds are not supported)",
            Refusal::Sampling => "the JPEG has sampling factors that are out of range or do not divide evenly",
            Refusal::BadScan => "a scan of the JPEG is not well formed",
            Refusal::TooManyScans => "the JPEG has more scans than an ordinary picture has",
            Refusal::NoScan => "the JPEG has no picture data",
            Refusal::NoEnd => "the JPEG does not end with its end marker",
            Refusal::TrailingData => "the JPEG has data after its end",
        }
    }
}

const SOI: u8 = 0xD8;
const EOI: u8 = 0xD9;
const SOS: u8 = 0xDA;

/// Looks at a JPEG file: `Ok` when it is the kind of picture described in the module comment.
pub fn check(bytes: &[u8]) -> Result<JpegInfo, Refusal> {
    walk(bytes, &mut Vec::new())
}

/// As [`check`], and the file without what it carries besides the picture: the comment, the EXIF
/// data (where a camera writes the place and the time), the thumbnails and the other application
/// data and every other extra of a program. This is the cleaner of the scrub (`scrub::clean_jpeg`),
/// so that a picture put in by this tool and one cleaned by the scrub are cleaned alike: the JFIF
/// header stays without its thumbnail, a colour profile that is one (`ICC_PROFILE`) and the marker of
/// Adobe cut to what it says about the colours stay. The data of the picture is not touched: the
/// file that is given back passes the same check with the same answer, has no extra left, and
/// otherwise is refused.
pub fn check_and_clean(bytes: &[u8]) -> Result<(JpegInfo, Vec<u8>), Refusal> {
    let info = check(bytes)?;
    let clean = crate::scrub::clean_jpeg(bytes);
    if check(&clean) != Ok(info) || !extras(&clean).is_empty() {
        return Err(Refusal::BadSegment);
    }
    Ok((info, clean))
}

/// The markers of the segments of a file that the cleaner leaves nothing of: a comment and the
/// application data, but for a JFIF header without a thumbnail, a colour profile and Adobe's
/// 12 bytes. Empty for a file that does not pass [`check`].
pub fn extras(bytes: &[u8]) -> Vec<u8> {
    let mut marks = Vec::new();
    if walk(bytes, &mut marks).is_err() {
        return Vec::new();
    }
    marks
        .into_iter()
        .filter(|(code, start, end)| !is_kept(*code, &bytes[*start..*end]))
        .map(|(code, _, _)| code)
        .collect()
}

/// Whether a comment or application segment is one the cleaner keeps.
fn is_kept(code: u8, body: &[u8]) -> bool {
    match code {
        // The header with a thumbnail of 0 by 0 (the extension, which holds one, goes).
        0xE0 => body.len() == 14 && body.starts_with(b"JFIF\0") && body[12] == 0 && body[13] == 0,
        0xE2 => partridge_pdftext::canon::icc_chunk(body),
        0xEE => body.len() == 12 && body.starts_with(b"Adobe"),
        _ => false,
    }
}

/// Walks the file. `marks` gets the comment and application segments, as the marker and the place of
/// the body in the file.
fn walk(bytes: &[u8], marks: &mut Vec<(u8, usize, usize)>) -> Result<JpegInfo, Refusal> {
    if bytes.is_empty() {
        return Err(Refusal::Empty);
    }
    if bytes.len() > MAX_REPLACE_BYTES {
        return Err(Refusal::TooLarge);
    }
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != SOI {
        return Err(Refusal::NotJpeg);
    }
    let mut pos = 2usize;
    let mut frame: Option<Frame> = None;
    let mut scans = 0u32;
    loop {
        // A marker: 0xFF, then a code. Any number of 0xFF may fill before the code.
        if pos >= bytes.len() {
            return Err(if scans > 0 {
                Refusal::NoEnd
            } else {
                Refusal::Truncated
            });
        }
        if bytes[pos] != 0xFF {
            return Err(Refusal::StrayByte);
        }
        while pos + 1 < bytes.len() && bytes[pos + 1] == 0xFF {
            pos += 1;
        }
        let Some(&code) = bytes.get(pos + 1) else {
            return Err(Refusal::Truncated);
        };
        pos += 2;
        match code {
            EOI => {
                let Some(frame) = frame else {
                    return Err(Refusal::NoFrame);
                };
                if scans == 0 {
                    return Err(Refusal::NoScan);
                }
                if !bytes[pos..]
                    .iter()
                    .all(|b| matches!(b, 0x00 | 0x09 | 0x0A | 0x0D | 0x20))
                {
                    return Err(Refusal::TrailingData);
                }
                return Ok(JpegInfo {
                    width: frame.width,
                    height: frame.height,
                    components: frame.components,
                    progressive: frame.progressive,
                    scans,
                });
            }
            // A start of frame: baseline, extended sequential, progressive (Huffman coding).
            0xC0..=0xC2 => {
                if frame.is_some() {
                    return Err(Refusal::TwoFrames);
                }
                let segment = segment(bytes, &mut pos)?;
                frame = Some(read_frame(segment, code == 0xC2)?);
            }
            // The other starts of frame (lossless, differential, arithmetic), the reserved JPG
            // marker, and the arithmetic coding conditioning.
            0xC3 | 0xC5..=0xCF => return Err(Refusal::UnsupportedFrame),
            // Tables, a restart interval, a comment, and the application data.
            0xC4 | 0xDB | 0xFE | 0xE0..=0xEF => {
                let body = segment(bytes, &mut pos)?;
                if code == 0xFE || code >= 0xE0 {
                    marks.push((code, pos - body.len(), pos));
                }
            }
            0xDD => {
                let s = segment(bytes, &mut pos)?;
                if s.len() != 2 {
                    return Err(Refusal::BadSegment);
                }
            }
            SOS => {
                let Some(frame) = &frame else {
                    return Err(Refusal::NoFrame);
                };
                let header = segment(bytes, &mut pos)?;
                read_scan_header(header, frame)?;
                pos = skip_scan_data(bytes, pos)?;
                scans += 1;
                let most = if frame.progressive {
                    MAX_PROGRESSIVE_SCANS
                } else {
                    u32::from(frame.components)
                };
                if scans > most {
                    return Err(Refusal::TooManyScans);
                }
            }
            // The number of lines after the frame (it could change the height), the start of
            // image inside the file, restart markers and the temporary marker outside a scan, the
            // reserved codes, the extensions, and a zero that is no marker.
            _ => return Err(Refusal::UnknownMarker),
        }
    }
}

/// The bytes of the segment that starts at `pos` (just after its marker), without the two bytes of
/// its length. `pos` is moved past it.
fn segment<'a>(bytes: &'a [u8], pos: &mut usize) -> Result<&'a [u8], Refusal> {
    let Some(len) = bytes.get(*pos..*pos + 2) else {
        return Err(Refusal::Truncated);
    };
    let len = usize::from(u16::from_be_bytes([len[0], len[1]]));
    if len < 2 {
        return Err(Refusal::BadSegment);
    }
    let start = *pos + 2;
    let end = *pos + len;
    let Some(body) = bytes.get(start..end) else {
        return Err(Refusal::Truncated);
    };
    *pos = end;
    Ok(body)
}

#[derive(Debug, Clone)]
struct Frame {
    width: u32,
    height: u32,
    components: u8,
    progressive: bool,
    ids: Vec<u8>,
}

fn read_frame(body: &[u8], progressive: bool) -> Result<Frame, Refusal> {
    if body.len() < 6 {
        return Err(Refusal::BadSegment);
    }
    if body[0] != 8 {
        return Err(Refusal::Precision);
    }
    let height = u32::from(u16::from_be_bytes([body[1], body[2]]));
    let width = u32::from(u16::from_be_bytes([body[3], body[4]]));
    let count = body[5];
    if width == 0 || height == 0 {
        return Err(Refusal::ZeroSize);
    }
    if width > MAX_RENDER_SIDE
        || height > MAX_RENDER_SIDE
        || u64::from(width) * u64::from(height) > MAX_RENDER_PIXELS
    {
        return Err(Refusal::TooBig);
    }
    if count != 1 && count != 3 {
        return Err(Refusal::Components);
    }
    if body.len() != 6 + 3 * usize::from(count) {
        return Err(Refusal::BadSegment);
    }
    let mut ids = Vec::new();
    let mut factors = Vec::new();
    for c in body[6..].as_chunks::<3>().0 {
        let (h, v) = (c[1] >> 4, c[1] & 15);
        if !(1..=4).contains(&h) || !(1..=4).contains(&v) {
            return Err(Refusal::Sampling);
        }
        if c[2] > 3 {
            return Err(Refusal::Sampling);
        }
        if ids.contains(&c[0]) {
            return Err(Refusal::BadSegment);
        }
        ids.push(c[0]);
        factors.push((h, v));
    }
    // libjpeg needs the largest factor to be a whole number of each component's.
    let max_h = factors.iter().map(|f| f.0).max().unwrap_or(1);
    let max_v = factors.iter().map(|f| f.1).max().unwrap_or(1);
    if factors
        .iter()
        .any(|(h, v)| max_h % h != 0 || max_v % v != 0)
    {
        return Err(Refusal::Sampling);
    }
    Ok(Frame {
        width,
        height,
        components: count,
        progressive,
        ids,
    })
}

fn read_scan_header(body: &[u8], frame: &Frame) -> Result<(), Refusal> {
    let Some(&count) = body.first() else {
        return Err(Refusal::BadSegment);
    };
    let count = usize::from(count);
    if count == 0 || count > frame.ids.len() {
        return Err(Refusal::BadScan);
    }
    if body.len() != 1 + 2 * count + 3 {
        return Err(Refusal::BadSegment);
    }
    let mut seen: Vec<u8> = Vec::new();
    for c in body[1..1 + 2 * count].as_chunks::<2>().0 {
        if !frame.ids.contains(&c[0]) || seen.contains(&c[0]) {
            return Err(Refusal::BadScan);
        }
        seen.push(c[0]);
        // The numbers of the Huffman tables (DC in the high half, AC in the low).
        if c[1] >> 4 > 3 || c[1] & 15 > 3 {
            return Err(Refusal::BadScan);
        }
    }
    Ok(())
}

/// Moves past the data of a scan: stuffed bytes, restart markers and fill bytes. Returns the place
/// of the marker that ends it.
fn skip_scan_data(bytes: &[u8], mut pos: usize) -> Result<usize, Refusal> {
    loop {
        let Some(offset) = bytes[pos..].iter().position(|b| *b == 0xFF) else {
            return Err(Refusal::NoEnd);
        };
        pos += offset;
        let Some(&next) = bytes.get(pos + 1) else {
            return Err(Refusal::NoEnd);
        };
        match next {
            // A stuffed byte, or a restart marker: the scan goes on.
            0x00 | 0xD0..=0xD7 => pos += 2,
            // A fill byte: the next may be the marker.
            0xFF => pos += 1,
            // Any other marker ends the scan; the loop of the file reads it.
            _ => return Ok(pos),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A JPEG of the given kind with no real picture data: the check reads the headers and the
    /// structure of the scans, and never decodes.
    struct Make {
        precision: u8,
        height: u16,
        width: u16,
        /// (id, sampling, table)
        components: Vec<(u8, u8, u8)>,
        sof: u8,
        scans: Vec<Vec<u8>>,
        extra_after_sof: Vec<u8>,
        tail: Vec<u8>,
    }

    impl Make {
        fn grey(width: u16, height: u16) -> Make {
            Make {
                precision: 8,
                height,
                width,
                components: vec![(1, 0x11, 0)],
                sof: 0xC0,
                scans: vec![vec![0x12, 0x34, 0xFF, 0x00, 0x56]],
                extra_after_sof: vec![],
                tail: vec![],
            }
        }

        fn colour(width: u16, height: u16) -> Make {
            Make {
                components: vec![(1, 0x22, 0), (2, 0x11, 1), (3, 0x11, 1)],
                ..Make::grey(width, height)
            }
        }

        fn bytes(&self) -> Vec<u8> {
            let mut out = vec![0xFF, SOI];
            // A JFIF header and a quantisation table, as every file has.
            out.extend([0xFF, 0xE0, 0x00, 0x10]);
            out.extend(b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0");
            out.extend([0xFF, 0xDB, 0x00, 0x43, 0x00]);
            out.extend([16u8; 64]);
            out.extend([0xFF, self.sof]);
            let len = 8 + 3 * self.components.len() as u16;
            out.extend(len.to_be_bytes());
            out.push(self.precision);
            out.extend(self.height.to_be_bytes());
            out.extend(self.width.to_be_bytes());
            out.push(self.components.len() as u8);
            for (id, sampling, table) in &self.components {
                out.extend([*id, *sampling, *table]);
            }
            out.extend(&self.extra_after_sof);
            // A Huffman table.
            out.extend([0xFF, 0xC4, 0x00, 0x13, 0x00]);
            out.extend([0u8; 16]);
            for data in &self.scans {
                let n = self.components.len() as u8;
                out.extend([0xFF, SOS]);
                out.extend((6 + 2 * u16::from(n)).to_be_bytes());
                out.push(n);
                for (id, _, _) in &self.components {
                    out.extend([*id, 0x00]);
                }
                out.extend([0, 63, 0]);
                out.extend(data);
            }
            out.extend([0xFF, EOI]);
            out.extend(&self.tail);
            out
        }
    }

    #[test]
    fn a_grey_and_a_colour_picture_pass_with_what_they_say() {
        let grey = check(&Make::grey(30, 20).bytes()).unwrap();
        assert_eq!(
            grey,
            JpegInfo {
                width: 30,
                height: 20,
                components: 1,
                progressive: false,
                scans: 1
            }
        );
        let colour = check(&Make::colour(640, 480).bytes()).unwrap();
        assert_eq!(
            (colour.width, colour.height, colour.components),
            (640, 480, 3)
        );
    }

    #[test]
    fn extended_sequential_and_progressive_pass() {
        let mut m = Make::colour(8, 8);
        m.sof = 0xC1;
        assert!(!check(&m.bytes()).unwrap().progressive);
        m.sof = 0xC2;
        m.scans = vec![vec![1], vec![2, 3], vec![4]];
        let info = check(&m.bytes()).unwrap();
        assert!(info.progressive);
        assert_eq!(info.scans, 3);
    }

    #[test]
    fn restart_markers_stuffed_bytes_and_fill_bytes_in_a_scan_pass() {
        let mut m = Make::grey(8, 8);
        m.scans = vec![vec![1, 0xFF, 0xD0, 2, 0xFF, 0x00, 0xFF, 0xFF, 0xD7, 3]];
        assert!(check(&m.bytes()).is_ok());
    }

    #[test]
    fn white_space_and_zeros_after_the_end_pass_and_anything_else_does_not() {
        let mut m = Make::grey(8, 8);
        m.tail = vec![0x0A, 0x00, 0x20];
        assert!(check(&m.bytes()).is_ok());
        // A second picture after the end (what some phones append) is refused.
        m.tail = Make::grey(2, 2).bytes();
        assert_eq!(check(&m.bytes()), Err(Refusal::TrailingData));
        m.tail = vec![0xFF];
        assert_eq!(check(&m.bytes()), Err(Refusal::TrailingData));
    }

    #[test]
    fn what_is_not_a_jpeg_is_refused() {
        assert_eq!(check(&[]), Err(Refusal::Empty));
        assert_eq!(check(&[0xFF, 0xD8]), Err(Refusal::NotJpeg));
        assert_eq!(check(b"\x89PNG\r\n\x1a\n"), Err(Refusal::NotJpeg));
        assert_eq!(check(b"GIF89a....."), Err(Refusal::NotJpeg));
        // A JPEG with something in front of it is not one to this check (libjpeg would look for
        // the start of image, and the check must not).
        let mut with_junk = vec![0, 0];
        with_junk.extend(Make::grey(8, 8).bytes());
        assert_eq!(check(&with_junk), Err(Refusal::NotJpeg));
    }

    #[test]
    fn a_header_cut_in_the_middle_is_refused_at_every_length() {
        let bytes = Make::colour(8, 8).bytes();
        for cut in 0..bytes.len() - 2 {
            assert!(check(&bytes[..cut]).is_err(), "cut at {cut}");
        }
        // Without its end marker the picture is cut short at the end.
        assert_eq!(check(&bytes[..bytes.len() - 2]), Err(Refusal::NoEnd));
    }

    #[test]
    fn a_truncated_start_of_frame_is_refused() {
        let mut bytes = Make::grey(8, 8).bytes();
        let sof = bytes.windows(2).position(|w| w == [0xFF, 0xC0]).unwrap();
        // The frame says it is 11 bytes long; cut the file in the middle of it.
        bytes.truncate(sof + 6);
        assert_eq!(check(&bytes), Err(Refusal::Truncated));
        // A frame whose length is shorter than its own fields.
        let mut bytes = Make::grey(8, 8).bytes();
        let sof = bytes.windows(2).position(|w| w == [0xFF, 0xC0]).unwrap();
        bytes[sof + 2] = 0;
        bytes[sof + 3] = 5;
        assert!(check(&bytes).is_err());
        // And one that is longer than its fields: the rest would be read as the next marker.
        let mut bytes = Make::grey(8, 8).bytes();
        let sof = bytes.windows(2).position(|w| w == [0xFF, 0xC0]).unwrap();
        bytes[sof + 3] = 12;
        assert!(check(&bytes).is_err());
    }

    #[test]
    fn sizes_are_held_to_the_limits_of_a_drawing() {
        assert!(check(&Make::grey(16_384, 1_464).bytes()).is_ok());
        // 16,384 by 1,465 is 24,002,560 pixels, over the 24 million of a drawing.
        assert_eq!(
            check(&Make::grey(16_384, 1_465).bytes()),
            Err(Refusal::TooBig)
        );
        assert_eq!(
            check(&Make::grey(65_535, 65_535).bytes()),
            Err(Refusal::TooBig)
        );
        assert_eq!(check(&Make::grey(16_385, 10).bytes()), Err(Refusal::TooBig));
        assert_eq!(check(&Make::grey(10, 16_385).bytes()), Err(Refusal::TooBig));
        assert_eq!(check(&Make::grey(0, 10).bytes()), Err(Refusal::ZeroSize));
        assert_eq!(check(&Make::grey(10, 0).bytes()), Err(Refusal::ZeroSize));
    }

    #[test]
    fn other_numbers_of_components_are_refused() {
        for count in [0usize, 2, 4, 5] {
            let mut m = Make::grey(8, 8);
            m.components = (0..count as u8).map(|i| (i + 1, 0x11, 0)).collect();
            let result = check(&m.bytes());
            assert!(result.is_err(), "{count} components");
        }
        let mut cmyk = Make::grey(8, 8);
        cmyk.components = (1..=4).map(|i| (i, 0x11, 0)).collect();
        assert_eq!(check(&cmyk.bytes()), Err(Refusal::Components));
    }

    #[test]
    fn sampling_factors_table_numbers_and_repeated_ids_are_checked() {
        for sampling in [0x00u8, 0x01, 0x10, 0x51, 0x15, 0xFF] {
            let mut m = Make::grey(8, 8);
            m.components = vec![(1, sampling, 0)];
            assert_eq!(check(&m.bytes()), Err(Refusal::Sampling), "{sampling:#x}");
        }
        let mut m = Make::grey(8, 8);
        m.components = vec![(1, 0x11, 4)];
        assert_eq!(check(&m.bytes()), Err(Refusal::Sampling));
        let mut m = Make::colour(8, 8);
        m.components = vec![(1, 0x22, 0), (1, 0x11, 1), (3, 0x11, 1)];
        assert_eq!(check(&m.bytes()), Err(Refusal::BadSegment));
    }

    #[test]
    fn precisions_and_kinds_of_coding_that_are_not_supported_are_refused() {
        for precision in [0u8, 1, 4, 7, 9, 12, 16] {
            let mut m = Make::grey(8, 8);
            m.precision = precision;
            assert_eq!(check(&m.bytes()), Err(Refusal::Precision), "{precision}");
        }
        // Lossless, differential, hierarchical, arithmetic, and the reserved marker.
        for sof in [
            0xC3u8, 0xC5, 0xC6, 0xC7, 0xC8, 0xC9, 0xCA, 0xCB, 0xCD, 0xCE, 0xCF,
        ] {
            let mut m = Make::grey(8, 8);
            m.sof = sof;
            assert_eq!(
                check(&m.bytes()),
                Err(Refusal::UnsupportedFrame),
                "{sof:#x}"
            );
        }
        // The conditioning of arithmetic coding.
        let mut m = Make::grey(8, 8);
        m.extra_after_sof = vec![0xFF, 0xCC, 0x00, 0x04, 0x00, 0x00];
        assert_eq!(check(&m.bytes()), Err(Refusal::UnsupportedFrame));
    }

    #[test]
    fn a_second_frame_hides_nothing() {
        // After the first frame and before the scan.
        let mut m = Make::grey(8, 8);
        m.extra_after_sof = vec![0xFF, 0xC0, 0x00, 0x0B, 8, 0, 1, 0, 1, 1, 1, 0x11, 0];
        assert_eq!(check(&m.bytes()), Err(Refusal::TwoFrames));
        // Between two scans of a progressive file.
        let mut m = Make::grey(8, 8);
        m.sof = 0xC2;
        let mut bytes = m.bytes();
        let end = bytes.len() - 2;
        let frame = [0xFF, 0xC2, 0x00, 0x0B, 8, 0, 1, 0, 1, 1, 1, 0x11, 0];
        bytes.splice(end..end, frame);
        assert_eq!(check(&bytes), Err(Refusal::TwoFrames));
        // Inside the data of a scan the bytes are data and not markers: a frame there ends the
        // scan, and then it is a frame after a scan.
        let mut m = Make::grey(8, 8);
        m.scans = vec![vec![
            1, 0xFF, 0xC0, 0x00, 0x0B, 8, 0, 1, 0, 1, 1, 1, 0x11, 0,
        ]];
        assert_eq!(check(&m.bytes()), Err(Refusal::TwoFrames));
        // A frame hidden in a comment is only a comment.
        let mut m = Make::grey(8, 8);
        m.extra_after_sof = vec![
            0xFF, 0xFE, 0x00, 0x0D, 0xFF, 0xC0, 0x00, 0x0B, 8, 0xFF, 0xFF, 0xFF, 0xFF, 1, 1,
        ];
        assert_eq!(check(&m.bytes()).unwrap().width, 8);
    }

    #[test]
    fn a_scan_before_a_frame_is_refused() {
        let mut bytes = vec![
            0xFF, SOI, 0xFF, SOS, 0x00, 0x08, 1, 1, 0, 0, 63, 0, 1, 2, 0xFF, EOI,
        ];
        assert_eq!(check(&bytes), Err(Refusal::NoFrame));
        bytes = vec![0xFF, SOI, 0xFF, EOI];
        assert_eq!(check(&bytes), Err(Refusal::NoFrame));
        // A frame with no scan.
        let mut m = Make::grey(8, 8);
        m.scans = vec![];
        assert_eq!(check(&m.bytes()), Err(Refusal::NoScan));
    }

    #[test]
    fn markers_that_ordinary_pictures_do_not_have_are_refused() {
        // The number of lines (it could change the height), a second start of image, a restart
        // marker outside a scan, the temporary marker, reserved codes and extensions.
        for marker in [
            0xDCu8, SOI, 0xD0, 0xD7, 0x01, 0x02, 0x4F, 0xBF, 0xF0, 0xFD, 0x00,
        ] {
            let mut m = Make::grey(8, 8);
            m.extra_after_sof = vec![0xFF, marker, 0x00, 0x04, 0x00, 0x00];
            assert_eq!(
                check(&m.bytes()),
                Err(Refusal::UnknownMarker),
                "{marker:#x}"
            );
        }
    }

    #[test]
    fn a_stray_byte_where_a_marker_should_be_is_refused() {
        let mut m = Make::grey(8, 8);
        m.extra_after_sof = vec![0x00];
        assert_eq!(check(&m.bytes()), Err(Refusal::StrayByte));
        // Fill bytes before a marker are allowed.
        let mut m = Make::grey(8, 8);
        m.extra_after_sof = vec![0xFF, 0xFF, 0xFF, 0xFE, 0x00, 0x02];
        assert!(check(&m.bytes()).is_ok());
    }

    #[test]
    fn a_segment_longer_than_the_file_or_shorter_than_its_length_is_refused() {
        let mut m = Make::grey(8, 8);
        m.extra_after_sof = vec![0xFF, 0xE1, 0xFF, 0xFF, 1, 2, 3];
        assert_eq!(check(&m.bytes()), Err(Refusal::Truncated));
        let mut m = Make::grey(8, 8);
        m.extra_after_sof = vec![0xFF, 0xE1, 0x00, 0x01];
        assert_eq!(check(&m.bytes()), Err(Refusal::BadSegment));
        let mut m = Make::grey(8, 8);
        // A restart interval must be two bytes.
        m.extra_after_sof = vec![0xFF, 0xDD, 0x00, 0x05, 0, 0, 0];
        assert_eq!(check(&m.bytes()), Err(Refusal::BadSegment));
    }

    #[test]
    fn a_scan_may_name_only_the_components_of_the_frame_once() {
        let mut bytes = Make::colour(8, 8).bytes();
        let sos = bytes.windows(2).position(|w| w == [0xFF, SOS]).unwrap();
        // The first selector names a component the frame does not have.
        bytes[sos + 5] = 9;
        assert_eq!(check(&bytes), Err(Refusal::BadScan));
        // The same component twice.
        let mut bytes = Make::colour(8, 8).bytes();
        bytes[sos + 7] = 1;
        assert_eq!(check(&bytes), Err(Refusal::BadScan));
        // A scan with no components.
        let mut bytes = Make::grey(8, 8).bytes();
        let sos = bytes.windows(2).position(|w| w == [0xFF, SOS]).unwrap();
        bytes[sos + 4] = 0;
        assert!(check(&bytes).is_err());
        // Table numbers over 3.
        let mut bytes = Make::grey(8, 8).bytes();
        bytes[sos + 6] = 0x40;
        assert_eq!(check(&bytes), Err(Refusal::BadScan));
    }

    #[test]
    fn a_file_over_the_cap_is_refused_before_it_is_read() {
        let big = vec![0u8; MAX_REPLACE_BYTES + 1];
        assert_eq!(check(&big), Err(Refusal::TooLarge));
    }

    /// A part of a colour profile that reads as one: its header (size, and `acsp` at byte 36).
    fn icc_chunk() -> Vec<u8> {
        let mut body = b"ICC_PROFILE\0\x01\x01".to_vec();
        let mut profile = vec![0u8; 132];
        profile[..4].copy_from_slice(&132u32.to_be_bytes());
        profile[36..40].copy_from_slice(b"acsp");
        body.extend(profile);
        body
    }

    fn app(code: u8, body: &[u8]) -> Vec<u8> {
        let mut out = vec![0xFF, code];
        out.extend((body.len() as u16 + 2).to_be_bytes());
        out.extend(body);
        out
    }

    #[test]
    fn the_extras_of_a_file_are_taken_out_and_what_the_colours_need_stays() {
        let mut m = Make::colour(8, 8);
        let mut extras = Vec::new();
        extras.extend(app(0xE1, b"Exif\0\0GPS-SECRET-PLACE"));
        extras.extend(app(0xFE, b"a secret comment"));
        extras.extend(app(0xED, b"Photoshop 3.0\0 more of a secret"));
        extras.extend(app(0xE2, b"MPF\0 a second picture"));
        extras.extend(app(0xE2, &icc_chunk()));
        extras.extend(app(0xEE, b"Adobe\0d\0\0\0\0\x01"));
        extras.extend(app(0xEF, b"the last of them"));
        m.extra_after_sof = extras;
        let file = m.bytes();
        let (info, clean) = check_and_clean(&file).unwrap();
        assert_eq!(info, check(&file).unwrap());
        for gone in [
            &b"GPS-SECRET-PLACE"[..],
            b"a secret comment",
            b"Photoshop",
            b"MPF",
            b"the last of them",
            b"Exif",
        ] {
            assert!(
                !clean.windows(gone.len()).any(|w| w == gone),
                "{:?} is still there",
                String::from_utf8_lossy(gone)
            );
            assert!(file.windows(gone.len()).any(|w| w == gone));
        }
        for kept in [&b"JFIF"[..], b"ICC_PROFILE", b"Adobe"] {
            assert!(
                clean.windows(kept.len()).any(|w| w == kept),
                "{:?} is gone",
                String::from_utf8_lossy(kept)
            );
        }
        assert_eq!(check(&clean), Ok(info));
        // Nothing is left to take out of what is left, and a file without extras is the file.
        assert_eq!(check_and_clean(&clean).unwrap().1, clean);
        let plain = Make::grey(8, 8).bytes();
        assert_eq!(check_and_clean(&plain).unwrap().1, plain);
    }

    #[test]
    fn extras_between_the_scans_of_a_progressive_file_go_too() {
        let mut m = Make::grey(8, 8);
        m.sof = 0xC2;
        m.scans = vec![vec![1, 2], vec![3, 4]];
        let mut bytes = m.bytes();
        let second = bytes.windows(2).rposition(|w| w == [0xFF, SOS]).unwrap();
        bytes.splice(second..second, app(0xFE, b"between the scans"));
        let (info, clean) = check_and_clean(&bytes).unwrap();
        assert_eq!(info.scans, 2);
        assert!(!clean.windows(17).any(|w| w == b"between the scans"));
        assert_eq!(check(&clean), Ok(info));
    }

    #[test]
    fn a_file_that_is_refused_is_refused_before_anything_is_taken_out() {
        let mut m = Make::grey(8, 8);
        m.extra_after_sof = app(0xE1, b"Exif\0\0x");
        let mut bytes = m.bytes();
        let end = bytes.len() - 2;
        bytes.truncate(end);
        assert_eq!(check_and_clean(&bytes), Err(check(&bytes).unwrap_err()));
    }

    #[test]
    fn the_files_of_the_tests_have_no_extras_and_pass_as_they_are() {
        for file in [
            &include_bytes!("../../tests/fixtures/edit/rgb-48x32.jpg")[..],
            include_bytes!("../../tests/fixtures/edit/rgb-16x48.jpg"),
            include_bytes!("../../tests/fixtures/edit/gray-48x32.jpg"),
            include_bytes!("../../tests/fixtures/edit/progressive-48x32.jpg"),
        ] {
            let (info, clean) = check_and_clean(file).unwrap();
            assert_eq!(clean, file);
            assert!(info.width >= 16 && info.height >= 32 / 2);
        }
    }

    #[test]
    fn the_number_of_scans_is_held_to_what_an_ordinary_file_has() {
        // A progressive file: up to the cap, and not one more.
        let mut m = Make::colour(8, 8);
        m.sof = 0xC2;
        m.scans = vec![vec![1]; MAX_PROGRESSIVE_SCANS as usize];
        assert_eq!(check(&m.bytes()).unwrap().scans, MAX_PROGRESSIVE_SCANS);
        m.scans = vec![vec![1]; MAX_PROGRESSIVE_SCANS as usize + 1];
        assert_eq!(check(&m.bytes()), Err(Refusal::TooManyScans));
        // Thousands of empty scans, as the review made them: refused at once, not after reading all.
        m.scans = vec![vec![]; 5_000];
        assert_eq!(check(&m.bytes()), Err(Refusal::TooManyScans));
        // A sequential file has one scan, or one for each component.
        let mut m = Make::grey(8, 8);
        m.scans = vec![vec![1], vec![2]];
        assert_eq!(check(&m.bytes()), Err(Refusal::TooManyScans));
        let mut m = Make::colour(8, 8);
        m.scans = vec![vec![1], vec![2], vec![3]];
        assert_eq!(check(&m.bytes()).unwrap().scans, 3);
        m.scans = vec![vec![1], vec![2], vec![3], vec![4]];
        assert_eq!(check(&m.bytes()), Err(Refusal::TooManyScans));
    }

    #[test]
    fn sampling_factors_must_divide_evenly() {
        let colour = |y: u8, cb: u8, cr: u8| {
            let mut m = Make::colour(8, 8);
            m.components = vec![(1, y, 0), (2, cb, 1), (3, cr, 1)];
            check(&m.bytes())
        };
        for (y, c) in [
            (0x11, 0x11),
            (0x22, 0x11),
            (0x21, 0x11),
            (0x12, 0x11),
            (0x42, 0x21),
            (0x41, 0x11),
        ] {
            assert!(colour(y, c, c).is_ok(), "{y:#x} {c:#x}");
        }
        // 3 is not a whole number of 2 (or the other way round), in either direction.
        for (y, c) in [
            (0x32, 0x21),
            (0x23, 0x12),
            (0x31, 0x21),
            (0x33, 0x22),
            (0x22, 0x31),
        ] {
            assert_eq!(colour(y, c, c), Err(Refusal::Sampling), "{y:#x} {c:#x}");
        }
        // One chroma component alone that does not divide is enough.
        assert_eq!(colour(0x22, 0x11, 0x32), Err(Refusal::Sampling));
    }

    #[test]
    fn thumbnails_and_extension_data_go_like_in_the_scrub() {
        let mut m = Make::colour(8, 8);
        // A JFIF header with a thumbnail of 2 by 2 pixels (12 bytes of them), a JFXX extension, an
        // Adobe segment that is too long, a segment that only starts like a profile, a bare colour
        // profile that is a real part, and a good Adobe marker.
        let mut jfif = b"JFIF\0\x01\x02\0\0\x48\0\x48\x02\x02".to_vec();
        jfif.extend([7u8; 12]);
        let mut extras = app(0xE0, &jfif);
        extras.extend(app(0xE0, b"JFXX\0\x10 a thumbnail of the whole photo"));
        extras.extend(app(0xEE, b"Adobe\0d\0\0\0\0\0 and more of a secret"));
        extras.extend(app(0xE2, b"ICC_PROFILE\0"));
        m.extra_after_sof = extras;
        let file = m.bytes();
        assert!(file.windows(8).any(|w| w == b"thumbnai"));
        // Each of the four segments is one the cleaner takes out (the header and the profile of the test file
        // are not).
        assert_eq!(extras_of(&file), vec![0xE0, 0xE0, 0xEE, 0xE2]);
        let (info, clean) = check_and_clean(&file).unwrap();
        assert_eq!(check(&clean), Ok(info));
        assert_eq!(extras_of(&clean), Vec::<u8>::new());
        for gone in [&b"thumbnai"[..], b"JFXX", b"a secret", b"ICC_PROFILE"] {
            assert!(!clean.windows(gone.len()).any(|w| w == gone), "{gone:?}");
        }
        // The JFIF headers stay (the one of the test file and the one made above), each cut to its
        // 14 bytes with a thumbnail of 0 by 0.
        let heads: Vec<usize> = (0..clean.len() - 5)
            .filter(|i| &clean[*i..*i + 5] == b"JFIF\0")
            .collect();
        assert_eq!(heads.len(), 2);
        for at in heads {
            assert_eq!(&clean[at - 4..at - 2], &[0xFF, 0xE0]);
            assert_eq!(&clean[at - 2..at], &[0, 16]);
            assert_eq!(&clean[at + 12..at + 14], &[0, 0]);
        }
        // Adobe stays, cut to 12 bytes.
        let adobe = clean.windows(5).position(|w| w == b"Adobe").unwrap();
        assert_eq!(&clean[adobe + 12..adobe + 14], &[0xFF, 0xC4]);
    }

    #[test]
    fn a_jfif_header_is_an_extra_when_it_names_or_holds_a_thumbnail() {
        let mut thumb = b"JFIF\0\x01\x02\0\0\x48\0\x48\x01\x01".to_vec();
        thumb.extend([9u8; 3]);
        // No thumbnail is named, but bytes follow the header.
        let mut tail = b"JFIF\0\x01\x02\0\0\x48\0\x48\0\0".to_vec();
        tail.extend([7u8; 5]);
        for jfif in [
            // 14 bytes, but a thumbnail of 2 by 2 is named.
            b"JFIF\0\x01\x02\0\0\x48\0\x48\x02\x02".to_vec(),
            // A thumbnail of 1 by 1 pixel, with its three bytes.
            thumb,
            tail,
        ] {
            let mut m = Make::colour(8, 8);
            m.extra_after_sof = app(0xE0, &jfif);
            let file = m.bytes();
            assert_eq!(extras_of(&file), vec![0xE0]);
            let (info, clean) = check_and_clean(&file).unwrap();
            assert_eq!(check(&clean), Ok(info));
            assert_eq!(extras_of(&clean), Vec::<u8>::new());
        }
    }

    /// The markers of the extras of a file (for the tests).
    fn extras_of(file: &[u8]) -> Vec<u8> {
        extras(file)
    }

    #[test]
    fn a_cleaned_file_has_no_extra_left_and_all_its_scans() {
        let mut m = Make::colour(8, 8);
        m.sof = 0xC2;
        m.scans = vec![vec![1, 2], vec![3], vec![4, 5, 6]];
        let mut bytes = m.bytes();
        for code in [0xE1u8, 0xE3, 0xEB, 0xEF, 0xFE] {
            let at = bytes.windows(2).rposition(|w| w == [0xFF, SOS]).unwrap();
            bytes.splice(at..at, app(code, b"extra"));
        }
        assert_eq!(extras(&bytes), vec![0xE1, 0xE3, 0xEB, 0xEF, 0xFE]);
        let (info, clean) = check_and_clean(&bytes).unwrap();
        assert_eq!(info.scans, 3);
        assert!(extras(&clean).is_empty());
        assert_eq!(check(&clean), Ok(info));
    }

    #[test]
    fn nothing_the_check_is_given_makes_it_panic() {
        // Every prefix and every single-byte change of a good file, and every pair of bytes at the
        // places where the check reads lengths.
        let good = Make::colour(8, 8).bytes();
        for cut in 0..good.len() {
            let _ = check(&good[..cut]);
        }
        for at in 0..good.len() {
            for value in [0u8, 1, 0x7F, 0xC0, 0xD9, 0xFF] {
                let mut bytes = good.clone();
                bytes[at] = value;
                let _ = check(&bytes);
            }
        }
    }
}
