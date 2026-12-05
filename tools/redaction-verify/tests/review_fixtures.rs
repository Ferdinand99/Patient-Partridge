//! The files of re-reviews 7 and 8 of the redaction verifier, kept byte for byte as the reviewer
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
    let clean: Vec<String> = all
        .iter()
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
