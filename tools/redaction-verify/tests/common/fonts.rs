//! Fonts for the cases that need a code table of their own: glyph numbers that are small numbers
//! (so that a literal string is full of control bytes), a character map that gives a range and a
//! single code inside it, a map that stops after a few entries, and Type 3 fonts with glyph names.

use super::Bytes;

fn cmap_with(space: &str, body: &str) -> Bytes {
    format!(
        "/CIDInit /ProcSet findresource begin
12 dict begin
begincmap
         /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def
         /CMapName /Adobe-Identity-UCS def
/CMapType 2 def
         1 begincodespacerange
{space}
endcodespacerange
{body}         endcmap
CMapName currentdict /CMap defineresource pop
end
end
"
    )
    .into_bytes()
}

/// A character map for two-byte codes around `body` (the `bfchar` and `bfrange` sections).
pub fn cmap(body: &str) -> Bytes {
    cmap_with("<0000> <FFFF>", body)
}

/// The same for one-byte codes.
pub fn cmap_one_byte(body: &str) -> Bytes {
    cmap_with("<00> <FF>", body)
}

/// A code for each distinct character of `text`: `first`, `first + step`, ..
pub fn codes(first: u16, step: u16, text: &str) -> Vec<(u16, char)> {
    let mut seen: Vec<char> = Vec::new();
    for c in text.chars() {
        if !seen.contains(&c) {
            seen.push(c);
        }
    }
    seen.iter()
        .enumerate()
        .map(|(i, c)| (first + step * i as u16, *c))
        .collect()
}

fn code_of(table: &[(u16, char)], c: char) -> u16 {
    table
        .iter()
        .find(|(_, x)| *x == c)
        .expect("character in the table")
        .0
}

/// `n beginbfchar .. endbfchar` for the table.
pub fn bfchar(table: &[(u16, char)]) -> String {
    bfchar_width(table, 4)
}

/// The same with codes of `digits` hex digits (2 for a one-byte code).
pub fn bfchar_width(table: &[(u16, char)], digits: usize) -> String {
    let mut s = format!("{} beginbfchar\n", table.len());
    for (code, c) in table {
        s.push_str(&format!("<{code:0digits$X}> <{:04X}>\n", u32::from(*c)));
    }
    s.push_str("endbfchar\n");
    s
}

/// `<0101..>`: the codes that show `text`, as a hex string.
pub fn hex_codes(table: &[(u16, char)], text: &str) -> String {
    let mut s = String::from("<");
    for c in text.chars() {
        s.push_str(&format!("{:04X}", code_of(table, c)));
    }
    s.push('>');
    s
}

/// `(..)`: the codes that show `text`, written as the raw bytes in a literal string. No code may
/// be a byte that a literal string must escape.
pub fn raw_literal(table: &[(u16, char)], text: &str) -> Bytes {
    let mut out = vec![b'('];
    for c in text.chars() {
        let code = code_of(table, c);
        for b in code.to_be_bytes() {
            assert!(!matches!(b, b'(' | b')' | b'\\' | b'\r'), "escape needed");
            out.push(b);
        }
    }
    out.push(b')');
    out
}

/// `(\000\003..)`: the same codes as octal escapes.
pub fn octal_literal(table: &[(u16, char)], text: &str) -> Bytes {
    let mut out = vec![b'('];
    for c in text.chars() {
        for b in code_of(table, c).to_be_bytes() {
            out.extend(format!("\\{b:03o}").into_bytes());
        }
    }
    out.push(b')');
    out
}

/// A Type 3 font dictionary whose glyph for the code `first + i` has the name `names[i]`, all
/// glyphs drawn by the procedure in object `proc_obj`. With `to_unicode`, it names a map.
pub fn type3_font(first: u8, names: &[String], proc_obj: u32, to_unicode: Option<u32>) -> Bytes {
    let procs: String = names
        .iter()
        .map(|n| format!("/{n} {proc_obj} 0 R "))
        .collect();
    let diffs: String = names.iter().map(|n| format!("/{n} ")).collect();
    let widths: String = names.iter().map(|_| "500 ").collect();
    let tu = to_unicode.map_or(String::new(), |n| format!(" /ToUnicode {n} 0 R"));
    format!(
        "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] \
         /CharProcs << {procs}>> /Encoding << /Type /Encoding /Differences [{first} {diffs}] >> \
         /FirstChar {first} /LastChar {} /Widths [{widths}] /Resources << >>{tu} >>",
        usize::from(first) + names.len() - 1
    )
    .into_bytes()
}

/// The glyph names for the distinct characters of `text` (from `name`, given the number of the
/// glyph and the character), and the literal string that shows `text` with them, the first
/// glyph having the code `first`.
pub fn type3_for(
    first: u8,
    text: &str,
    name: impl Fn(usize, char) -> String,
) -> (Vec<String>, Bytes) {
    let mut seen: Vec<char> = Vec::new();
    for c in text.chars() {
        if !seen.contains(&c) {
            seen.push(c);
        }
    }
    let names = seen.iter().enumerate().map(|(i, c)| name(i, *c)).collect();
    let mut shown = vec![b'('];
    for c in text.chars() {
        let i = seen.iter().position(|x| *x == c).unwrap();
        shown.push(first + u8::try_from(i).unwrap());
    }
    shown.push(b')');
    (names, shown)
}

/// The four objects of a composite font that shows glyph numbers: the Type 0 font at `base`, its
/// descendant, its descriptor and its character map (which maps `table`).
pub fn cid_font(base: u32, name: &str, table: &[(u16, char)]) -> Vec<(u32, Bytes)> {
    use super::hard_cases::packed;
    vec![
        (
            base,
            format!(
                "<< /Type /Font /Subtype /Type0 /BaseFont /{name} /Encoding /Identity-H \
                 /DescendantFonts [{} 0 R] /ToUnicode {} 0 R >>",
                base + 1,
                base + 3
            )
            .into_bytes(),
        ),
        (
            base + 1,
            format!(
                "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /{name} \
                 /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> \
                 /FontDescriptor {} 0 R /DW 600 /CIDToGIDMap /Identity >>",
                base + 2
            )
            .into_bytes(),
        ),
        (
            base + 2,
            format!(
                "<< /Type /FontDescriptor /FontName /{name} /Flags 32 /FontBBox [0 -200 1000 900] \
                 /ItalicAngle 0 /Ascent 900 /Descent -200 /CapHeight 700 /StemV 80 >>"
            )
            .into_bytes(),
        ),
        (base + 3, packed("", &cmap(&bfchar(table)))),
    ]
}

/// A TrueType program with no outlines (units per em 1000): the box of all glyphs, and one advance
/// for each glyph. It has the tables that a reader needs to place glyphs (`head`, `hhea`, `maxp`,
/// `hmtx`, `loca`, `glyf`), and Poppler loads it.
pub fn tiny_truetype(bbox: [i16; 4], advances: &[u16]) -> Bytes {
    tiny_truetype_ink(bbox, advances, &[])
}

/// The same, with an outline header for these glyphs: the glyph number, and the `xMin` and `xMax`
/// of its ink, in thousandths of an em. The glyph has no contours, so nothing is drawn.
pub fn tiny_truetype_ink(bbox: [i16; 4], advances: &[u16], ink: &[(usize, i16, i16)]) -> Bytes {
    let ng = advances.len() as u16;
    let mut glyf: Bytes = Vec::new();
    let mut loca: Bytes = Vec::new();
    for g in 0..=advances.len() {
        loca.extend(((glyf.len() / 2) as u16).to_be_bytes());
        if let Some((_, x0, x1)) = ink.iter().find(|(i, ..)| *i == g) {
            let mut h = vec![0u8; 12];
            h[2..4].copy_from_slice(&x0.to_be_bytes());
            h[6..8].copy_from_slice(&x1.to_be_bytes());
            glyf.extend(h);
        }
    }
    let mut head = vec![0u8; 54];
    head[18..20].copy_from_slice(&1000u16.to_be_bytes());
    for (i, v) in bbox.iter().enumerate() {
        head[36 + 2 * i..38 + 2 * i].copy_from_slice(&v.to_be_bytes());
    }
    head[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    head[12..16].copy_from_slice(&0x5F0F_3CF5u32.to_be_bytes());
    head[50..52].copy_from_slice(&0u16.to_be_bytes());
    let mut hhea = vec![0u8; 36];
    hhea[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    hhea[34..36].copy_from_slice(&ng.to_be_bytes());
    let mut maxp = vec![0u8; 32];
    maxp[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    maxp[4..6].copy_from_slice(&ng.to_be_bytes());
    let hmtx: Bytes = advances
        .iter()
        .flat_map(|a| [a.to_be_bytes(), [0, 0]].concat())
        .collect();
    let tables: [(&[u8; 4], &Bytes); 6] = [
        (b"glyf", &glyf),
        (b"head", &head),
        (b"hhea", &hhea),
        (b"hmtx", &hmtx),
        (b"loca", &loca),
        (b"maxp", &maxp),
    ];
    let mut out = vec![0, 1, 0, 0];
    out.extend((tables.len() as u16).to_be_bytes());
    out.extend([0u8; 6]);
    let mut off = 12 + 16 * tables.len();
    for (tag, t) in &tables {
        out.extend(tag.iter());
        out.extend(0u32.to_be_bytes());
        out.extend((off as u32).to_be_bytes());
        out.extend((t.len() as u32).to_be_bytes());
        off += t.len().div_ceil(4) * 4;
    }
    for (_, t) in &tables {
        out.extend(t.iter());
        out.extend(std::iter::repeat_n(0u8, t.len().div_ceil(4) * 4 - t.len()));
    }
    out
}

/// The program of the composite font of `Fx` (see `Fx::program`): 400 glyphs, each 600 wide.
pub fn cid_program() -> Bytes {
    tiny_truetype([0, -200, 1000, 900], &[600; 400])
}

/// The objects of a simple TrueType font whose program is in the file: the font at `base`, its
/// descriptor at `base + 1` and its program at `base + 2`. `widths` are for the codes from
/// `first`; the descriptor says what is given for the ascent and descent, and the program has the
/// box `bbox` and the glyph advances `advances`.
pub fn embedded_simple(
    base: u32,
    first: u8,
    widths: &[u16],
    ascent_descent: (i32, i32),
    bbox: [i16; 4],
    advances: &[u16],
) -> Vec<(u32, Bytes)> {
    let list: String = widths.iter().map(|w| format!("{w} ")).collect();
    let program = tiny_truetype(bbox, advances);
    vec![
        (
            base,
            format!(
                "<< /Type /Font /Subtype /TrueType /BaseFont /ABCDEF+Tiny /Encoding /WinAnsiEncoding                  /FirstChar {first} /LastChar {} /Widths [{list}] /FontDescriptor {} 0 R >>",
                usize::from(first) + widths.len() - 1,
                base + 1
            )
            .into_bytes(),
        ),
        (
            base + 1,
            format!(
                "<< /Type /FontDescriptor /FontName /ABCDEF+Tiny /Flags 32 /FontBBox [{} {} {} {}]                  /ItalicAngle 0 /Ascent {} /Descent {} /CapHeight 700 /StemV 80 /FontFile2 {} 0 R >>",
                bbox[0], bbox[1], bbox[2], bbox[3], ascent_descent.0, ascent_descent.1, base + 2
            )
            .into_bytes(),
        ),
        (
            base + 2,
            super::hard_cases::stream_obj(&format!("/Length1 {}", program.len()), &program, true),
        ),
    ]
}

/// A glyph of [`outline_truetype`]: its advance, the rectangle of its ink (`x0, y0, x1, y1` in
/// thousandths of an em, from the glyph origin), and the box its glyph header gives, which is the
/// ink unless a test makes it lie.
#[derive(Clone, Copy)]
pub struct Glyph {
    pub advance: u16,
    pub ink: Option<[i16; 4]>,
    pub header: Option<[i16; 4]>,
}

impl Glyph {
    /// A letter: ink from 0.05 to 0.55 em across and from the baseline to 0.7 em, 0.6 em wide.
    pub const LETTER: Glyph = Glyph {
        advance: 600,
        ink: Some([50, 0, 550, 700]),
        header: None,
    };
    /// A glyph that draws nothing.
    pub const BLANK: Glyph = Glyph {
        advance: 600,
        ink: None,
        header: None,
    };
}

/// A TrueType program whose glyphs draw: each glyph with ink is one filled rectangle. It has the
/// tables a renderer needs (`cmap` with a Macintosh byte table that maps a code to the glyph of the
/// same number, `glyf`, `head`, `hhea`, `hmtx`, `loca`, `maxp`). `head_box` is the box of the font
/// (the union of the glyph headers when `None`). Units per em 1000.
pub fn outline_truetype(glyphs: &[Glyph], head_box: Option<[i16; 4]>) -> Bytes {
    let ng = glyphs.len() as u16;
    let mut glyf: Bytes = Vec::new();
    let mut loca: Bytes = Vec::new();
    let mut union: Option<[i16; 4]> = None;
    let mut lsb: Vec<i16> = Vec::new();
    for g in glyphs {
        loca.extend(((glyf.len() / 2) as u16).to_be_bytes());
        let Some([x0, y0, x1, y1]) = g.ink else {
            lsb.push(0);
            continue;
        };
        let h = g.header.unwrap_or([x0, y0, x1, y1]);
        union = Some(match union {
            None => h,
            Some(u) => [
                u[0].min(h[0]),
                u[1].min(h[1]),
                u[2].max(h[2]),
                u[3].max(h[3]),
            ],
        });
        lsb.push(h[0]);
        glyf.extend(1i16.to_be_bytes());
        for v in h {
            glyf.extend(v.to_be_bytes());
        }
        // One contour of four points, clockwise, no instructions, every point on the curve and
        // every coordinate a 16-bit delta.
        glyf.extend(3u16.to_be_bytes());
        glyf.extend(0u16.to_be_bytes());
        glyf.extend([1u8; 4]);
        let pts = [(x0, y0), (x0, y1), (x1, y1), (x1, y0)];
        let (mut px, mut py) = (0i16, 0i16);
        let mut xs = Vec::new();
        let mut ys = Vec::new();
        for (x, y) in pts {
            xs.extend((x - px).to_be_bytes());
            ys.extend((y - py).to_be_bytes());
            (px, py) = (x, y);
        }
        glyf.extend(xs);
        glyf.extend(ys);
    }
    loca.extend(((glyf.len() / 2) as u16).to_be_bytes());
    let bbox = head_box.or(union).unwrap_or([0, 0, 1000, 1000]);
    let mut head = vec![0u8; 54];
    head[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    head[12..16].copy_from_slice(&0x5F0F_3CF5u32.to_be_bytes());
    head[18..20].copy_from_slice(&1000u16.to_be_bytes());
    for (i, v) in bbox.iter().enumerate() {
        head[36 + 2 * i..38 + 2 * i].copy_from_slice(&v.to_be_bytes());
    }
    let mut hhea = vec![0u8; 36];
    hhea[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    hhea[4..6].copy_from_slice(&900i16.to_be_bytes());
    hhea[6..8].copy_from_slice(&(-200i16).to_be_bytes());
    hhea[34..36].copy_from_slice(&ng.to_be_bytes());
    let mut maxp = vec![0u8; 32];
    maxp[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    maxp[4..6].copy_from_slice(&ng.to_be_bytes());
    maxp[6..8].copy_from_slice(&4u16.to_be_bytes());
    maxp[8..10].copy_from_slice(&1u16.to_be_bytes());
    maxp[14..16].copy_from_slice(&2u16.to_be_bytes());
    let hmtx: Bytes = glyphs
        .iter()
        .zip(&lsb)
        .flat_map(|(g, l)| [g.advance.to_be_bytes(), l.to_be_bytes()].concat())
        .collect();
    let mut cmap = Vec::new();
    cmap.extend(0u16.to_be_bytes());
    cmap.extend(1u16.to_be_bytes());
    cmap.extend(1u16.to_be_bytes());
    cmap.extend(0u16.to_be_bytes());
    cmap.extend(12u32.to_be_bytes());
    cmap.extend(0u16.to_be_bytes());
    cmap.extend(262u16.to_be_bytes());
    cmap.extend(0u16.to_be_bytes());
    cmap.extend((0..256u16).map(|c| if c < ng { c as u8 } else { 0 }));
    let tables: [(&[u8; 4], &Bytes); 7] = [
        (b"cmap", &cmap),
        (b"glyf", &glyf),
        (b"head", &head),
        (b"hhea", &hhea),
        (b"hmtx", &hmtx),
        (b"loca", &loca),
        (b"maxp", &maxp),
    ];
    let mut out = vec![0, 1, 0, 0];
    out.extend((tables.len() as u16).to_be_bytes());
    out.extend([0u8; 6]);
    let mut off = 12 + 16 * tables.len();
    for (tag, t) in &tables {
        out.extend(tag.iter());
        out.extend(0u32.to_be_bytes());
        out.extend((off as u32).to_be_bytes());
        out.extend((t.len() as u32).to_be_bytes());
        off += t.len().div_ceil(4) * 4;
    }
    for (_, t) in &tables {
        out.extend(t.iter());
        out.extend(std::iter::repeat_n(0u8, t.len().div_ceil(4) * 4 - t.len()));
    }
    out
}

/// A simple TrueType font whose program draws (see [`outline_truetype`]): the font at `base`, its
/// descriptor at `base + 1`, the program at `base + 2`, a `ToUnicode` map (a code is its ASCII
/// character) at `base + 3`. The font is symbolic with no `/Encoding`, so a code is the glyph of
/// the same number. `widths` are for the codes from `first`.
pub fn outline_simple(base: u32, first: u8, widths: &[u16], program: &[u8]) -> Vec<(u32, Bytes)> {
    let list: String = widths.iter().map(|w| format!("{w} ")).collect();
    vec![
        (
            base,
            format!(
                "<< /Type /Font /Subtype /TrueType /BaseFont /ABCDEF+Ink /FirstChar {first} \
                 /LastChar {} /Widths [{list}] /FontDescriptor {} 0 R /ToUnicode {} 0 R >>",
                usize::from(first) + widths.len() - 1,
                base + 1,
                base + 3
            )
            .into_bytes(),
        ),
        (
            base + 1,
            format!(
                "<< /Type /FontDescriptor /FontName /ABCDEF+Ink /Flags 4 /FontBBox [0 -200 1000 900] \
                 /ItalicAngle 0 /Ascent 900 /Descent -200 /CapHeight 700 /StemV 80 /FontFile2 {} 0 R >>",
                base + 2
            )
            .into_bytes(),
        ),
        (
            base + 2,
            super::hard_cases::stream_obj(&format!("/Length1 {}", program.len()), program, true),
        ),
        (
            base + 3,
            super::hard_cases::stream_obj(
                "",
                &cmap_one_byte("1 beginbfrange
<20> <7E> <0020>
endbfrange
"),
                true,
            ),
        ),
    ]
}
