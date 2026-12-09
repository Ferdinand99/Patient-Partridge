//! Re-review probes of the redaction of whole objects: the x-ray, "shown elsewhere", needle
//! pieces, scattered text, foreign /Redact annotations, the odd-page guard. Run with
//! `--test-threads 1`; `PROBE_OUT=<dir>` keeps every saved output with the verifier spec. The r5
//! tests run one at a time (`ODD_TYPE` sets the second page's type keys): a PDFium stop ends the
//! process.

mod common;

use common::{ask, engine, error_code, open, page_text, save_all, Shot};
use partridge_protocol::{
    Applied, CheckSpec, ErrorCode, ForeignRedacts, Mark, MarkKind, Needle, NeedleKind, PlanSpec,
    RedactPlan, RedactRequest, RedactResponse, RequestBody, ResponseBody, StampKind, Verdict,
};
use partridge_testkit as kit;
use partridge_testkit::scrub::{file, s, v, O};

const SECRET: &str = "Zebracorn Quillfeather";

// ---- helpers (as in tests/redact.rs) -----------------------------------------------------------

/// Pages of 400 x 400 with their content and extra page keys; Helvetica as `/F1` (object 3),
/// `extra` objects from 20 on, `catalog` added to the catalog, `trailer` to the trailer.
fn pdf_with(pages: &[(&str, &str)], catalog: &str, extra: &[(u32, O)], trailer: &str) -> Vec<u8> {
    let kids: Vec<String> = (0..pages.len())
        .map(|i| format!("{} 0 R", 4 + 2 * i))
        .collect();
    let mut objs = vec![
        (1, v(&format!("<< /Type /Catalog /Pages 2 0 R{catalog} >>"))),
        (
            2,
            v(&format!(
                "<< /Type /Pages /Kids [{}] /Count {} >>",
                kids.join(" "),
                pages.len()
            )),
        ),
        (
            3,
            v("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"),
        ),
    ];
    for (i, (content, page)) in pages.iter().enumerate() {
        let n = 4 + 2 * i as u32;
        let resources = if page.contains("/Resources") {
            ""
        } else {
            " /Resources << /Font << /F1 3 0 R >> >>"
        };
        let contents = if page.contains("/Contents") {
            String::new()
        } else {
            format!(" /Contents {} 0 R", n + 1)
        };
        objs.push((
            n,
            v(&format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400]{resources}{contents}{page} >>"
            )),
        ));
        objs.push((n + 1, s("", content.as_bytes())));
    }
    objs.extend(extra.iter().cloned());
    file(&objs, trailer, false, &[])
}

fn pdf(pages: &[(&str, &str)], catalog: &str, extra: &[(u32, O)]) -> Vec<u8> {
    pdf_with(pages, catalog, extra, "")
}

fn user(page: u32, rect: [f32; 4]) -> Mark {
    Mark {
        page,
        rect,
        kind: MarkKind::Objects,
        drawn: false,
    }
}

fn spec(marks: Vec<Mark>) -> PlanSpec {
    PlanSpec {
        marks,
        fill: [0, 0, 0],
        flatten_refused: false,
        clear_shared_fields: false,
        foreign: ForeignRedacts::Keep,
    }
}

fn plan(
    e: &mut partridge_engine::Engine,
    doc: u32,
    spec: PlanSpec,
) -> Result<RedactPlan, ErrorCode> {
    match ask(e, RequestBody::Redact(RedactRequest::Plan { doc, spec })) {
        ResponseBody::Redact(RedactResponse::Planned(p)) => Ok(*p),
        other => Err(error_code(other)),
    }
}

fn apply(e: &mut partridge_engine::Engine, doc: u32, id: u64) -> Result<Applied, ErrorCode> {
    match ask(
        e,
        RequestBody::Redact(RedactRequest::Apply { doc, plan: id }),
    ) {
        ResponseBody::Redact(RedactResponse::Applied(a)) => Ok(a),
        other => Err(error_code(other)),
    }
}

/// The self-check (PDFium and all) of a file, in the engine.
fn check(e: &mut partridge_engine::Engine, bytes: &[u8], spec: &CheckSpec) -> Verdict {
    let doc = open(e, bytes, None).unwrap();
    let verdict = match ask(
        e,
        RequestBody::Redact(RedactRequest::Check {
            doc,
            spec: spec.clone(),
        }),
    ) {
        ResponseBody::Redact(RedactResponse::Checked(v)) => v,
        other => panic!("{other:?}"),
    };
    let _ = ask(e, RequestBody::Close { doc });
    verdict
}

fn text_spec(t: &str) -> CheckSpec {
    CheckSpec {
        needles: vec![Needle::text(NeedleKind::Text, t)],
        ..CheckSpec::default()
    }
}

fn has(file: &[u8], what: &[u8]) -> bool {
    file.windows(what.len()).any(|w| w == what)
}

/// What a plan + apply + save gave.
#[allow(clippy::large_enum_variant)]
enum Run {
    /// The plan did not apply (refusals, or the check was not clean), or the request failed.
    Refused(String),
    Saved(RedactPlan, Vec<u8>),
}

/// Plans `spec` on `raw`, applies it when it applies, saves.
fn run(raw: &[u8], spec: PlanSpec) -> Run {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, raw, None).expect("the probe file opens");
    let p = match plan(e, doc, spec) {
        Ok(p) => p,
        Err(code) => {
            let _ = ask(e, RequestBody::Close { doc });
            return Run::Refused(format!("plan error {code:?}"));
        }
    };
    if !p.applies() {
        let _ = ask(e, RequestBody::Close { doc });
        return Run::Refused(format!(
            "refusals {:?}, verdict {:?}",
            p.refusals, p.verdict
        ));
    }
    if let Err(code) = apply(e, doc, p.id) {
        let _ = ask(e, RequestBody::Close { doc });
        return Run::Refused(format!("apply error {code:?}"));
    }
    let out = save_all(e, doc);
    let _ = ask(e, RequestBody::Close { doc });
    Run::Saved(p, out)
}

// ---- the verifier's spec (as the K2/K3 harness writes it) --------------------------------------

fn js(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn spec_json(spec: &CheckSpec, extra_text: &[&str]) -> String {
    let mut text: Vec<String> = extra_text.iter().map(|t| js(t)).collect();
    let mut fields = Vec::new();
    let mut images = Vec::new();
    for n in &spec.needles {
        match n.kind {
            NeedleKind::ImageSha256 => images.push(js(&n
                .bytes
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>())),
            NeedleKind::Field => fields.push(js(n.as_text().unwrap_or(""))),
            // As the harness: the verifier is not given needles shown elsewhere.
            NeedleKind::Elsewhere => {}
            _ => text.push(js(n.as_text().unwrap_or(""))),
        }
    }
    let mut parts = Vec::new();
    for (k, vals) in [("text", text), ("fields", fields), ("image_sha256", images)] {
        if !vals.is_empty() {
            parts.push(format!("{}: [{}]", js(k), vals.join(", ")));
        }
    }
    if !spec.regions.is_empty() {
        let r: Vec<String> = spec
            .regions
            .iter()
            .map(|r| {
                format!(
                    "{{\"page\": {}, \"rect\": [{}, {}, {}, {}], \"fill\": \"#{:02x}{:02x}{:02x}\"}}",
                    r.page + 1,
                    r.rect[0],
                    r.rect[1],
                    r.rect[2],
                    r.rect[3],
                    r.fill[0],
                    r.fill[1],
                    r.fill[2]
                )
            })
            .collect();
        parts.push(format!("\"regions\": [{}]", r.join(", ")));
    }
    format!("{{{}}}", parts.join(", "))
}

/// Writes `bytes` and its spec for the verifier when `PROBE_OUT` is set.
fn keep(name: &str, bytes: &[u8], spec: &CheckSpec, extra_text: &[&str]) {
    if let Ok(dir) = std::env::var("PROBE_OUT") {
        let dir = std::path::Path::new(&dir);
        let _ = std::fs::create_dir_all(dir);
        std::fs::write(dir.join(format!("{name}.pdf")), bytes).unwrap();
        std::fs::write(
            dir.join(format!("{name}.json")),
            spec_json(spec, extra_text),
        )
        .unwrap();
    }
}

// ---- R1. The x-ray: ink that draws as page colour ----------------------------------------------

/// A Type 3 font whose glyph `a` declares (d1) a box of 0..100 glyph units and paints a square at
/// 1000..1500 (ink at (140..190, 140..190) for a text object at (40, 40), 10 pt); `extra`
/// resources added to the page's.
fn liar(content: &str, extra_res: &str) -> Vec<u8> {
    pdf(
        &[(
            content,
            &format!(" /Resources << /Font << /F1 3 0 R /T3 20 0 R >>{extra_res} >>"),
        )],
        "",
        &[
            (
                20,
                v("<< /Type /Font /Subtype /Type3 /FontBBox [0 0 100 100] /FontMatrix [0.01 0 0 0.01 0 0] /CharProcs << /a 21 0 R >> /Encoding << /Type /Encoding /Differences [97 /a] >> /FirstChar 97 /LastChar 97 /Widths [100] /Resources << >> >>"),
            ),
            (21, s("", b"100 0 0 0 100 100 d1 1000 1000 500 500 re f")),
            (22, v("<< /Type /ExtGState /ca 0 /CA 0 >>")),
            (23, v("<< /Type /ExtGState /BM /Lighten >>")),
            (24, v("<< /Type /ExtGState /OP true /op true /OPM 1 >>")),
        ],
    )
}

const KEPT_LINE: &str = "BT /F1 12 Tf 40 360 Td (Kept line of text) Tj ET";

#[test]
fn r1_ink_that_the_xray_draws_as_white_is_still_removed_or_refused() {
    let gs = " /ExtGState << /G0 22 0 R /G1 23 0 R /G2 24 0 R >>";
    let cases: Vec<(&str, String)> = vec![
        // White ink on a black banner that lies in the region (the banner goes; the white glyph
        // stays on white).
        (
            "r1-white-on-banner",
            format!("0 g 130 130 70 70 re f 1 g BT /T3 10 Tf 40 40 Td (a) Tj ET 0 g {KEPT_LINE}"),
        ),
        // White ink on white.
        (
            "r1-white",
            format!("1 g BT /T3 10 Tf 40 40 Td (a) Tj ET 0 g {KEPT_LINE}"),
        ),
        // Fully transparent ink.
        (
            "r1-alpha0",
            format!("q /G0 gs BT /T3 10 Tf 40 40 Td (a) Tj ET Q {KEPT_LINE}"),
        ),
        // Black ink with blend mode Lighten (draws nothing on white).
        (
            "r1-lighten",
            format!("q /G1 gs 0 g BT /T3 10 Tf 40 40 Td (a) Tj ET Q {KEPT_LINE}"),
        ),
        // Overprint of zero ink in CMYK.
        (
            "r1-overprint",
            format!("q /G2 gs 0 0 0 0 k BT /T3 10 Tf 40 40 Td (a) Tj ET Q {KEPT_LINE}"),
        ),
        // The glyph clipped away by a clip that lies outside the region.
        (
            "r1-clipped",
            format!("q 0 0 20 20 re W n BT /T3 10 Tf 40 40 Td (a) Tj ET Q {KEPT_LINE}"),
        ),
        // Clip-only text (render mode 7), nothing painted after.
        (
            "r1-mode7",
            format!("q BT 7 Tr /T3 10 Tf 40 40 Td (a) Tj ET Q {KEPT_LINE}"),
        ),
        // Invisible text (render mode 3).
        (
            "r1-mode3",
            format!("BT 3 Tr /T3 10 Tf 40 40 Td (a) Tj ET {KEPT_LINE}"),
        ),
    ];
    let mut left = Vec::new();
    for (name, content) in cases {
        let raw = liar(&content, gs);
        match run(&raw, spec(vec![user(0, [130.0, 130.0, 200.0, 200.0])])) {
            Run::Refused(why) => {
                println!("PROBE {name}: refused ({why}) - secure");
                // The offer: the page made flat, kept for the verifier.
                let flat = PlanSpec {
                    flatten_refused: true,
                    ..spec(vec![user(0, [130.0, 130.0, 200.0, 200.0])])
                };
                match run(&raw, flat) {
                    Run::Saved(p, out) => {
                        assert_eq!(p.flattened, vec![0], "{name}");
                        assert!(!kit::text_in_file(&out, "1000 1000 500 500 re"), "{name}");
                        keep(&format!("{name}-flat"), &out, &p.spec, &[]);
                        println!("PROBE {name}: made flat when asked");
                    }
                    Run::Refused(why) => panic!("PROBE {name}: refused when made flat ({why})"),
                }
            }
            Run::Saved(p, out) => {
                keep(name, &out, &p.spec, &[]);
                // The glyph procedure, also in an inflated stream, or the character on the page.
                let glyph = kit::text_in_file(&out, "1000 1000 500 500 re") || {
                    let mut guard = engine();
                    let e = &mut guard.0;
                    let doc = open(e, &out, None).unwrap();
                    let t = page_text(e, doc, 0).0;
                    let _ = ask(e, RequestBody::Close { doc });
                    t.contains('a')
                };
                println!(
                    "PROBE {name}: applied, items {}, verdict {:?}; the lying glyph is still in the file: {glyph}",
                    p.items.len(),
                    p.verdict
                );
                if glyph {
                    left.push(name);
                }
            }
        }
    }
    assert!(
        left.is_empty(),
        "a glyph whose ink lies under the mark stays (covered only): {left:?}"
    );
}

// ---- R2. "Shown elsewhere" for copies a reader does not see ------------------------------------

#[test]
fn r2_a_copy_nobody_sees_does_not_count_as_shown_even_with_ink_in_its_box() {
    let page0 = format!(
        "BT /F1 18 Tf 40 300 Td ({SECRET}) Tj ET BT /F1 12 Tf 40 100 Td (Kept line of text) Tj ET"
    );
    let cases: Vec<(&str, String, &str, &str)> = vec![
        // Grey text on a grey bar.
        (
            "r2-grey-on-grey",
            format!("0.5 g 30 190 330 30 re f 0.5 g BT /F1 18 Tf 40 200 Td ({SECRET}) Tj ET"),
            "",
            "",
        ),
        // Transparent text over a visible rule.
        (
            "r2-alpha0-over-rule",
            format!("0 g 40 203 300 2 re f q /G0 gs BT /F1 18 Tf 40 200 Td ({SECRET}) Tj ET Q"),
            " /Resources << /Font << /F1 3 0 R >> /ExtGState << /G0 22 0 R >> >>",
            "",
        ),
        // Text clipped away, a visible rule in its box.
        (
            "r2-clipped-over-rule",
            format!(
                "0 g 40 203 300 2 re f q 0 0 1 1 re W n BT /F1 18 Tf 40 200 Td ({SECRET}) Tj ET Q"
            ),
            "",
            "",
        ),
        // Text in a layer that is off, a visible rule in its box.
        (
            "r2-hidden-layer-over-rule",
            format!(
                "0 g 40 203 300 2 re f /OC /L1 BDC BT /F1 18 Tf 40 200 Td ({SECRET}) Tj ET EMC"
            ),
            " /Resources << /Font << /F1 3 0 R >> /Properties << /L1 21 0 R >> >>",
            " /OCProperties << /OCGs [21 0 R] /D << /OFF [21 0 R] >> >>",
        ),
        // Control: a plain visible copy (shown; applies with the offer).
        (
            "r2-visible-control",
            format!("0 g BT /F1 18 Tf 40 200 Td ({SECRET}) Tj ET"),
            "",
            "",
        ),
    ];
    let mut wrong = Vec::new();
    for (name, page1, page1_keys, catalog) in cases {
        let raw = pdf(
            &[(&page0, ""), (&page1, page1_keys)],
            catalog,
            &[
                (21, v("<< /Type /OCG /Name (Layer) >>")),
                (22, v("<< /Type /ExtGState /ca 0 /CA 0 >>")),
            ],
        );
        match run(&raw, spec(vec![user(0, [30.0, 290.0, 330.0, 325.0])])) {
            Run::Refused(why) => println!("PROBE {name}: refused ({why})"),
            Run::Saved(p, out) => {
                keep(name, &out, &p.spec, &[SECRET]);
                let elsewhere = p
                    .spec
                    .needles
                    .iter()
                    .filter(|n| n.kind == NeedleKind::Elsewhere)
                    .count();
                println!(
                    "PROBE {name}: applied; also_on {:?}, offered boxes {:?}, elsewhere needles {elsewhere}; the copy stays: {}",
                    p.also_on,
                    p.also_marks.iter().map(|m| m.rect).collect::<Vec<_>>(),
                    kit::text_in_file(&out, SECRET)
                );
                if name != "r2-visible-control" {
                    wrong.push(name);
                }
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "copies a reader cannot see counted as shown elsewhere: {wrong:?}"
    );
}

// ---- R3. Scattered text: ordinary layouts --------------------------------------------------------

#[test]
fn r3_ordinary_layouts_are_not_scattered() {
    // Two columns, one text object a line, read column by column.
    let mut two = String::new();
    for (i, w) in ["Alpha line one", "Bravo line two", "Charlie line three"]
        .iter()
        .enumerate()
    {
        two.push_str(&format!("BT /F1 12 Tf 40 {} Td ({w}) Tj ET ", 300 - 20 * i));
    }
    for (i, w) in ["Delta line four", "Echo line five", "Foxtrot line six"]
        .iter()
        .enumerate()
    {
        two.push_str(&format!(
            "BT /F1 12 Tf 220 {} Td ({w}) Tj ET ",
            300 - 20 * i
        ));
    }
    // Text turned a quarter (reads up the page), one object a word.
    let turned = "BT /F1 14 Tf 0 1 -1 0 200 60 Tm (Golfword) Tj ET BT /F1 14 Tf 0 1 -1 0 200 140 Tm (Hotelword) Tj ET BT /F1 14 Tf 0 1 -1 0 200 220 Tm (Indiaword) Tj ET";
    // Vertical text drawn top down, one object a letter (as some CJK producers do).
    let mut down = String::new();
    for (i, c) in "Juliett".chars().enumerate() {
        down.push_str(&format!(
            "BT /F1 14 Tf 100 {} Td ({c}) Tj ET ",
            300 - 16 * i
        ));
    }
    for (i, c) in "Kilo".chars().enumerate() {
        down.push_str(&format!("BT /F1 14 Tf 80 {} Td ({c}) Tj ET ", 300 - 16 * i));
    }
    // Words of one line in several objects with a superscript (Ts) and narrow letters (Tz).
    let line = "BT /F1 14 Tf 40 300 Td (Lima) Tj ET BT /F1 14 Tf 5 Ts 80 300 Td (2) Tj ET BT /F1 14 Tf 60 Tz 90 300 Td (Mikeword) Tj ET";
    let cases: Vec<(&str, String, [f32; 4])> = vec![
        ("r3-two-columns", two, [30.0, 240.0, 380.0, 320.0]),
        (
            "r3-turned-words",
            turned.to_string(),
            [180.0, 50.0, 210.0, 320.0],
        ),
        ("r3-vertical-columns", down, [70.0, 180.0, 120.0, 320.0]),
        (
            "r3-ts-tz-line",
            line.to_string(),
            [30.0, 290.0, 200.0, 325.0],
        ),
    ];
    let mut refused = Vec::new();
    for (name, content, region) in cases {
        let raw = pdf(&[(&content, "")], "", &[]);
        match run(&raw, spec(vec![user(0, region)])) {
            Run::Refused(why) => {
                println!("PROBE {name}: refused ({why})");
                if why.contains("ScatteredText") {
                    refused.push(name);
                }
            }
            Run::Saved(p, out) => {
                keep(name, &out, &p.spec, &[]);
                println!("PROBE {name}: applied ({} items)", p.items.len());
            }
        }
    }
    assert!(
        refused.is_empty(),
        "ordinary layouts refused as scattered: {refused:?}"
    );
}

/// Pieces of one text object drawn over each other and out of order: the scattered rule looks at
/// needles of two or more objects only. Judged by the verifier on the plan's own spec.
#[test]
fn r3b_one_object_drawn_out_of_order() {
    // "Zebra" then back to the left and up for "corn" over it, then a decoy line below that
    // continues the word in another order.
    let content = "BT /F1 14 Tf 40 300 Td (Zebra) Tj -40 2 Td (corn) Tj 0 -40 Td (Zeb) Tj 30 0 Td (racorn) Tj ET BT /F1 12 Tf 40 100 Td (Kept line of text) Tj ET";
    let raw = pdf(&[(content, "")], "", &[]);
    match run(&raw, spec(vec![user(0, [30.0, 290.0, 120.0, 325.0])])) {
        Run::Refused(why) => println!("PROBE r3b: refused ({why})"),
        Run::Saved(p, out) => {
            keep("r3b-one-object", &out, &p.spec, &[]);
            println!(
                "PROBE r3b: applied; needles {:?}",
                p.spec
                    .needles
                    .iter()
                    .map(|n| (n.kind, n.bytes.len()))
                    .collect::<Vec<_>>()
            );
        }
    }
}

// ---- R4. Foreign /Redact annotations ----------------------------------------------------------

#[test]
fn r4_foreign_redaction_marks() {
    let content = format!(
        "BT /F1 18 Tf 40 300 Td ({SECRET}) Tj ET BT /F1 12 Tf 40 100 Td (Kept line of text) Tj ET"
    );
    // (a) written in place in /Annots of page 2 (not by reference), the person marks page 1.
    let inline = pdf(
        &[
            ("BT /F1 12 Tf 40 360 Td (Page one text) Tj ET", ""),
            (
                &content,
                " /Annots [<< /Type /Annot /Subtype /Redact /Rect [30 290 330 325] >>]",
            ),
        ],
        "",
        &[],
    );
    match run(&inline, spec(vec![user(0, [30.0, 350.0, 200.0, 375.0])])) {
        Run::Refused(why) => {
            println!("PROBE r4a (in place, page 2): refused ({why})");
            // Recognised as a redaction mark of another program: the choice is offered.
            assert!(why.contains("ForeignRedact"), "{why}");
        }
        Run::Saved(p, out) => {
            keep("r4a-inline", &out, &p.spec, &[SECRET]);
            println!(
                "PROBE r4a (in place, page 2): applied; the /Redact stays: {}; the text under it stays: {}",
                has(&out, b"/Redact"),
                kit::text_in_file(&out, SECRET)
            );
            panic!("an unapplied redaction mark written in place was kept without a choice");
        }
    }
    // (b) by reference with QuadPoints over only the first word and a Rect over the line; apply.
    let quads = pdf(
        &[(&content, " /Annots [20 0 R]")],
        "",
        &[(
            20,
            v("<< /Type /Annot /Subtype /Redact /Rect [30 290 330 325] /QuadPoints [38 318 140 318 38 296 140 296] /OverlayText (Withheld) >>"),
        )],
    );
    let mut sp = spec(vec![user(0, [30.0, 90.0, 200.0, 115.0])]);
    sp.foreign = ForeignRedacts::Apply;
    match run(&quads, sp) {
        Run::Refused(why) => println!("PROBE r4b (apply, quads part of the line): refused ({why})"),
        Run::Saved(p, out) => {
            keep("r4b-quads", &out, &p.spec, &[]);
            println!(
                "PROBE r4b (apply): applied; items {}; Zebracorn left {}, Quillfeather left {}",
                p.items.len(),
                kit::text_in_file(&out, "Zebracorn"),
                kit::text_in_file(&out, "Quillfeather")
            );
        }
    }
}

// ---- R5. The odd-page guard on the other paths that write --------------------------------------

/// Two pages; the second says it is a `t`.
fn odd(t: &str) -> Vec<u8> {
    let objs = vec![
        (1, v("<< /Type /Catalog /Pages 2 0 R >>")),
        (2, v("<< /Type /Pages /Kids [4 0 R 6 0 R] /Count 2 >>")),
        (
            3,
            v("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"),
        ),
        (
            4,
            v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Resources << /Font << /F1 3 0 R >> >> /Contents 5 0 R >>"),
        ),
        (5, s("", b"BT /F1 12 Tf 40 360 Td (Page one) Tj ET")),
        (
            6,
            v(&format!("<< {t} /Parent 2 0 R /MediaBox [0 0 400 400] /Resources << /Font << /F1 3 0 R >> >> /Contents 7 0 R >>")),
        ),
        (7, s("", b"BT /F1 12 Tf 40 360 Td (Page two) Tj ET")),
    ];
    file(&objs, "", false, &[])
}

/// One request on page 0 of the odd document, run alone (a PDFium stop ends the process).
fn odd_request(which: &str) {
    let raw = odd(std::env::var("ODD_TYPE")
        .as_deref()
        .unwrap_or("/Type /Pagex"));
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &raw, None).unwrap();
    let body = match which {
        "stamp" => RequestBody::AddStamp {
            doc,
            page: 0,
            x: 40.0,
            y: 40.0,
            stamp: StampKind::Approved,
        },
        "note" => RequestBody::AddNote {
            doc,
            page: 0,
            x: 40.0,
            y: 40.0,
            color: [255, 235, 59, 255],
            text: "note".into(),
        },
        "ink" => RequestBody::AddInk {
            doc,
            page: 0,
            color: [0, 0, 0, 255],
            width: 2.0,
            strokes: vec![vec![[40.0, 40.0], [80.0, 80.0]]],
        },
        _ => {
            let p = plan(e, doc, spec(vec![user(0, [30.0, 350.0, 200.0, 375.0])]));
            println!("PROBE r5 {which}: plan {:?}", p.map(|p| p.applies()));
            return;
        }
    };
    let answer = ask(e, body);
    let ok = !matches!(answer, ResponseBody::Error { .. });
    println!("PROBE r5 {which}: answered (ok {ok}); saving");
    let out = save_all(e, doc);
    println!("PROBE r5 {which}: saved {} bytes", out.len());
    let _ = ask(e, RequestBody::Close { doc });
}

#[test]
fn r5_odd_stamp() {
    odd_request("stamp");
}
#[test]
fn r5_odd_note() {
    odd_request("note");
}
#[test]
fn r5_odd_ink() {
    odd_request("ink");
}
#[test]
fn r5_odd_plan() {
    odd_request("plan");
}

// ---- R6. Needle chunking ---------------------------------------------------------------------

#[test]
fn r6_a_long_value_copied_in_part_elsewhere_is_found() {
    // A field value of 3,000 bytes under the mark; another (unmarked) comment holds a 200-byte
    // stretch of it that crosses where the value is cut into pieces.
    let value: String = (0..300).map(|i| format!("w{i:04}abcd ")).collect();
    assert!(value.len() > 2048);
    let stretch = &value[950..1150];
    let raw = pdf(
        &[
            ("BT /F1 12 Tf 40 360 Td (Title line) Tj ET", " /Annots [20 0 R]"),
            ("BT /F1 12 Tf 40 360 Td (Page two) Tj ET", " /Annots [21 0 R]"),
        ],
        " /AcroForm << /Fields [20 0 R] /DA (/F1 10 Tf 0 g) >>",
        &[
            (
                20,
                v(&format!("<< /Type /Annot /Subtype /Widget /FT /Tx /Ff 4096 /T (long) /V ({value}) /Rect [40 150 300 170] /P 4 0 R >>")),
            ),
            (
                21,
                v(&format!("<< /Type /Annot /Subtype /Text /Rect [300 300 320 320] /Contents ({stretch}) >>")),
            ),
        ],
    );
    match run(&raw, spec(vec![user(0, [30.0, 140.0, 310.0, 180.0])])) {
        Run::Refused(why) => println!("PROBE r6: refused ({why}) - the stretch is found"),
        Run::Saved(p, out) => {
            keep("r6-chunk", &out, &p.spec, &[stretch]);
            println!(
                "PROBE r6: applied; field needles {}; the stretch stays: {}",
                p.spec
                    .needles
                    .iter()
                    .filter(|n| n.kind == NeedleKind::Field)
                    .count(),
                kit::text_in_file(&out, stretch)
            );
            // The needle model: a partial copy of a needle is never searched (not a finding).
            println!("PROBE r6: a 200-byte stretch of the marked value across a cut is not found");
        }
    }
}

#[allow(dead_code)]
fn unused(_: &mut partridge_engine::Engine) -> (String, Vec<[f32; 4]>) {
    let _ = Shot::take;
    let _ = text_spec;
    let _ = check;
    let _ = pdf_with;
    let _ = error_code;
    (String::new(), Vec::new())
}

#[allow(dead_code)]
fn unused_page_text(e: &mut partridge_engine::Engine) -> (String, Vec<[f32; 4]>) {
    page_text(e, 0, 0)
}
