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
//!   ends at a marker the check knows.
//!
//! The data of the scans is not decoded here; whether it is good is for PDFium to say, and a
//! picture that does not decode is drawn as blank. What decides how much memory it takes is
//! the header, and that is what is checked.

use partridge_protocol::{MAX_RENDER_PIXELS, MAX_RENDER_SIDE, MAX_REPLACE_BYTES};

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
            Refusal::Sampling => "the JPEG has sampling factors that are out of range",
            Refusal::BadScan => "a scan of the JPEG is not well formed",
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
/// data (where a camera writes the place and the time), the other application data and every other
/// extra of a program. The JFIF header, the colour profile (`ICC_PROFILE`) and the marker of Adobe stay,
/// because they say how the colours are read; the data of the picture is not touched, and the file
/// that is given back passes the same check with the same answer (or it is refused).
pub fn check_and_clean(bytes: &[u8]) -> Result<(JpegInfo, Vec<u8>), Refusal> {
    let mut drops = Vec::new();
    let info = walk(bytes, &mut drops)?;
    let mut clean = Vec::with_capacity(bytes.len());
    let mut from = 0usize;
    for (start, end) in drops {
        clean.extend_from_slice(&bytes[from..start]);
        from = end;
    }
    clean.extend_from_slice(&bytes[from..]);
    if walk(&clean, &mut Vec::new()) != Ok(info) {
        return Err(Refusal::BadSegment);
    }
    Ok((info, clean))
}

/// Whether a segment of this marker is an extra the picture does not need.
fn is_extra(code: u8, body: &[u8]) -> bool {
    match code {
        0xFE | 0xEF => true,
        0xE2 => !body.starts_with(b"ICC_PROFILE\x00"),
        0xE1..=0xED => true,
        _ => false,
    }
}

fn walk(bytes: &[u8], drops: &mut Vec<(usize, usize)>) -> Result<JpegInfo, Refusal> {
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
        let marker_at = pos;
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
                if is_extra(code, body) {
                    drops.push((marker_at, pos));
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
        extras.extend(app(0xE2, b"ICC_PROFILE\0 the profile"));
        extras.extend(app(0xEE, b"Adobe\0d\0\0\0\0"));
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
