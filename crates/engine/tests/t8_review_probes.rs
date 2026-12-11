//! Probes of the review of the partial redaction of text. Run with `--test-threads 1 --nocapture`;
//! `PROBE_OUT=<dir>` keeps every saved output with the verifier spec of its plan (the regions and
//! the needles of the plan, as the corpus harness writes it), so the redaction verifier can be run
//! on it.
//!
//! The probes print what happened (`PROBE <name>: ...`) and assert what the engine itself must
//! hold: a split that a check of the page refuses ends with the whole run (b3), a run in a spot
//! colour goes whole (b7), a run drawn twice goes whole with its copy (b6), and a mark that meets
//! nothing adds no appearance to an annotation (c3).

mod common;

use common::{ask, engine, error_code, find, open, page_text, save_all, text_box};
use partridge_protocol::{
    Applied, CheckSpec, ErrorCode, ForeignRedacts, ItemKind, Mark, MarkKind, NeedleKind, PlanSpec,
    RedactPlan, RedactRequest, RedactResponse, RequestBody, ResponseBody, Verdict,
};
use partridge_testkit::scrub::{file, s, v, O};

// ---- helpers -----------------------------------------------------------------------------------

/// A page of 400 x 400 with `content`, Helvetica (WinAnsi) as `/F1` (object 3), `resources` added
/// to the page's resources, `extra` objects from 20 on, `page` added to the page dictionary.
fn pdf(content: &str, resources: &str, extra: &[(u32, O)], page: &str) -> Vec<u8> {
    let fonts = if resources.contains("/Font") {
        ""
    } else {
        "/Font << /F1 3 0 R >>"
    };
    let mut objs = vec![
        (1, v("<< /Type /Catalog /Pages 2 0 R >>")),
        (2, v("<< /Type /Pages /Kids [4 0 R] /Count 1 >>")),
        (
            3,
            v("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"),
        ),
        (
            4,
            v(&format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Resources << {fonts} {resources} >> /Contents 5 0 R{page} >>"
            )),
        ),
        (5, s("", content.as_bytes())),
    ];
    objs.extend(extra.iter().cloned());
    file(&objs, "", false, &[])
}

fn mark(rect: [f32; 4], kind: MarkKind) -> Mark {
    Mark {
        page: 0,
        rect,
        kind,
        drawn: true,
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

/// A mark of `kind` over the first match of `word` on page 1, as the window would draw it.
fn over(raw: &[u8], word: &str, kind: MarkKind) -> Mark {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, raw, None).unwrap();
    let (start, len) = find(e, doc, 0, word);
    let r = text_box(e, doc, 0, start, len);
    let _ = ask(e, RequestBody::Close { doc });
    mark(r, kind)
}

/// PDFium's page text of page 1 with each non-blank character's box.
fn chars_of(bytes: &[u8]) -> Vec<(char, [f32; 4])> {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, bytes, None).unwrap();
    let (text, rects) = page_text(e, doc, 0);
    let _ = ask(e, RequestBody::Close { doc });
    text.chars()
        .zip(rects)
        .filter(|(c, _)| !c.is_whitespace())
        .collect()
}

fn has(file: &[u8], what: &[u8]) -> bool {
    file.windows(what.len()).any(|w| w == what)
}

enum Run {
    Refused(String),
    Saved(RedactPlan, Vec<u8>),
}

/// Plans, applies when it applies, saves; the saved file is checked with the plan's own spec.
fn run(name: &str, raw: &[u8], marks: Vec<Mark>, extra_text: &[&str]) -> Run {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, raw, None).expect("the probe file opens");
    let p = match plan(e, doc, spec(marks)) {
        Ok(p) => p,
        Err(code) => {
            let _ = ask(e, RequestBody::Close { doc });
            println!("PROBE {name}: plan error {code:?}");
            return Run::Refused(format!("plan error {code:?}"));
        }
    };
    if !p.applies() {
        let _ = ask(e, RequestBody::Close { doc });
        println!(
            "PROBE {name}: refused (refusals {:?}, verdict {:?})",
            p.refusals, p.verdict
        );
        return Run::Refused(format!("{:?} {:?}", p.refusals, p.verdict));
    }
    if let Err(code) = apply(e, doc, p.id) {
        let _ = ask(e, RequestBody::Close { doc });
        println!("PROBE {name}: apply error {code:?}");
        return Run::Refused(format!("apply error {code:?}"));
    }
    let out = save_all(e, doc);
    let _ = ask(e, RequestBody::Close { doc });
    let verdict = check(e, &out, &p.spec);
    let kinds: Vec<ItemKind> = p.items.iter().map(|i| i.kind).collect();
    println!(
        "PROBE {name}: saved; items {kinds:?}; needles {}; self-check {verdict:?}",
        p.spec.needles.len()
    );
    keep(name, &out, &p.spec, extra_text);
    keep(&format!("{name}.input"), raw, &p.spec, extra_text);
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

/// Each kept glyph of `word` (from PDFium's page text): where it is before and after.
fn moved(before: &[u8], after: &[u8], word: &str) {
    let (b, a) = (chars_of(before), chars_of(after));
    let pick = |cs: &[(char, [f32; 4])]| -> Option<Vec<[f32; 4]>> {
        let w: Vec<char> = word.chars().collect();
        let t: Vec<char> = cs.iter().map(|c| c.0).collect();
        let at = t.windows(w.len()).position(|x| x == w.as_slice())?;
        Some(cs[at..at + w.len()].iter().map(|c| c.1).collect())
    };
    println!(
        "PROBE   {word}: PDFium boxes before {:?} after {:?}",
        pick(&b),
        pick(&a)
    );
}

// ---- A. The kept glyph's box as Poppler reads it ------------------------------------------------

/// Helvetica 12 with `5 Tc`: Z 20, e 32.332, b 44.004, r 55.676 (to 59.672), a 64.672, c 76.344
/// (to 82.344), o 87.344. A partial mark from 61.7 (2 pt right of the box of `r`, so `r` stays)
/// to 80 (over `a` and `c`). Poppler's box of `r` runs to the origin of the next glyph (its width
/// plus `Tc`), 64.672, into the region; PDFium's loose box ends at 59.672.
#[test]
fn a1_letter_spacing_puts_a_kept_glyph_into_the_region_for_poppler() {
    let rect = [61.7, 86.0, 80.0, 106.0]; // drawn space: y down from the top
    for (name, content) in [
        (
            "a1-tc-inside",
            "BT /F1 12 Tf 5 Tc 20 300 Td (Zebracorn Quillfeather) Tj ET BT /F1 12 Tf 0 Tc 20 100 Td (Kept line) Tj ET",
        ),
        (
            "a1-tc-before-bt",
            "5 Tc BT /F1 12 Tf 20 300 Td (Zebracorn Quillfeather) Tj ET 0 Tc BT /F1 12 Tf 20 100 Td (Kept line) Tj ET",
        ),
        (
            "a1-tc-ocr-mode3",
            "BT /F1 12 Tf 3 Tr 5 Tc 20 300 Td (Zebracorn Quillfeather) Tj ET BT /F1 12 Tf 0 Tr 0 Tc 20 100 Td (Kept line) Tj ET",
        ),
        (
            "a1-tc-two-runs",
            "BT /F1 12 Tf 5 Tc 20 300 Td (Zebr) Tj ET BT /F1 12 Tf 5 Tc 64.672 300 Td (acorn Quillfeather) Tj ET BT /F1 12 Tf 0 Tc 20 100 Td (Kept line) Tj ET",
        ),
    ] {
        let raw = pdf(content, "", &[], "");
        if let Run::Saved(_, out) = run(name, &raw, vec![mark(rect, MarkKind::Partial)], &[]) {
            moved(&raw, &out, "Zebr");
        }
        run(
            &format!("{name}-objects"),
            &raw,
            vec![mark(rect, MarkKind::Objects)],
            &[],
        );
    }
}

/// A font whose widths PDFium and Poppler read differently: `/FirstChar 32.0` (a real number).
/// PDFium takes it as 32; Poppler takes only an integer and starts the array at code 0, so each
/// code gets the width of the code 32 places on. The array gives PDFium Helvetica's widths for
/// "Ola Nordmann sa" (and 1500 for `o`), and Poppler 1500 for `O`, `l` and `a`. A partial mark over
/// "Nordmann": the kept part "Ola" is written again with PDFium's places; Poppler puts "la" 1.5 em
/// per glyph to the right, into the region.
#[test]
fn a2_widths_two_readers_read_differently_move_kept_glyphs_into_the_region() {
    let mut w = vec![500u32; 140];
    for (c, width) in [
        (' ', 278),
        ('L', 556),
        ('a', 556),
        ('b', 556),
        ('N', 722),
        ('o', 556),
        ('r', 333),
        ('d', 556),
        ('m', 833),
        ('n', 556),
        ('s', 500),
    ] {
        w[c as usize - 32] = width;
    }
    let plain = w
        .iter()
        .map(|x| x.to_string())
        .collect::<Vec<_>>()
        .join(" ");
    for c in ['L', 'a', 'b'] {
        w[c as usize] = 1500;
    }
    let widths = w
        .iter()
        .map(|x| x.to_string())
        .collect::<Vec<_>>()
        .join(" ");
    for (name, first, widths) in [
        ("a2-firstchar-real", "32.0", &widths),
        ("a2-firstchar-int-control", "32", &widths),
        ("a2-plain-widths", "32", &plain),
    ] {
        let f2 = format!(
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding /FirstChar {first} /LastChar 171 /Widths [{widths}] >>"
        );
        let raw = pdf(
            "BT /F2 12 Tf 20 300 Td (Lab Nordmann sa) Tj ET BT /F2 12 Tf 20 200 Td (Kept line) Tj ET",
            "/Font << /F1 3 0 R /F2 20 0 R >>",
            &[(20, v(&f2))],
            "",
        );
        let cs = chars_of(&raw);
        println!(
            "PROBE {name}: PDFium reads {:?}",
            cs.iter().map(|c| (c.0, c.1[0])).collect::<Vec<_>>()
        );
        let m = over(&raw, "Nordmann", MarkKind::Partial);
        println!("PROBE {name}: mark {:?}", m.rect);
        if let Run::Saved(_, out) = run(name, &raw, vec![m.clone()], &[]) {
            moved(&raw, &out, "Lab");
        }
        run(
            &format!("{name}-objects"),
            &raw,
            vec![mark(m.rect, MarkKind::Objects)],
            &[],
        );
    }
}

/// Kept text on the line above a mark, in a font whose descriptor declares a tall ascent and a
/// deep descent (2.9 em each): Poppler's word boxes reach 2.9 em up and down, PDFium's loose box is
/// one em in all. Not of the partial path alone (whole objects keep that line as well); probed to
/// see whether the partial path inherits it.
#[test]
fn a3_kept_line_with_tall_declared_ascent_next_to_a_mark() {
    let fd = "<< /Type /FontDescriptor /FontName /Helvetica /Flags 32 /FontBBox [-166 -225 1000 931] /ItalicAngle 0 /Ascent 2900 /Descent -2900 /CapHeight 718 /StemV 88 >>";
    let raw = pdf(
        "BT /F2 12 Tf 20 300 Td (Kept words above) Tj ET BT /F1 12 Tf 20 280 Td (Ola Nordmann sa) Tj ET",
        "/Font << /F1 3 0 R /F2 20 0 R >>",
        &[
            (
                20,
                v("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding /FontDescriptor 21 0 R >>"),
            ),
            (21, v(fd)),
        ],
        "",
    );
    let m = over(&raw, "Nordmann", MarkKind::Partial);
    println!("PROBE a3: mark {:?}", m.rect);
    run(
        "a3-tall-ascent-partial",
        &raw,
        vec![m.clone()],
        &["Nordmann"],
    );
    run(
        "a3-tall-ascent-objects",
        &raw,
        vec![mark(m.rect, MarkKind::Objects)],
        &["Nordmann"],
    );
}

// ---- B. The rebuild against clips, marked content, strokes, turned pages ------------------------

#[test]
fn b1_a_clip_that_hides_what_stays_is_not_lifted() {
    // "sa secretly" lies right of the clip (x > 140) and is hidden in the original.
    let raw = pdf(
        "q 20 0 120 400 re W n BT /F1 12 Tf 20 300 Td (Ola Nordmann sa secretly) Tj ET Q BT /F1 12 Tf 20 100 Td (Kept line) Tj ET",
        "",
        &[],
        "",
    );
    let m = over(&raw, "Nordmann", MarkKind::Partial);
    if let Run::Saved(p, out) = run("b1-clip", &raw, vec![m], &["Nordmann"]) {
        println!(
            "PROBE b1-clip: items {:?}; 'secretly' still in the page text: {}",
            p.items,
            chars_of(&out)
                .iter()
                .map(|c| c.0)
                .collect::<String>()
                .contains("secretly")
        );
    }
}

#[test]
fn b2_actualtext_spanning_the_cut_does_not_survive() {
    let raw = pdf(
        "/Span << /ActualText (Ola Nordmann sa) >> BDC BT /F1 12 Tf 20 300 Td (Ola Nordmann sa) Tj ET EMC BT /F1 12 Tf 20 100 Td (Kept line) Tj ET",
        "",
        &[],
        "",
    );
    let m = over(&raw, "Nordmann", MarkKind::Partial);
    if let Run::Saved(_, out) = run("b2-actualtext", &raw, vec![m], &["Nordmann"]) {
        assert!(!has(&out, b"Nordmann"), "the needle is in the bytes");
    }
}

#[test]
fn b3_a_thick_stroke_of_a_kept_glyph_reaching_the_region() {
    // Stroked with a 6 pt line: the stroke of the "a" of "Ola" reaches 3 pt past its box.
    let raw = pdf(
        "BT /F1 24 Tf 2 Tr 6 w 0 0 1 RG 20 300 Td (Ola Nordmann) Tj ET BT /F1 12 Tf 0 Tr 20 100 Td (Kept line) Tj ET",
        "",
        &[],
        "",
    );
    let chars = chars_of(&raw);
    // The box of "a" (third glyph), and the mark from 1.5 pt right of it over "Nordmann".
    let a = chars[2].1;
    let n = chars[3].1;
    let rect = [a[2] + 1.5, n[1] - 2.0, n[2] + 60.0, n[3] + 2.0];
    println!("PROBE b3: a {a:?} N {n:?} mark {rect:?}");
    // The kept "a" draws into the region once split: the run goes whole (as with whole objects).
    match run(
        "b3-thick-stroke",
        &raw,
        vec![mark(rect, MarkKind::Partial)],
        &[],
    ) {
        Run::Saved(p, _) => assert_eq!(
            p.items.iter().map(|i| i.kind).collect::<Vec<_>>(),
            vec![ItemKind::Text]
        ),
        Run::Refused(why) => panic!("b3 refused: {why}"),
    }
}

#[test]
fn b4_a_turned_page_still_splits_its_horizontal_text() {
    let raw = pdf(
        "BT /F1 12 Tf 20 300 Td (Ola Nordmann sa) Tj ET BT /F1 12 Tf 20 100 Td (Kept line) Tj ET",
        "",
        &[],
        " /Rotate 90",
    );
    let m = over(&raw, "Nordmann", MarkKind::Partial);
    run("b4-rotate90", &raw, vec![m], &["Nordmann"]);
}

#[test]
fn b5_text_under_a_soft_mask_that_hides_what_stays() {
    // A soft mask (luminosity of a form white left of x = 140, black right of it) hides
    // "sa secretly"; the new objects carry no soft mask.
    let raw = pdf(
        "q /G1 gs BT /F1 12 Tf 20 300 Td (Ola Nordmann sa secretly) Tj ET Q BT /F1 12 Tf 20 100 Td (Kept line) Tj ET",
        "/ExtGState << /G1 << /SMask << /S /Luminosity /G 20 0 R >> >> >>",
        &[(
            20,
            s(
                "/Type /XObject /Subtype /Form /BBox [0 0 400 400] /Group << /S /Transparency /CS /DeviceGray >>",
                b"0 g 0 0 400 400 re f 1 g 0 0 140 400 re f",
            ),
        )],
        "",
    );
    let m = over(&raw, "Nordmann", MarkKind::Partial);
    if let Run::Saved(p, out) = run("b5-softmask", &raw, vec![m], &["Nordmann"]) {
        println!(
            "PROBE b5-softmask: items {:?}; 'secretly' in page text {}",
            p.items,
            chars_of(&out)
                .iter()
                .map(|c| c.0)
                .collect::<String>()
                .contains("secretly")
        );
    }
}

#[test]
fn b6_a_code_drawn_twice_at_one_place_and_negative_kerning() {
    // Fake bold (the run drawn twice, 0.3 pt apart) and a TJ that kerns a kept glyph back over
    // the marked word.
    for (name, content) in [
        (
            "b6-fake-bold",
            "BT /F1 12 Tf 20 300 Td (Ola Nordmann sa) Tj ET BT /F1 12 Tf 20.3 300 Td (Ola Nordmann sa) Tj ET BT /F1 12 Tf 20 100 Td (Kept line) Tj ET",
        ),
        (
            "b6-kern-back",
            "BT /F1 12 Tf 20 300 Td [(Ola Nordmann) 4000 (X)] TJ ET BT /F1 12 Tf 20 100 Td (Kept line) Tj ET",
        ),
    ] {
        let raw = pdf(content, "", &[], "");
        let m = over(&raw, "Nordmann", MarkKind::Partial);
        let Run::Saved(p, out) = run(name, &raw, vec![m], &["Nordmann"]) else {
            panic!("{name} refused");
        };
        println!(
            "PROBE {name}: page text after {:?}",
            chars_of(&out).iter().map(|c| c.0).collect::<String>()
        );
        if name == "b6-fake-bold" {
            // Both copies go whole together: neither keeps what the other loses.
            assert_eq!(
                p.items.iter().map(|i| i.kind).collect::<Vec<_>>(),
                vec![ItemKind::Text, ItemKind::Text]
            );
        }
    }
}

#[test]
fn b7_pattern_filled_text_and_a_spot_colour() {
    // Text in a pattern, a separation, CMYK, an indexed or ICC-based colour space, or stroked in a
    // separation goes whole; gray and RGB text is split.
    for (name, content, res, extra) in [
        (
            "b7-pattern",
            "/Pattern cs /P1 scn BT /F1 12 Tf 20 300 Td (Ola Nordmann sa) Tj ET 0 g BT /F1 12 Tf 20 100 Td (Kept line) Tj ET",
            "/Pattern << /P1 20 0 R >>",
            vec![(
                20,
                s(
                    "/Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 4 4] /XStep 4 /YStep 4 /Resources << >>",
                    b"1 0 0 rg 0 0 2 2 re f 0 0 1 rg 2 2 2 2 re f",
                ),
            )],
        ),
        (
            "b7-spot",
            "/CS1 cs 0.7 scn BT /F1 12 Tf 20 300 Td (Ola Nordmann sa) Tj ET 0 g BT /F1 12 Tf 20 100 Td (Kept line) Tj ET",
            "/ColorSpace << /CS1 [/Separation /Gold /DeviceCMYK << /FunctionType 2 /Domain [0 1] /C0 [0 0 0 0] /C1 [0 0.2 1 0.1] /N 1 >>] >>",
            vec![],
        ),
        (
            "b7-cmyk",
            "0 0 0 1 k BT /F1 12 Tf 20 300 Td (Ola Nordmann sa) Tj ET 0 g BT /F1 12 Tf 20 100 Td (Kept line) Tj ET",
            "",
            vec![],
        ),
        (
            "b7-indexed",
            "/IX cs 1 sc BT /F1 12 Tf 20 300 Td (Ola Nordmann sa) Tj ET 0 g BT /F1 12 Tf 20 100 Td (Kept line) Tj ET",
            "/ColorSpace << /IX [/Indexed /DeviceRGB 1 <FF000000FF00>] >>",
            vec![],
        ),
        (
            "b7-icc",
            "/IC cs 0.2 0.3 0.4 sc BT /F1 12 Tf 20 300 Td (Ola Nordmann sa) Tj ET 0 g BT /F1 12 Tf 20 100 Td (Kept line) Tj ET",
            "/ColorSpace << /IC [/ICCBased 20 0 R] >>",
            vec![(20, s("/N 3 /Alternate /DeviceRGB", b"not a profile"))],
        ),
        (
            "b7-spot-stroke",
            "q 1 0 0 rg /CS1 CS 0.7 SCN 2 Tr BT /F1 12 Tf 20 300 Td (Ola Nordmann sa) Tj ET Q BT /F1 12 Tf 20 100 Td (Kept line) Tj ET",
            "/ColorSpace << /CS1 [/Separation /Gold /DeviceCMYK << /FunctionType 2 /Domain [0 1] /C0 [0 0 0 0] /C1 [0 0.2 1 0.1] /N 1 >>] >>",
            vec![],
        ),
        (
            "b7-gray",
            "0.4 g 0.2 G 2 Tr BT /F1 12 Tf 20 300 Td (Ola Nordmann sa) Tj ET 0 Tr 0 g BT /F1 12 Tf 20 100 Td (Kept line) Tj ET",
            "",
            vec![],
        ),
        (
            "b7-rgb",
            "/CR cs 0.3 0.2 0.1 sc BT /F1 12 Tf 20 300 Td (Ola Nordmann sa) Tj ET 0 g BT /F1 12 Tf 20 100 Td (Kept line) Tj ET",
            "/ColorSpace << /CR /DeviceRGB >>",
            vec![],
        ),
    ] {
        let raw = pdf(content, res, &extra, "");
        let m = over(&raw, "Nordmann", MarkKind::Partial);
        let Run::Saved(p, out) = run(name, &raw, vec![m], &["Nordmann"]) else {
            panic!("{name} refused");
        };
        println!(
            "PROBE {name}: items {:?}; /Separation kept {}; /Pattern kept {}",
            p.items.iter().map(|i| i.kind).collect::<Vec<_>>(),
            has(&out, b"/Separation"),
            has(&out, b"/P1")
        );
        // Gray and RGB are split; any other colour space is not: its parts would be written in RGB.
        let split = matches!(name, "b7-gray" | "b7-rgb");
        assert_eq!(
            p.items.iter().map(|i| i.kind).collect::<Vec<_>>(),
            vec![if split { ItemKind::Glyphs } else { ItemKind::Text }],
            "{name}"
        );
    }
}

// ---- C. Fallback and ordinary pages --------------------------------------------------------------

/// b3 with a mark of whole objects: does the run go whole where the split was refused?
#[test]
fn c1_the_thick_stroke_with_whole_objects() {
    let raw = pdf(
        "BT /F1 24 Tf 2 Tr 6 w 0 0 1 RG 20 300 Td (Ola Nordmann) Tj ET BT /F1 12 Tf 0 Tr 20 100 Td (Kept line) Tj ET",
        "",
        &[],
        "",
    );
    let chars = chars_of(&raw);
    let (a, n) = (chars[2].1, chars[3].1);
    let rect = [a[2] + 1.5, n[1] - 2.0, n[2] + 60.0, n[3] + 2.0];
    assert!(matches!(
        run(
            "c1-thick-stroke-objects",
            &raw,
            vec![mark(rect, MarkKind::Objects)],
            &[]
        ),
        Run::Saved(..)
    ));
    // And a partial mark that does not reach the stroke of a kept glyph (the control).
    let rect = [a[2] + 6.0, n[1] - 2.0, n[2] + 60.0, n[3] + 2.0];
    assert!(matches!(
        run(
            "c1-thick-stroke-partial-far",
            &raw,
            vec![mark(rect, MarkKind::Partial)],
            &[]
        ),
        Run::Saved(..)
    ));
}

/// A page with its runs in two standard fonts: the split run in Helvetica, a line in Times after it.
#[test]
fn c2_a_page_with_two_fonts() {
    for (name, content) in [
        (
            "c2-two-fonts-after",
            "BT /F1 12 Tf 20 300 Td (Ola Nordmann sa) Tj ET BT /F2 12 Tf 20 200 Td (Kept line) Tj ET",
        ),
        (
            "c2-two-fonts-before",
            "BT /F2 12 Tf 20 350 Td (Kept line) Tj ET BT /F1 12 Tf 20 300 Td (Ola Nordmann sa) Tj ET",
        ),
        (
            "c2-one-font",
            "BT /F1 12 Tf 20 300 Td (Ola Nordmann sa) Tj ET BT /F1 12 Tf 20 200 Td (Kept line) Tj ET",
        ),
    ] {
        let raw = pdf(
            content,
            "/Font << /F1 3 0 R /F2 20 0 R >>",
            &[(
                20,
                v("<< /Type /Font /Subtype /Type1 /BaseFont /Times-Roman /Encoding /WinAnsiEncoding >>"),
            )],
            "",
        );
        let m = over(&raw, "Nordmann", MarkKind::Partial);
        run(name, &raw, vec![m], &["Nordmann"]);
    }
}

/// Open question 5: the app's own annotated file with the corpus's corner mark (meets nothing).
#[test]
fn c3_own_annotated_with_a_corner_mark() {
    let raw = partridge_testkit::annotated_pdf();
    // The corner [4, 4, 28, 28] of page 1 in user space; marks are in the drawn page (y down).
    let h = 792.0f32;
    for (name, kind) in [
        ("c3-own-annotated-partial", MarkKind::Partial),
        ("c3-own-annotated-objects", MarkKind::Objects),
    ] {
        let m = Mark {
            page: 0,
            rect: [4.0, h - 28.0, 28.0, h - 4.0],
            kind,
            drawn: false,
        };
        let Run::Saved(_, out) = run(name, &raw, vec![m], &[]) else {
            panic!("{name} refused");
        };
        let count = |b: &[u8]| b.windows(3).filter(|w| w == b"/AP").count();
        println!(
            "PROBE {name}: /AP keys before {} after {}",
            count(&raw),
            count(&out)
        );
        // The page drawn for the plan writes no appearance into the result.
        assert_eq!(count(&out), count(&raw));
    }
}

/// A run met only by its bounds stays (`Untouched`): a code PDFium's text page may not list
/// (code 0 named `/S` by `/Differences`, `/uni0053`, or with no name) drawn by a TJ inside the
/// mark, the rest of the run outside it. Visible, invisible (mode 3), and with no outline.
#[test]
fn c4_a_run_met_only_by_its_bounds() {
    for (name, diff, mode) in [
        ("c4-code0-S", "[0 /S]", 0),
        ("c4-code0-S-mode3", "[0 /S]", 3),
        ("c4-code0-uni0053", "[0 /uni0053]", 0),
        ("c4-code0-uni0053-mode3", "[0 /uni0053]", 3),
        ("c4-code0-unnamed-mode3", "[1 /S]", 3),
    ] {
        let f2 = format!(
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding << /Type /Encoding /BaseEncoding /WinAnsiEncoding /Differences {diff} >> >>"
        );
        let raw = pdf(
            &format!("BT /F2 12 Tf {mode} Tr 20 300 Td [(Ola) -5000 (\\000) 5000 (sa)] TJ ET BT /F1 12 Tf 0 Tr 20 200 Td (Kept line) Tj ET"),
            "/Font << /F1 3 0 R /F2 20 0 R >>",
            &[(20, v(&f2))],
            "",
        );
        let cs = chars_of(&raw);
        println!(
            "PROBE {name}: PDFium reads {:?}",
            cs.iter().map(|c| (c.0, c.1[0])).collect::<Vec<_>>()
        );
        // Ola ends at 20 + 1.556 * 12 = 38.7; the code 0 is drawn 60 pt further on, at 98.7.
        let rect = [90.0, 86.0, 115.0, 106.0];
        run(name, &raw, vec![mark(rect, MarkKind::Partial)], &[]);
        run(
            &format!("{name}-objects"),
            &raw,
            vec![mark(rect, MarkKind::Objects)],
            &[],
        );
    }
}
