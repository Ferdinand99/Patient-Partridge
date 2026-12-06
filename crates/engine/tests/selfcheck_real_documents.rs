//! The self-check on ordinary documents: files that Cairo, Ghostscript and LibreOffice made of our
//! own short Norwegian letter, with the fonts those programs embed (TrueType subsets of DejaVu and
//! Liberation, with and without an encoding, Type 1C subsets of the standard fonts, and the
//! standard fonts not embedded). Each file is saved once through the engine, and that copy is
//! judged as the redaction self-check judges what it is about to write: a needle that is not in
//! the file must be clean (a save the check cannot judge is refused, so a check that refuses
//! ordinary documents makes redaction useless), and a needle that is in it must be found.
//!
//! The files are in `fixtures/real-documents`. The embedded fonts are subsets of DejaVu (Bitstream
//! Vera licence), Liberation (SIL Open Font Licence) and the URW base fonts of Ghostscript (AGPL
//! with the font exception), all of which may be embedded in documents.
//!
//! LibreOffice writes a trailer key, `/DocChecksum`, that the canonical profile does not allow,
//! and the engine's rewrite keeps it, so its exports are outside the profile and the check cannot
//! judge them. That is right for the check; the redaction rewrite is to drop every trailer key the
//! profile does not allow. Until then these files are checked once the key is taken out of the
//! engine's copy.

mod common;

use common::{ask, engine, open, save_all};
use partridge_engine::selfcheck::scan;
use partridge_protocol::{
    CheckSpec, Needle, NeedleKind, RedactRequest, RedactResponse, RequestBody, ResponseBody,
    Verdict,
};

/// Text that is in every file.
const PRESENT: &str = "brev fra kontoret";
/// Text that is in none of them.
const ABSENT: [&str; 2] = ["Ola Nordmann", "Zqxj Vwkp"];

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
    let doc = open(engine, raw, None).expect("the document opens");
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

/// The documents, by name.
fn documents() -> Vec<(String, Vec<u8>)> {
    let dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/real-documents");
    let mut out: Vec<(String, Vec<u8>)> = std::fs::read_dir(&dir)
        .expect("the documents")
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "pdf"))
        .map(|p| {
            (
                p.file_name().unwrap().to_string_lossy().into_owned(),
                std::fs::read(&p).unwrap(),
            )
        })
        .collect();
    out.sort();
    out
}

/// The trailer key `/DocChecksum` and its value overwritten with spaces (the offsets stay).
fn without_doc_checksum(file: &[u8]) -> Vec<u8> {
    let key = b"/DocChecksum";
    let mut out = file.to_vec();
    let at = out
        .windows(key.len())
        .position(|w| w == key)
        .expect("a /DocChecksum");
    let mut end = at + key.len();
    while out[end].is_ascii_whitespace() {
        end += 1;
    }
    assert_eq!(out[end], b'/', "its value is a name");
    end += 1;
    while out[end].is_ascii_alphanumeric() {
        end += 1;
    }
    out[at..end].fill(b' ');
    out
}

/// What the check says of the copy: (problems of the profile, every verdict that is wrong).
fn judge(name: &str, copy: &[u8]) -> Vec<String> {
    let mut wrong = Vec::new();
    for absent in ABSENT {
        let s = scan(copy, &text(absent));
        let full = full_check(copy, text(absent));
        println!("REAL {name}: absent {absent:?}: scan={s:?} check={full:?}");
        if !s.is_clean() || !full.is_clean() {
            wrong.push(format!(
                "{name}: {absent:?} is not in it, but scan={s:?} check={full:?}"
            ));
        }
    }
    let s = scan(copy, &text(PRESENT));
    let full = full_check(copy, text(PRESENT));
    println!("REAL {name}: present: scan={s:?} check={full:?}");
    if !matches!(s, Verdict::Found(_)) || !matches!(full, Verdict::Found(_)) {
        wrong.push(format!(
            "{name}: the text in it was not found: scan={s:?} check={full:?}"
        ));
    }
    wrong
}

#[test]
fn ordinary_documents_inside_the_profile_are_clean_and_their_text_is_found() {
    let mut wrong = Vec::new();
    let mut judged = 0;
    for (name, raw) in documents() {
        if name.starts_with("lo-") {
            continue;
        }
        let copy = saved(&raw);
        let problems = partridge_pdftext::canon::problems(&copy);
        assert!(
            problems.is_empty(),
            "{name} is outside the profile: {problems:?}"
        );
        wrong.extend(judge(&name, &copy));
        judged += 1;
    }
    assert_eq!(judged, 9);
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn libreoffice_exports_are_outside_the_profile_only_because_of_their_trailer_key() {
    let mut wrong = Vec::new();
    let mut judged = 0;
    for (name, raw) in documents() {
        if !name.starts_with("lo-") {
            continue;
        }
        let copy = saved(&raw);
        // As the engine writes it today: outside the profile, for /DocChecksum alone, and so
        // never called clean.
        let problems = partridge_pdftext::canon::problems(&copy);
        assert!(!problems.is_empty(), "{name}");
        assert!(
            problems.iter().all(|p| p.contains("/DocChecksum")),
            "{name}: {problems:?}"
        );
        assert!(!scan(&copy, &text(ABSENT[0])).is_clean(), "{name}");
        // Once the key is gone (as the redaction rewrite is to drop it): inside, and checked.
        let copy = without_doc_checksum(&copy);
        let problems = partridge_pdftext::canon::problems(&copy);
        assert!(problems.is_empty(), "{name}: {problems:?}");
        wrong.extend(judge(&name, &copy));
        judged += 1;
    }
    assert_eq!(judged, 4);
    assert!(wrong.is_empty(), "{wrong:#?}");
}

// ---- More producers ----------------------------------------------------------------------------
//
// The same kind of letter (with a table, a footnote, a name in Japanese and one in Arabic, and
// ligatures) and short TeX documents with accented names, through more producers: pdfTeX (Type 1
// subsets in the T1 and OT1 encodings, accents that TeX builds from a letter and an accent glyph,
// two columns, a footnote, a table), LuaTeX and XeTeX (CID CFF, Japanese), Chromium's print to PDF
// (CID TrueType, Arabic; with a Japanese OpenType font Skia falls back to Type 3 fonts), Ghostscript
// 10 redistilling Chromium, LibreOffice and pdfTeX output, Cairo and Pango (a colour emoji),
// matplotlib (Type 3 and TrueType), ReportLab, Tesseract (an invisible text layer over a picture)
// and LibreOffice (Writer, tagged, a .docx round trip, pandoc's .docx, Calc). The fonts embedded
// are subsets of DejaVu, Liberation, Noto (SIL Open Font Licence), Latin Modern (GUST Font
// Licence) and Computer Modern (free to redistribute), and Tesseract's GlyphLessFont (Apache 2.0).
//
// For each file: the text the verifier (`tools/redaction-verify`, with pdftotext and pdfminer)
// finds in the engine's copy, which the self-check must find too.

/// What keeps the engine's copy of a file outside the canonical profile today, and what the
/// redaction rewrite is to do about it (an ENGINE requirement of the redaction rewrite).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Quirk {
    /// Nothing: the copy is inside the profile.
    None,
    /// LibreOffice's trailer key `/DocChecksum` (the rewrite drops trailer keys the profile does
    /// not allow).
    DocChecksum,
    /// Chromium's Type 3 fonts carry `/CIDToGIDMap /Identity` (the rewrite drops the key from Type
    /// 3 fonts; no reader uses it there).
    Type3CidToGidMap,
    /// ReportLab's content streams are `[/ASCII85Decode /FlateDecode]` (the rewrite stores every
    /// content stream with Flate alone).
    Ascii85Content,
}

const PRODUCERS: [(&str, Quirk, &[&str]); 23] = [
    (
        "cairo-pango-emoji.pdf",
        Quirk::None,
        &[
            "æøå ÆØÅ",
            "brev fra kontoret",
            "Et brev fra kontoret",
            "finansavdelingen",
            "Kari Hansen",
            "office",
            "محمد الأحمد",
            "山田太郎",
        ],
    ),
    (
        "chromium.pdf",
        Quirk::Type3CidToGidMap,
        &[
            "æøå ÆØÅ",
            "brev fra kontoret",
            "Et brev fra kontoret",
            "finansavdelingen",
            "informasjonsforvaltningsavdelingen",
            "Ingrid Marie Johansen",
            "Kari Hansen",
            "office",
            "Ole Kristian Dahl",
            "Solveig Margrethe Lund",
            "محمد الأحمد",
            "山田太郎",
        ],
    ),
    (
        "chromium-headerfooter.pdf",
        Quirk::Type3CidToGidMap,
        &[
            "æøå ÆØÅ",
            "brev fra kontoret",
            "Et brev fra kontoret",
            "finansavdelingen",
            "informasjonsforvaltningsavdelingen",
            "Ingrid Marie Johansen",
            "Kari Hansen",
            "office",
            "Ole Kristian Dahl",
            "Solveig Margrethe Lund",
            "محمد الأحمد",
            "山田太郎",
        ],
    ),
    (
        "chromium-no-cjk.pdf",
        Quirk::None,
        &[
            "æøå ÆØÅ",
            "brev fra kontoret",
            "Et brev fra kontoret",
            "finansavdelingen",
            "informasjonsforvaltningsavdelingen",
            "Ingrid Marie Johansen",
            "Ingrid Marie Johansen",
            "Kari Hansen",
            "office",
            "Ole Kristian Dahl",
            "Solveig Margrethe Lund",
            "محمد الأحمد",
        ],
    ),
    (
        "gs10-chromium.pdf",
        Quirk::None,
        &[
            "æøå ÆØÅ",
            "brev fra kontoret",
            "Et brev fra kontoret",
            "finansavdelingen",
            "informasjonsforvaltningsavdelingen",
            "Ingrid Marie Johansen",
            "Ingrid Marie Johansen",
            "Kari Hansen",
            "Ole Kristian Dahl",
            "Solveig Margrethe Lund",
            "محمد الأحمد",
            "山田太郎",
        ],
    ),
    (
        "gs10-lo-writer.pdf",
        Quirk::None,
        &[
            "æøå ÆØÅ",
            "brev fra kontoret",
            "Et brev fra kontoret",
            "finansavdelingen",
            "informasjonsforvaltningsavdelingen",
            "Ingrid Marie Johansen",
            "Ingrid Marie Johansen",
            "Kari Hansen",
            "Nils Berg",
            "office",
            "Ole Kristian Dahl",
            "Per Olsen",
            "Solveig Margrethe Lund",
            "محمد الأحمد",
            "山田太郎",
        ],
    ),
    (
        "gs10-pdflatex.pdf",
        Quirk::None,
        &[
            "æøå ÆØÅ",
            "brev fra kontoret",
            "Et brev fra kontoret",
            "finansavdelingen",
            "informasjonsforvaltningsavdelingen",
            "Ingrid Marie Johansen",
            "Ingrid Marie Johansen",
            "Kari Hansen",
            "Nils Berg",
            "office",
            "Ole Kristian Dahl",
            "Per Olsen",
        ],
    ),
    (
        "lo-calc.pdf",
        Quirk::DocChecksum,
        &[
            "brev fra kontoret",
            "finansavdelingen",
            "Ingrid Marie Johansen",
            "Kari Hansen",
            "office",
        ],
    ),
    (
        "lo-from-docx.pdf",
        Quirk::DocChecksum,
        &[
            "æøå ÆØÅ",
            "brev fra kontoret",
            "Et brev fra kontoret",
            "finansavdelingen",
            "informasjonsforvaltningsavdelingen",
            "Ingrid Marie Johansen",
            "Ingrid Marie Johansen",
            "Kari Hansen",
            "konfidensielt",
            "Nils Berg",
            "office",
            "Ole Kristian Dahl",
            "Per Olsen",
            "Solveig Margrethe Lund",
            "محمد الأحمد",
            "山田太郎",
        ],
    ),
    (
        "lo-pandoc-docx.pdf",
        Quirk::DocChecksum,
        &[
            "æøå ÆØÅ",
            "brev fra kontoret",
            "Et brev fra kontoret",
            "finansavdelingen",
            "Ingrid Marie Johansen",
            "Kari Hansen",
            "office",
            "Ole Kristian Dahl",
            "Per Olsen",
            "山田太郎",
        ],
    ),
    (
        "lo-writer-rich.pdf",
        Quirk::DocChecksum,
        &[
            "æøå ÆØÅ",
            "brev fra kontoret",
            "Et brev fra kontoret",
            "finansavdelingen",
            "informasjonsforvaltningsavdelingen",
            "Ingrid Marie Johansen",
            "Ingrid Marie Johansen",
            "Kari Hansen",
            "konfidensielt",
            "Nils Berg",
            "office",
            "Ole Kristian Dahl",
            "Per Olsen",
            "Solveig Margrethe Lund",
            "محمد الأحمد",
            "山田太郎",
        ],
    ),
    (
        "lo-writer-rich-tagged.pdf",
        Quirk::DocChecksum,
        &[
            "æøå ÆØÅ",
            "brev fra kontoret",
            "Et brev fra kontoret",
            "finansavdelingen",
            "informasjonsforvaltningsavdelingen",
            "Ingrid Marie Johansen",
            "Ingrid Marie Johansen",
            "Kari Hansen",
            "konfidensielt",
            "Nils Berg",
            "office",
            "Ole Kristian Dahl",
            "Per Olsen",
            "Solveig Margrethe Lund",
            "محمد الأحمد",
            "山田太郎",
        ],
    ),
    (
        "matplotlib-type3.pdf",
        Quirk::None,
        &[
            "brev fra kontoret",
            "Et brev fra kontoret",
            "finansavdelingen",
            "Kari Hansen",
            "office",
        ],
    ),
    (
        "matplotlib-type42.pdf",
        Quirk::None,
        &[
            "brev fra kontoret",
            "Et brev fra kontoret",
            "finansavdelingen",
            "Kari Hansen",
            "office",
        ],
    ),
    (
        "reportlab.pdf",
        Quirk::Ascii85Content,
        &[
            "æøå ÆØÅ",
            "brev fra kontoret",
            "Et brev fra kontoret",
            "finansavdelingen",
            "Kari Hansen",
            "office",
        ],
    ),
    (
        "tesseract-ocr.pdf",
        Quirk::None,
        &[
            "brev fra kontoret",
            "Et brev fra kontoret",
            "finansavdelingen",
            "Ingrid Johansen",
            "Kari Hansen",
        ],
    ),
    (
        "tex-accents-ot1.pdf",
        Quirk::None,
        &[
            "Bjørn Sæther",
            "brev fra kontoret",
            "Et brev fra kontoret",
            "finansavdelingen",
            "Gisèle Berg",
            "Thérèse Hågen",
            "Jérôme",
        ],
    ),
    (
        "tex-accents-t1.pdf",
        Quirk::None,
        &[
            "Bjørn Sæther",
            "brev fra kontoret",
            "Et brev fra kontoret",
            "finansavdelingen",
            "Gisèle Berg",
            "Thérèse Hågen",
            "Jérôme",
        ],
    ),
    (
        "tex-lualatex.pdf",
        Quirk::None,
        &[
            "æøå ÆØÅ",
            "brev fra kontoret",
            "Et brev fra kontoret",
            "finansavdelingen",
            "Ingrid Marie Johansen",
            "Ingrid Marie Johansen",
            "Kari Hansen",
            "office",
            "Per Olsen",
            "山田太郎",
        ],
    ),
    (
        "tex-pdflatex.pdf",
        Quirk::None,
        &[
            "æøå ÆØÅ",
            "brev fra kontoret",
            "Et brev fra kontoret",
            "finansavdelingen",
            "informasjonsforvaltningsavdelingen",
            "Ingrid Marie Johansen",
            "Ingrid Marie Johansen",
            "Kari Hansen",
            "Nils Berg",
            "office",
            "Ole Kristian Dahl",
            "Per Olsen",
        ],
    ),
    (
        "tex-pdflatex-ot1.pdf",
        Quirk::None,
        &[
            "æøå ÆØÅ",
            "brev fra kontoret",
            "Et brev fra kontoret",
            "finansavdelingen",
            "informasjonsforvaltningsavdelingen",
            "Ingrid Marie Johansen",
            "Ingrid Marie Johansen",
            "Kari Hansen",
            "Nils Berg",
            "office",
            "Ole Kristian Dahl",
            "Per Olsen",
        ],
    ),
    (
        "tex-twocol.pdf",
        Quirk::None,
        &["brev fra kontoret", "Solveig Margrethe Lund"],
    ),
    (
        "tex-xelatex.pdf",
        Quirk::None,
        &[
            "æøå ÆØÅ",
            "brev fra kontoret",
            "Et brev fra kontoret",
            "finansavdelingen",
            "Ingrid Marie Johansen",
            "Ingrid Marie Johansen",
            "Kari Hansen",
            "office",
            "Per Olsen",
            "山田太郎",
        ],
    ),
];

/// A file the engine wrote (classic cross-reference table, every object in the body), with each
/// object passed through `edit` (its number and its bytes, from `N 0 obj` up to the next object),
/// and the table and `startxref` written anew for the new offsets.
fn rebuild(file: &[u8], edit: &dyn Fn(u32, &[u8]) -> Vec<u8>) -> Vec<u8> {
    let find = |hay: &[u8], what: &[u8], from: usize| -> Option<usize> {
        hay[from..]
            .windows(what.len())
            .position(|w| w == what)
            .map(|p| p + from)
    };
    let sx = file
        .windows(9)
        .rposition(|w| w == b"startxref")
        .expect("startxref");
    let digits: String = file[sx + 9..]
        .iter()
        .skip_while(|b| b.is_ascii_whitespace())
        .take_while(|b| b.is_ascii_digit())
        .map(|b| char::from(*b))
        .collect();
    let xref: usize = digits.parse().expect("the offset of the table");
    assert!(file[xref..].starts_with(b"xref"), "a classic table");
    let trailer = find(file, b"trailer", xref).expect("trailer");
    // The entries: "0000000017 00000 n" lines after the subsection header.
    let table = std::str::from_utf8(&file[xref..trailer]).expect("an ASCII table");
    let mut offsets: Vec<(usize, u32)> = Vec::new();
    let mut lines = table.lines().skip(1);
    while let Some(head) = lines.next() {
        let mut h = head.split_whitespace();
        let (Some(first), Some(count)) = (h.next(), h.next()) else {
            continue;
        };
        let (first, count): (u32, u32) = (first.parse().unwrap(), count.parse().unwrap());
        for i in 0..count {
            let entry = lines.next().expect("an entry");
            if entry.trim_end().ends_with('n') {
                offsets.push((entry[..10].parse().unwrap(), first + i));
            }
        }
    }
    offsets.sort();
    let eol: &[u8] = if file[xref + 4] == b'\r' {
        b"\r\n"
    } else {
        b"\n"
    };
    let mut out = file[..offsets[0].0].to_vec();
    let mut new_offsets: Vec<(u32, usize)> = Vec::new();
    for (i, (at, num)) in offsets.iter().enumerate() {
        let end = offsets.get(i + 1).map_or(xref, |o| o.0);
        new_offsets.push((*num, out.len()));
        out.extend(edit(*num, &file[*at..end]));
    }
    new_offsets.sort();
    let size = new_offsets.last().map_or(0, |o| o.0) + 1;
    let new_xref = out.len();
    out.extend_from_slice(b"xref");
    out.extend_from_slice(eol);
    out.extend_from_slice(format!("0 {size}").as_bytes());
    out.extend_from_slice(eol);
    let mut next = 0usize;
    for n in 0..size {
        match new_offsets.get(next) {
            Some((m, off)) if *m == n => {
                out.extend_from_slice(format!("{off:010} 00000 n").as_bytes());
                next += 1;
            }
            _ => out.extend_from_slice(b"0000000000 65535 f"),
        }
        out.extend_from_slice(if eol.len() == 2 { b"\r\n" } else { b" \n" });
    }
    out.extend_from_slice(&file[trailer..sx]);
    out.extend_from_slice(b"startxref");
    out.extend_from_slice(eol);
    out.extend_from_slice(new_xref.to_string().as_bytes());
    out.extend_from_slice(eol);
    out.extend_from_slice(b"%%EOF");
    out.extend_from_slice(eol);
    out
}

/// `bytes` with every `from` replaced by `to`.
fn replace(bytes: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i..].starts_with(from) {
            out.extend_from_slice(to);
            i += from.len();
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    out
}

/// ASCII85 data (up to `~>`) decoded.
fn ascii85(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut group: Vec<u32> = Vec::new();
    for &b in data {
        match b {
            b'~' => break,
            b'z' if group.is_empty() => out.extend_from_slice(&[0; 4]),
            b'!'..=b'u' => {
                group.push(u32::from(b - b'!'));
                if group.len() == 5 {
                    let v = group
                        .iter()
                        .fold(0u32, |a, d| a.wrapping_mul(85).wrapping_add(*d));
                    out.extend_from_slice(&v.to_be_bytes());
                    group.clear();
                }
            }
            _ => {}
        }
    }
    if group.len() > 1 {
        let n = group.len();
        while group.len() < 5 {
            group.push(84);
        }
        let v = group
            .iter()
            .fold(0u32, |a, d| a.wrapping_mul(85).wrapping_add(*d));
        out.extend_from_slice(&v.to_be_bytes()[..n - 1]);
    }
    out
}

/// What the redaction rewrite is to do with each quirk, done to the engine's copy.
fn normalised(copy: &[u8], quirk: Quirk) -> Vec<u8> {
    match quirk {
        Quirk::None => copy.to_vec(),
        Quirk::DocChecksum => without_doc_checksum(copy),
        Quirk::Type3CidToGidMap => rebuild(copy, &|_, obj| {
            if obj.windows(6).any(|w| w == b"/Type3") {
                let o = replace(obj, b"/CIDToGIDMap/Identity", b"");
                replace(&o, b"/CIDToGIDMap /Identity", b"")
            } else {
                obj.to_vec()
            }
        }),
        Quirk::Ascii85Content => rebuild(copy, &|_, obj| {
            let chain = b"/Filter[/ASCII85Decode/FlateDecode]";
            if !obj.windows(chain.len()).any(|w| w == chain) {
                return obj.to_vec();
            }
            let s = obj
                .windows(6)
                .position(|w| w == b"stream")
                .expect("a stream");
            let mut body = s + 6;
            if obj[body] == b'\r' {
                body += 1;
            }
            if obj[body] == b'\n' {
                body += 1;
            }
            let dict = std::str::from_utf8(&obj[..s]).expect("an ASCII dictionary");
            let len_at = dict.find("/Length ").expect("/Length");
            let len_end = dict[len_at + 8..]
                .find(|c: char| !c.is_ascii_digit())
                .map_or(dict.len(), |i| len_at + 8 + i);
            let length: usize = dict[len_at + 8..len_end].parse().expect("a length");
            let end = body + length;
            let data = ascii85(&obj[body..end]);
            let mut new_dict = String::new();
            new_dict.push_str(&dict[..len_at]);
            new_dict.push_str(&format!("/Length {}", data.len()));
            new_dict.push_str(&dict[len_end..]);
            let new_dict = new_dict.replacen(
                std::str::from_utf8(chain).unwrap(),
                "/Filter[/FlateDecode]",
                1,
            );
            let mut out = new_dict.into_bytes();
            out.extend_from_slice(&obj[s..body]);
            out.extend_from_slice(&data);
            out.extend_from_slice(&obj[end..]);
            out
        }),
    }
}

/// Judges the copy: the absent needles clean, the present ones found, through `scan` and the full
/// check.
fn judge_with(name: &str, copy: &[u8], present: &[&str]) -> Vec<String> {
    let mut wrong = Vec::new();
    for absent in ABSENT {
        let s = scan(copy, &text(absent));
        let full = full_check(copy, text(absent));
        println!("REAL {name}: absent {absent:?}: scan={s:?} check={full:?}");
        if !s.is_clean() || !full.is_clean() {
            wrong.push(format!(
                "{name}: {absent:?} is not in it, but scan={s:?} check={full:?}"
            ));
        }
    }
    for p in present {
        let s = scan(copy, &text(p));
        let full = full_check(copy, text(p));
        println!("REAL {name}: present {p:?}: scan={s:?} check={full:?}");
        if !matches!(s, Verdict::Found(_)) || !matches!(full, Verdict::Found(_)) {
            wrong.push(format!(
                "{name}: {p:?} is in it, but scan={s:?} check={full:?}"
            ));
        }
    }
    wrong
}

/// Words of a file that a reader reads one after the other but never as one phrase: "Ingrid" and
/// "Johansen" are the first and the last of three lines of a narrow cell ("Ingrid / Marie /
/// Johansen"), and "Et" stands in no cell or line before "brev fra kontoret" in the Calc sheet and
/// the two-column TeX file. The verifier gives exit 0 for each on the engine's copy; the self-check
/// must call them clean (a correct redaction must not be refused).
const NOT_PHRASES: [(&str, &str); 15] = [
    ("chromium-headerfooter.pdf", "Ingrid Johansen"),
    ("chromium-no-cjk.pdf", "Ingrid Johansen"),
    ("chromium.pdf", "Ingrid Johansen"),
    ("gs10-chromium.pdf", "Ingrid Johansen"),
    ("gs10-lo-writer.pdf", "Ingrid Johansen"),
    ("gs10-pdflatex.pdf", "Ingrid Johansen"),
    ("lo-calc.pdf", "Et brev fra kontoret"),
    ("lo-from-docx.pdf", "Ingrid Johansen"),
    ("lo-writer-rich-tagged.pdf", "Ingrid Johansen"),
    ("lo-writer-rich.pdf", "Ingrid Johansen"),
    ("tex-lualatex.pdf", "Ingrid Johansen"),
    ("tex-pdflatex-ot1.pdf", "Ingrid Johansen"),
    ("tex-pdflatex.pdf", "Ingrid Johansen"),
    ("tex-twocol.pdf", "Et brev fra kontoret"),
    ("tex-xelatex.pdf", "Ingrid Johansen"),
];

fn producer_file(name: &str) -> Vec<u8> {
    std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/real-documents/producers")
            .join(name),
    )
    .expect("the document")
}

#[test]
fn documents_of_more_producers_are_clean_and_their_text_is_found() {
    let mut wrong = Vec::new();
    for (name, quirk, present) in PRODUCERS {
        let copy = saved(&producer_file(name));
        let problems = partridge_pdftext::canon::problems(&copy);
        if quirk == Quirk::None {
            assert!(
                problems.is_empty(),
                "{name} is outside the profile: {problems:?}"
            );
        } else {
            // As the engine writes it today: outside the profile for its quirk alone, and so
            // never called clean.
            let mark = match quirk {
                Quirk::DocChecksum => "/DocChecksum",
                Quirk::Type3CidToGidMap => "/CIDToGIDMap",
                Quirk::Ascii85Content => "ASCII85",
                Quirk::None => unreachable!(),
            };
            assert!(!problems.is_empty(), "{name}");
            assert!(
                problems
                    .iter()
                    .all(|p| p.contains(mark) || p.contains("more way(s)")),
                "{name}: {problems:?}"
            );
            assert!(!scan(&copy, &text(ABSENT[0])).is_clean(), "{name}");
        }
        let copy = normalised(&copy, quirk);
        let problems = partridge_pdftext::canon::problems(&copy);
        assert!(problems.is_empty(), "{name} ({quirk:?}): {problems:?}");
        wrong.extend(judge_with(name, &copy, present));
        for (_, absent) in NOT_PHRASES.iter().filter(|(f, _)| *f == name) {
            let s = scan(&copy, &text(absent));
            let full = full_check(&copy, text(absent));
            println!("REAL {name}: not a phrase {absent:?}: scan={s:?} check={full:?}");
            if !s.is_clean() || !full.is_clean() {
                wrong.push(format!(
                    "{name}: {absent:?} is no phrase of it, but scan={s:?} check={full:?}"
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Microsoft Print to PDF writes `/Type /Stream` into the dictionaries of its font programs, which
/// the profile does not allow (its output embeds whole fonts of the system, so none is kept here):
/// the same key on the font programs of a TrueType subset puts the copy outside the profile, and
/// once the key is gone (as the redaction rewrite is to drop it from font programs) the copy is
/// inside, clean for absent text and found for present text.
#[test]
fn font_programs_marked_as_streams_are_outside_the_profile_only_for_that_key() {
    let raw = std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/real-documents/cairo-liberationsans.pdf"),
    )
    .unwrap();
    let copy = saved(&raw);
    let marked = rebuild(&copy, &|_, obj| {
        if obj.windows(7).any(|w| w == b"Length1") {
            replace(obj, b"<<", b"<</Type/Stream")
        } else {
            obj.to_vec()
        }
    });
    let problems = partridge_pdftext::canon::problems(&marked);
    assert!(!problems.is_empty());
    assert!(problems.iter().all(|p| p.contains("/Type")), "{problems:?}");
    assert!(!scan(&marked, &text(ABSENT[0])).is_clean());
    let normal = rebuild(&marked, &|_, obj| replace(obj, b"/Type/Stream", b""));
    let problems = partridge_pdftext::canon::problems(&normal);
    assert!(problems.is_empty(), "{problems:?}");
    let wrong = judge_with("cairo-liberationsans (marked)", &normal, &[PRESENT]);
    assert!(wrong.is_empty(), "{wrong:#?}");
}
