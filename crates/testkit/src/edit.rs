//! Documents with pictures on their pages, for the tests of the picture tools (move, resize,
//! delete and replace a picture).
//!
//! The pictures are two pixels by two, stored with `ASCIIHexDecode` so that a test can tell them
//! apart in the bytes of a file and in what a page draws: [`RGB_PICTURE`] has red, green, blue and
//! yellow quarters, [`GREY_PICTURE`] has black, dark grey, light grey and white.

use std::fmt::Write as _;

use super::assemble;

/// The samples of the colour picture (2 by 2, RGB): red and green on top, blue and yellow below.
pub const RGB_PICTURE: [u8; 12] = [
    0xFF, 0x00, 0x00, 0x00, 0xFF, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0xFF, 0x00,
];

/// The samples of the grey picture (2 by 2).
pub const GREY_PICTURE: [u8; 4] = [0x00, 0x55, 0xAA, 0xFF];

fn hex_of(bytes: &[u8]) -> String {
    let mut s = String::new();
    for b in bytes {
        let _ = write!(s, "{b:02X}");
    }
    s.push('>');
    s
}

fn stream(dict: &str, data: &str) -> Vec<u8> {
    format!(
        "<< {dict} /Length {} >>\nstream\n{data}\nendstream",
        data.len()
    )
    .into_bytes()
}

fn rgb_image() -> Vec<u8> {
    stream(
        "/Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /ASCIIHexDecode",
        &hex_of(&RGB_PICTURE),
    )
}

fn grey_image() -> Vec<u8> {
    stream(
        "/Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /ASCIIHexDecode",
        &hex_of(&GREY_PICTURE),
    )
}

/// What every page of these documents draws, as a page that is `width` by `height` points.
///
/// - object 0: a line of text;
/// - object 1: the colour picture, 200 by 100 points at (72, 600) (its lower left corner);
/// - object 2: the grey picture, 150 by 150 at (300, 400);
/// - object 3: the colour picture again, the same stored picture, 100 by 100 at (72, 300);
/// - object 4: the grey picture, 120 by 100 at (50, 400), behind a clip of 60 by 60 at (60, 410).
fn content() -> String {
    "BT /F1 18 Tf 72 740 Td (Pictures) Tj ET\n\
     q 200 0 0 100 72 600 cm /Im1 Do Q\n\
     q 150 0 0 150 300 400 cm /Im2 Do Q\n\
     q 100 0 0 100 72 300 cm /Im1 Do Q\n\
     q 60 410 60 60 re W n 120 0 0 100 50 400 cm /Im2 Do Q\n"
        .to_string()
}

fn page_dictionary(extra: &str, contents: usize) -> Vec<u8> {
    format!(
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {contents} 0 R \
         /Resources << /Font << /F1 3 0 R >> /XObject << /Im1 6 0 R /Im2 7 0 R >> >> {extra} >>"
    )
    .into_bytes()
}

fn document(pages: usize, extra: &str, content: &str) -> Vec<u8> {
    // 1 catalog, 2 page tree, 3 font, 4 the first page, 5 its content, 6 and 7 the pictures, and
    // then a page and its content for each page after the first.
    let mut kids = String::from("4 0 R");
    for p in 1..pages {
        let _ = write!(kids, " {} 0 R", 6 + 2 * p);
    }
    let mut objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        format!("<< /Type /Pages /Kids [{kids}] /Count {pages} >>").into_bytes(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
        page_dictionary(extra, 5),
        stream("", content),
        rgb_image(),
        grey_image(),
    ];
    for p in 1..pages {
        objects.push(page_dictionary(extra, 7 + 2 * p));
        objects.push(stream("", content));
    }
    assemble(&objects, "")
}

/// A page with the resources of [`pictures_pdf`] (the font and the two pictures as `/Im1` and
/// `/Im2`) and this content.
pub fn pictures_with_content_pdf(content: &str) -> Vec<u8> {
    document(1, "", content)
}

/// One Letter page with the five pictures described at [`content`].
pub fn pictures_pdf() -> Vec<u8> {
    document(1, "", &content())
}

/// As [`pictures_pdf`], on a page that is turned by `rotate` degrees (90, 180 or 270).
pub fn pictures_rotated_pdf(rotate: u32) -> Vec<u8> {
    document(1, &format!("/Rotate {rotate}"), &content())
}

/// As [`pictures_pdf`] with a second page that draws the same stored pictures.
pub fn pictures_two_pages_pdf() -> Vec<u8> {
    document(2, "", &content())
}

/// A page whose first picture is a part of an optional content layer (`/OC` marked content), which a
/// reader can switch off.
pub fn picture_in_layer_pdf() -> Vec<u8> {
    let content = "BT /F1 18 Tf 72 740 Td (Layer) Tj ET\n\
                   /OC /MC0 BDC q 200 0 0 100 72 600 cm /Im1 Do Q EMC\n\
                   q 150 0 0 150 300 400 cm /Im2 Do Q\n";
    let mut objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [8 0 R] /D << /Order [8 0 R] >> >> >>"
            .to_vec(),
        b"<< /Type /Pages /Kids [4 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 5 0 R \
          /Resources << /Font << /F1 3 0 R >> /XObject << /Im1 6 0 R /Im2 7 0 R >> /Properties << /MC0 8 0 R >> >> >>"
            .to_vec(),
        stream("", content),
        rgb_image(),
        grey_image(),
    ];
    objects.push(b"<< /Type /OCG /Name (Pictures) >>".to_vec());
    assemble(&objects, "")
}

/// A page with no picture on it.
pub fn no_pictures_pdf() -> Vec<u8> {
    document(1, "", "BT /F1 18 Tf 72 740 Td (No pictures) Tj ET\n")
}

/// A page with `count` copies of the grey picture, each 10 by 10 points.
pub fn many_pictures_pdf(count: usize) -> Vec<u8> {
    let mut content = String::new();
    for i in 0..count {
        let _ = writeln!(
            content,
            "q 10 0 0 10 {} {} cm /Im2 Do Q",
            10 + (i % 50) * 11,
            10 + (i / 50) * 11
        );
    }
    document(1, "", &content)
}

/// What a page with pictures also draws, to see what PDFium writes back when it writes the page
/// again after a picture is changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Neighbour {
    /// A blue square under a luminosity soft mask (half of it is hidden).
    SoftMask,
    /// Text with word spacing (`Tw`), as justified text has.
    WordSpacing,
    /// Text with character spacing (`Tc`).
    CharSpacing,
    /// A gradient drawn with `sh`.
    Shading,
    /// A square filled with a shading pattern.
    Pattern,
    /// An inline image (`BI` ... `EI`).
    InlineImage,
    /// A square drawn with a blend mode, and the overprint keys.
    BlendMode,
    /// Text with horizontal scaling (`Tz`), a rise (`Ts`) and kerning (`TJ`).
    TextScaling,
    /// A dashed, capped and joined line.
    Dashes,
}

impl Neighbour {
    /// Every kind.
    pub const ALL: [Neighbour; 9] = [
        Neighbour::SoftMask,
        Neighbour::WordSpacing,
        Neighbour::CharSpacing,
        Neighbour::Shading,
        Neighbour::Pattern,
        Neighbour::InlineImage,
        Neighbour::BlendMode,
        Neighbour::TextScaling,
        Neighbour::Dashes,
    ];

    /// Whether PDFium writes a page with this content back as it drew it (when it does not, the
    /// picture tools refuse to change the page).
    pub fn survives_a_rewrite(self) -> bool {
        matches!(
            self,
            Neighbour::BlendMode | Neighbour::TextScaling | Neighbour::Dashes
        )
    }
}

/// A page with the colour picture (200 by 100 at (72, 600): object 0), the grey picture (150 by
/// 150 at (300, 400): object 1), and one more thing below them, in the part of the page that is
/// 300 to 500 points from the left and 100 to 220 from the bottom (or the text at 72, 200).
pub fn pictures_beside_pdf(neighbour: Neighbour) -> Vec<u8> {
    let shading = "/Shading << /Sh1 << /ShadingType 2 /ColorSpace /DeviceRGB /Coords [300 0 500 0]          /Function << /FunctionType 2 /Domain [0 1] /C0 [1 0 0] /C1 [0 0 1] /N 1 >> >> >>";
    let pattern = "/Pattern << /P1 << /PatternType 2 /Shading << /ShadingType 2 /ColorSpace /DeviceRGB          /Coords [300 0 500 0] /Function << /FunctionType 2 /Domain [0 1] /C0 [0 1 0] /C1 [1 0 1] /N 1 >> >> >> >>";
    let mask = "/ExtGState << /GS1 << /SMask << /Type /Mask /S /Luminosity /G 8 0 R >> >> >>";
    let (draw, resources): (&str, &str) = match neighbour {
        Neighbour::SoftMask => ("q /GS1 gs 0 0 1 rg 300 100 200 120 re f Q", mask),
        Neighbour::WordSpacing => (
            "BT /F1 24 Tf 20 Tw 72 200 Td (Spaced words here) Tj ET",
            "",
        ),
        Neighbour::CharSpacing => (
            "BT /F1 24 Tf 4 Tc 72 200 Td (Spaced words here) Tj ET",
            "",
        ),
        Neighbour::Shading => ("q 300 100 200 120 re W n /Sh1 sh Q", shading),
        Neighbour::Pattern => (
            "q /Pattern cs /P1 scn 300 100 200 120 re f Q",
            pattern,
        ),
        Neighbour::InlineImage => (
            "q 100 0 0 100 300 100 cm BI /W 2 /H 2 /CS /RGB /BPC 8 /F /AHx ID 0000FF0000FF0000FF0000FF> EI Q",
            "",
        ),
        Neighbour::BlendMode => (
            "1 0 0 rg 300 100 200 120 re f q /GS1 gs 0 0 1 rg 350 150 200 120 re f Q",
            "/ExtGState << /GS1 << /BM /Difference /OP true /op true /OPM 1 >> >>",
        ),
        Neighbour::TextScaling => (
            "BT /F1 24 Tf 50 Tz 3 Ts 72 200 Td [(Kern) -500 (ed) 200 (text)] TJ ET",
            "",
        ),
        Neighbour::Dashes => (
            "q 0 0 1 RG 6 w [12 6] 0 d 1 J 1 j 300 100 m 500 220 l S Q",
            "",
        ),
    };
    let content =
        format!("q 200 0 0 100 72 600 cm /Im1 Do Q\nq 150 0 0 150 300 400 cm /Im2 Do Q\n{draw}\n");
    let objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [4 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 5 0 R              /Resources << /Font << /F1 3 0 R >> /XObject << /Im1 6 0 R /Im2 7 0 R >> {resources} >> >>"
        )
        .into_bytes(),
        stream("", &content),
        rgb_image(),
        grey_image(),
        // The soft mask of the first neighbour: a luminosity group with a black and a white half.
        stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 612 792] /Group << /S /Transparency /CS /DeviceGray >>",
            "0 g 300 100 200 120 re f 1 g 300 100 100 120 re f",
        ),
    ];
    assemble(&objects, "")
}
