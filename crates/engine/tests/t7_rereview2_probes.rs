//! Re-review 2 probes for PR #102 (Task 7) at head b5b3ac8: the Type 3 measure (slack, a font set by
//! a graphics state, shared procedures), the opaque-ink x-ray behind it (clip, transfer function,
//! soft mask, a giant page), and copies elsewhere in near-white. Copy to
//! `crates/engine/tests/t7_rereview2_probes.rs`; run with `--test-threads 1`; `PROBE_OUT=<dir>`
//! keeps every saved output with the verifier spec.
//!
//! Fix round 3: q1-clip and q1-softmask are refused with the offer to make the page flat
//! (`Type3Unmeasured`), and made flat they are clean (`q1-*-flat`, verifier exit 0).

mod common;

use common::{ask, engine, error_code, open, save_all, Shot};
use partridge_protocol::{
    Applied, CheckSpec, ErrorCode, ForeignRedacts, Mark, MarkKind, NeedleKind, PlanSpec,
    RedactPlan, RedactRequest, RedactResponse, RequestBody, ResponseBody, Verdict,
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

/// What a plan + apply + save gave.
enum Run {
    /// The plan did not apply (refusals, or the check was not clean), or the request failed.
    Refused(String),
    Saved(Box<RedactPlan>, Vec<u8>),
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
    Run::Saved(Box::new(p), out)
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

// ---- Q1. The 1 % slack of the Type 3 rule, taken from the longer side ----------------------------

/// A Type 3 font (object 20) with one glyph `a` (object 21) of procedure `proc_`; the page draws
/// `content`, with `res` added to its resources; objects 22.. are graphics states and functions.
fn t3(proc_: &str, font_extra: &str, content: &str, res: &str, fontmatrix: &str) -> Vec<u8> {
    pdf(
        &[(
            content,
            &format!(" /Resources << /Font << /F1 3 0 R /T3 20 0 R >>{res} >>"),
        )],
        "",
        &[
            (
                20,
                v(&format!("<< /Type /Font /Subtype /Type3 /FontBBox [0 0 100 100] /FontMatrix [{fontmatrix}] /CharProcs << /a 21 0 R >> /Encoding << /Type /Encoding /Differences [97 /a] >> /FirstChar 97 /LastChar 97 /Widths [100] /Resources << >>{font_extra} >>")),
            ),
            (21, s("", proc_.as_bytes())),
            // An inverting transfer function: black is drawn white.
            (
                22,
                v("<< /Type /ExtGState /TR << /FunctionType 2 /Domain [0 1] /C0 [1] /C1 [0] /N 1 >> >>"),
            ),
            // A soft mask whose group draws nothing: everything under it is transparent.
            (
                23,
                v("<< /Type /ExtGState /SMask << /Type /Mask /S /Luminosity /G 24 0 R >> >>"),
            ),
            (
                24,
                s(
                    "/Type /XObject /Subtype /Form /BBox [0 0 400 400] /Group << /S /Transparency /CS /DeviceGray >>",
                    b"0 g 0 0 400 400 re f",
                ),
            ),
            // The Type 3 font set by a graphics state, not by Tf.
            (25, v("<< /Type /ExtGState /Font [20 0 R 10] >>")),
        ],
    )
}

/// Runs a plan over `region`, prints and keeps the result; `true` when the lying glyph is still in
/// the saved file (covered only).
fn covered(name: &str, raw: &[u8], region: [f32; 4], marker: &str) -> bool {
    match run(raw, spec(vec![user(0, region)])) {
        Run::Refused(why) => {
            println!("PROBE {name}: refused ({why}) - secure");
            false
        }
        Run::Saved(p, out) => {
            keep(name, &out, &p.spec, &[]);
            let left = kit::text_in_file(&out, marker);
            println!(
                "PROBE {name}: applied, items {}, verdict {:?}; the glyph is still in the file: {left}",
                p.items.len(),
                p.verdict
            );
            left
        }
    }
}

#[test]
fn q1_a_wide_glyph_box_lends_its_slack_to_the_short_side() {
    // The glyph declares 0..50,000 x 0..100 (glyph units; FontMatrix 0.001, 100 pt: 5,000 x 10 pt) and
    // paints 300..580 above its box (30 to 58 pt above the line): 1 % of the longer side is 500.
    let proc_ = "50000 0 0 0 50000 100 d1 1000 300 4000 280 re f";
    let base = |pre: &str, post: &str, res: &str| {
        t3(
            proc_,
            "",
            &format!("{pre} BT /T3 100 Tf 40 200 Td (a) Tj ET {post} 0 g BT /F1 12 Tf 40 360 Td (Kept line of text) Tj ET"),
            res,
            "0.001 0 0 0.001 0 0",
        )
    };
    // At 100 pt the box is 5,000 x 10 pt and the slack 50 pt: ink at y 230..258, x 140..540, while
    // the text object's bounds are y 200..210. The region lies above them.
    let region = [150.0, 235.0, 200.0, 255.0];
    let mut left = Vec::new();
    for (name, raw) in [
        ("q1-visible", base("", "", "")),
        // Clipped to below the ink by a clip around the text object.
        ("q1-clip", base("q 0 0 400 215 re W n", "Q", "")),
        // Drawn through an inverting transfer function.
        (
            "q1-transfer",
            base("q /GT gs", "Q", " /ExtGState << /GT 22 0 R >>"),
        ),
        // Drawn under a soft mask that lets nothing through.
        (
            "q1-softmask",
            base("q /GM gs", "Q", " /ExtGState << /GM 23 0 R >>"),
        ),
    ] {
        if covered(name, &raw, region, "1000 300 4000 280 re") {
            left.push(name);
        }
    }
    assert!(
        left.is_empty(),
        "a glyph within the long-side slack stays under the mark: {left:?}"
    );
    // Refused with the offer to make the page flat; made flat, the glyph is gone and the check is
    // clean.
    for (name, pre, post, res) in [
        ("q1-clip", "q 0 0 400 215 re W n", "Q", ""),
        (
            "q1-softmask",
            "q /GM gs",
            "Q",
            " /ExtGState << /GM 23 0 R >>",
        ),
    ] {
        let raw = base(pre, post, res);
        let mut guard = engine();
        let e = &mut guard.0;
        let doc = open(e, &raw, None).unwrap();
        let refused = plan(e, doc, spec(vec![user(0, region)])).unwrap();
        println!("PROBE {name}: refusals {:?}", refused.refusals);
        assert_eq!(
            refused.refusals.iter().map(|r| r.why).collect::<Vec<_>>(),
            vec![partridge_protocol::Refusal::Type3Unmeasured],
            "{name}"
        );
        let flat = plan(
            e,
            doc,
            PlanSpec {
                flatten_refused: true,
                ..spec(vec![user(0, region)])
            },
        )
        .unwrap();
        assert!(flat.applies(), "{name}: {flat:?}");
        assert_eq!(flat.flattened, vec![0]);
        apply(e, doc, flat.id).unwrap();
        let out = save_all(e, doc);
        let _ = ask(e, RequestBody::Close { doc });
        assert!(!kit::text_in_file(&out, "1000 300 4000 280 re"), "{name}");
        let verdict = check(e, &out, &flat.spec);
        println!("PROBE {name}-flat: made flat, verdict {verdict:?}");
        assert_eq!(verdict, Verdict::Clean, "{name}");
        keep(&format!("{name}-flat"), &out, &flat.spec, &[]);
    }
}

// ---- Q2. A Type 3 font set through a graphics state --------------------------------------------

#[test]
fn q2_a_type3_font_set_by_a_graphics_state_is_measured() {
    // The lying glyph of p01 (d1 box 0..100, ink 1000..1500), its font named only in /ExtGState.
    let proc_ = "100 0 0 0 100 100 d1 1000 1000 500 500 re f";
    let mk = |pre: &str, post: &str| {
        t3(
            proc_,
            "",
            &format!("q /GF gs {pre} BT 40 40 Td (a) Tj ET {post} Q 0 g BT /F1 12 Tf 40 360 Td (Kept line of text) Tj ET"),
            " /ExtGState << /GF 25 0 R >>",
            "0.01 0 0 0.01 0 0",
        )
    };
    // Does PDFium draw it at all?
    {
        let raw = mk("", "");
        let mut guard = engine();
        let e = &mut guard.0;
        let doc = open(e, &raw, None).unwrap();
        let shot = Shot::take(e, doc, 0, 400, 400);
        println!(
            "PROBE q2: ink of the glyph set by gs in the original: {} px",
            shot.inked([140.0, 210.0, 190.0, 260.0])
        );
        let _ = ask(e, RequestBody::Close { doc });
    }
    let region = [130.0, 130.0, 200.0, 200.0];
    let mut left = Vec::new();
    for (name, raw) in [
        ("q2-gs-font", mk("", "")),
        ("q2-gs-font-clip", mk("q 0 0 20 20 re W n", "Q")),
    ] {
        if covered(name, &raw, region, "1000 1000 500 500 re") {
            left.push(name);
        }
    }
    assert!(
        left.is_empty(),
        "a lying glyph of a font set by gs stays: {left:?}"
    );
}

// ---- Q3. Glyph procedures shared by two fonts with other resources -----------------------------

#[test]
fn q3_a_glyph_procedure_shared_by_two_fonts_is_measured_with_each_fonts_resources() {
    // Both fonts use procedure 21 (`/X Do`); font 20's /X is a small form, font 26's a big one
    // (box 0..2000). The page draws with font 26.
    let raw = pdf(
        &[(
            "BT /T4 10 Tf 40 40 Td (a) Tj ET 0 g BT /F1 12 Tf 40 360 Td (Kept line of text) Tj ET",
            " /Resources << /Font << /F1 3 0 R /T3 20 0 R /T4 26 0 R >> >>",
        )],
        "",
        &[
            (
                20,
                v("<< /Type /Font /Subtype /Type3 /FontBBox [0 0 100 100] /FontMatrix [0.01 0 0 0.01 0 0] /CharProcs << /a 21 0 R >> /Encoding << /Type /Encoding /Differences [97 /a] >> /FirstChar 97 /LastChar 97 /Widths [100] /Resources << /XObject << /X 22 0 R >> >> >>"),
            ),
            (21, s("", b"100 0 0 0 100 100 d1 /X Do")),
            (22, s("/Type /XObject /Subtype /Form /BBox [0 0 50 50]", b"0 g 0 0 50 50 re f")),
            (23, s("/Type /XObject /Subtype /Form /BBox [1000 1000 1500 1500]", b"0 g 1000 1000 500 500 re f")),
            (
                26,
                v("<< /Type /Font /Subtype /Type3 /FontBBox [0 0 100 100] /FontMatrix [0.01 0 0 0.01 0 0] /CharProcs << /a 21 0 R >> /Encoding << /Type /Encoding /Differences [97 /a] >> /FirstChar 97 /LastChar 97 /Widths [100] /Resources << /XObject << /X 23 0 R >> >> >>"),
            ),
        ],
    );
    let left = covered(
        "q3-shared-proc",
        &raw,
        [130.0, 130.0, 200.0, 200.0],
        "1000 1000 500 500 re",
    );
    assert!(!left);
}

// ---- Q4. Copies elsewhere that are barely there -------------------------------------------------

#[test]
fn q4_a_copy_in_near_white_counts_as_shown() {
    let page0 = format!(
        "BT /F1 18 Tf 40 300 Td ({SECRET}) Tj ET BT /F1 12 Tf 40 100 Td (Kept line of text) Tj ET"
    );
    for (name, grey) in [("q4-grey-0.96", "0.96"), ("q4-grey-0.98", "0.98")] {
        let page1 = format!("{grey} g BT /F1 18 Tf 40 200 Td ({SECRET}) Tj ET");
        let raw = pdf(&[(&page0, ""), (&page1, "")], "", &[]);
        match run(&raw, spec(vec![user(0, [30.0, 290.0, 330.0, 325.0])])) {
            Run::Refused(why) => println!("PROBE {name}: refused ({why})"),
            Run::Saved(p, _) => println!(
                "PROBE {name}: applied; offered on page 2 as shown ({} boxes)",
                p.also_marks.len()
            ),
        }
    }
}

// ---- Q5. A giant page: a lying glyph within the slack, thin ink --------------------------------

#[test]
fn q5_a_giant_page_still_sees_ink_under_a_mark() {
    // 5,000 points a side; the wide-box glyph of q1, its ink a 0.05 pt line 40 pt above the line.
    let proc_ = "50000 0 0 0 50000 100 d1 1000 400 4000 0.5 re f";
    let raw = {
        let objs = vec![
            (1, v("<< /Type /Catalog /Pages 2 0 R >>")),
            (2, v("<< /Type /Pages /Kids [4 0 R] /Count 1 >>")),
            (
                3,
                v("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"),
            ),
            (
                4,
                v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 5000 5000] /Resources << /Font << /F1 3 0 R /T3 20 0 R >> >> /Contents 5 0 R >>"),
            ),
            (
                5,
                s("", b"BT /T3 100 Tf 4000 4000 Td (a) Tj ET BT /F1 12 Tf 40 360 Td (Kept line of text) Tj ET"),
            ),
            (
                20,
                v("<< /Type /Font /Subtype /Type3 /FontBBox [0 0 100 100] /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs << /a 21 0 R >> /Encoding << /Type /Encoding /Differences [97 /a] >> /FirstChar 97 /LastChar 97 /Widths [100] /Resources << >> >>"),
            ),
            (21, s("", proc_.as_bytes())),
        ];
        file(&objs, "", false, &[])
    };
    let left = covered(
        "q5-giant-thin",
        &raw,
        [4150.0, 4030.0, 4200.0, 4050.0],
        "1000 400 4000 0.5 re",
    );
    assert!(!left);
}
