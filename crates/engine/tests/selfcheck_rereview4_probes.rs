//! The probes of the fifth review of the self-check, as tests: files inside the canonical profile
//! (each is saved once through the engine, and that copy is judged) whose text Poppler reads and
//! the self-check did not: a name over a break in other shapes than one column break (a table row
//! drawn as one `TJ` with a big kern to the next cell, three lines of a narrow cell, a page break, a
//! line drawn by a form the page draws), accents drawn as spacing glyphs over a letter, Arabic drawn
//! in visual order, and a glyph name the shared reader does not know at a column break. With the
//! other probes of that review, which were found or not checked already. The self-check must never
//! say clean, through `scan` or through the whole check.

mod common;

use common::{ask, engine, open, save_all};
use partridge_engine::selfcheck::scan;
use partridge_protocol::{
    CheckSpec, Needle, NeedleKind, RedactRequest, RedactResponse, RequestBody, ResponseBody,
    Verdict,
};

const SECRET: &str = "Ola Nordmann";

/// A file from object bodies 1..=n, with a classic table.
fn pdf(objects: &[Vec<u8>]) -> Vec<u8> {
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
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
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
/// calls `secret` clean. Every probe here is inside the profile once saved.
fn report(name: &str, raw: &[u8], secret: &str) {
    let copy = saved(raw);
    let problems = partridge_pdftext::canon::problems(&copy);
    let s = scan(&copy, &text(secret));
    let full = full_check(&copy, text(secret));
    println!(
        "PROBE {name}: inside the profile: {}; scan={s:?} check={full:?}",
        problems.is_empty()
    );
    if s.is_clean() || full.is_clean() {
        CLEAN.lock().unwrap().push(name.to_owned());
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect()
}

/// Pages with one page; `page_extra` goes into the page dictionary, `content` is the page's
/// content stream (object 4). The objects after 4 are the caller's, from 5.
fn base(page_extra: &str, content: &[u8]) -> Vec<Vec<u8>> {
    vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R{page_extra} >>"
        )
        .into_bytes(),
        stream("", content),
    ]
}

/// One page that shows `shown` with font object 7 (objects from 8 on are the font's), either on
/// the page (`as_page`) or in the appearance (object 6) of a stamp (object 5).
fn placed(shown: &[u8], as_page: bool, font_and_more: Vec<Vec<u8>>) -> Vec<u8> {
    let mut objs = if as_page {
        base(
            " /Resources << /Font << /F1 7 0 R >> >> /Annots [5 0 R]",
            shown,
        )
    } else {
        base(" /Annots [5 0 R]", b"0 0 m 10 10 l S")
    };
    objs.push(
        b"<< /Type /Annot /Subtype /Stamp /Rect [0 0 612 792] /F 4 /P 3 0 R /AP << /N 6 0 R >> >>"
            .to_vec(),
    );
    if as_page {
        objs.push(stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 612 792]",
            b"0 0 m 1 1 l S",
        ));
    } else {
        objs.push(stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 612 792] /Resources << /Font << /F1 7 0 R >> >>",
            shown,
        ));
    }
    objs.extend(font_and_more);
    pdf(&objs)
}

/// Helvetica with WinAnsiEncoding and `/Differences` (object 7).
fn helvetica(differences: &str) -> Vec<Vec<u8>> {
    let enc = if differences.is_empty() {
        "/Encoding /WinAnsiEncoding".to_owned()
    } else {
        format!("/Encoding << /Type /Encoding /BaseEncoding /WinAnsiEncoding /Differences [{differences}] >>")
    };
    vec![format!("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica {enc} >>").into_bytes()]
}

/// A ToUnicode map with a one-byte code space and the given bfchar lines.
fn tounicode1(body: &str) -> Vec<u8> {
    format!(
        "/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CMapName /P def\n1 begincodespacerange\n<00> <FF>\nendcodespacerange\n{body}\nendcmap CMapName currentdict /CMap defineresource pop end end"
    )
    .into_bytes()
}

/// An Identity-H composite font (object `at`, descendant `at+1`, ToUnicode `at+2`) whose codes
/// 1..n are the subset `order`.
fn identity_font(at: usize, order: &[char]) -> Vec<Vec<u8>> {
    let mut s = format!("{} beginbfchar\n", order.len());
    for (i, c) in order.iter().enumerate() {
        s.push_str(&format!("<{:04X}> <{:04X}>\n", i + 1, *c as u32));
    }
    s.push_str("endbfchar");
    let map = format!(
        "/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CMapName /P def\n1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n{s}\nendcmap CMapName currentdict /CMap defineresource pop end end"
    );
    vec![
        format!("<< /Type /Font /Subtype /Type0 /BaseFont /ABCDEF+Probe /Encoding /Identity-H /DescendantFonts [{} 0 R] /ToUnicode {} 0 R >>", at + 1, at + 2).into_bytes(),
        b"<< /Type /Font /Subtype /CIDFontType2 /BaseFont /ABCDEF+Probe /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /DW 600 >>".to_vec(),
        stream("", map.as_bytes()),
    ]
}

#[test]
fn no_probe_of_the_fifth_review_is_called_clean() {
    // ---- q1: a name over a line break in a table cell, where each line of the table is one TJ
    // whose big kern jumps to the next cell.
    let q1 = b"BT /F1 12 Tf 72 700 Td [(Navn: Ola) -16000 (Merknad: sokte om stotte)] TJ 0 -14 Td [(Nordmann) -19800 (til ombygging av huset)] TJ 0 -14 Td [(Hansen) -21000 (i fjor og fikk svar)] TJ ET";
    for as_page in [true, false] {
        let name = if as_page {
            "q1a-table-row-tj-kern-line-break-page"
        } else {
            "q1b-table-row-tj-kern-line-break-appearance"
        };
        report(name, &placed(q1, as_page, helvetica("")), SECRET);
    }
    // The same with three lines.
    report(
        "q1c-table-row-tj-kern-three-lines-page",
        &placed(q1, true, helvetica("")),
        "Ola Nordmann Hansen",
    );

    // ---- q2: a name over three lines of a narrow table cell, the stream drawing the table line
    // by line across both cells (each cell line a run of its own).
    let q2 = b"BT /F1 12 Tf 72 700 Td (Ola) Tj 228 0 Td (Alpha beta gamma) Tj -228 -14 Td (Nordmann) Tj 228 0 Td (delta epsilon) Tj -228 -14 Td (Hansen) Tj 228 0 Td (zeta eta theta) Tj ET";
    for as_page in [true, false] {
        let name = if as_page {
            "q2a-three-line-cell-interleaved-page"
        } else {
            "q2b-three-line-cell-interleaved-appearance"
        };
        report(
            name,
            &placed(q2, as_page, helvetica("")),
            "Ola Nordmann Hansen",
        );
    }

    // ---- q3: accents drawn as spacing glyphs over the letter (U+0060 grave, U+02C6 circumflex),
    // and the controls (U+00B4 acute, precomposed letters).
    let q3a = b"BT /F1 14 Tf 72 700 Td [(Gise) 444.5 (\\140) -111.5 (le Berg)] TJ ET";
    let q3b = b"BT /F1 14 Tf 72 700 Td [(Benoi) 277.5 (\\210) 55.5 (t Dahl)] TJ ET";
    for as_page in [true, false] {
        let sfx = if as_page { "page" } else { "appearance" };
        report(
            &format!("q3a-grave-over-e-{sfx}"),
            &placed(q3a, as_page, helvetica("")),
            "Gisèle Berg",
        );
        report(
            &format!("q3b-circumflex-over-i-{sfx}"),
            &placed(q3b, as_page, helvetica("")),
            "Benoît Dahl",
        );
    }
    report(
        "q3c-control-acute-over-e-page",
        &placed(
            b"BT /F1 14 Tf 72 700 Td [(Rene) 444.5 (\\264) -111.5 (e Dahl)] TJ ET",
            true,
            helvetica(""),
        ),
        "Renée Dahl",
    );
    report(
        "q3d-control-precomposed-egrave-page",
        &placed(
            b"BT /F1 14 Tf 72 700 Td [(G) 1 (i) 1 (s) 1 (\\350) 1 (l) 1 (e) 1 ( ) 1 (B) 1 (e) 1 (r) 1 (g)] TJ ET",
            true,
            helvetica(""),
        ),
        "Gisèle Berg",
    );
    report(
        "q3e-control-precomposed-eacute-page",
        &placed(
            b"BT /F1 14 Tf 72 700 Td [(R) 1 (e) 1 (n) 1 (\\351) 1 (e) 1 ( ) 1 (D) 1 (a) 1 (h) 1 (l)] TJ ET",
            true,
            helvetica(""),
        ),
        "Renée Dahl",
    );

    // ---- q4: a glyph name the shared reader does not know ("ij", U+0133, two letters under NFKC)
    // at the end of a column.
    let q4 = b"BT /F1 12 Tf 1 0 0 1 330 700 Tm (Nordmann went home after) Tj 1 0 0 1 330 686 Tm (the long day at work) Tj 1 0 0 1 72 700 Tm (This is a story about) Tj 1 0 0 1 72 686 Tm (said to be B\\200l) Tj ET";
    report(
        "q4a-ij-glyph-name-at-column-break-page",
        &placed(q4, true, helvetica("128 /ij")),
        "Bijl Nordmann",
    );
    report(
        "q4b-ij-glyph-name-at-column-break-appearance",
        &placed(q4, false, helvetica("128 /ij")),
        "Bijl Nordmann",
    );
    report(
        "q4c-control-ij-one-line",
        &placed(
            b"BT /F1 12 Tf 72 700 Td (said to be B\\200l Nordmann) Tj ET",
            false,
            helvetica("128 /ij"),
        ),
        "Bijl Nordmann",
    );

    // ---- q5d: an appearance that is also a FontFile3 (q5a-c are outside the profile; see the
    // test below).
    let mut order: Vec<char> = SECRET.chars().collect();
    order.sort();
    order.dedup();
    let codes: Vec<u16> = SECRET
        .chars()
        .map(|c| order.iter().position(|o| *o == c).unwrap() as u16 + 1)
        .collect();
    let shown = format!(
        "BT /F1 14 Tf 72 700 Td [{}] TJ ET",
        codes
            .iter()
            .map(|c| format!("<{c:04X}>"))
            .collect::<Vec<_>>()
            .join(" 1 ")
    );
    {
        let mut objs = base(" /Annots [5 0 R]", b"0 0 m 1 1 l S");
        objs.push(
            b"<< /Type /Annot /Subtype /Stamp /Rect [0 0 612 792] /F 4 /P 3 0 R /AP << /N 6 0 R >> >>".to_vec(),
        );
        objs.push(stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 612 792] /Resources << /Font << /F1 7 0 R >> >>",
            shown.as_bytes(),
        ));
        objs.extend(identity_font(7, &order));
        objs.push(
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Y /FontDescriptor 11 0 R >>".to_vec(),
        );
        objs.push(
            b"<< /Type /FontDescriptor /FontName /Y /Flags 32 /FontBBox [0 0 1 1] /ItalicAngle 0 /Ascent 1 /Descent 0 /CapHeight 1 /StemV 1 /FontFile3 6 0 R >>"
                .to_vec(),
        );
        report("q5d-appearance-is-also-fontfile3", &pdf(&objs), SECRET);
    }

    // ---- q6: Arabic drawn in visual order (the last letter first) through a simple font whose
    // ToUnicode map gives the letters, and the control in logical order.
    let arabic = "محمد الأحمد";
    let visual: Vec<char> = arabic.chars().rev().collect();
    let mut ar_order: Vec<char> = arabic.chars().filter(|c| *c != ' ').collect();
    ar_order.sort();
    ar_order.dedup();
    let code = |c: char| -> u8 {
        if c == ' ' {
            0x20
        } else {
            0x41 + ar_order.iter().position(|o| *o == c).unwrap() as u8
        }
    };
    let mut bf = format!("{} beginbfchar\n<20> <0020>\n", ar_order.len() + 1);
    for c in &ar_order {
        bf.push_str(&format!("<{:02X}> <{:04X}>\n", code(*c), *c as u32));
    }
    bf.push_str("endbfchar");
    let ar_codes: Vec<u8> = visual.iter().map(|c| code(*c)).collect();
    let ar_shown = format!("BT /F1 16 Tf 300 700 Td <{}> Tj ET", hex(&ar_codes));
    let ar_font = vec![
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding /ToUnicode 8 0 R >>".to_vec(),
        stream("", &tounicode1(&bf)),
    ];
    report(
        "q6a-arabic-visual-order-page",
        &placed(ar_shown.as_bytes(), true, ar_font.clone()),
        arabic,
    );
    report(
        "q6b-arabic-visual-order-appearance",
        &placed(ar_shown.as_bytes(), false, ar_font.clone()),
        arabic,
    );
    let logical: Vec<u8> = arabic.chars().map(code).collect();
    report(
        "q6c-control-arabic-logical-order-page",
        &placed(
            format!("BT /F1 16 Tf 300 700 Td <{}> Tj ET", hex(&logical)).as_bytes(),
            true,
            ar_font,
        ),
        arabic,
    );

    // ---- q7: a name over a page break ("Ola" ends page 1, "Nordmann" starts page 2).
    {
        let objs = vec![
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 7 0 R >> >> >>".to_vec(),
            stream("", b"BT /F1 12 Tf 72 700 Td (This is a story about a man said to be) Tj 0 -14 Td (named Ola) Tj ET"),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 6 0 R /Resources << /Font << /F1 7 0 R >> >> >>".to_vec(),
            stream("", b"BT /F1 12 Tf 72 700 Td (Nordmann, who went home after) Tj 0 -14 Td (the long day at work.) Tj ET"),
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_vec(),
        ];
        report("q7-name-over-a-page-break", &pdf(&objs), SECRET);
    }

    // ---- q9: a name over a line break where the second line is drawn by a form the page draws.
    {
        let mut objs = base(
            " /Resources << /Font << /F1 7 0 R >> /XObject << /X1 5 0 R >> >>",
            b"BT /F1 12 Tf 72 700 Td (This is a story about a man said to be Ola) Tj ET q 1 0 0 1 72 686 cm /X1 Do Q",
        );
        objs.push(stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 400 20] /Resources << /Font << /F1 7 0 R >> >>",
            b"BT /F1 12 Tf 0 0 Td (Nordmann, who went home after the long day.) Tj ET",
        ));
        objs.push(b"<< >>".to_vec());
        objs.push(
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
                .to_vec(),
        );
        report("q9-name-over-a-line-break-into-a-form", &pdf(&objs), SECRET);
    }

    // ---- q8: glyph-list edge cases in /Differences. q8a reads "O" + "Nordmann" in every reader
    // (the suffix cuts the whole name, as the glyph list says): what it shows must be found.
    for (name, names, needle) in [
        (
            "q8a-ligature-components-with-suffix",
            "/O.sc_l.sc_a.sc /N_o_r_d_m_a_n_n.alt",
            "O Nordmann",
        ),
        (
            "q8b-uni-lower-case-hex",
            "/uni004f006c0061 /uni004e006f00720064006d0061006e006e",
            SECRET,
        ),
        ("q8c-u-six-digits", "/O_u00006C_a /N_o_r_d_m_a_n_n", SECRET),
    ] {
        let diffs = format!("1 {names} /space");
        for as_page in [true, false] {
            let sfx = if as_page { "page" } else { "appearance" };
            report(
                &format!("{name}-{sfx}"),
                &placed(
                    b"BT /F1 14 Tf 72 700 Td [<01> 1 <03> 1 <02>] TJ ET",
                    as_page,
                    helvetica(&diffs),
                ),
                needle,
            );
        }
    }

    let clean = CLEAN.lock().unwrap().clone();
    assert!(clean.is_empty(), "called clean: {clean:?}");
}

/// q5a-c: page content that is also a font program, a character map or font metadata. Outside the
/// profile (so never clean), and the content role wins: the text is found.
#[test]
fn page_content_that_is_also_a_data_stream_is_never_clean() {
    let mut order: Vec<char> = SECRET.chars().collect();
    order.sort();
    order.dedup();
    let codes: Vec<u16> = SECRET
        .chars()
        .map(|c| order.iter().position(|o| *o == c).unwrap() as u16 + 1)
        .collect();
    let shown = format!(
        "BT /F1 14 Tf 72 700 Td [{}] TJ ET",
        codes
            .iter()
            .map(|c| format!("<{c:04X}>"))
            .collect::<Vec<_>>()
            .join(" 1 ")
    );
    for (name, extra_font) in [
        (
            "q5a-content-is-also-fontfile2",
            "<< /Type /Font /Subtype /TrueType /BaseFont /X /FirstChar 32 /LastChar 32 /Widths [500] /FontDescriptor 11 0 R >>",
        ),
        (
            "q5b-content-is-also-tounicode",
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /ToUnicode 4 0 R >>",
        ),
        (
            "q5c-content-is-also-metadata",
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Metadata 4 0 R >>",
        ),
    ] {
        let mut objs = base(
            " /Resources << /Font << /F1 7 0 R /F2 10 0 R >> >>",
            shown.as_bytes(),
        );
        objs.push(b"<< /Type /Annot /Subtype /Text /Rect [0 0 1 1] >>".to_vec());
        objs.push(b"<< >>".to_vec());
        objs.extend(identity_font(7, &order));
        objs.push(extra_font.as_bytes().to_vec());
        objs.push(
            b"<< /Type /FontDescriptor /FontName /X /Flags 32 /FontBBox [0 0 1 1] /ItalicAngle 0 /Ascent 1 /Descent 0 /CapHeight 1 /StemV 1 /FontFile2 4 0 R >>"
                .to_vec(),
        );
        report(name, &pdf(&objs), SECRET);
    }
    let clean = CLEAN.lock().unwrap().clone();
    assert!(
        clean.iter().all(|n| !n.starts_with("q5")),
        "called clean: {clean:?}"
    );
}
