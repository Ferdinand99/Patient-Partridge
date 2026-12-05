//! The files of re-reviews 7, 8 and 9 of the redaction verifier, kept byte for byte as the reviewer
//! wrote them (`tests/fixtures/review`): hostile files that once passed (images that draw by where
//! they are placed, clips, soft masks, a parser that read streams otherwise than the viewers, old
//! revisions, annotation text, attachments, a shared form operator, stencils painted with a
//! pattern, a `/Length` in a string, 16-bit samples, duplicate and orphan objects, links and
//! tooltips, containers in streams) and their controls. A re-creation could differ from what was
//! found, so they are not written in code like the other test files.
//!
//! Every one is exit 1 or 2 with its spec, and again with `--scrubbed`: never 0. The controls that
//! are correct redactions (`ok1`, `fo1`, `fo2`, `tt1`, `ur1_clean`) are 2 because they are not in the
//! shape that the engine writes (the canonical profile): a file that the engine did not write is not
//! one the check vouches for.
//!
//! Re-review 9 (`rr9`) wrote files in the shape that PDFium writes, each with one thing that may
//! leak: text state tricks in the region, generations, keys named twice, needles in document data
//! (escaped URIs, language codes and invisible characters in text strings, names, glyph names), a
//! leftover cross-reference stream, choice fields and names in widgets, the syntax of a file in a
//! character map. Each is exit 1 or 2 with and without `--scrubbed`, the files with a key named
//! twice also with only the byte and text layers. `c0_clean` is their control (exit 0).
//!
//! Re-review 10 (`rr10`): the files that its findings rest on, each checked by the test that names
//! the finding (tagged pages, which are clean, among them). The check of round 11 (`rr11`): a
//! reference in the dictionary of an inline image, content dictionaries that cannot be read.

mod common;

use std::path::PathBuf;

use common::*;

const REGION: &str = "1:72,400,122,450:0:000000";

/// The cases with a needle instead of a region, as the reviews ran them.
const NEEDLE: [&str; 13] = [
    "att1", "att2", "att3", "att4", "xmp1", "outl1", "atx1", "tu1", "pg1", "rf1", "prc1", "img1",
    "orph2",
];

fn dir(set: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!("tests/fixtures/review/{set}"))
}

/// The argument lists that a fixture is run with.
fn runs(name: &str) -> Vec<Vec<&'static str>> {
    if let Some(v) = runs_rr9(name) {
        return v;
    }
    let region: &'static str = if name == "rb1" {
        "1:-20,400,30,450:0:000000"
    } else {
        REGION
    };
    let mut v: Vec<Vec<&'static str>> = if NEEDLE.contains(&name) {
        vec![
            vec!["--text", "Ola Nordmann"],
            vec!["--scrubbed", "--text", "Ola Nordmann"],
        ]
    } else {
        vec![
            vec!["--region", region],
            vec!["--scrubbed", "--region", region],
        ]
    };
    match name {
        "xmp1" => v.push(vec!["--metadata", "Ola Nordmann"]),
        "outl1" => v.push(vec!["--bookmark", "Ola Nordmann"]),
        "es1" | "dn1" | "pt1" | "sm1" | "tiny1" | "inc1" => {
            v.push(vec!["--text", "Ola N", "--region", REGION]);
        }
        _ => {}
    }
    v
}

/// The runs of a file of re-review 9, whose name starts with what it is (`n_` a needle in
/// document data, `g` a generation or a key named twice, `t_` text state, `w_` a widget, `p_` a
/// clean page outside the profile, `c` the controls): `None` for a file of an earlier review.
fn runs_rr9(name: &str) -> Option<Vec<Vec<&'static str>>> {
    let needle: [&'static str; 2] = ["--text", "Ola Nordmann"];
    let region: [&'static str; 2] = ["--region", REGION];
    let with_scrubbed = |a: &[&'static str]| -> Vec<Vec<&'static str>> {
        let mut s = vec!["--scrubbed"];
        s.extend_from_slice(a);
        vec![a.to_vec(), s]
    };
    let both = [needle[0], needle[1], region[0], region[1]];
    let mut v = match name.split('_').next()? {
        "n" => with_scrubbed(&needle),
        "g1" | "g1c" | "g2" | "g3" | "g4" | "g5" | "g6" => {
            let mut v = with_scrubbed(&region);
            v.extend(with_scrubbed(&both));
            v
        }
        "c0" | "c1" | "t" | "w" | "p" => with_scrubbed(&region),
        _ => return None,
    };
    // A key named twice: also with only the byte and text layers, and with the structure layer.
    if name.starts_with("n_dup_") || name == "p_dupkey_clean" {
        v.push(vec![
            "--only",
            "raw,qdf,carve,decode,text",
            "--text",
            "Ola Nordmann",
        ]);
        v.push(vec![
            "--only",
            "raw,qdf,carve,decode,text,structure",
            "--text",
            "Ola Nordmann",
        ]);
    }
    Some(v)
}

/// Runs every fixture of a set; returns the exit status of each run, by name.
fn run_set(set: &str) -> Vec<(String, Vec<&'static str>, Run)> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir(set))
        .expect("the fixtures of the reviews")
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "pdf"))
        .collect();
    files.sort();
    let mut out = Vec::new();
    for f in files {
        let name = f.file_stem().unwrap().to_string_lossy().into_owned();
        for args in runs(&name) {
            let r = cli_on(&f, &args, &[]);
            out.push((name.clone(), args, r));
        }
    }
    out
}

#[track_caller]
fn never_clean(set: &str) {
    let all = run_set(set);
    assert!(!all.is_empty());
    // The control of re-review 9: a clean redaction in the same shape.
    for (n, a, r) in all.iter().filter(|(n, _, _)| n == "c0_clean") {
        assert_eq!(r.code, 0, "{n} {a:?}\n{}", r.out);
    }
    let clean: Vec<String> = all
        .iter()
        .filter(|(n, _, _)| n != "c0_clean")
        .filter(|(_, _, r)| r.code != 1 && r.code != 2)
        .map(|(n, a, r)| format!("{n} {a:?}: exit {}\n{}", r.code, r.out))
        .collect();
    assert!(clean.is_empty(), "{}", clean.join("\n"));
}

#[test]
fn every_file_of_re_review_7_is_a_leak_or_could_not_check() {
    never_clean("rr7");
}

#[test]
fn every_file_of_re_review_8_is_a_leak_or_could_not_check() {
    never_clean("rr8");
}

fn one(name: &str, args: &[&str]) -> Run {
    cli_on(&dir("rr8").join(format!("{name}.pdf")), args, &[])
}

/// The findings of re-review 8, each by the check that closes it.
#[test]
fn each_finding_of_re_review_8_is_closed_where_it_was_open() {
    let region = ["--region", REGION];
    // C11: the operator of a form without resources draws an image in one run and the form with
    // the signature in another. The x-ray copy keeps the operator, so the signature is drawn; and
    // the form without resources is outside the profile.
    let r = one("rs1", &region);
    assert_eq!(r.code, 1, "{}", r.out);
    assert!(r.out.contains("x-ray render: "), "{}", r.out);
    assert!(r.out.contains("no /Resources of its own"), "{}", r.out);
    // C12: a stencil painted with a pattern is never like a background.
    for name in ["sp1", "sp2", "sp3"] {
        let r = one(name, &region);
        assert_eq!(r.code, 1, "{name}\n{}", r.out);
        assert!(
            r.out
                .contains("a stencil mask (/ImageMask) meets the region"),
            "{name}\n{}",
            r.out
        );
    }
    // C13: a /Length in a string or a nested dictionary is no /Length: the stream is read to its
    // real end, and the signature is drawn.
    for name in ["ln1", "ln2"] {
        let r = one(name, &region);
        assert_eq!(r.code, 1, "{name}\n{}", r.out);
        assert!(r.out.contains("x-ray render: "), "{name}\n{}", r.out);
    }
    // I49: 16-bit samples are compared at their full depth (and are outside the profile).
    for name in ["b16", "b16s"] {
        let r = one(name, &region);
        assert_eq!(r.code, 2, "{name}\n{}", r.out);
        assert!(r.out.contains("full depth"), "{name}\n{}", r.out);
    }
    // I50: an object twice, an object that nothing uses.
    let r = one("dup1", &region);
    assert!(r.out.contains("is in the file twice"), "{}", r.out);
    let r = one("orph1", &region);
    assert!(r.out.contains("used by nothing"), "{}", r.out);
    // I51: a link with a URI, a script, a tooltip over the region.
    for (name, what) in [
        ("lk1", "a URI that a viewer shows"),
        ("js1", "a script"),
        ("wtu1", "/TU"),
    ] {
        let r = one(name, &region);
        assert_eq!(r.code, 1, "{name}\n{}", r.out);
        assert!(r.out.contains(what), "{name}\n{}", r.out);
    }
    // I52: a zip whose first member is named like a PDF, a related file, a 3D stream, a PDF as
    // image data: outside the profile.
    let needle = ["--text", "Ola Nordmann"];
    for (name, what) in [
        ("pg1", "attached files"),
        ("rf1", "a related file"),
        ("prc1", "3D"),
        ("img1", "a PDF file"),
    ] {
        let r = one(name, &needle);
        assert_ne!(r.code, 0, "{name}\n{}", r.out);
        assert!(r.out.contains(what), "{name}\n{}", r.out);
    }
}

#[test]
fn every_file_of_re_review_9_is_a_leak_or_could_not_check() {
    never_clean("rr9");
}

fn nine(name: &str, args: &[&str]) -> Run {
    cli_on(&dir("rr9").join(format!("{name}.pdf")), args, &[])
}

/// The findings of re-review 9, each by the check that closes it.
#[test]
fn each_finding_of_re_review_9_is_closed_where_it_was_open() {
    let needle = ["--text", "Ola Nordmann"];
    let region = ["--region", REGION];
    // I53: the leftover cross-reference stream is an orphan like any other: whatever its entries
    // hold, the file is outside the profile.
    for name in ["n_xref_zlib", "n_xref_zlib_raw"] {
        let r = nine(name, &needle);
        assert_eq!(r.code, 2, "{name}\n{}", r.out);
        assert!(
            r.out
                .contains("a cross-reference stream left from the file that was read"),
            "{name}\n{}",
            r.out
        );
    }
    // I54: a phrase in a URI with percent escapes (also of every byte, and of an escape that
    // takes out the space), with `+` for a space, in a `mailto:` address.
    for name in [
        "n_uri_pct",
        "n_uri_pct2",
        "n_uri_pctall",
        "n_uri_plus",
        "n_uri_mailto",
    ] {
        let r = nine(name, &needle);
        assert_eq!(r.code, 1, "{name}\n{}", r.out);
        assert!(r.out.contains("LEAK layer=structure"), "{name}\n{}", r.out);
    }
    // I55: a widget over the region with the phrase among its options, or as a name.
    for name in [
        "w_opt_combo",
        "w_opt_list",
        "w_opt_list_i",
        "w_name_t",
        "w_name_tu",
        "w_name_v",
    ] {
        let r = nine(name, &region);
        assert_eq!(r.code, 1, "{name}\n{}", r.out);
        assert!(
            r.out.contains("a Widget annotation has text in /"),
            "{name}\n{}",
            r.out
        );
    }
    // I56: a language code, a soft hyphen or a zero-width space inside the phrase; a soft hyphen
    // that WinAnsiEncoding draws as a hyphen.
    for name in ["n_info_langesc", "n_info_shy", "n_info_zwsp", "n_text_shy"] {
        let r = nine(name, &needle);
        assert_eq!(r.code, 1, "{name}\n{}", r.out);
    }
    // Glyph names of /Differences that spell the phrase in a font that nothing draws with.
    let r = nine("n_differences", &needle);
    assert_eq!(r.code, 1, "{}", r.out);
    // I57: a key named twice is outside the profile whatever layers run, and every layer reads
    // the last one, as PDFium does.
    for name in ["n_dup_enc", "n_dup_enc_big", "n_dup_res", "p_dupkey_clean"] {
        let r = nine(
            name,
            &[
                "--only",
                "raw,qdf,carve,decode,text",
                "--text",
                "Ola Nordmann",
            ],
        );
        assert_ne!(r.code, 0, "{name}\n{}", r.out);
        assert!(r.out.contains("more than once"), "{name}\n{}", r.out);
    }
    for name in ["n_dup_enc_big", "n_dup_res"] {
        let r = nine(name, &["--only", "decode", "--text", "Ola Nordmann"]);
        assert_eq!(r.code, 1, "{name}\n{}", r.out);
        assert!(r.out.contains("LEAK layer=decode"), "{name}\n{}", r.out);
    }
    // m37: generations other than 0.
    for (name, args) in [("p_gen1_clean", &region), ("g1_annot_gen", &region)] {
        let r = nine(name, args);
        assert_eq!(r.code, 2, "{name}\n{}", r.out);
        assert!(r.out.contains("with the generation 1"), "{name}\n{}", r.out);
    }
    // m38: %%EOF in a character map does not hide the keywords after it.
    let r = nine("p_cmap_syntax", &region);
    assert_eq!(r.code, 2, "{}", r.out);
    assert!(r.out.contains("holds a trailer"), "{}", r.out);
    assert!(r.out.contains("holds an object header"), "{}", r.out);
}

fn ten(name: &str, args: &[&str]) -> Run {
    cli_on(&dir("rr10").join(format!("{name}.pdf")), args, &[])
}

/// The files of re-review 10 that its findings rest on (`rr10`), byte for byte: tagged pages,
/// names with a bad `#` escape, names in PDFDocEncoding, a URI with a byte that is no UTF-8,
/// control characters inside a word.
#[test]
fn each_finding_of_re_review_10_is_closed_where_it_was_open() {
    let region = ["--region", REGION];
    let scrubbed_region = ["--scrubbed", "--region", REGION];
    // I58: marked content with an inline property list is no comment. A tagged page and an
    // artifact are clean, like the same marks through /Properties and the page without marks.
    for name in ["k0_clean_r", "k1_mcid_r", "k2_mcid_name_r", "k3_artifact_r"] {
        for args in [&region[..], &scrubbed_region[..]] {
            let r = ten(name, args);
            assert_eq!(r.code, 0, "{name} {args:?}\n{}", r.out);
        }
    }
    // A reference inside a property list (content has no objects to refer to; qpdf takes it for a
    // key that is no name) is refused.
    for args in [&region[..], &scrubbed_region[..]] {
        let r = ten("e_bdc_ref_r", args);
        assert_eq!(r.code, 2, "{args:?} {}", r.out);
        assert!(r.out.contains("a dictionary with a reference"), "{}", r.out);
    }
    // A hex string that does not end, inside a property list, is still refused.
    let r = ten("d_bdc_after_badhex_r", &region);
    assert_eq!(r.code, 2, "{}", r.out);
    assert!(
        r.out.contains("a hex string that does not end"),
        "{}",
        r.out
    );
    // m40: a name with a bad # escape is outside the profile, whatever layers run.
    for name in ["b_info_badhex_n", "b_info_badhex2_n", "b_field_badhex_n"] {
        for args in [
            &["--text", "Ola Nordmann"][..],
            &["--scrubbed", "--text", "Ola Nordmann"][..],
            &["--only", "raw,qdf,carve,decode", "--text", "Ola Nordmann"][..],
        ] {
            let r = ten(name, args);
            assert_ne!(r.code, 0, "{name} {args:?}\n{}", r.out);
            assert!(
                r.out.contains("that is not followed by two hex digits"),
                "{name} {args:?}\n{}",
                r.out
            );
        }
    }
    let r = ten("b_key_badhex_r", &region);
    assert_eq!(r.code, 2, "{}", r.out);
    assert!(
        r.out.contains("that is not followed by two hex digits"),
        "{}",
        r.out
    );
    // m41: names read in PDFDocEncoding, as PDFium reads them; a URI with a byte that is no UTF-8
    // is read in UTF-8 (the other bytes replaced) as well as in Latin-1.
    for (name, needle) in [
        ("b_field_pdfdoc_n", "\u{141}ukasz Nowak"),
        ("b_field_pdfdoc_quote_n", "O\u{2019}Brien"),
        ("u_mixed_n", "\u{C5}se Nordmann"),
    ] {
        for args in [
            &["--text", needle][..],
            &["--scrubbed", "--text", needle][..],
        ] {
            let r = ten(name, args);
            assert_eq!(r.code, 1, "{name} {args:?}\n{}", r.out);
        }
    }
    // Control characters inside the word are invisible like format characters.
    for name in ["c_bel_n", "c_nul_n"] {
        let r = ten(name, &["--text", "Ola Nordmann"]);
        assert_eq!(r.code, 1, "{name}\n{}", r.out);
    }
}

fn eleven(name: &str, args: &[&str]) -> Run {
    cli_on(&dir("rr11").join(format!("{name}.pdf")), args, &[])
}

/// The files of the check of round 11 (`rr11`), byte for byte: a reference in the dictionary of an
/// inline image, and content dictionaries that cannot be read.
#[test]
fn each_finding_of_the_check_of_round_11_is_closed() {
    let region = ["--region", REGION, "--text", "Ola Nordmann"];
    let scrubbed = ["--scrubbed", "--region", REGION, "--text", "Ola Nordmann"];
    // I59: a reference in the dictionary of an inline image over the region (PDFium ends the
    // dictionary at it and draws other samples than Poppler) is outside the profile, also when white
    // space follows it; the same image with no reference is clean.
    for name in ["z_inline_ref_ws_r", "z_inline_ref_plain_r"] {
        for args in [&region[..], &scrubbed[..]] {
            let r = eleven(name, args);
            assert_eq!(r.code, 2, "{name} {args:?}\n{}", r.out);
            assert!(
                r.out
                    .contains("an inline image whose dictionary holds a reference"),
                "{name}\n{}",
                r.out
            );
        }
    }
    for args in [&region[..], &scrubbed[..]] {
        let r = eleven("z_inline_noref_r", args);
        assert_eq!(r.code, 0, "{args:?}\n{}", r.out);
    }
    // n1: the message of an inline image names its problem (here a bad # escape).
    let r = eleven("m_inline_r", &region);
    assert_eq!(r.code, 2, "{}", r.out);
    assert!(
        r.out.contains("whose # is not followed by two hex digits"),
        "{}",
        r.out
    );
    // m44: a content dictionary that cannot be read is outside the profile, whatever layers run
    // (PDFium draws the phrase after it, Poppler takes it for the dictionary); the control with a
    // closed dictionary is a leak of the decode layer.
    for args in [
        &["--text", "Ola Nordmann"][..],
        &["--only", "raw,qdf,carve,decode", "--text", "Ola Nordmann"][..],
    ] {
        let r = eleven("z_unbal_diff_n", args);
        assert_eq!(r.code, 2, "{args:?}\n{}", r.out);
        assert!(
            r.out.contains("a dictionary that cannot be read"),
            "{}",
            r.out
        );
        let r = eleven("z_diff_ok_n", args);
        assert_eq!(r.code, 1, "{args:?}\n{}", r.out);
    }
    // Content dictionaries that were refused only by the warnings of Poppler or qpdf: now by the
    // profile as well.
    for name in ["a_triple_lt_r", "a_unbal_close_r", "r_ref_tight_r"] {
        let r = eleven(
            name,
            &["--only", "raw,qdf,carve,decode", "--text", "Ola Nordmann"],
        );
        assert_eq!(r.code, 2, "{name}\n{}", r.out);
        assert!(r.out.contains("canonical profile"), "{name}\n{}", r.out);
    }
}
