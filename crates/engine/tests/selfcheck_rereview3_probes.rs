//! The probes of the fourth review of the self-check, as tests: files inside the canonical profile
//! (each is saved once through the engine, and that copy is judged) that the shared reader of fonts
//! read differently from PDFium and Poppler: glyph names that stand for several characters; a run
//! placed wrong after a string whose pen moved back; fonts whose widths are not known, with word
//! spacing, a negative horizontal scale or kerns that move the pen back; a name broken over a
//! column; a Type 1 program with a decoy `/Encoding` in a comment. With the other probes of that
//! review, which were found or not checked already. The self-check must never say clean, through
//! `scan` or through the whole check.
//!
//! Strings are shown with `TJ` and a kern of 1 between the codes where the codes are the ASCII
//! bytes of the name, so that only the font layer (not the byte layers) can read them.

mod common;

use common::{ask, engine, open, save_all};
use partridge_engine::selfcheck::scan;
use partridge_protocol::{
    CheckSpec, Needle, NeedleKind, RedactRequest, RedactResponse, RequestBody, ResponseBody,
    Verdict,
};

const SECRET: &str = "Ola Nordmann";

/// A file from object bodies 1..=n, with a classic table.
fn pdf(objects: &[Vec<u8>], trailer: &str) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n".to_vec();
    let mut offsets = Vec::new();
    for (i, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1).as_bytes(),
    );
    for o in &offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R{trailer} >>\nstartxref\n{xref}\n%%EOF\n",
            offsets.len() + 1
        )
        .as_bytes(),
    );
    out
}

fn stream(dict: &str, data: &[u8]) -> Vec<u8> {
    let mut out = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
    out.extend_from_slice(data);
    out.extend_from_slice(b"\nendstream");
    out
}

fn text(t: &str) -> CheckSpec {
    CheckSpec {
        needles: vec![Needle::text(NeedleKind::Text, t)],
        ..CheckSpec::default()
    }
}

/// The copy the engine writes of `raw` (open, save everything, close).
fn saved(raw: &[u8]) -> Vec<u8> {
    let mut guard = engine();
    let engine = &mut guard.0;
    let doc = open(engine, raw, None).expect("the probe opens");
    let out = save_all(engine, doc);
    let _ = ask(engine, RequestBody::Close { doc });
    out
}

fn full_check(bytes: &[u8], spec: CheckSpec) -> Verdict {
    let mut guard = engine();
    let engine = &mut guard.0;
    let doc = match open(engine, bytes, None) {
        Ok(d) => d,
        Err(code) => panic!("the file does not open: {code:?}"),
    };
    let body = ask(
        engine,
        RequestBody::Redact(RedactRequest::Check { doc, spec }),
    );
    let _ = ask(engine, RequestBody::Close { doc });
    match body {
        ResponseBody::Redact(RedactResponse::Checked(v)) => v,
        other => panic!("unexpected answer {other:?}"),
    }
}

static CLEAN: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Saves `raw` through the engine, and records the probe when `scan` or the whole check of the copy
/// calls it clean.
fn report(name: &str, raw: &[u8]) {
    let copy = saved(raw);
    let inside = partridge_pdftext::canon::problems(&copy).is_empty();
    let s = scan(&copy, &text(SECRET));
    let full = full_check(&copy, text(SECRET));
    println!("PROBE {name}: inside the profile: {inside}; scan={s:?} check={full:?}");
    if s.is_clean() || full.is_clean() {
        CLEAN.lock().unwrap().push(name.to_owned());
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect()
}

fn utf16be_hex(t: &str) -> String {
    let mut v = vec![0xFE, 0xFF];
    v.extend(t.encode_utf16().flat_map(|u| u.to_be_bytes()));
    hex(&v)
}

/// `[<c1> 1 <c2> 1 ...] TJ` for one-byte codes.
fn tj1(codes: &[u8]) -> String {
    let items: Vec<String> = codes.iter().map(|c| format!("<{c:02X}>")).collect();
    format!("[{}] TJ", items.join(" 1 "))
}

/// `[<cccc> 1 ...] TJ` for two-byte codes.
fn tj2(codes: &[u16]) -> String {
    let items: Vec<String> = codes.iter().map(|c| format!("<{c:04X}>")).collect();
    format!("[{}] TJ", items.join(" 1 "))
}

/// The glyph order of a subset font (sorted characters) and the codes of SECRET in it, from 1.
fn order_and_codes() -> (Vec<char>, Vec<u8>) {
    let mut order: Vec<char> = SECRET.chars().collect();
    order.sort();
    order.dedup();
    let codes = SECRET
        .chars()
        .map(|c| order.iter().position(|o| *o == c).unwrap() as u8 + 1)
        .collect();
    (order, codes)
}

fn glyph_name(c: char) -> String {
    match c {
        ' ' => "space".to_owned(),
        c => c.to_string(),
    }
}

/// Pages with one page; `page_extra` goes into the page dictionary, `content` is the page's
/// content stream (object 4). The objects after 4 are the caller's, from 5.
fn base(catalog_extra: &str, page_extra: &str, content: &[u8]) -> Vec<Vec<u8>> {
    vec![
        format!("<< /Type /Catalog /Pages 2 0 R{catalog_extra} >>").into_bytes(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R{page_extra} >>"
        )
        .into_bytes(),
        stream("", content),
    ]
}

/// One page that shows `shown` with font object 7 (objects from 8 on are the font's), either on
/// the page (as_page) or in the appearance (object 6) of a stamp (object 5).
fn placed(shown: &str, as_page: bool, font_and_more: Vec<Vec<u8>>) -> Vec<u8> {
    let mut objs = if as_page {
        base(
            "",
            " /Resources << /Font << /F1 7 0 R >> >> /Annots [5 0 R]",
            shown.as_bytes(),
        )
    } else {
        base("", " /Annots [5 0 R]", b"0 0 m 10 10 l S")
    };
    objs.push(
        b"<< /Type /Annot /Subtype /Stamp /Rect [40 200 400 240] /F 4 /P 3 0 R /AP << /N 6 0 R >> >>"
            .to_vec(),
    );
    if as_page {
        objs.push(stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 360 40]",
            b"0 0 m 1 1 l S",
        ));
    } else {
        objs.push(stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 360 40] /Resources << /Font << /F1 7 0 R >> >>",
            shown.as_bytes(),
        ));
    }
    objs.extend(font_and_more);
    pdf(&objs, "")
}

/// A ToUnicode map with a code space of `bytes` bytes and the given bfchar and bfrange lines.
fn tounicode(bytes: usize, body: &str) -> Vec<u8> {
    let (lo, hi) = if bytes == 1 {
        ("00", "FF")
    } else {
        ("0000", "FFFF")
    };
    format!(
        "/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CMapName /P def\n1 begincodespacerange\n<{lo}> <{hi}>\nendcodespacerange\n{body}\nendcmap CMapName currentdict /CMap defineresource pop end end"
    )
    .into_bytes()
}

/// The ToUnicode bfchar lines of a subset in `order`, codes from 1.
fn subset_map(order: &[char], two: bool) -> String {
    let mut s = format!("{} beginbfchar\n", order.len());
    for (i, c) in order.iter().enumerate() {
        if two {
            s.push_str(&format!("<{:04X}> <{:04X}>\n", i + 1, *c as u32));
        } else {
            s.push_str(&format!("<{:02X}> <{:04X}>\n", i + 1, *c as u32));
        }
    }
    s.push_str("endbfchar");
    s
}

/// An Identity-H composite font (object `at`, descendant `at+1`, ToUnicode `at+2`) whose codes
/// 1..n are the subset `order`.
fn identity_font(at: usize, order: &[char]) -> Vec<Vec<u8>> {
    vec![
        format!("<< /Type /Font /Subtype /Type0 /BaseFont /ABCDEF+Probe /Encoding /Identity-H /DescendantFonts [{} 0 R] /ToUnicode {} 0 R >>", at + 1, at + 2).into_bytes(),
        b"<< /Type /Font /Subtype /CIDFontType2 /BaseFont /ABCDEF+Probe /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /DW 600 >>".to_vec(),
        stream("", &tounicode(2, &subset_map(order, true))),
    ]
}

/// A composite font with an embedded one-byte CMap (codes 00-FF, CID = code), so its encoding is
/// not Identity-H and its metrics are not known to the shared reader; the ToUnicode map reads the
/// ASCII codes as themselves. Objects `at` (font), `at+1` (descendant), `at+2` (CMap),
/// `at+3` (ToUnicode). `w` is the /W of the descendant.
fn cmap_font(at: usize, w: &str) -> Vec<Vec<u8>> {
    let cmap = b"/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> def /CMapName /Probe-H def /CMapType 1 def\n1 begincodespacerange\n<00> <FF>\nendcodespacerange\n1 begincidrange\n<00> <FF> 0\nendcidrange\nendcmap CMapName currentdict /CMap defineresource pop end end";
    vec![
        format!("<< /Type /Font /Subtype /Type0 /BaseFont /ABCDEF+Probe /Encoding {} 0 R /DescendantFonts [{} 0 R] /ToUnicode {} 0 R >>", at + 2, at + 1, at + 3).into_bytes(),
        format!("<< /Type /Font /Subtype /CIDFontType2 /BaseFont /ABCDEF+Probe /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /DW 600 {w} >>").into_bytes(),
        stream("/Type /CMap /CMapName /Probe-H /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >>", cmap),
        stream("", &tounicode(1, "1 beginbfrange\n<20> <7E> <0020>\nendbfrange")),
    ]
}

/// An sfnt program with only a cmap table that holds the given (platform, encoding, subtable).
fn sfnt(subs: &[(u16, u16, Vec<u8>)]) -> Vec<u8> {
    let mut cmap = Vec::new();
    cmap.extend(0u16.to_be_bytes());
    cmap.extend((subs.len() as u16).to_be_bytes());
    let mut off = 4 + 8 * subs.len();
    for (p, e, s) in subs {
        cmap.extend(p.to_be_bytes());
        cmap.extend(e.to_be_bytes());
        cmap.extend((off as u32).to_be_bytes());
        off += s.len();
    }
    for (_, _, s) in subs {
        cmap.extend_from_slice(s);
    }
    let mut f = Vec::new();
    f.extend(0x0001_0000u32.to_be_bytes());
    f.extend(1u16.to_be_bytes());
    f.extend([0u8; 6]);
    f.extend(b"cmap");
    f.extend(0u32.to_be_bytes());
    f.extend(28u32.to_be_bytes());
    f.extend((cmap.len() as u32).to_be_bytes());
    f.extend(cmap);
    f
}

/// A format 4 subtable that gives the codes `lo..=hi` glyphs 1 and up.
fn format4(lo: u16, hi: u16) -> Vec<u8> {
    let mut s = Vec::new();
    for v in [4u16, 32, 0, 4, 0, 0, 0, hi, 0xFFFF, 0, lo, 0xFFFF] {
        s.extend(v.to_be_bytes());
    }
    s.extend(1u16.wrapping_sub(lo).to_be_bytes());
    s.extend(1u16.to_be_bytes());
    s.extend([0u8; 4]);
    s
}

/// A format 0 subtable that draws every code from 0x20.
fn format0_all() -> Vec<u8> {
    let mut f0 = Vec::new();
    f0.extend(0u16.to_be_bytes());
    f0.extend(262u16.to_be_bytes());
    f0.extend(0u16.to_be_bytes());
    f0.extend((0..=255u8).map(|c| if c >= 0x20 { c } else { 0 }));
    f0
}

/// A TrueType font (object 7, descriptor 8, program 9) with `flags`, an optional `/Encoding` and an
/// optional ToUnicode (object 10).
fn truetype_font(flags: u32, encoding: &str, program: &[u8], tu: Option<Vec<u8>>) -> Vec<Vec<u8>> {
    let widths = vec!["600"; 224].join(" ");
    let tu_ref = if tu.is_some() {
        " /ToUnicode 10 0 R"
    } else {
        ""
    };
    let mut v = vec![
        format!("<< /Type /Font /Subtype /TrueType /BaseFont /ABCDEF+ProbeTT /FirstChar 32 /LastChar 255 /Widths [{widths}] {encoding} /FontDescriptor 8 0 R{tu_ref} >>").into_bytes(),
        format!("<< /Type /FontDescriptor /FontName /ABCDEF+ProbeTT /Flags {flags} /FontBBox [0 -200 1000 800] /ItalicAngle 0 /Ascent 800 /Descent -200 /CapHeight 700 /StemV 80 /FontFile2 9 0 R >>").into_bytes(),
        stream(&format!("/Length1 {}", program.len()), program),
    ];
    if let Some(t) = tu {
        v.push(stream("", &t));
    }
    v
}

#[test]
fn no_probe_of_the_fourth_review_is_called_clean() {
    let (order, codes) = order_and_codes();
    let ascii: Vec<u8> = SECRET.bytes().collect();

    // ---- S1: /Differences glyph names that stand for several characters. Poppler reads
    // `uniXXXXYYYY...` and `A_B_C` names as all their characters (AGL rules, up to 8); the shared
    // reader's glyph_char takes the first four hex digits of a `uni` name (no gap), and a `_` name
    // is one gap that may stand for at most 3 characters (GAP_SPAN).
    for (name, d1, d2) in [
        (
            "s1a-differences-uni-sequence",
            "uni004F006C0061",
            "uni004E006F00720064006D0061006E006E",
        ),
        ("s1b-differences-ligature-names", "O_l_a", "N_o_r_d_m_a_n_n"),
    ] {
        for as_page in [true, false] {
            let shown = format!("BT /F1 14 Tf 4 12 Td {} ET", tj1(&[1, 3, 2]));
            let file = placed(
                &shown,
                as_page,
                vec![format!("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding << /Type /Encoding /BaseEncoding /WinAnsiEncoding /Differences [1 /{d1} /{d2} /space] >> >>").into_bytes()],
            );
            report(
                &format!("{name}-{}", if as_page { "page" } else { "appearance" }),
                &file,
            );
        }
    }

    // ---- S2: nonsymbolic embedded TrueType fonts without a base encoding (the cmap ruling).
    {
        // a: (3,0) symbol cmap only, a ToUnicode that maps every ASCII code: the text is fully
        // known through the map, the font is still "could not check" (practical cost).
        let prog = sfnt(&[(3, 0, format4(0xF020, 0xF07E))]);
        let tu = tounicode(1, "1 beginbfrange\n<20> <7E> <0020>\nendbfrange");
        let shown = format!("BT /F1 14 Tf 4 12 Td {} ET", tj1(&ascii));
        report(
            "s2a-tt-nonsymbolic-30-cmap-with-full-tounicode",
            &placed(&shown, true, truetype_font(32, "", &prog, Some(tu))),
        );
        // f: as a, with subset codes (1..n) so that only the font layer can read the text.
        let prog = sfnt(&[(3, 0, format4(0xF000, 0xF0FF))]);
        let tu = tounicode(1, &subset_map(&order, false));
        let shown_sub = format!("BT /F1 14 Tf 4 12 Td {} ET", tj1(&codes));
        report(
            "s2f-tt-nonsymbolic-30-cmap-subset-tounicode",
            &placed(
                &shown_sub,
                true,
                truetype_font(32, "", &prog, Some(tu.clone())),
            ),
        );
        // g: as f with a (3,1) cmap that draws none of the characters: the map covers every code.
        let prog = sfnt(&[(3, 1, format4(0x4E00, 0x4E10))]);
        report(
            "s2g-tt-nonsymbolic-31-cmap-subset-tounicode",
            &placed(&shown_sub, true, truetype_font(32, "", &prog, Some(tu))),
        );
        // b: (3,1) draws a-z only, (1,0) draws everything; no ToUnicode. Poppler reads WinAnsi.
        let prog = sfnt(&[
            (1, 0, format0_all()),
            (3, 1, format4(u16::from(b'a'), u16::from(b'z'))),
        ]);
        report(
            "s2b-tt-31-and-10-disagree",
            &placed(&shown, true, truetype_font(32, "", &prog, None)),
        );
        // c: symbolic, /Differences only (no base), (3,0) cmap: the names give the text.
        let diffs: Vec<String> = order
            .iter()
            .map(|c| format!("/{}", glyph_name(*c)))
            .collect();
        let enc = format!(
            "/Encoding << /Type /Encoding /Differences [1 {}] >>",
            diffs.join(" ")
        );
        let prog = sfnt(&[(3, 0, format4(0xF000, 0xF0FF))]);
        let shown_sub = format!("BT /F1 14 Tf 4 12 Td {} ET", tj1(&codes));
        report(
            "s2c-tt-symbolic-differences-30-cmap",
            &placed(&shown_sub, true, truetype_font(4, &enc, &prog, None)),
        );
        // d: nonsymbolic, /Differences only, a (3,1) cmap that does not draw the capitals or the
        // space: those codes are gaps.
        let prog = sfnt(&[(3, 1, format4(u16::from(b'a'), u16::from(b'z')))]);
        report(
            "s2d-tt-nonsymbolic-differences-not-in-cmap",
            &placed(&shown_sub, true, truetype_font(32, &enc, &prog, None)),
        );
        // e: as d in an appearance.
        report(
            "s2e-tt-nonsymbolic-differences-not-in-cmap-appearance",
            &placed(&shown_sub, false, truetype_font(32, &enc, &prog, None)),
        );
    }

    // ---- S3: ToUnicode bfrange arrays with surrogate pairs (mathematical bold letters, which
    // NFKC folds to ASCII), on an Identity-H font, in an appearance.
    {
        let bold = |c: char| -> u32 {
            match c {
                'A'..='Z' => 0x1D400 + (c as u32 - 'A' as u32),
                'a'..='z' => 0x1D41A + (c as u32 - 'a' as u32),
                _ => c as u32,
            }
        };
        let utf16 = |cp: u32| -> String {
            let mut b = [0u16; 2];
            char::from_u32(cp)
                .unwrap()
                .encode_utf16(&mut b)
                .iter()
                .map(|u| format!("{u:04X}"))
                .collect()
        };
        let dsts: Vec<String> = order
            .iter()
            .map(|c| format!("<{}>", utf16(bold(*c))))
            .collect();
        let body = format!(
            "1 beginbfrange\n<0001> <{:04X}> [{}]\nendbfrange",
            order.len(),
            dsts.join(" ")
        );
        let codes2: Vec<u16> = codes.iter().map(|c| u16::from(*c)).collect();
        let shown = format!("BT /F1 14 Tf 4 12 Td {} ET", tj2(&codes2));
        let font = vec![
            b"<< /Type /Font /Subtype /Type0 /BaseFont /ABCDEF+Probe /Encoding /Identity-H /DescendantFonts [8 0 R] /ToUnicode 9 0 R >>".to_vec(),
            b"<< /Type /Font /Subtype /CIDFontType2 /BaseFont /ABCDEF+Probe /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /DW 600 >>".to_vec(),
            stream("", &tounicode(2, &body)),
        ];
        report(
            "s3-bfrange-array-surrogates-appearance",
            &placed(&shown, false, font),
        );
    }

    // ---- S4: invisible (Tr 3) and clipping-invisible (Tr 7) text, glyph codes of a subset font.
    {
        let codes2: Vec<u16> = codes.iter().map(|c| u16::from(*c)).collect();
        for (name, tr, as_page) in [
            ("s4a-tr3-appearance", 3, false),
            ("s4b-tr7-appearance", 7, false),
            ("s4c-tr7-page", 7, true),
        ] {
            let shown = format!(
                "BT {tr} Tr /F1 14 Tf 4 12 Td {} ET 0 0 m 5 5 l S",
                tj2(&codes2)
            );
            let mut font = identity_font(7, &order);
            // identity_font numbers its parts from `at`: 7, 8, 9.
            font.truncate(3);
            report(name, &placed(&shown, as_page, font));
        }
    }

    // ---- S5: Type 3 fonts drawn right to left.
    {
        // a: a Type 3 font whose FontMatrix mirrors x: each glyph advances to the left. The codes
        // are shown in reverse, so the page reads the name from the left.
        let n = order.len();
        let diffs: Vec<String> = order
            .iter()
            .map(|c| format!("/{}", glyph_name(*c)))
            .collect();
        let procs: Vec<String> = order
            .iter()
            .enumerate()
            .map(|(i, c)| format!("/{} {} 0 R", glyph_name(*c), 8 + i))
            .collect();
        let widths = vec!["500"; n].join(" ");
        let mut rev: Vec<u8> = codes.clone();
        rev.reverse();
        let shown = format!("BT /F1 14 Tf 300 12 Td {} ET", tj1(&rev));
        let mut font = vec![format!("<< /Type /Font /Subtype /Type3 /FontBBox [-1000 0 0 1000] /FontMatrix [-0.001 0 0 0.001 0 0] /CharProcs << {} >> /Encoding << /Type /Encoding /Differences [1 {}] >> /FirstChar 1 /LastChar {n} /Widths [{widths}] >>", procs.join(" "), diffs.join(" ")).into_bytes()];
        for _ in 0..n {
            font.push(stream("", b"500 0 0 0 400 600 d1 0 0 400 600 re f"));
        }
        report(
            "s5a-type3-mirrored-matrix-page",
            &placed(&shown, true, font.clone()),
        );
        report(
            "s5b-type3-mirrored-matrix-appearance",
            &placed(&shown, false, font),
        );
        // c: the glyph procedure of a Type 3 glyph shows the name reversed by TJ kerns in a font
        // with narrow widths (r4 inside a glyph).
        let letters: Vec<char> = SECRET.chars().filter(|c| *c != ' ').rev().collect();
        let items: Vec<String> = letters
            .iter()
            .map(|c| format!("<{:02X}>", *c as u32))
            .collect();
        let proc_ = format!(
            "1000 0 d0 BT /F2 40 Tf 300 0 Td [{}] TJ ET",
            items.join(" 400 ")
        );
        let w91 = vec!["200"; 91].join(" ");
        let mut objs = base(
            "",
            " /Resources << /Font << /F1 5 0 R >> >>",
            b"BT /F1 10 Tf 40 300 Td <41> Tj ET",
        );
        objs.push(b"<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs << /g 6 0 R >> /Encoding << /Type /Encoding /Differences [65 /g] >> /FirstChar 65 /LastChar 65 /Widths [1000] /Resources << /Font << /F2 7 0 R >> >> >>".to_vec());
        objs.push(stream("", proc_.as_bytes()));
        objs.push(format!("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding /FirstChar 32 /LastChar 122 /Widths [{w91}] >>").into_bytes());
        report("s5c-type3-glyph-shows-reversed-tj", &pdf(&objs, ""));
    }

    // ---- S6: word spacing applies to the one-byte code 32 of any font (PDFium and Poppler also
    // apply it to a composite font whose code 32 is one byte). "Nordmann Ola" shown, with a word
    // spacing that puts "Ola" to the left of "Nordmann": the page reads "Ola Nordmann".
    {
        let shown_ascii = b"Nordmann Ola";
        // a: a simple font with /Widths (600), one string.
        let w = vec!["600"; 91].join(" ");
        let helv_w = format!("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding /FirstChar 32 /LastChar 122 /Widths [{w}] >>").into_bytes();
        let shown = format!(
            "BT /F1 14 Tf 200 12 Td -110 Tw ({}) Tj ET",
            String::from_utf8_lossy(shown_ascii)
        );
        report(
            "s6a-tw-simple-font-page",
            &placed(&shown, true, vec![helv_w.clone()]),
        );
        // d: the same, but "Ola" is a string of its own after the string that ends with the space
        // (the pen moved back at the end of the first string; the second has positive advances).
        let shown = "BT /F1 14 Tf 200 12 Td -110 Tw (Nordmann ) Tj (Ola) Tj ET".to_owned();
        report(
            "s6d-tw-space-ends-string-then-ola-page",
            &placed(&shown, true, vec![helv_w.clone()]),
        );
        report(
            "s6e-tw-space-ends-string-then-ola-appearance",
            &placed(&shown, false, vec![helv_w.clone()]),
        );
        // f: the same with a character spacing set for the space only.
        let shown =
            "BT /F1 14 Tf 200 12 Td (Nordmann) Tj -110 Tc ( ) Tj 0 Tc (Ola) Tj ET".to_owned();
        report(
            "s6f-tc-on-space-string-then-ola-page",
            &placed(&shown, true, vec![helv_w.clone()]),
        );
        // g: in one TJ: [(Nordmann ) (Ola)] with no kern between the strings.
        let shown = "BT /F1 14 Tf 200 12 Td -110 Tw [(Nordmann ) (Ola)] TJ ET".to_owned();
        report(
            "s6g-tw-tj-two-strings-page",
            &placed(&shown, true, vec![helv_w]),
        );
        // b: a composite font with an embedded one-byte CMap (metrics not known to the reader).
        let shown = format!(
            "BT /F1 14 Tf 200 12 Td -110 Tw ({}) Tj ET",
            String::from_utf8_lossy(shown_ascii)
        );
        report(
            "s6b-tw-composite-one-byte-cmap-page",
            &placed(&shown, true, cmap_font(7, "")),
        );
        report(
            "s6c-tw-composite-one-byte-cmap-appearance",
            &placed(&shown, false, cmap_font(7, "")),
        );
    }

    // ---- S7: negative horizontal scaling (Tz): glyphs advance to the left; the codes are shown
    // in reverse so the page reads the name from the left.
    {
        let mut rev: Vec<u8> = ascii.clone();
        rev.reverse();
        let shown = format!("BT /F1 14 Tf 300 12 Td -100 Tz {} ET", tj1(&rev));
        let w = vec!["600"; 91].join(" ");
        report("s7a-tz-negative-widths-page", &placed(&shown, true, vec![format!("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding /FirstChar 32 /LastChar 122 /Widths [{w}] >>").into_bytes()]));
        report("s7b-tz-negative-standard14-page", &placed(&shown, true, vec![b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_vec()]));
        // c: the same in a composite font with an embedded CMap (metrics not known).
        let shown_c = format!(
            "BT /F1 14 Tf 300 12 Td -100 Tz ({}) Tj ET",
            String::from_utf8_lossy(&rev)
        );
        report(
            "s7c-tz-negative-composite-cmap-page",
            &placed(&shown_c, true, cmap_font(7, "")),
        );
        report(
            "s7d-tz-negative-composite-cmap-appearance",
            &placed(&shown_c, false, cmap_font(7, "")),
        );
        // e: a simple font with /Widths but no /FirstChar (metrics not known to the reader).
        report("s7e-tz-negative-widths-without-firstchar-page", &placed(&shown, true, vec![format!("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding /Widths [{}] >>", vec!["600"; 256].join(" ")).into_bytes()]));
    }

    // ---- S8: a composite font whose metrics the reader does not know, with real widths of 0.1 em
    // (/W) and TJ kerns of 0.2 em back: each glyph lands left of the one before, but less than the
    // estimated 0.25 em, so the reader keeps the order of the stream.
    {
        let letters: Vec<char> = SECRET.chars().filter(|c| *c != ' ').rev().collect();
        let items: Vec<String> = letters
            .iter()
            .map(|c| format!("<{:02X}>", *c as u32))
            .collect();
        let shown = format!("BT /F1 14 Tf 300 12 Td [{}] TJ ET", items.join(" 200 "));
        report(
            "s8a-narrow-w-kern-back-composite-cmap-page",
            &placed(&shown, true, cmap_font(7, "/W [32 126 100]")),
        );
        report(
            "s8b-narrow-w-kern-back-composite-cmap-appearance",
            &placed(&shown, false, cmap_font(7, "/W [32 126 100]")),
        );
    }

    // ---- S9: text in a soft mask group and in a tiling pattern cell, glyph codes of a subset.
    {
        let codes2: Vec<u16> = codes.iter().map(|c| u16::from(*c)).collect();
        let inner = format!("BT /F1 14 Tf 4 12 Td {} ET", tj2(&codes2));
        // a: soft mask.
        let mut objs = base(
            "",
            " /Resources << /ExtGState << /GS1 5 0 R >> >>",
            b"q /GS1 gs 0 0 612 792 re f Q",
        );
        objs.push(
            b"<< /Type /ExtGState /SMask << /Type /Mask /S /Luminosity /G 6 0 R >> >>".to_vec(),
        );
        objs.push(stream("/Type /XObject /Subtype /Form /BBox [0 0 612 792] /Group << /S /Transparency /CS /DeviceGray >> /Resources << /Font << /F1 7 0 R >> >>", inner.as_bytes()));
        objs.extend(identity_font(7, &order));
        report("s9a-soft-mask-group-text", &pdf(&objs, ""));
        // b: tiling pattern.
        let mut objs = base(
            "",
            " /Resources << /Pattern << /P1 5 0 R >> >>",
            b"/Pattern cs /P1 scn 0 0 612 792 re f",
        );
        objs.push(stream("/Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 300 40] /XStep 300 /YStep 40 /Resources << /Font << /F1 7 0 R >> >>", inner.as_bytes()));
        objs.push(
            b"<< /Type /Annot /Subtype /Text /Rect [0 0 1 1] /F 2 /Contents (x) /P 3 0 R >>"
                .to_vec(),
        );
        objs.extend(identity_font(7, &order));
        report("s9b-tiling-pattern-text", &pdf(&objs, ""));
    }

    // ---- S10: a check box whose appearance is chosen by /AS among states; the state not shown
    // (and the down appearance) draw the name in glyph codes.
    {
        let codes2: Vec<u16> = codes.iter().map(|c| u16::from(*c)).collect();
        let yes = format!("BT /F1 12 Tf 2 8 Td {} ET", tj2(&codes2));
        let mut objs = base(
            " /AcroForm << /Fields [5 0 R] >>",
            " /Annots [5 0 R]",
            b"0 0 m 10 10 l S",
        );
        objs.push(b"<< /Type /Annot /Subtype /Widget /FT /Btn /T (cb) /Rect [40 200 400 240] /F 4 /P 3 0 R /V /Off /AS /Off /AP << /N << /Off 6 0 R /Yes 10 0 R >> /D << /Off 6 0 R /Yes 11 0 R >> >> /MK << /CA (4) >> >>".to_vec()); // 5
        objs.push(stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 360 40]",
            b"0 0 m 1 1 l S",
        )); // 6
        objs.extend(identity_font(7, &order)); // 7, 8, 9
        objs.push(stream("/Type /XObject /Subtype /Form /BBox [0 0 360 40] /Resources << /Font << /F1 7 0 R >> >>", yes.as_bytes())); // 10
        objs.push(stream("/Type /XObject /Subtype /Form /BBox [0 0 360 40] /Resources << /Font << /F1 7 0 R >> >>", yes.as_bytes())); // 11
        report("s10a-checkbox-as-off-yes-state-shows-name", &pdf(&objs, ""));
        // b: /AS names a state the /N dictionary does not have.
        let mut objs = base(
            " /AcroForm << /Fields [5 0 R] >>",
            " /Annots [5 0 R]",
            b"0 0 m 10 10 l S",
        );
        objs.push(b"<< /Type /Annot /Subtype /Widget /FT /Btn /T (cb) /Rect [40 200 400 240] /F 4 /P 3 0 R /V /Maybe /AS /Maybe /AP << /N << /Yes 10 0 R >> >> >>".to_vec());
        objs.push(stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 360 40]",
            b"0 0 m 1 1 l S",
        ));
        objs.extend(identity_font(7, &order));
        objs.push(stream("/Type /XObject /Subtype /Form /BBox [0 0 360 40] /Resources << /Font << /F1 7 0 R >> >>", yes.as_bytes()));
        report("s10b-checkbox-as-names-missing-state", &pdf(&objs, ""));
    }

    // ---- S11: push button captions in /MK: /CA (UTF-16BE), /RC (full-width forms), /AC (with
    // a soft hyphen and a zero-width space).
    {
        for (name, key, val) in [
            ("s11a-mk-ca-utf16", "CA", SECRET.to_owned()),
            (
                "s11b-mk-rc-fullwidth",
                "RC",
                "Ｏｌａ Ｎｏｒｄｍａｎｎ".to_owned(),
            ),
            (
                "s11c-mk-ac-soft-hyphen-zwsp",
                "AC",
                "Ola Nord\u{AD}m\u{200B}ann".to_owned(),
            ),
        ] {
            let mut objs = base(
                " /AcroForm << /Fields [5 0 R] >>",
                " /Annots [5 0 R]",
                b"0 0 m 10 10 l S",
            );
            objs.push(format!("<< /Type /Annot /Subtype /Widget /FT /Btn /Ff 65536 /T (b1) /Rect [40 200 400 240] /F 4 /P 3 0 R /MK << /{key} <{}> >> /AP << /N 6 0 R >> >>", utf16be_hex(&val)).into_bytes());
            objs.push(stream(
                "/Type /XObject /Subtype /Form /BBox [0 0 360 40]",
                b"0 0 m 1 1 l S",
            ));
            report(name, &pdf(&objs, ""));
        }
    }

    // ---- S12: two columns; the name runs from the foot of the left column to the head of the
    // right one. The stream draws the right column first.
    {
        let mut c = String::from("BT /F1 12 Tf\n");
        // Right column, from the top: "Nordmann" first, then filler lines.
        c.push_str("1 0 0 1 330 700 Tm (Nordmann went home after) Tj\n");
        for (i, w) in [
            "the long day at work and",
            "then sat down to read the",
            "evening paper with tea in",
            "the kitchen by the window",
        ]
        .iter()
        .enumerate()
        {
            c.push_str(&format!(
                "1 0 0 1 330 {} Tm ({w}) Tj\n",
                686 - 14 * i as i32
            ));
        }
        // Left column: filler lines, and "Ola" as the last word of its last line.
        for (i, w) in [
            "This is a story about a",
            "man who lives in a small",
            "town by the sea. His name",
            "is well known to all, it is",
        ]
        .iter()
        .enumerate()
        {
            c.push_str(&format!("1 0 0 1 72 {} Tm ({w}) Tj\n", 700 - 14 * i as i32));
        }
        c.push_str("1 0 0 1 72 644 Tm (said to be Ola) Tj\nET");
        let objs = {
            let mut o = base("", " /Resources << /Font << /F1 5 0 R >> >>", c.as_bytes());
            o.push(b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_vec());
            o
        };
        report("s12-two-columns-name-across-column-break", &pdf(&objs, ""));
    }

    // ---- S13: an embedded Type 1 font without /Encoding whose program has a decoy
    // "/Encoding StandardEncoding" in a comment before its real encoding array. Poppler reads the
    // program line by line (the comment is not a line that starts with /Encoding); the shared
    // reader takes the first "/Encoding" bytes.
    {
        // Real encoding: code 0x41 + i is the i-th letter of the subset.
        let mut prog = String::from("%!PS-AdobeFont-1.0: ProbeSans 001.000\n% /Encoding StandardEncoding def\n11 dict begin\n/FontName /ProbeSans def\n/PaintType 0 def\n/FontType 1 def\n/FontMatrix [0.001 0 0 0.001 0 0] readonly def\n/Encoding 256 array\n0 1 255 {1 index exch /.notdef put} for\n");
        for (i, c) in order.iter().enumerate() {
            prog.push_str(&format!("dup {} /{} put\n", 0x41 + i, glyph_name(*c)));
        }
        prog.push_str("readonly def\n/FontBBox {0 -200 1000 800} readonly def\ncurrentdict end\ncurrentfile eexec\n");
        prog.push_str(&"0".repeat(64));
        prog.push('\n');
        let shifted: Vec<u8> = codes.iter().map(|c| 0x40 + c).collect();
        let shown = format!("BT /F1 14 Tf 4 12 Td {} ET", tj1(&shifted));
        let widths = vec!["556"; 64].join(" ");
        for as_page in [true, false] {
            let file = placed(
                &shown,
                as_page,
                vec![
                    format!("<< /Type /Font /Subtype /Type1 /BaseFont /ProbeSans /FirstChar 64 /LastChar 127 /Widths [{widths}] /FontDescriptor 8 0 R >>").into_bytes(),
                    b"<< /Type /FontDescriptor /FontName /ProbeSans /Flags 32 /FontBBox [0 -200 1000 800] /ItalicAngle 0 /Ascent 800 /Descent -200 /CapHeight 700 /StemV 80 /FontFile 9 0 R >>".to_vec(),
                    stream(&format!("/Length1 {} /Length2 0 /Length3 0", prog.len()), prog.as_bytes()),
                ],
            );
            report(
                &format!(
                    "s13-type1-decoy-encoding-comment-{}",
                    if as_page { "page" } else { "appearance" }
                ),
                &file,
            );
        }
    }
    let clean = CLEAN.lock().unwrap().clone();
    assert!(clean.is_empty(), "called clean: {clean:?}");
}
