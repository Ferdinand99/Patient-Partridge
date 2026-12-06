//! The probes of the scoped check after the reading-order round of the self-check, as tests: files
//! inside the canonical profile (each is saved once through the engine, and that copy is judged with
//! `scan` and the whole check).
//!
//! - Text a mainstream reader shows, which the self-check must never call clean: a phrase and an
//!   e-mail address over the break between two columns drawn row by row, with a line under both
//!   columns (a footer, a merged total row of a table); the same without the line and drawn column
//!   by column (controls); and a name with a spacing accent drawn apart from its letter.
//! - Text no reader shows, which the self-check must call clean: a name with a diacritic whose
//!   letters stand in another word with a stray accent inside it, and a name without the diacritic
//!   on a page that has a stray accent elsewhere.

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

/// One page with Helvetica (WinAnsi) as /F1 that shows `content`.
fn page(content: &[u8]) -> Vec<u8> {
    pdf(&[
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_vec(),
        stream("", content),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_vec(),
    ])
}

/// `BT ... ET` with each `(x, y, size, text)` placed with an absolute text matrix, in this order.
fn shown_at(runs: &[(f64, f64, f64, &str)]) -> Vec<u8> {
    let mut s = String::from("BT ");
    for (x, y, size, t) in runs {
        s.push_str(&format!("/F1 {size} Tf 1 0 0 1 {x} {y} Tm ({t}) Tj "));
    }
    s.push_str("ET");
    s.into_bytes()
}

const LEFT: [&str; 5] = [
    "Styret har i dag behandlet",
    "saken om tilskudd til ombygging",
    "av huset, og vedtaket ble sendt",
    "til sokeren samme dag. Saken",
    "ble lagt fram av styreleder Ola",
];
const RIGHT: [&str; 5] = [
    "Nordmann, som ogsa svarte pa",
    "sporsmal fra de andre i styret.",
    "Neste mote blir holdt i mars",
    "pa kontoret i forste etasje.",
    "Alle er velkomne til motet.",
];
const FOOTER: &str = "Kommunen - konfidensielt - side 1 av 1 - utskrevet 6. desember 2026";

/// Two columns of five lines (x 72 and 320), drawn row by row or column by column, with an
/// optional line under both columns.
fn two_columns(left: &[&str], right: &[&str], row_by_row: bool, footer: Option<&str>) -> Vec<u8> {
    let mut runs: Vec<(f64, f64, f64, &str)> = Vec::new();
    let y = |i: usize| 700.0 - 14.0 * i as f64;
    if row_by_row {
        for i in 0..left.len().max(right.len()) {
            if let Some(l) = left.get(i) {
                runs.push((72.0, y(i), 11.0, l));
            }
            if let Some(r) = right.get(i) {
                runs.push((320.0, y(i), 11.0, r));
            }
        }
    } else {
        for (i, l) in left.iter().enumerate() {
            runs.push((72.0, y(i), 11.0, l));
        }
        for (i, r) in right.iter().enumerate() {
            runs.push((320.0, y(i), 11.0, r));
        }
    }
    if let Some(f) = footer {
        runs.push((150.0, 60.0, 11.0, f));
    }
    shown_at(&runs)
}

/// One line of Helvetica 12 at the top left; `line` is the body of a PDF string (octal escapes
/// are WinAnsi codes: `\264` is the spacing acute accent).
fn one_line(line: &str) -> Vec<u8> {
    page(format!("BT /F1 12 Tf 72 700 Td ({line}) Tj ET").as_bytes())
}

/// The probes whose text a reader shows: (name, file, needle).
fn shown() -> Vec<(String, Vec<u8>, String)> {
    let mut out: Vec<(String, Vec<u8>, String)> = Vec::new();
    let mut add = |name: &str, file: Vec<u8>, needle: &str| {
        out.push((name.to_owned(), file, needle.to_owned()));
    };
    // ---- c1: two columns drawn row by row, a footer under both. A reader reads the left column,
    // then the right one, then the footer: "Ola" ends the left column, "Nordmann" starts the
    // right one.
    add(
        "c1a-two-columns-row-by-row-full-width-footer",
        page(&two_columns(&LEFT, &RIGHT, true, Some(FOOTER))),
        "Ola Nordmann",
    );
    add(
        "c1b-control-two-columns-row-by-row-no-footer",
        page(&two_columns(&LEFT, &RIGHT, true, None)),
        "Ola Nordmann",
    );
    add(
        "c1c-control-two-columns-column-by-column-footer",
        page(&two_columns(&LEFT, &RIGHT, false, Some(FOOTER))),
        "Ola Nordmann",
    );
    // The same with an e-mail address broken without a hyphen over the column break.
    {
        let mut left = LEFT;
        left[4] = "pa adressen ola.nordmann@exam";
        let mut right = RIGHT;
        right[0] = "ple.com eller ringe oss pa dagtid.";
        add(
            "c1d-email-over-a-column-break-row-by-row-full-width-footer",
            page(&two_columns(&left, &right, true, Some(FOOTER))),
            "ola.nordmann@example.com",
        );
    }
    // ---- c5: a table drawn row by row, names in one column, notes in the other, and a merged
    // row for the total under both. A reader reads the names, then the notes.
    {
        let rows = [
            ("Per Hansen", "Nordmann-utvalget, leder"),
            ("Kari Berg", "sokte om stotte"),
            ("Ola", "til ombygging"),
        ];
        let mut runs: Vec<(f64, f64, f64, &str)> = Vec::new();
        for (i, (a, b)) in rows.iter().enumerate() {
            runs.push((72.0, 700.0 - 14.0 * i as f64, 11.0, a));
            runs.push((250.0, 700.0 - 14.0 * i as f64, 11.0, b));
        }
        runs.push((
            72.0,
            650.0,
            11.0,
            "Totalt tre personer pa listen over sokere i 2026",
        ));
        add(
            "c5-table-with-a-merged-total-row",
            page(&shown_at(&runs)),
            "Ola Nordmann",
        );
    }
    // ---- A spacing accent drawn as a glyph of its own between the letters of a name, apart from
    // the letter it belongs to: the reading without diacritics finds it (a mark inside the match).
    add(
        "m2-stray-accent-inside-the-name",
        one_line("Brev til Re\\264ne Dahl om saken."),
        "René",
    );
    out
}

/// The probes whose needle no reader shows: (name, file, needle).
fn absent() -> Vec<(String, Vec<u8>, String)> {
    let mut out: Vec<(String, Vec<u8>, String)> = Vec::new();
    let mut add = |name: &str, file: Vec<u8>, needle: &str| {
        out.push((name.to_owned(), file, needle.to_owned()));
    };
    // ---- The letters of "René" inside another word that holds a stray accent: the reading
    // without diacritics takes whole tokens only.
    add(
        "m2-stray-accent-in-another-word",
        one_line("Ire\\264ne and the serene garden."),
        "René",
    );
    // ---- "Hagen" without the ring on a page with a stray accent elsewhere: the reading without
    // diacritics needs a mark inside the match or attached to it.
    add(
        "m2-stray-accent-elsewhere-on-the-line",
        one_line("Kari Hagen and Jos\\264e were there."),
        "Hågen",
    );
    out
}

#[test]
fn text_over_a_column_break_or_with_a_stray_accent_is_never_called_clean() {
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
fn a_name_in_another_word_or_away_from_a_stray_accent_is_called_clean() {
    let mut refused = Vec::new();
    for (name, file, needle) in absent() {
        let (s, full) = judged(&name, &file, &needle);
        if !s.is_clean() || !full.is_clean() {
            refused.push(format!("{name}: scan={s:?} check={full:?}"));
        }
    }
    assert!(refused.is_empty(), "not clean: {refused:#?}");
}
