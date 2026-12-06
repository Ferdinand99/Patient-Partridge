//! The probes of the sixth review of the self-check, as tests: files inside the canonical profile
//! (each is saved once through the engine, and that copy is judged with `scan` and the whole
//! check).
//!
//! - Text a mainstream reader shows, which the self-check must never call clean: an e-mail address
//!   and an account number broken without a hyphen over a page break and over the lines of a
//!   narrow cell; Arabic and Hebrew drawn in visual order; a spacing accent at a line break.
//! - Text no reader shows, which the self-check must call clean (a correct redaction must not be
//!   refused): a name whose first name and surname stand in different rows of a table, in a list
//!   sorted by surname, on lines far apart; a phone number and an amount whose groups stand in
//!   different cells; short names with a diacritic whose letters are part of other words, of
//!   PDF keys and of names without the diacritic; and two words on two lines of text whose size is
//!   set in the text matrix (as Cairo writes it).

mod common;

use common::{ask, engine, open, save_all};
use partridge_engine::selfcheck::scan;
use partridge_protocol::{
    CheckSpec, Needle, NeedleKind, RedactRequest, RedactResponse, RequestBody, ResponseBody,
    Verdict,
};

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

/// `scan` and the whole check of the engine's copy of `raw`, for `needle`. The copy must be inside
/// the profile.
fn judged(name: &str, raw: &[u8], needle: &str) -> (Verdict, Verdict) {
    let copy = saved(raw);
    let problems = partridge_pdftext::canon::problems(&copy);
    assert!(
        problems.is_empty(),
        "{name}: outside the profile: {problems:?}"
    );
    let s = scan(&copy, &text(needle));
    let full = full_check(&copy, text(needle));
    println!("PROBE {name}: scan={s:?} check={full:?}");
    (s, full)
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

fn helvetica() -> Vec<Vec<u8>> {
    vec![
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
            .to_vec(),
    ]
}

/// Two pages, each with its own content stream, Helvetica as /F1.
fn two_pages(p1: &[u8], p2: &[u8]) -> Vec<u8> {
    let objs = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 7 0 R >> >> >>".to_vec(),
        stream("", p1),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 6 0 R /Resources << /Font << /F1 7 0 R >> >> >>".to_vec(),
        stream("", p2),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_vec(),
    ];
    pdf(&objs)
}

/// A simple font (object 7) whose codes 0x41.. are `order` through a ToUnicode map (object 8).
fn mapped_font(order: &[char]) -> (Vec<Vec<u8>>, impl Fn(char) -> u8 + '_) {
    let code = move |c: char| -> u8 {
        if c == ' ' {
            0x20
        } else {
            0x41 + order.iter().position(|o| *o == c).unwrap() as u8
        }
    };
    let mut bf = format!("{} beginbfchar\n<20> <0020>\n", order.len() + 1);
    for c in order {
        bf.push_str(&format!("<{:02X}> <{:04X}>\n", code(*c), *c as u32));
    }
    bf.push_str("endbfchar");
    let map = format!(
        "/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CMapName /P def\n1 begincodespacerange\n<00> <FF>\nendcodespacerange\n{bf}\nendcmap CMapName currentdict /CMap defineresource pop end end"
    );
    (
        vec![
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding /ToUnicode 8 0 R >>".to_vec(),
            stream("", map.as_bytes()),
        ],
        code,
    )
}

/// The probes whose text a reader shows: (name, file, needle).
fn shown() -> Vec<(String, Vec<u8>, String)> {
    let mut out: Vec<(String, Vec<u8>, String)> = Vec::new();
    let mut add = |name: &str, file: Vec<u8>, needle: &str| {
        out.push((name.to_owned(), file, needle.to_owned()));
    };
    // ---- u1: a token without spaces broken at the end of a page without a hyphen, as a browser
    // breaks a long token and a word processor breaks a token wider than the line.
    add(
        "u1a-email-broken-over-a-page-break",
        two_pages(
            b"BT /F1 12 Tf 72 700 Td (Har du sporsmal, kan du skrive til oss) Tj 0 -14 Td (pa adressen ola.nordmann@exam) Tj ET",
            b"BT /F1 12 Tf 72 700 Td (ple.com eller ringe oss pa dagtid.) Tj 0 -14 Td (Med vennlig hilsen kontoret) Tj ET",
        ),
        "ola.nordmann@example.com",
    );
    add(
        "u1b-account-number-broken-over-a-page-break",
        two_pages(
            b"BT /F1 12 Tf 72 700 Td (Belopet ble betalt fra konto 8601) Tj ET",
            b"BT /F1 12 Tf 72 700 Td (1117947 den 3. mars.) Tj ET",
        ),
        "86011117947",
    );
    // ---- u2: the same inside a narrow table cell, the stream drawing the table line by line
    // across both cells.
    let u2 = b"BT /F1 12 Tf 72 700 Td (ola.nordmann@) Tj 228 0 Td (Alpha beta gamma) Tj -228 -14 Td (example.com) Tj 228 0 Td (delta epsilon) Tj ET";
    for (sfx, as_page) in [("page", true), ("appearance", false)] {
        add(
            &format!("u2-email-broken-in-a-cell-drawn-row-by-row-{sfx}"),
            placed(u2, as_page, helvetica()),
            "ola.nordmann@example.com",
        );
    }
    // ---- u5: Arabic over a line break, each line in visual order.
    {
        let arabic = "محمد الأحمد";
        let mut order: Vec<char> = "محمد الأحمد وصل إلى البيت"
            .chars()
            .filter(|c| *c != ' ')
            .collect();
        order.sort();
        order.dedup();
        let (font, code) = mapped_font(&order);
        let vis = |s: &str| -> String {
            let codes: Vec<u8> = s.chars().rev().map(&code).collect();
            hex(&codes)
        };
        let shown = format!(
            "BT /F1 16 Tf 200 700 Td <{}> Tj 0 -20 Td <{}> Tj ET",
            vis("وصل محمد"),
            vis("الأحمد إلى البيت")
        );
        for (sfx, as_page) in [("page", true), ("appearance", false)] {
            add(
                &format!("u5-arabic-name-over-a-line-break-visual-order-{sfx}"),
                placed(shown.as_bytes(), as_page, font.clone()),
                arabic,
            );
        }
    }
    // ---- u6: Hebrew in visual order inside a left-to-right line with a number after it.
    {
        let hebrew = "דוד כהן";
        let mut order: Vec<char> = hebrew.chars().filter(|c| *c != ' ').collect();
        order.extend("Signedby2026on".chars());
        order.sort();
        order.dedup();
        let (font, code) = mapped_font(&order);
        let mut codes: Vec<u8> = "Signed by ".chars().map(&code).collect();
        codes.extend(hebrew.chars().rev().map(&code));
        codes.extend(" on 2026".chars().map(&code));
        let shown = format!("BT /F1 14 Tf 72 700 Td <{}> Tj ET", hex(&codes));
        add(
            "u6-hebrew-visual-order-in-a-latin-line",
            placed(shown.as_bytes(), true, font),
            hebrew,
        );
    }
    // ---- u7: a spacing accent at a line break: "Benoi^t" ends line 1 of a cell drawn row by
    // row, "Dahl" starts line 2.
    let u7 = b"BT /F1 12 Tf 72 700 Td [(Benoi) 277.5 (\\210) 55.5 (t)] TJ 228 0 Td (Alpha beta) Tj -228 -14 Td (Dahl) Tj 228 0 Td (gamma delta) Tj ET";
    for (sfx, as_page) in [("page", true), ("appearance", false)] {
        add(
            &format!("u7-spacing-accent-at-a-cell-line-break-{sfx}"),
            placed(u7, as_page, helvetica()),
            "Benoît Dahl",
        );
    }
    out
}

/// The probes whose needle no reader shows: (name, file, needle).
fn absent() -> Vec<(String, Vec<u8>, String)> {
    let mut out: Vec<(String, Vec<u8>, String)> = Vec::new();
    let mut add = |name: &str, file: Vec<u8>, needle: &str| {
        out.push((name.to_owned(), file, needle.to_owned()));
    };
    // ---- f1: a name list as a table, first and last name in cells of their own; one person is
    // redacted while others share the first name or the surname.
    let f1 = b"BT /F1 11 Tf 72 700 Td (Ola) Tj 120 0 Td (Berg) Tj 120 0 Td (22 33 44 55) Tj -240 -14 Td (Kari) Tj 120 0 Td (Nordmann) Tj 120 0 Td (91 12 34 56) Tj -240 -14 Td (Per) Tj 120 0 Td (Hansen) Tj 120 0 Td (47 11 22 33) Tj ET";
    for (sfx, as_page) in [("page", true), ("appearance", false)] {
        add(
            &format!("f1-name-table-other-people-share-the-parts-{sfx}"),
            placed(f1, as_page, helvetica()),
            "Ola Nordmann",
        );
    }
    // ---- f2: a list sorted by surname, one person per line.
    let f2 = b"BT /F1 11 Tf 72 700 Td (Berg, Ola) Tj 0 -14 Td (Hansen, Per) Tj 0 -14 Td (Nordmann, Kari) Tj ET";
    add(
        "f2-surname-first-list",
        placed(f2, true, helvetica()),
        "Ola Nordmann",
    );
    // ---- f3: a column of figures; the needle is a phone number in groups of two digits, each
    // group a value somewhere in the column.
    let f3 = b"BT /F1 11 Tf 72 700 Td (Sum 1022) Tj 200 0 Td (33) Tj -200 -14 Td (Post 2) Tj 200 0 Td (44) Tj -200 -14 Td (Post 3) Tj 200 0 Td (5512) Tj -200 -14 Td (Post 4) Tj 200 0 Td (17) Tj ET";
    add(
        "f3-figures-column-phone-number-in-groups",
        placed(f3, true, helvetica()),
        "22 33 44 55",
    );
    // ---- f4: an amount with spaces as thousands separators, its groups in different cells.
    let f4 = b"BT /F1 11 Tf 72 700 Td (Total kr 1) Tj 200 0 Td (250) Tj -200 -14 Td (Andel) Tj 200 0 Td (000 i fjor) Tj ET";
    add(
        "f4-amount-with-space-separators",
        placed(f4, true, helvetica()),
        "1 250 000",
    );
    // ---- f5: short names with a diacritic whose letters are in other words, in the keys of the
    // file (`/BaseFont`), or in a name without the diacritic.
    for (name, line, needle) in [
        (
            "f5a-pal-in-principal-and-capital",
            "The principal sent the capital report.",
            "Pål",
        ),
        (
            "f5b-ase-in-please-release-the-case",
            "Please release the case database.",
            "Åse",
        ),
        ("f5c-rene-in-irene", "Irene and the serene garden.", "René"),
        (
            "f5d-hagen-for-hagen-with-ring",
            "Kari Hagen was there.",
            "Hågen",
        ),
        ("f5e-soren-for-sorensen", "Report by Sorensen.", "Søren"),
        ("f5f-zoe-for-zoe-with-diaeresis", "Zoe and Chloe.", "Zoë"),
    ] {
        let shown = format!("BT /F1 12 Tf 72 700 Td ({line}) Tj ET");
        add(name, placed(shown.as_bytes(), true, helvetica()), needle);
    }
    // ---- f6: two words on two lines, the size of the text set in the text matrix and 1 in `Tf`
    // (as Cairo writes it); and the same with the size in `Tf`.
    let f6 = b"BT /F1 1 Tf 12 0 0 12 72 700 Tm (Ola went to the shop on the corner) Tj 12 0 0 12 72 686 Tm (and Nordmann stayed at home all day) Tj ET";
    let f6c = b"BT /F1 12 Tf 1 0 0 1 72 700 Tm (Ola went to the shop on the corner) Tj 1 0 0 1 72 686 Tm (and Nordmann stayed at home all day) Tj ET";
    add(
        "f6a-size-in-the-text-matrix-two-words-on-two-lines",
        placed(f6, true, helvetica()),
        "Ola Nordmann",
    );
    add(
        "f6b-control-size-in-tf",
        placed(f6c, true, helvetica()),
        "Ola Nordmann",
    );
    // ---- f7: prose: the first name ends one line, the surname starts a line far below.
    let f7 = b"BT /F1 12 Tf 72 700 Td (The meeting was opened by Ola) Tj 0 -14 Td (who welcomed everyone.) Tj 0 -14 Td (Later that day the minutes were) Tj 0 -14 Td (signed by the chair, and) Tj 0 -14 Td (Nordmann read them aloud.) Tj ET";
    add(
        "f7-first-name-ends-a-line-surname-starts-another",
        placed(f7, true, helvetica()),
        "Ola Nordmann",
    );
    // ---- Two more of the same kind, from this round: the words of two lines sized in the text
    // matrix that stand over each other (cut at every word gap, "Ola" would be followed by
    // "Nordmann" under it), and a first name that ends the second page while the surname starts
    // the first (a page is never read after the one that follows it).
    let words = b"BT /F1 1 Tf 12 0 0 12 72 700 Tm (Today Ola) Tj 12 0 0 12 72 686 Tm (we saw Nordmann) Tj ET";
    add(
        "f6c-size-in-the-text-matrix-words-over-each-other",
        placed(words, true, helvetica()),
        "Ola Nordmann",
    );
    add(
        "f8-first-name-ends-the-page-after-the-surname",
        two_pages(
            b"BT /F1 12 Tf 72 700 Td (Nordmann was the name on the door.) Tj ET",
            b"BT /F1 12 Tf 72 700 Td (Kari came back with Ola) Tj ET",
        ),
        "Ola Nordmann",
    );
    out
}

#[test]
fn text_a_reader_shows_over_breaks_and_in_other_orders_is_never_called_clean() {
    let mut clean = Vec::new();
    for (name, file, needle) in shown() {
        let (s, full) = judged(&name, &file, &needle);
        if s.is_clean() || full.is_clean() {
            clean.push(name);
        }
    }
    assert!(clean.is_empty(), "called clean: {clean:?}");
}

#[test]
fn text_no_reader_shows_is_called_clean() {
    let mut refused = Vec::new();
    for (name, file, needle) in absent() {
        let (s, full) = judged(&name, &file, &needle);
        if !s.is_clean() || !full.is_clean() {
            refused.push(format!("{name}: scan={s:?} check={full:?}"));
        }
    }
    assert!(refused.is_empty(), "not clean: {refused:#?}");
}
