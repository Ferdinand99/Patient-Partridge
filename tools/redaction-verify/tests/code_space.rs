//! The decode layer reads codes the way the font cuts them, not the way a ToUnicode map declares
//! its code space, and reads every copy of a ToUnicode map that the file holds more than once.
//! Each file shows the name in a form appearance, where only the decode layer (and Poppler's page
//! text) reads it; the decode layer alone must find it.

mod common;

use common::*;

const NAME: &str = "Ola Nordmann";

fn spec() -> String {
    format!(r#"{{"text":["{NAME}"]}}"#)
}

/// A file of one page with a stamp whose appearance (object 6) shows `shown` with font 7, whose
/// descendant or spare object is 8 and whose ToUnicode map is 9; `tail` is written after the last
/// object (before the table).
fn appearance_file(font: &[u8], descendant: &[u8], map: &str, shown: &str, tail: &[u8]) -> Vec<u8> {
    let stream = |dict: &str, data: &[u8]| {
        let mut out = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
        out.extend_from_slice(data);
        out.extend_from_slice(b"\nendstream");
        out
    };
    let objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Annots [5 0 R] >>"
            .to_vec(),
        stream("", b"0 0 m 10 10 l S"),
        b"<< /Type /Annot /Subtype /Stamp /Rect [72 200 252 224] /F 4 /AP << /N 6 0 R >> >>"
            .to_vec(),
        stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 180 24] /Resources << /Font << /F1 7 0 R >> >>",
            shown.as_bytes(),
        ),
        font.to_vec(),
        descendant.to_vec(),
        stream("", map.as_bytes()),
    ];
    let mut out = b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n".to_vec();
    let mut offsets = Vec::new();
    for (i, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    }
    out.extend_from_slice(tail);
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

/// A ToUnicode map with these code spaces and character entries (code, destination), in hex.
fn map(spaces: &[(&str, &str)], chars: &[(String, String)]) -> String {
    let mut s = String::from(
        "/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CMapName /P def\n",
    );
    s.push_str(&format!("{} begincodespacerange\n", spaces.len()));
    for (lo, hi) in spaces {
        s.push_str(&format!("<{lo}> <{hi}>\n"));
    }
    s.push_str(&format!("endcodespacerange\n{} beginbfchar\n", chars.len()));
    for (src, dst) in chars {
        s.push_str(&format!("<{src}> <{dst}>\n"));
    }
    s.push_str("endbfchar endcmap CMapName currentdict /CMap defineresource pop end end");
    s
}

const TYPE0: &[u8] = b"<< /Type /Font /Subtype /Type0 /BaseFont /ABCDEF+Probe /Encoding /Identity-H /DescendantFonts [8 0 R] /ToUnicode 9 0 R >>";
const CID: &[u8] = b"<< /Type /Font /Subtype /CIDFontType2 /BaseFont /ABCDEF+Probe /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /DW 600 >>";

#[track_caller]
fn found_by_decode(file: &[u8]) {
    let r = cli(file, Some(&spec()), &["--only", "decode"], &[]);
    assert_eq!(r.code, 1, "{}", r.out);
    assert!(r.layers().contains("decode"), "{}", r.out);
}

#[test]
fn a_simple_font_reads_one_byte_codes_whatever_its_map_declares() {
    // TrueType: one-byte codes. The map declares two-byte codes; its one-byte entries spell the
    // name, its two-byte entries for the same bytes in pairs spell "x".
    let letters: Vec<char> = NAME.chars().collect();
    let codes: Vec<u8> = (1..=letters.len() as u8).collect();
    let mut chars: Vec<(String, String)> = letters
        .iter()
        .zip(&codes)
        .map(|(c, code)| (format!("{code:02X}"), format!("{:04X}", u32::from(*c))))
        .collect();
    chars.sort_by(|a, b| a.1.cmp(&b.1));
    for pair in codes.chunks(2) {
        chars.push((format!("{:02X}{:02X}", pair[0], pair[1]), "0078".into()));
    }
    let hex: String = codes.iter().map(|b| format!("{b:02X}")).collect();
    let file = appearance_file(
        b"<< /Type /Font /Subtype /TrueType /BaseFont /Arial /FirstChar 1 /LastChar 12 /Widths [600 600 600 600 600 600 600 600 600 600 600 600] /ToUnicode 9 0 R >>",
        b"<< /Producer (spare) >>",
        &map(&[("0000", "FFFF")], &chars),
        &format!("BT /F1 12 Tf 2 6 Td <{hex}> Tj ET"),
        b"",
    );
    found_by_decode(&file);
}

#[test]
fn identity_h_reads_two_byte_codes_whatever_its_map_declares() {
    // Identity-H: two-byte codes. The map declares one-byte codes; its two-byte entries spell the
    // name, its one-byte entries spell "x".
    let letters: Vec<char> = NAME.chars().collect();
    let codes: Vec<u16> = (0..letters.len() as u16).map(|i| 0x0101 + i).collect();
    let mut chars: Vec<(String, String)> = letters
        .iter()
        .zip(&codes)
        .map(|(c, code)| (format!("{code:04X}"), format!("{:04X}", u32::from(*c))))
        .collect();
    chars.sort_by(|a, b| a.1.cmp(&b.1));
    chars.push(("01".into(), "0078".into()));
    chars.push(("02".into(), "0078".into()));
    let hex: String = codes.iter().map(|c| format!("{c:04X}")).collect();
    let file = appearance_file(
        TYPE0,
        CID,
        &map(&[("00", "FF")], &chars),
        &format!("BT /F1 12 Tf 2 6 Td <{hex}> Tj ET"),
        b"",
    );
    found_by_decode(&file);
}

#[test]
fn every_copy_of_a_tounicode_map_is_read() {
    // Object 9 twice: the copy the table names spells the name, a later copy spells "x".
    let order = [' ', 'N', 'O', 'a', 'd', 'l', 'm', 'n', 'o', 'r'];
    let codes: String = NAME
        .chars()
        .map(|c| format!("{:04X}", order.iter().position(|o| *o == c).unwrap() + 1))
        .collect();
    let real: Vec<(String, String)> = order
        .iter()
        .enumerate()
        .map(|(i, c)| (format!("{:04X}", i + 1), format!("{:04X}", u32::from(*c))))
        .collect();
    let decoy: Vec<(String, String)> = (1..=order.len())
        .map(|i| (format!("{i:04X}"), "0078".to_owned()))
        .collect();
    let decoy_map = map(&[("0000", "FFFF")], &decoy);
    let mut tail = b"9 0 obj\n".to_vec();
    tail.extend_from_slice(format!("<< /Length {} >>\nstream\n", decoy_map.len()).as_bytes());
    tail.extend_from_slice(decoy_map.as_bytes());
    tail.extend_from_slice(b"\nendstream\nendobj\n");
    let file = appearance_file(
        TYPE0,
        CID,
        &map(&[("0000", "FFFF")], &real),
        &format!("BT /F1 12 Tf 2 6 Td <{codes}> Tj ET"),
        &tail,
    );
    found_by_decode(&file);
}

/// A file of one page whose content shows `shown` with font /F1 = object 5, whose ToUnicode map is
/// object 6.
fn page_file(font: &str, map: &str, shown: &str) -> Vec<u8> {
    let stream = |data: &[u8]| {
        let mut out = format!("<< /Length {} >>\nstream\n", data.len()).into_bytes();
        out.extend_from_slice(data);
        out.extend_from_slice(b"\nendstream");
        out
    };
    let objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_vec(),
        stream(shown.as_bytes()),
        font.as_bytes().to_vec(),
        stream(map.as_bytes()),
    ];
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

#[test]
fn a_tounicode_map_with_empty_destinations_is_read_with_the_encoding_code_by_code() {
    // The map gives "O" for code 01 and an empty destination for every other code shown: PDFium
    // reads those codes from WinAnsi, so the page shows the name.
    let mut chars = vec![("01".to_owned(), "004F".to_owned())];
    for b in &NAME.as_bytes()[1..] {
        let code = format!("{b:02X}");
        if !chars.iter().any(|(c, _)| *c == code) {
            chars.push((code, String::new()));
        }
    }
    let mut shown = vec![0x01u8];
    shown.extend_from_slice(&NAME.as_bytes()[1..]);
    let hex: String = shown.iter().map(|b| format!("{b:02X}")).collect();
    let file = page_file(
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding /ToUnicode 6 0 R >>",
        &map(&[("00", "FF")], &chars),
        &format!("BT /F1 14 Tf 4 12 Td <{hex}> Tj ET"),
    );
    found_by_decode(&file);
}

#[test]
fn glyphs_drawn_right_to_left_by_tj_kerns_are_read_in_the_order_of_the_page() {
    let letters: Vec<String> = NAME
        .chars()
        .filter(|c| *c != ' ')
        .rev()
        .map(|c| format!("<{:02X}>", u32::from(c)))
        .collect();
    let widths = vec!["200"; 91].join(" ");
    let file = page_file(
        &format!("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding /FirstChar 32 /LastChar 122 /Widths [{widths}] >>"),
        "",
        &format!("BT /F1 14 Tf 200 12 Td [{}] TJ ET", letters.join(" 400 ")),
    );
    found_by_decode(&file);
}

#[test]
fn a_name_over_a_column_break_is_read_from_the_end_of_one_run_to_the_start_of_another() {
    // Two columns, the right one drawn first: "Ola" ends the left column and "Nordmann" starts
    // the right one. Shown one letter at a time, so that only the decode layer reads the words.
    let spaced = |t: &str| -> String {
        let items: Vec<String> = t.chars().map(|c| format!("({c})")).collect();
        format!("[{}] TJ", items.join(" 0 "))
    };
    let shown = format!(
        "BT /F1 12 Tf 1 0 0 1 330 700 Tm {} 1 0 0 1 330 686 Tm (the long day) Tj 1 0 0 1 72 700 Tm (This is a story) Tj 1 0 0 1 72 686 Tm {} ET",
        spaced("Nordmann went"),
        spaced("said to be Ola")
    );
    let file = page_file(
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
        "",
        &shown,
    );
    found_by_decode(&file);
}

#[test]
fn a_name_over_three_rows_of_a_table_drawn_row_by_row_is_read() {
    // Each row is one TJ whose big kern jumps to the second cell, the letters one at a time: the
    // cells are runs of their own, and the name runs from the end of the first cell of one row
    // through the first cell of the next to the start of the one after.
    let spaced = |t: &str| -> String {
        let items: Vec<String> = t.chars().map(|c| format!("({c})")).collect();
        items.join(" 0 ")
    };
    let shown = format!(
        "BT /F1 12 Tf 72 700 Td [{} -16000 (Merknad: sokte)] TJ 0 -14 Td [{} -19800 (til ombygging)] TJ 0 -14 Td [{} -21000 (i fjor)] TJ ET",
        spaced("Navn: Ola"),
        spaced("Nordmann"),
        spaced("Hansen")
    );
    let file = page_file(
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
        "",
        &shown,
    );
    let r = cli(
        &file,
        Some(r#"{"text":["Ola Nordmann Hansen"]}"#),
        &["--only", "decode"],
        &[],
    );
    assert_eq!(r.code, 1, "{}", r.out);
}

#[test]
fn an_address_broken_without_a_hyphen_in_a_cell_drawn_row_by_row_is_read() {
    // A narrow cell, the table drawn line by line across both cells: the address breaks inside
    // the cell, and its two parts are the lines of the cell, one under the other.
    let file = page_file(
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
        "",
        "BT /F1 12 Tf 72 700 Td (ola.nordmann@) Tj 228 0 Td (Alpha beta gamma) Tj -228 -14 Td (example.com) Tj 228 0 Td (delta epsilon) Tj ET",
    );
    let r = cli(
        &file,
        Some(r#"{"text":["ola.nordmann@example.com"]}"#),
        &["--only", "decode"],
        &[],
    );
    assert_eq!(r.code, 1, "{}", r.out);
}

#[test]
fn words_that_no_reader_reads_one_after_the_other_are_not_a_phrase() {
    // A name list as a table, first and last name in cells of their own: "Ola" and "Nordmann"
    // stand in different rows. And prose where "Ola" ends a line and "Nordmann" starts one far
    // below.
    for shown in [
        "BT /F1 11 Tf 72 700 Td (Ola) Tj 120 0 Td (Berg) Tj -120 -14 Td (Kari) Tj 120 0 Td (Nordmann) Tj ET",
        "BT /F1 12 Tf 72 700 Td (The meeting was opened by Ola) Tj 0 -14 Td (who welcomed everyone.) Tj 0 -14 Td (Nordmann read them aloud.) Tj ET",
    ] {
        let file = page_file(
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
            "",
            shown,
        );
        let r = cli(
            &file,
            Some(r#"{"text":["Ola Nordmann"]}"#),
            &["--only", "decode"],
            &[],
        );
        // Not found (exit 1); the hand-made file is outside the profile (exit 2).
        assert_eq!(r.code, 2, "{shown}: {}", r.out);
        assert!(!r.out.contains("over a line or a column break"), "{}", r.out);
    }
}

#[test]
fn an_accent_drawn_as_a_glyph_of_its_own_is_joined_to_its_letter() {
    // A grave (U+0060) drawn after the a it sits over, as Poppler joins it: "Nordmànn".
    let file = page_file(
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
        "",
        "BT /F1 14 Tf 4 12 Td [(O) 0 (l) 0 (a) 0 ( ) 0 (N) 0 (o) 0 (r) 0 (d) 0 (m) 0 (a) 444.5 (\\140) -111.5 (n) 0 (n)] TJ ET",
    );
    let r = cli(
        &file,
        Some(r#"{"text":["Ola Nordmànn"]}"#),
        &["--only", "decode"],
        &[],
    );
    assert_eq!(r.code, 1, "{}", r.out);
}

#[test]
fn glyph_names_of_several_characters_are_read_whole() {
    for (d1, d2) in [
        ("uni004F006C0061", "uni004E006F00720064006D0061006E006E"),
        ("O_l_a", "N_o_r_d_m_a_n_n"),
    ] {
        let file = page_file(
            &format!("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding << /Type /Encoding /BaseEncoding /WinAnsiEncoding /Differences [1 /{d1} /{d2} /space] >> >>"),
            "",
            "BT /F1 14 Tf 4 12 Td [<01> 1 <03> 1 <02>] TJ ET",
        );
        found_by_decode(&file);
    }
}

#[test]
fn the_encoding_of_a_type1_program_is_not_taken_from_a_comment() {
    // The program's real encoding maps 0x41.. to the letters of the name; a comment before it
    // says StandardEncoding (which would read the codes as "ABC...").
    let mut order: Vec<char> = NAME.chars().collect();
    order.sort();
    order.dedup();
    let mut prog = String::from("%!PS-AdobeFont-1.0: P 001.000\n% /Encoding StandardEncoding def\n11 dict begin\n/FontName /P def\n/Encoding 256 array\n0 1 255 {1 index exch /.notdef put} for\n");
    for (i, c) in order.iter().enumerate() {
        let name = if *c == ' ' {
            "space".to_owned()
        } else {
            c.to_string()
        };
        prog.push_str(&format!("dup {} /{name} put\n", 0x41 + i));
    }
    prog.push_str("readonly def\ncurrentdict end\ncurrentfile eexec\n0000\n");
    let codes: Vec<String> = NAME
        .chars()
        .map(|c| {
            format!(
                "<{:02X}>",
                0x41 + order.iter().position(|o| *o == c).unwrap()
            )
        })
        .collect();
    let file = page_file(
        "<< /Type /Font /Subtype /Type1 /BaseFont /P /FontDescriptor << /Type /FontDescriptor /FontName /P /Flags 32 /FontFile 6 0 R >> >>",
        &prog,
        &format!("BT /F1 14 Tf 4 12 Td [{}] TJ ET", codes.join(" 1 ")),
    );
    found_by_decode(&file);
}
