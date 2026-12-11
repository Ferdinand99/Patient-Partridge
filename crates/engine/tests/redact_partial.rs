//! The partial redaction of text through the engine (`Redact(Plan)` and `Redact(Apply)` with marks
//! of kind `Partial`): only the glyphs a mark meets go, what stays of their run is written again
//! where it was (kerning, the spacing of characters and words, the horizontal scaling and the rise
//! included), a ligature goes whole when one of its letters is marked, what the partial redaction
//! does not split goes whole as with a mark of whole objects, and the damage check splits a run
//! more finely, then takes it whole, when what is written again is not what was there.
//!
//! The verifier's judgement of the outputs is in CI (`redact_batch --mode redact`, which marks with
//! kind `Partial`); these tests hold the saved files to the engine's own check.

mod common;

use common::{ask, engine, error_code, find, open, page_text, save_all, text_box};
use partridge_engine::redact::partial_text::fail_read_back_below_for_tests;
use partridge_protocol::{
    Applied, CheckSpec, ErrorCode, ForeignRedacts, ItemKind, Mark, MarkKind, Needle, NeedleKind,
    PlanSpec, RedactPlan, RedactRequest, RedactResponse, RequestBody, ResponseBody, Verdict,
};
use partridge_testkit as kit;
use partridge_testkit::scrub::{file, s, v};

const SECRET: &str = "Quillfeather";

/// A page of 400 by 400 points with `content`, Helvetica (WinAnsi) as `/F1`, and `extra` objects
/// from number 20 on.
fn pdf(content: &str, extra: &[(u32, partridge_testkit::scrub::O)], resources: &str) -> Vec<u8> {
    pdf_with(content, extra, &format!("/Font << /F1 3 0 R >>{resources}"))
}

/// As [`pdf`], with the whole inside of the page's resources given.
fn pdf_with(
    content: &str,
    extra: &[(u32, partridge_testkit::scrub::O)],
    resources: &str,
) -> Vec<u8> {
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
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Resources << {resources} >> /Contents 5 0 R >>"
            )),
        ),
        (5, s("", content.as_bytes())),
    ];
    objs.extend(extra.iter().cloned());
    file(&objs, "", false, &[])
}

fn mark(page: u32, rect: [f32; 4], kind: MarkKind, drawn: bool) -> Mark {
    Mark {
        page,
        rect,
        kind,
        drawn,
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

/// The characters of page 1 and their boxes, white space left out (a reader may put spaces where
/// glyphs stand apart, and a run written again with the offsets of its glyphs may read with spaces
/// where the spacing of its characters did not).
fn chars(e: &mut partridge_engine::Engine, bytes: &[u8]) -> (Vec<char>, Vec<[f32; 4]>) {
    let doc = open(e, bytes, None).unwrap();
    let (text, rects) = page_text(e, doc, 0);
    let _ = ask(e, RequestBody::Close { doc });
    text.chars()
        .zip(rects)
        .filter(|(c, _)| !c.is_whitespace())
        .unzip()
}

/// The boxes of the first occurrence of `word` (white space left out) in `chars`.
fn boxes_of(chars: &(Vec<char>, Vec<[f32; 4]>), word: &str) -> Option<Vec<[f32; 4]>> {
    let w: Vec<char> = word.chars().filter(|c| !c.is_whitespace()).collect();
    let at = chars.0.windows(w.len()).position(|x| x == w.as_slice())?;
    Some(chars.1[at..at + w.len()].to_vec())
}

/// Every word of `kept` is on page 1 of `after` with each of its characters where it was in
/// `before` (within 0.05 pt).
fn kept_in_place(e: &mut partridge_engine::Engine, before: &[u8], after: &[u8], kept: &[&str]) {
    let (b, a) = (chars(e, before), chars(e, after));
    for word in kept {
        let was = boxes_of(&b, word).unwrap_or_else(|| panic!("{word} is not in the input"));
        let now = boxes_of(&a, word)
            .unwrap_or_else(|| panic!("{word} did not stay: {}", a.0.iter().collect::<String>()));
        for (x, y) in was.iter().zip(&now) {
            for k in 0..4 {
                assert!(
                    (x[k] - y[k]).abs() <= 0.05,
                    "{word} moved: {was:?} -> {now:?}"
                );
            }
        }
    }
}

/// Plans `marks` on `raw`, applies the plan, saves, and checks the saved file with the plan's spec
/// and with each of `gone` as a needle. Returns the plan and the saved file.
fn redact(raw: &[u8], marks: &[Mark], gone: &[&str]) -> (RedactPlan, Vec<u8>) {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, raw, None).unwrap();
    let p = plan(e, doc, spec(marks.to_vec())).unwrap();
    assert_eq!(p.verdict, Verdict::Clean, "{p:?}");
    assert!(p.applies(), "{:?}", p.refusals);
    let a = apply(e, doc, p.id).unwrap();
    assert_eq!((a.objects + a.annotations) as usize, p.items.len(), "{a:?}");
    let out = save_all(e, doc);
    let _ = ask(e, RequestBody::Close { doc });
    assert_eq!(check(e, &out, &p.spec), Verdict::Clean);
    for g in gone {
        let spec = CheckSpec {
            needles: vec![Needle::text(NeedleKind::Text, g)],
            regions: p.spec.regions.clone(),
            ..CheckSpec::default()
        };
        assert_eq!(check(e, &out, &spec), Verdict::Clean, "{g}");
    }
    (p, out)
}

/// A partial mark over the first occurrence of `word` on page 1 of `raw`.
fn over(raw: &[u8], word: &str, kind: MarkKind) -> Mark {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, raw, None).unwrap();
    let (start, len) = find(e, doc, 0, word);
    let r = text_box(e, doc, 0, start, len);
    let _ = ask(e, RequestBody::Close { doc });
    mark(0, r, kind, true)
}

fn kinds(p: &RedactPlan) -> Vec<ItemKind> {
    p.items.iter().map(|i| i.kind).collect()
}

#[test]
fn only_the_marked_word_goes_and_the_rest_of_its_run_stays_where_it_was() {
    let raw = pdf(
        "0 0 1 rg 300 20 60 40 re f 0 g BT /F1 18 Tf 20 300 Td (Name: Zebracorn Quillfeather, see below) Tj ET BT /F1 12 Tf 20 100 Td (Kept line) Tj ET",
        &[],
        "",
    );
    let m = over(&raw, SECRET, MarkKind::Partial);
    let (p, out) = redact(&raw, &[m], &[SECRET]);
    // The plan lists the glyphs that go, not the run.
    assert_eq!(kinds(&p), vec![ItemKind::Glyphs], "{:?}", p.items);
    // Its box is the word's (on the page as it is drawn), not the whole run's.
    let item = p.items[0].rect;
    assert!(item[2] - item[0] < 140.0, "{item:?}");
    assert!(p
        .spec
        .needles
        .iter()
        .any(|n| n.as_text().is_some_and(|t| t.contains(SECRET))));
    assert!(!kit::text_in_file(&out, SECRET));
    let mut guard = engine();
    let e = &mut guard.0;
    kept_in_place(
        e,
        &raw,
        &out,
        &["Name: Zebracorn", "see below", "Kept line"],
    );
}

#[test]
fn kerning_spacing_scaling_and_rise_of_what_stays_are_kept() {
    let cases = [
        ("kerning", "BT /F1 16 Tf 20 300 Td [(Name: Zeb) -300 (racorn Quill) 150 (feather, see) -2000 (below)] TJ ET"),
        ("character spacing", "BT /F1 16 Tf 20 300 Td 2.5 Tc (Name: Zebracorn Quillfeather, see below) Tj ET"),
        ("word spacing", "BT /F1 16 Tf 20 300 Td 9 Tw (Name: Zebracorn Quillfeather, see below) Tj ET"),
        ("horizontal scaling", "BT /F1 14 Tf 10 300 Td 140 Tz (Name: Zebracorn Quillfeather, see below) Tj ET"),
        ("rise", "BT /F1 16 Tf 20 300 Td 6 Ts (Name: Zebracorn Quillfeather, see below) Tj ET"),
        ("all at once", "BT /F1 12 Tf 10 300 Td 1 Tc 4 Tw 120 Tz -2 Ts [(Name: Zebra) 80 (corn Quillfeather,) -500 ( see below)] TJ ET"),
        ("text and page matrices", "q 1.5 0 0 1.2 5 10 cm BT /F1 10 Tf 1.1 0 0 1 10 240 Tm (Name: Zebracorn Quillfeather, see below) Tj ET Q"),
        ("a line moved by Td in one run", "BT /F1 12 Tf 20 300 Td (Name: Zebracorn) Tj 0 -20 Td (Quillfeather, see below) Tj ET"),
    ];
    for (what, content) in cases {
        let raw = pdf(content, &[], "");
        let m = over(&raw, SECRET, MarkKind::Partial);
        let (p, out) = redact(&raw, &[m], &[SECRET]);
        assert!(
            kinds(&p).iter().all(|k| *k == ItemKind::Glyphs),
            "{what}: {:?}",
            p.items
        );
        assert!(!kit::text_in_file(&out, SECRET), "{what}");
        let mut guard = engine();
        let e = &mut guard.0;
        kept_in_place(e, &raw, &out, &["Name:", "below"]);
    }
}

#[test]
fn letters_beyond_the_plain_alphabet_are_written_back_by_their_codes() {
    // WinAnsi codes above 127 (Å, ö) around the marked word.
    let raw = pdf(
        r"BT /F1 16 Tf 20 300 Td (\305ngstr\366m Quillfeather \305s) Tj ET",
        &[],
        "",
    );
    let m = over(&raw, SECRET, MarkKind::Partial);
    let (p, out) = redact(&raw, &[m], &[SECRET]);
    assert_eq!(kinds(&p), vec![ItemKind::Glyphs]);
    let mut guard = engine();
    let e = &mut guard.0;
    kept_in_place(e, &raw, &out, &["Ångström", "Ås"]);
}

#[test]
fn composite_fonts_with_identity_h_are_split_by_their_codes() {
    let case = kit::redact::corpus_cases()
        .into_iter()
        .find(|c| c.name == "text-glyph-codes.plain")
        .unwrap();
    let raw = case.pdf;
    let m = over(&raw, "Nordmann", MarkKind::Partial);
    let (p, out) = redact(&raw, &[m], &["Nordmann"]);
    assert_eq!(kinds(&p), vec![ItemKind::Glyphs], "{:?}", p.items);
    let mut guard = engine();
    let e = &mut guard.0;
    kept_in_place(e, &raw, &out, &["Ola"]);
}

#[test]
fn a_ligature_goes_whole_when_one_of_its_letters_is_marked() {
    let case = kit::redact::corpus_cases()
        .into_iter()
        .find(|c| c.name == "text-ligature.plain")
        .unwrap();
    let raw = case.pdf;
    // The region of the case: the secret, with the kept text before it in the same run.
    let r = case.marks.regions[0].rect.map(|v| v as f32);
    let (p, out) = redact(
        &raw,
        &[mark(0, r, MarkKind::Partial, false)],
        &["Fiona Nordmann"],
    );
    assert!(
        kinds(&p).iter().all(|k| *k == ItemKind::Glyphs),
        "{:?}",
        p.items
    );
    {
        let mut guard = engine();
        let e = &mut guard.0;
        kept_in_place(e, &raw, &out, &["Name:"]);
    }
    // A mark over the left half of the ligature glyph `Fi` only (it starts at 115.2 and is 7.2
    // wide): the whole glyph goes, both its letters, and the rest stays.
    let x0 = 72.0 + 6.0 * 7.2;
    let only_f = [x0 + 0.5, 702.0, x0 + 2.0, 706.0];
    let (p, out) = redact(&raw, &[mark(0, only_f, MarkKind::Partial, false)], &[]);
    assert_eq!(kinds(&p), vec![ItemKind::Glyphs], "{:?}", p.items);
    let mut guard = engine();
    let e = &mut guard.0;
    let (text, _) = chars(e, &out);
    let text: String = text.into_iter().collect();
    assert!(!text.contains("Fi") && !text.contains("Fiona"), "{text}");
    kept_in_place(e, &raw, &out, &["Name:", "ona Nordmann"]);
}

/// The plans of whole objects and of partial marks over the same regions of `raw` list the same
/// items and refusals: what the partial redaction does not split goes whole.
fn same_as_whole(what: &str, raw: &[u8], rects: &[[f32; 4]]) {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, raw, None).unwrap();
    let with = |e: &mut partridge_engine::Engine, kind| {
        plan(
            e,
            doc,
            spec(rects.iter().map(|r| mark(0, *r, kind, false)).collect()),
        )
    };
    let whole = with(e, MarkKind::Objects);
    let partial = with(e, MarkKind::Partial);
    let _ = ask(e, RequestBody::Close { doc });
    match (whole, partial) {
        (Ok(w), Ok(p)) => {
            assert_eq!(w.items, p.items, "{what}");
            assert_eq!(w.refusals, p.refusals, "{what}");
            assert_eq!(w.applies(), p.applies(), "{what}");
            assert!(!kinds(&p).contains(&ItemKind::Glyphs), "{what}");
        }
        (Err(a), Err(b)) => assert_eq!(a, b, "{what}"),
        (w, p) => panic!("{what}: {w:?} / {p:?}"),
    }
}

#[test]
fn what_the_partial_redaction_does_not_split_goes_whole() {
    for name in [
        "text-turned-45.plain",
        "text-turned-90.plain",
        "text-cjk-vertical.plain",
        "text-arabic.plain",
        "text-type3.plain",
        "form-once.plain",
        "text-reordered.plain",
    ] {
        let case = kit::redact::corpus_cases()
            .into_iter()
            .find(|c| c.name == name)
            .unwrap_or_else(|| panic!("{name}"));
        let rects: Vec<[f32; 4]> = case
            .marks
            .regions
            .iter()
            .map(|r| r.rect.map(|v| v as f32))
            .collect();
        same_as_whole(name, &case.pdf, &rects);
    }
    // Text in a clipping render mode (it draws nothing, it clips), mirrored text and skewed text.
    for (what, content) in [
        ("clip mode", "BT /F1 16 Tf 20 300 Td 7 Tr (Name: Zebracorn Quillfeather) Tj ET 0 0 1 rg 0 0 400 400 re f"),
        ("mirrored", "BT /F1 16 Tf -1 0 0 1 380 300 Tm (Name: Zebracorn Quillfeather) Tj ET"),
        ("skewed", "BT /F1 16 Tf 1 0 0.3 1 20 300 Tm (Name: Zebracorn Quillfeather) Tj ET"),
    ] {
        let raw = pdf(content, &[], "");
        same_as_whole(what, &raw, &[[150.0, 290.0, 260.0, 320.0]]);
    }
}

#[test]
fn a_mark_of_whole_objects_that_meets_a_partial_one_takes_the_run_whole() {
    let raw = pdf(
        "BT /F1 18 Tf 20 300 Td (Name: Zebracorn Quillfeather, see below) Tj ET",
        &[],
        "",
    );
    let soft = over(&raw, SECRET, MarkKind::Partial);
    let mut hard = soft;
    hard.kind = MarkKind::Objects;
    hard.rect[2] = hard.rect[0] + 5.0;
    let (p, _) = redact(&raw, &[soft, hard], &[SECRET]);
    assert_eq!(kinds(&p), vec![ItemKind::Text], "{:?}", p.items);
    // Two marks of kind partial over two words of one run: both go, the rest stays.
    let other = over(&raw, "Name", MarkKind::Partial);
    let (p, out) = redact(&raw, &[soft, other], &[SECRET]);
    assert_eq!(kinds(&p), vec![ItemKind::Glyphs, ItemKind::Glyphs]);
    let mut guard = engine();
    let e = &mut guard.0;
    kept_in_place(e, &raw, &out, &["Zebracorn", "see below"]);
}

#[test]
fn the_damage_check_splits_by_words_then_by_glyphs_then_takes_the_run_whole() {
    let raw = pdf(
        "BT /F1 18 Tf 20 300 Td (Name: Zebracorn Quillfeather, see below) Tj ET",
        &[],
        "",
    );
    let m = over(&raw, SECRET, MarkKind::Partial);
    // The read-back fails for every level below the one given: the plan goes on to the next.
    for level in 1..=2u8 {
        fail_read_back_below_for_tests(level);
        let (p, out) = redact(&raw, &[m], &[SECRET]);
        fail_read_back_below_for_tests(0);
        assert_eq!(kinds(&p), vec![ItemKind::Glyphs], "level {level}");
        let mut guard = engine();
        let e = &mut guard.0;
        kept_in_place(e, &raw, &out, &["Name:", "Zebracorn", "see", "below"]);
    }
    // Failing at every level: the run goes whole.
    fail_read_back_below_for_tests(3);
    let (p, out) = redact(&raw, &[m], &[SECRET]);
    fail_read_back_below_for_tests(0);
    assert_eq!(kinds(&p), vec![ItemKind::Text]);
    assert!(!kit::text_in_file(&out, "Zebracorn"));
}

#[test]
fn a_run_whose_parts_would_look_different_goes_whole() {
    // The run is clipped: its parts, made again without the clip, would show what the clip hid,
    // so the drawing differs and every level fails; the run goes whole.
    let raw = pdf(
        "q 0 0 400 306 re W n BT /F1 18 Tf 20 300 Td (Name: Zebracorn Quillfeather, see below) Tj ET Q",
        &[],
        "",
    );
    let m = mark(0, [160.0, 295.0, 280.0, 320.0], MarkKind::Partial, false);
    let (p, _) = redact(&raw, &[m], &[]);
    assert_eq!(kinds(&p), vec![ItemKind::Text], "{:?}", p.items);
}

#[test]
fn invisible_and_coloured_text_keeps_its_look() {
    for (what, content) in [
        ("invisible", "BT 3 Tr /F1 18 Tf 20 300 Td (Name: Zebracorn Quillfeather, see below) Tj ET"),
        ("red", "1 0 0 rg BT /F1 18 Tf 20 300 Td (Name: Zebracorn Quillfeather, see below) Tj ET"),
        ("stroked", "0 0 1 RG 0.4 w BT 1 Tr /F1 18 Tf 20 300 Td (Name: Zebracorn Quillfeather, see below) Tj ET"),
        ("half transparent", "/G gs 0 0.5 0 rg BT /F1 18 Tf 20 300 Td (Name: Zebracorn Quillfeather, see below) Tj ET"),
    ] {
        let raw = pdf(content, &[(20, v("<< /Type /ExtGState /ca 0.5 >>"))], " /ExtGState << /G 20 0 R >>");
        let m = over(&raw, SECRET, MarkKind::Partial);
        let (p, out) = redact(&raw, &[m], &[SECRET]);
        assert_eq!(kinds(&p), vec![ItemKind::Glyphs], "{what}: {:?}", p);
        let mut guard = engine();
        let e = &mut guard.0;
        kept_in_place(e, &raw, &out, &["Name: Zebracorn", "see below"]);
    }
}

#[test]
fn a_run_drawn_with_a_blend_mode_overprint_or_a_soft_mask_goes_whole() {
    // The new objects of a split run carry none of these: the kept words would draw otherwise (a
    // blend over a bar that goes, say). A fill alpha alone is kept (see above).
    let mask = (
        21,
        s(
            "/Type /XObject /Subtype /Form /BBox [0 0 400 400] /Group << /S /Transparency /CS /DeviceGray >>",
            b"0.5 g 0 0 400 400 re f",
        ),
    );
    for (what, state) in [
        ("blend", "<< /Type /ExtGState /BM /Difference >>"),
        (
            "overprint",
            "<< /Type /ExtGState /OP true /op true /OPM 1 >>",
        ),
        (
            "soft mask",
            "<< /Type /ExtGState /SMask << /Type /Mask /S /Luminosity /G 21 0 R >> >>",
        ),
        (
            "soft mask and a fill alpha",
            "<< /Type /ExtGState /ca 0.5 /SMask << /Type /Mask /S /Luminosity /G 21 0 R >> >>",
        ),
        (
            "blend and a fill alpha",
            "<< /Type /ExtGState /ca 0.5 /BM /Multiply >>",
        ),
    ] {
        let content = "0 1 0 rg 10 290 380 30 re f /G gs 1 0 0 rg BT /F1 18 Tf 20 300 Td (Name: Zebracorn Quillfeather, see below) Tj ET";
        let raw = pdf(
            content,
            &[(20, v(state)), mask.clone()],
            " /ExtGState << /G 20 0 R >>",
        );
        let m = over(&raw, SECRET, MarkKind::Partial);
        let mut guard = engine();
        let e = &mut guard.0;
        let doc = open(e, &raw, None).unwrap();
        let p = plan(e, doc, spec(vec![m])).unwrap();
        let _ = ask(e, RequestBody::Close { doc });
        assert!(
            !kinds(&p).contains(&ItemKind::Glyphs),
            "{what}: {:?}",
            p.items
        );
        assert!(kinds(&p).contains(&ItemKind::Text), "{what}: {:?}", p.items);
    }
}

#[test]
fn a_mark_that_runs_off_the_page_splits_a_run_and_counts_for_its_part_on_the_page() {
    // The last word of a line at the right edge of the page (400 wide), a mark from it past the
    // edge: the word's glyphs go, the rest of the line stays, and the region the box, the check and
    // the verifier hold is the part on the page.
    let raw = pdf(
        "BT /F1 18 Tf 200 300 Td (Kept words Quillfeather) Tj ET",
        &[],
        "",
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &raw, None).unwrap();
    let (start, len) = find(e, doc, 0, SECRET);
    let r = text_box(e, doc, 0, start, len);
    let _ = ask(e, RequestBody::Close { doc });
    drop(guard);
    // In user space (y up): the word's box, run past the right edge of the page.
    let m = mark(
        0,
        [r[0] - 1.0, 400.0 - r[3] - 1.0, 480.0, 400.0 - r[1] + 1.0],
        MarkKind::Partial,
        false,
    );
    let (p, out) = redact(&raw, &[m], &[SECRET]);
    assert_eq!(kinds(&p), vec![ItemKind::Glyphs], "{:?}", p.items);
    assert!(
        p.spec.regions.iter().all(|g| g.rect[2] <= 400.0),
        "{:?}",
        p.spec.regions
    );
    let mut guard = engine();
    let e = &mut guard.0;
    kept_in_place(e, &raw, &out, &["Kept words"]);
}

#[test]
fn a_run_met_only_by_its_bounds_and_not_by_a_glyph_stays_as_it_is() {
    // A kerning of five ems inside one run leaves a gap of 100 points between its words: the
    // region in the gap meets the bounds of the run and no glyph of it.
    let raw = pdf(
        "BT /F1 20 Tf 20 300 Td [(Name) -5000 (Zebracorn)] TJ ET",
        &[],
        "",
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &raw, None).unwrap();
    let region = [100.0, 300.0, 140.0, 310.0];
    let p = plan(
        e,
        doc,
        spec(vec![mark(0, region, MarkKind::Partial, false)]),
    )
    .unwrap();
    // A mark of whole objects over the same region does meet the run (by its bounds).
    let whole = plan(
        e,
        doc,
        spec(vec![mark(0, region, MarkKind::Objects, false)]),
    )
    .unwrap();
    let _ = ask(e, RequestBody::Close { doc });
    assert!(p.items.is_empty(), "{p:?}");
    assert!(p.applies());
    assert_eq!(kinds(&whole), vec![ItemKind::Text], "{:?}", whole.items);
}

#[test]
fn a_split_that_does_not_apply_gives_way_to_the_whole_run() {
    // The run holds the secret twice, invisibly: split, the second copy stays (nobody sees it, so
    // the check still looks for the secret and finds it); taken whole, both go.
    let raw = pdf(
        "BT 3 Tr /F1 18 Tf 20 300 Td (Quillfeather and Quillfeather) Tj ET BT /F1 12 Tf 20 100 Td (Kept line) Tj ET",
        &[],
        "",
    );
    let first = {
        let mut guard = engine();
        let e = &mut guard.0;
        let doc = open(e, &raw, None).unwrap();
        let r = text_box(e, doc, 0, 0, 12);
        let _ = ask(e, RequestBody::Close { doc });
        r
    };
    let (p, out) = redact(&raw, &[mark(0, first, MarkKind::Partial, true)], &[SECRET]);
    assert_eq!(kinds(&p), vec![ItemKind::Text], "{:?}", p.items);
    assert!(!kit::text_in_file(&out, SECRET));
    assert!(kit::text_in_file(&out, "Kept line"));
}

#[test]
fn a_split_that_does_not_apply_stays_the_plan_when_whole_objects_do_not_apply_either() {
    // The secret is also in invisible text elsewhere on the page: no plan of the marked word takes it
    // out, split or whole, so the plan is the split one that was asked for, and it is refused.
    let raw = file(
        &[
            (1, v("<< /Type /Catalog /Pages 2 0 R >>")),
            (2, v("<< /Type /Pages /Kids [4 0 R] /Count 1 >>")),
            (
                3,
                v("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"),
            ),
            (
                4,
                v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Resources << /Font << /F1 3 0 R >> >> /Contents 5 0 R >>"),
            ),
            (
                5,
                s(
                    "",
                    b"BT /F1 18 Tf 20 300 Td (Name: Zebracorn Quillfeather, see below) Tj ET BT 3 Tr /F1 12 Tf 20 100 Td (Quillfeather, see below) Tj ET",
                ),
            ),
        ],
        "",
        false,
        &[],
    );
    let m = over(&raw, SECRET, MarkKind::Partial);
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &raw, None).unwrap();
    let p = plan(e, doc, spec(vec![m])).unwrap();
    let _ = ask(e, RequestBody::Close { doc });
    assert!(!p.applies());
    assert_eq!(kinds(&p), vec![ItemKind::Glyphs], "{:?}", p.items);
}

#[test]
fn past_six_rounds_of_splitting_a_page_has_its_runs_taken_whole() {
    // Three pages, each with a run that fails its read-back at every level: each page takes
    // three rounds to reach whole runs, so the third page is past the sixth round and has none of
    // its runs split any more. Every run goes whole and the plan applies.
    let content = "BT /F1 18 Tf 20 300 Td (Name: Zebracorn Quillfeather, see below) Tj ET";
    let page = |n: u32| {
        (
            n,
            v(&format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Resources << /Font << /F1 3 0 R >> >> /Contents {} 0 R >>",
                n + 1
            )),
        )
    };
    let raw = file(
        &[
            (1, v("<< /Type /Catalog /Pages 2 0 R >>")),
            (2, v("<< /Type /Pages /Kids [4 0 R 6 0 R 8 0 R] /Count 3 >>")),
            (
                3,
                v("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"),
            ),
            page(4),
            (5, s("", content.as_bytes())),
            page(6),
            (7, s("", content.as_bytes())),
            page(8),
            (9, s("", content.as_bytes())),
        ],
        "",
        false,
        &[],
    );
    let m = over(&raw, SECRET, MarkKind::Partial);
    let marks: Vec<Mark> = (0..3).map(|p| Mark { page: p, ..m }).collect();
    fail_read_back_below_for_tests(3);
    let (p, out) = redact(&raw, &marks, &[SECRET]);
    fail_read_back_below_for_tests(0);
    assert_eq!(kinds(&p), vec![ItemKind::Text; 3], "{:?}", p.items);
    assert!(!kit::text_in_file(&out, "Zebracorn"));
}

#[test]
fn runs_split_after_objects_that_go_come_back_in_their_own_places() {
    // A shape drawn first and two lines of text, all three met by one mark: the shape goes, both
    // runs are split and their parts come back where the runs were (after the shape's place),
    // in the order of the page; a line that stays untouched keeps its place too.
    let raw = pdf(
        "0 0 1 rg 100 250 80 80 re f 0 g BT /F1 18 Tf 20 300 Td (Name: Zebracorn Quillfeather, see) Tj ET BT /F1 18 Tf 20 270 Td (Other: Kari Quillfeather, also) Tj ET BT /F1 12 Tf 20 100 Td (Kept line) Tj ET",
        &[],
        "",
    );
    let (p, out) = redact(
        &raw,
        &[mark(
            0,
            [150.0, 265.0, 250.0, 320.0],
            MarkKind::Partial,
            false,
        )],
        &[],
    );
    let mut k = kinds(&p);
    k.sort();
    assert_eq!(
        k,
        vec![ItemKind::Path, ItemKind::Glyphs, ItemKind::Glyphs],
        "{:?}",
        p.items
    );
    let mut guard = engine();
    let e = &mut guard.0;
    kept_in_place(e, &raw, &out, &["Name:", "Other:", "Kept line"]);
}

#[test]
fn stroked_text_keeps_the_joins_and_caps_of_its_strokes() {
    // Thick strokes with round joins and caps: parts drawn with the default (mitred) joins and
    // butt caps would look different, so the run would not be split.
    let raw = pdf(
        "1 j 1 J 0 0 1 RG 2.5 w BT 1 Tr /F1 40 Tf 10 300 Td (Name: Wyvern Quillfeather) Tj ET",
        &[],
        "",
    );
    let m = over(&raw, "Wyvern", MarkKind::Partial);
    let (p, out) = redact(&raw, &[m], &["Wyvern"]);
    assert_eq!(kinds(&p), vec![ItemKind::Glyphs], "{:?}", p.items);
    let mut guard = engine();
    let e = &mut guard.0;
    kept_in_place(e, &raw, &out, &["Name:", "Quillfeather"]);
}
