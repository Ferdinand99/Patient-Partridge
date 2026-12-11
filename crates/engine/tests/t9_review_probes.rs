//! The probes of the review of the partial redaction of pictures: run with `--test-threads 1
//! --nocapture` to see what each did; `PROBE_OUT=<dir>` keeps every saved output with the verifier
//! spec of its plan (the regions and the needles of the plan, plus the probe's own image needles),
//! so the verifier can be run on it.
//!
//! Every probe goes through the real engine path (Open, Redact Plan, Apply, Save, then the
//! self-check as `RedactRequest::Check` in the same engine). Each must come to what [`WANT`] says
//! (the kinds of the plan's items, or why it is refused); a saved output must be clean in the
//! self-check with the plan's own needles, and with the probe's own needles of data that must be
//! gone (but for a mask another picture keeps, which the plan names); nothing outside the regions
//! and what goes may look different.

mod common;

use common::{ask, engine, error_code, open, save_all, Shot};
use partridge_protocol::{
    Applied, CheckSpec, ErrorCode, ForeignRedacts, ItemKind, Mark, MarkKind, Needle, NeedleKind,
    PlanSpec, RedactPlan, RedactRequest, RedactResponse, RequestBody, ResponseBody, Verdict,
};
use partridge_testkit::scrub::{file, s, v, O};

// ---- helpers -----------------------------------------------------------------------------------

/// A one-page document: page 612 x 792 (or `page_extra` with its own boxes), `content`,
/// `resources`, extra objects from 10 on; `catalog` added to the catalog.
fn pdf(
    content: &str,
    resources: &str,
    extra: Vec<(u32, O)>,
    page_extra: &str,
    catalog: &str,
) -> Vec<u8> {
    let media = if page_extra.contains("/MediaBox") {
        ""
    } else {
        "/MediaBox [0 0 612 792]"
    };
    let mut objs = vec![
        (1, v(&format!("<< /Type /Catalog /Pages 2 0 R {catalog} >>"))),
        (2, v("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")),
        (
            3,
            v(&format!(
                "<< /Type /Page /Parent 2 0 R {media} {page_extra} /Resources << {resources} >> /Contents 4 0 R >>"
            )),
        ),
        (4, s("", content.as_bytes())),
    ];
    objs.extend(extra);
    file(&objs, "", false, &[])
}

fn image(w: u32, h: u32, entries: &str, data: &[u8]) -> O {
    s(
        &format!("/Type /XObject /Subtype /Image /Width {w} /Height {h} {entries}"),
        data,
    )
}

/// RGB samples where each sample tells its place.
fn placed_rgb(w: u32, h: u32) -> Vec<u8> {
    let mut out = Vec::new();
    for y in 0..h {
        for x in 0..w {
            out.extend_from_slice(&[(x * 7 % 251) as u8, (y * 11 % 251) as u8, 77]);
        }
    }
    out
}

fn rgb(w: u32, h: u32) -> String {
    let _ = (w, h);
    "/ColorSpace /DeviceRGB /BitsPerComponent 8".to_owned()
}

fn sha(data: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    out.copy_from_slice(ring::digest::digest(&ring::digest::SHA256, data).as_ref());
    out
}

fn partial(rect: [f32; 4]) -> Mark {
    Mark {
        page: 0,
        rect,
        kind: MarkKind::Partial,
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

fn shot(bytes: &[u8]) -> Shot {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, bytes, None).unwrap();
    let s = Shot::take(e, doc, 0, 612, 792);
    let _ = ask(e, RequestBody::Close { doc });
    s
}

/// Pixels (1 px/pt, drawn space: y down) that differ by more than 24 in a channel between the
/// page before and after, outside every region grown by 3 pt and outside every item of the plan
/// (drawn space, the box of what goes) grown by 1 px, and not drawn as a pixel next to them was
/// before (or a blend of two such); their count, box (drawn space) and the largest difference.
fn collateral(
    before: &[u8],
    after: &[u8],
    regions: &[[f32; 4]],
    items: &[[f32; 4]],
) -> (usize, Option<[usize; 4]>, i32) {
    let (a, b) = (shot(before), shot(after));
    let mut n = 0;
    let mut most = 0;
    let mut bx: Option<[usize; 4]> = None;
    for y in 0..792usize {
        for x in 0..612usize {
            let (ux, uy) = (x as f32 + 0.5, 792.0 - (y as f32 + 0.5));
            if regions.iter().any(|r| {
                ux >= r[0] - 3.0 && ux <= r[2] + 3.0 && uy >= r[1] - 3.0 && uy <= r[3] + 3.0
            }) {
                continue;
            }
            let (dx, dy) = (x as f32 + 0.5, y as f32 + 0.5);
            if items.iter().any(|r| {
                dx >= r[0] - 1.0 && dx <= r[2] + 1.0 && dy >= r[1] - 1.0 && dy <= r[3] + 1.0
            }) {
                continue;
            }
            let (p, q) = (a.pixel(x, y), b.pixel(x, y));
            let d = (0..3)
                .map(|i| (p[i] as i32 - q[i] as i32).abs())
                .max()
                .unwrap_or(0);
            // A pixel the page drew next to it before, or between two such (a picture cut into
            // pieces, each placed on the pixels by itself, moves an edge of a sample by up to a
            // pixel), is what the engine lets through; anything else is counted.
            let mut low = [255i32; 3];
            let mut high = [0i32; 3];
            for ny in y.saturating_sub(1)..(y + 2).min(792) {
                for nx in x.saturating_sub(1)..(x + 2).min(612) {
                    let o = a.pixel(nx, ny);
                    for i in 0..3 {
                        low[i] = low[i].min(o[i] as i32);
                        high[i] = high[i].max(o[i] as i32);
                    }
                }
            }
            let moved = (0..3).all(|i| q[i] as i32 >= low[i] - 24 && q[i] as i32 <= high[i] + 24);
            if d > 24 && !moved {
                n += 1;
                most = most.max(d);
                bx = Some(match bx {
                    None => [x, y, x + 1, y + 1],
                    Some(c) => [c[0].min(x), c[1].min(y), c[2].max(x + 1), c[3].max(y + 1)],
                });
            }
        }
    }
    (n, bx, most)
}

fn items_of(p: &RedactPlan) -> Vec<[f32; 4]> {
    p.items.iter().map(|i| i.rect).collect()
}

enum Run {
    Refused,
    Saved(Box<RedactPlan>, Vec<u8>),
}

/// What each probe comes to: the kinds of the items of its plan, or why it is refused.
const WANT: &[(&str, &str)] = &[
    ("a1-blank", "Pixels"),
    ("a1-cut", "Pixels"),
    ("a2-blank", "Pixels"),
    ("a2-cut", "Pixels"),
    // A transfer function: the rest would look different, so the picture goes whole.
    ("a3-blank", "Image"),
    ("a3-cut", "Image"),
    ("a4-strips", "Pixels,Pixels"),
    // A clip that cuts into the picture: whole.
    ("a5-clip-cut", "Image"),
    ("a5-clip-blank", "Image"),
    ("b1-shared-smask", "Pixels"),
    // A stencil mask finer than the picture: the pieces cannot keep it, so whole.
    ("b2-fine-mask", "Image"),
    ("b3-thumb", "Pixels"),
    ("b4-objr", "refused [Unchecked]"),
    // `/Interpolate`: whole, blanked or cut.
    ("b5-blank", "Image"),
    ("b5-cut", "Image"),
    ("b6-16bit", "Pixels"),
    // A soft mask with `/Matte`: its samples are not what it draws, so whole.
    ("b7-matte", "Image"),
    ("c1-turned-cut", "Pixels"),
    // A masked piece whose bounds (not samples) meet the region: the check stops, and the plan
    // of whole objects is taken.
    ("c1-turned-masked-cut", "Image"),
    ("c1-skew-blank", "Pixels"),
    ("c1-skew-cut", "Pixels"),
    ("c1-mirror-turn-cut", "Pixels"),
    ("c2-subpixel", "refused [TooSmall]"),
    ("c2-thin", "refused [TooSmall]"),
    ("c3-off-media", "Pixels"),
    ("c3-off-crop", "Pixels"),
    ("c3-crop-apart", "refused [Unreadable]"),
    ("c4-no-media", "refused [Unreadable]"),
    ("c4-empty-media", "refused [Unreadable]"),
    ("c5-two-marks", "Pixels"),
    ("c6-empty-corner", "Image"),
    ("d1-130-tiles", "refused [TooManyNeedles]"),
];

/// Holds the probe `name` to [`WANT`].
fn came_to(name: &str, got: &str) {
    let want = WANT
        .iter()
        .find(|(n, _)| *n == name)
        .unwrap_or_else(|| panic!("{name} has no line in WANT"))
        .1;
    assert_eq!(got, want, "{name}");
}

/// Plans, applies when it applies, saves; the saved file is checked with the plan's own spec and
/// with the plan's spec plus `extra` image needles (data the probe knows must be gone).
fn run(name: &str, raw: &[u8], marks: Vec<Mark>, extra: &[[u8; 32]]) -> Run {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, raw, None).expect("the probe file opens");
    let p = match plan(e, doc, spec(marks)) {
        Ok(p) => p,
        Err(code) => {
            let _ = ask(e, RequestBody::Close { doc });
            println!("PROBE {name}: plan error {code:?}");
            came_to(name, &format!("error {code:?}"));
            return Run::Refused;
        }
    };
    if !p.applies() {
        let _ = ask(e, RequestBody::Close { doc });
        println!(
            "PROBE {name}: refused (refusals {:?}, verdict {:?})",
            p.refusals, p.verdict
        );
        let whys: Vec<_> = p.refusals.iter().map(|r| r.why).collect();
        came_to(name, &format!("refused {whys:?}"));
        return Run::Refused;
    }
    let kinds: Vec<String> = p.items.iter().map(|i| format!("{:?}", i.kind)).collect();
    came_to(name, &kinds.join(","));
    apply(e, doc, p.id).expect("a plan that applies is applied");
    let out = save_all(e, doc);
    let _ = ask(e, RequestBody::Close { doc });
    let verdict = check(e, &out, &p.spec);
    let mut more = p.spec.clone();
    for h in extra {
        more.needles.push(Needle {
            kind: NeedleKind::ImageSha256,
            bytes: h.to_vec(),
        });
    }
    let verdict_more = if extra.is_empty() {
        None
    } else {
        Some(check(e, &out, &more))
    };
    let items: Vec<(ItemKind, [i32; 4])> = p
        .items
        .iter()
        .map(|i| (i.kind, i.rect.map(|v| v.round() as i32)))
        .collect();
    let imgs = p
        .spec
        .needles
        .iter()
        .filter(|n| n.kind == NeedleKind::ImageSha256)
        .count();
    println!(
        "PROBE {name}: saved; items {items:?}; also_on {:?}; regions {:?}; image needles {imgs}; self-check {verdict:?}; with the probe's needles {verdict_more:?}",
        p.also_on,
        p.spec.regions.iter().map(|r| r.rect).collect::<Vec<_>>()
    );
    keep(name, &out, &more);
    keep(&format!("{name}.input"), raw, &more);
    assert_eq!(verdict, Verdict::Clean, "{name}");
    if name != "b1-shared-smask" {
        assert!(
            matches!(verdict_more, None | Some(Verdict::Clean)),
            "{name}"
        );
    } else {
        // The mask stays for the other picture, which the plan names.
        assert_eq!(p.also_on, vec![0]);
    }
    Run::Saved(Box::new(p), out)
}

// ---- the verifier's spec (as the K2/K3 harness writes it) --------------------------------------

fn spec_json(spec: &CheckSpec) -> String {
    let js = |s: &str| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""));
    let mut text = Vec::new();
    let mut images = Vec::new();
    for n in &spec.needles {
        match n.kind {
            NeedleKind::ImageSha256 => images.push(js(&n
                .bytes
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>())),
            NeedleKind::Elsewhere | NeedleKind::Field => {}
            _ => text.push(js(n.as_text().unwrap_or(""))),
        }
    }
    let mut parts = Vec::new();
    for (k, vals) in [("text", text), ("image_sha256", images)] {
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

fn keep(name: &str, bytes: &[u8], spec: &CheckSpec) {
    if let Ok(dir) = std::env::var("PROBE_OUT") {
        let dir = std::path::Path::new(&dir);
        let _ = std::fs::create_dir_all(dir);
        std::fs::write(dir.join(format!("{name}.pdf")), bytes).unwrap();
        std::fs::write(dir.join(format!("{name}.json")), spec_json(spec)).unwrap();
    }
}

/// Upright RGB picture of 40 x 20 samples on 200 x 100 points at (100, 500), drawn first; then
/// `after` (content drawn over it).
fn upright_with(after: &str, entries: &str, resources: &str, extra: Vec<(u32, O)>) -> Vec<u8> {
    let mut objs = vec![(
        10,
        image(
            40,
            20,
            &format!("{} {entries}", rgb(40, 20)),
            &placed_rgb(40, 20),
        ),
    )];
    objs.extend(extra);
    pdf(
        &format!("q 200 0 0 100 100 500 cm /Im1 Do Q\n{after}"),
        &format!("/XObject << /Im1 10 0 R >> {resources}"),
        objs,
        "",
        "",
    )
}

/// Region inside the picture (blank path) and over its right edge (cut path).
const INSIDE: [f32; 4] = [200.0, 530.0, 240.0, 570.0];
const OFF_EDGE: [f32; 4] = [260.0, 530.0, 340.0, 570.0];

// ---- A. What the drawing check skips: objects over a changed picture ----------------------------

/// A red box drawn over the picture (outside the region) after it. The new picture objects are
/// inserted into the page's list in the old one's place; PDFium writes objects that are new to a
/// page into a content stream of their own at the end, so they may come to lie over what was over
/// the old picture. Blanked pictures keep the drawing check there; cut pictures do not.
#[test]
fn a1_a_box_over_the_picture_stays_over_it() {
    let red = "1 0 0 rg 120 515 30 20 re f";
    for (name, region) in [("a1-blank", INSIDE), ("a1-cut", OFF_EDGE)] {
        let input = upright_with(red, "", "", vec![]);
        if let Run::Saved(p, out) = run(name, &input, vec![partial(region)], &[]) {
            let s = shot(&out);
            // The middle of the red box: (135, 525) user = (135, 267) drawn.
            let px = s.pixel(135, 267);
            let (n, bx, most) = collateral(&input, &out, &[region], &items_of(&p));
            println!("PROBE   {name}: pixel in the red box after {px:?}; pixels changed outside the region and what goes {n} in {bx:?}, largest difference {most}");
            assert_eq!(
                n, 0,
                "pixels changed outside the regions and what goes: {bx:?}"
            );
        }
    }
}

/// Text over the picture, outside the region (a caption over a photo).
#[test]
fn a2_text_over_the_picture_stays_over_it() {
    let text = "BT /F1 14 Tf 0 0 1 rg 110 580 Td (Caption over photo) Tj ET";
    for (name, region) in [("a2-blank", INSIDE), ("a2-cut", OFF_EDGE)] {
        let input = upright_with(
            text,
            "",
            "/Font << /F1 20 0 R >>",
            vec![(20, v("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"))],
        );
        if let Run::Saved(p, out) = run(name, &input, vec![partial(region)], &[]) {
            let (n, bx, most) = collateral(&input, &out, &[region], &items_of(&p));
            println!("PROBE   {name}: pixels changed outside the region and what goes {n} in {bx:?} (drawn space), largest difference {most}");
            assert_eq!(
                n, 0,
                "pixels changed outside the regions and what goes: {bx:?}"
            );
        }
    }
}

/// A picture drawn with a transfer function (`/TR`, inverting) in its graphics state: the new
/// objects have none.
#[test]
fn a3_a_transfer_function_on_the_picture() {
    let gs = "/ExtGState << /GS1 << /TR 21 0 R >> >>";
    let tr = (
        21,
        v("<< /FunctionType 2 /Domain [0 1] /C0 [1] /C1 [0] /N 1 >>"),
    );
    for (name, region) in [("a3-blank", INSIDE), ("a3-cut", OFF_EDGE)] {
        let input = pdf(
            "q /GS1 gs 200 0 0 100 100 500 cm /Im1 Do Q",
            &format!("/XObject << /Im1 10 0 R >> {gs}"),
            vec![
                (10, image(40, 20, &rgb(40, 20), &placed_rgb(40, 20))),
                tr.clone(),
            ],
            "",
            "",
        );
        if let Run::Saved(p, out) = run(name, &input, vec![partial(region)], &[]) {
            let (n, bx, most) = collateral(&input, &out, &[region], &items_of(&p));
            println!("PROBE   {name}: pixels changed outside the region and what goes {n} in {bx:?} (drawn space), largest difference {most}");
            assert_eq!(
                n, 0,
                "pixels changed outside the regions and what goes: {bx:?}"
            );
        }
    }
}

/// A picture made of three strips side by side (as some scanners write a page), a red box over the
/// middle strip, and a region across the seam of the first two: both are cut, and the drawing
/// check skips all of both.
#[test]
fn a4_strips_with_a_box_over_them() {
    let strip = |x: u32| format!("q 100 0 0 100 {x} 500 cm /S{x} Do Q\n");
    let content = format!(
        "{}{}{}1 0 0 rg 210 580 30 15 re f",
        strip(100),
        strip(200),
        strip(300)
    );
    let input = pdf(
        &content,
        "/XObject << /S100 10 0 R /S200 11 0 R /S300 12 0 R >>",
        vec![
            (10, image(10, 10, &rgb(10, 10), &placed_rgb(10, 10))),
            (
                11,
                image(
                    10,
                    10,
                    &rgb(10, 10),
                    &placed_rgb(10, 10)
                        .iter()
                        .map(|v| v ^ 0x40)
                        .collect::<Vec<u8>>(),
                ),
            ),
            (
                12,
                image(
                    10,
                    10,
                    &rgb(10, 10),
                    &placed_rgb(10, 10)
                        .iter()
                        .map(|v| v ^ 0x20)
                        .collect::<Vec<u8>>(),
                ),
            ),
        ],
        "",
        "",
    );
    let region = [180.0, 520.0, 220.0, 560.0];
    if let Run::Saved(p, out) = run("a4-strips", &input, vec![partial(region)], &[]) {
        let (n, bx, most) = collateral(&input, &out, &[region], &items_of(&p));
        let px = shot(&out).pixel(225, 792 - 587);
        println!("PROBE   a4-strips: pixel in the red box after {px:?}; pixels changed outside the region and what goes {n} in {bx:?}, largest difference {most}");
        assert_eq!(
            n, 0,
            "pixels changed outside the regions and what goes: {bx:?}"
        );
    }
}

/// A picture drawn under a rectangle clip that cuts into it (only x 100..220 of the picture's
/// 100..300 shows), a region over the picture's right edge as drawn by the clip: the engine must
/// take it whole (its new pieces have no clip). With `clip_holds` mutated to accept any rectangle
/// (see the review), the cut pieces lose the clip and the hidden part of the picture shows: on
/// the cut path the drawing check skips the whole picture, so only this probe sees it.
#[test]
fn a5_a_clip_that_cuts_into_the_picture() {
    let input = pdf(
        "q 100 500 120 100 re W n 200 0 0 100 100 500 cm /Im1 Do Q",
        "/XObject << /Im1 10 0 R >>",
        vec![(10, image(40, 20, &rgb(40, 20), &placed_rgb(40, 20)))],
        "",
        "",
    );
    for (name, region) in [
        ("a5-clip-cut", [200.0, 530.0, 260.0, 570.0]),
        ("a5-clip-blank", [150.0, 530.0, 190.0, 570.0]),
    ] {
        if let Run::Saved(p, out) = run(name, &input, vec![partial(region)], &[]) {
            let (n, bx, most) = collateral(&input, &out, &[region], &items_of(&p));
            let px = shot(&out).pixel(280, 792 - 550);
            println!("PROBE   {name}: pixel at (280, 550) (clipped away before) {px:?}; pixels changed outside the region and what goes {n} in {bx:?}, largest difference {most}");
            assert_eq!(
                n, 0,
                "pixels changed outside the regions and what goes: {bx:?}"
            );
        }
    }
}

// ---- B. The original data -----------------------------------------------------------------------

/// Two pictures share one soft mask; one lies under the region (masked: cut), the other far from
/// it. The mask's samples under the region stay in the file through the other picture, and no
/// needle or `also_on` names them.
#[test]
fn b1_a_soft_mask_shared_with_another_picture() {
    let mut mask = Vec::new();
    for y in 0..20u32 {
        for x in 0..40u32 {
            mask.push(if (x / 3 + y / 2) % 2 == 0 { 255 } else { 60 });
        }
    }
    let input = pdf(
        "q 200 0 0 100 100 500 cm /A Do Q q 200 0 0 100 100 150 cm /B Do Q",
        "/XObject << /A 10 0 R /B 11 0 R >>",
        vec![
            (
                10,
                image(
                    40,
                    20,
                    &format!("{} /SMask 12 0 R", rgb(40, 20)),
                    &placed_rgb(40, 20),
                ),
            ),
            (
                11,
                image(
                    40,
                    20,
                    &format!("{} /SMask 12 0 R", rgb(40, 20)),
                    &vec![200u8; 40 * 20 * 3],
                ),
            ),
            (
                12,
                image(40, 20, "/ColorSpace /DeviceGray /BitsPerComponent 8", &mask),
            ),
        ],
        "",
        "",
    );
    run(
        "b1-shared-smask",
        &input,
        vec![partial(INSIDE)],
        &[sha(&mask)],
    );
}

/// The same with a stencil `/Mask` of 64 x 32 samples (finer than the 8 x 4 picture) that draws a
/// secret pattern: not shared, the picture is cut; the old mask's data must be gone.
#[test]
fn b2_a_finer_stencil_mask() {
    let mut m = vec![0u8; 8 * 32];
    for (i, b) in m.iter_mut().enumerate() {
        *b = if (i / 8) % 3 == 0 { 0xA5 } else { 0x00 };
    }
    let input = pdf(
        "q 200 0 0 100 100 500 cm /Im1 Do Q",
        "/XObject << /Im1 10 0 R >>",
        vec![
            (
                10,
                image(
                    8,
                    4,
                    &format!("{} /Mask 12 0 R", rgb(8, 4)),
                    &placed_rgb(8, 4),
                ),
            ),
            (12, image(64, 32, "/ImageMask true /BitsPerComponent 1", &m)),
        ],
        "",
        "",
    );
    run("b2-fine-mask", &input, vec![partial(INSIDE)], &[sha(&m)]);
}

/// The page's thumbnail is the picture's own stream.
#[test]
fn b3_the_thumbnail_is_the_picture() {
    let data = placed_rgb(40, 20);
    let input = pdf(
        "q 200 0 0 100 100 500 cm /Im1 Do Q",
        "/XObject << /Im1 10 0 R >>",
        vec![(10, image(40, 20, &rgb(40, 20), &data))],
        "/Thumb 10 0 R",
        "",
    );
    run("b3-thumb", &input, vec![partial(INSIDE)], &[sha(&data)]);
}

/// The structure tree names the picture's XObject (`/OBJR`).
#[test]
fn b4_the_structure_tree_names_the_picture() {
    let data = placed_rgb(40, 20);
    let input = pdf(
        "q 200 0 0 100 100 500 cm /Im1 Do Q",
        "/XObject << /Im1 10 0 R >>",
        vec![
            (10, image(40, 20, &rgb(40, 20), &data)),
            (30, v("<< /Type /StructTreeRoot /K 31 0 R >>")),
            (31, v("<< /Type /StructElem /S /Figure /P 30 0 R /Pg 3 0 R /K << /Type /OBJR /Obj 10 0 R /Pg 3 0 R >> >>")),
        ],
        "",
        "/StructTreeRoot 30 0 R /MarkInfo << /Marked true >>",
    );
    run("b4-objr", &input, vec![partial(INSIDE)], &[sha(&data)]);
}

/// `/Interpolate true`: the new picture has no such flag (PDFium smooths the old one when it
/// enlarges it).
#[test]
fn b5_interpolate() {
    for (name, region) in [("b5-blank", INSIDE), ("b5-cut", OFF_EDGE)] {
        let input = upright_with("", "/Interpolate true", "", vec![]);
        if let Run::Saved(p, out) = run(name, &input, vec![partial(region)], &[]) {
            let (n, bx, most) = collateral(&input, &out, &[region], &items_of(&p));
            println!("PROBE   {name}: pixels changed outside the region and what goes {n} in {bx:?} (drawn space), largest difference {most}");
            assert_eq!(
                n, 0,
                "pixels changed outside the regions and what goes: {bx:?}"
            );
        }
    }
}

/// 16-bit samples whose low bytes carry a secret; blank path.
#[test]
fn b6_sixteen_bit_low_bytes() {
    let mut data = Vec::new();
    for (i, v) in placed_rgb(40, 20).iter().enumerate() {
        data.extend_from_slice(&[*v, b"SECRETLOWBYTES"[i % 14]]);
    }
    let input = pdf(
        "q 200 0 0 100 100 500 cm /Im1 Do Q",
        "/XObject << /Im1 10 0 R >>",
        vec![(
            10,
            image(40, 20, "/ColorSpace /DeviceRGB /BitsPerComponent 16", &data),
        )],
        "",
        "",
    );
    if let Run::Saved(_, out) = run("b6-16bit", &input, vec![partial(INSIDE)], &[sha(&data)]) {
        // The low bytes, in the clear: the output is compressed, so look at every stream decoded.
        println!(
            "PROBE   b6-16bit: raw 'SECRETLOW' in the file {}",
            out.windows(9).any(|w| w == b"SECRETLOW")
        );
    }
}

/// A soft mask with `/Matte` (colours pre-blended with the matte): PDFium's samples
/// (`FPDFImageObj_GetBitmap`) and its drawing differ, so `samples_of` gives none and the picture
/// goes whole. That comparison is the only thing that holds a cut masked picture to its colours
/// (the drawing check skips cut pictures); its mutants survived.
#[test]
fn b7_a_soft_mask_with_matte() {
    let alpha: Vec<u8> = (0..40 * 20)
        .map(|i| if i % 3 == 0 { 128 } else { 255 })
        .collect();
    let input = pdf(
        "q 200 0 0 100 100 500 cm /Im1 Do Q",
        "/XObject << /Im1 10 0 R >>",
        vec![
            (
                10,
                image(
                    40,
                    20,
                    &format!("{} /SMask 12 0 R", rgb(40, 20)),
                    &placed_rgb(40, 20),
                ),
            ),
            (
                12,
                image(
                    40,
                    20,
                    "/ColorSpace /DeviceGray /BitsPerComponent 8 /Matte [1 1 1]",
                    &alpha,
                ),
            ),
        ],
        "",
        "",
    );
    if let Run::Saved(p, out) = run("b7-matte", &input, vec![partial(INSIDE)], &[sha(&alpha)]) {
        let (n, bx, most) = collateral(&input, &out, &[INSIDE], &items_of(&p));
        println!("PROBE   b7-matte: pixels changed outside the region and what goes {n} in {bx:?}, largest difference {most}");
        assert_eq!(
            n, 0,
            "pixels changed outside the regions and what goes: {bx:?}"
        );
    }
}

// ---- C. Geometry --------------------------------------------------------------------------------

fn drawn_with(m: [f32; 6], entries: &str, extra: Vec<(u32, O)>) -> Vec<u8> {
    let mut objs = vec![(
        10,
        image(
            30,
            24,
            &format!("{} {entries}", rgb(30, 24)),
            &placed_rgb(30, 24),
        ),
    )];
    objs.extend(extra);
    pdf(
        &format!(
            "q {} {} {} {} {} {} cm /Im1 Do Q",
            m[0], m[1], m[2], m[3], m[4], m[5]
        ),
        "/XObject << /Im1 10 0 R >>",
        objs,
        "",
        "",
    )
}

/// 30 degrees, a region over its edge (cut); the same with a soft mask; a skewed picture, a region
/// inside (blank) and over its edge (cut); a mirrored and turned one over its edge.
#[test]
fn c1_turned_skewed_and_mirrored_pictures_over_their_edges() {
    let (c, s30) = (0.866_025_4_f32, 0.5_f32);
    let turned = [
        150.0 * c,
        150.0 * s30,
        -120.0 * s30,
        120.0 * c,
        200.0,
        300.0,
    ];
    let alpha: Vec<u8> = (0..30 * 24)
        .map(|i| if i % 5 == 0 { 120 } else { 255 })
        .collect();
    type Case<'a> = (&'a str, [f32; 6], &'a str, Vec<(u32, O)>, [f32; 4]);
    let cases: Vec<Case> = vec![
        (
            "c1-turned-cut",
            turned,
            "",
            vec![],
            [250.0, 330.0, 420.0, 360.0],
        ),
        (
            "c1-turned-masked-cut",
            turned,
            "/SMask 12 0 R",
            vec![(
                12,
                image(
                    30,
                    24,
                    "/ColorSpace /DeviceGray /BitsPerComponent 8",
                    &alpha,
                ),
            )],
            [250.0, 330.0, 420.0, 360.0],
        ),
        (
            "c1-skew-blank",
            [150.0, 0.0, 60.0, 120.0, 100.0, 400.0],
            "",
            vec![],
            [180.0, 440.0, 220.0, 470.0],
        ),
        (
            "c1-skew-cut",
            [150.0, 0.0, 60.0, 120.0, 100.0, 400.0],
            "",
            vec![],
            [260.0, 440.0, 330.0, 470.0],
        ),
        (
            "c1-mirror-turn-cut",
            [0.0, -150.0, -120.0, 0.0, 300.0, 550.0],
            "",
            vec![],
            [150.0, 380.0, 230.0, 420.0],
        ),
    ];
    for (name, m, entries, extra, region) in cases {
        let input = drawn_with(m, entries, extra);
        if let Run::Saved(p, out) = run(
            name,
            &input,
            vec![partial(region)],
            &[sha(&placed_rgb(30, 24))],
        ) {
            let (n, bx, most) = collateral(&input, &out, &[region], &items_of(&p));
            println!("PROBE   {name}: pixels changed outside the region and what goes {n} in {bx:?} (drawn space), largest difference {most}");
            assert_eq!(
                n, 0,
                "pixels changed outside the regions and what goes: {bx:?}"
            );
        }
    }
}

/// Two partial marks on one picture: one over its left edge (so the picture is cut), one inside
/// near its right edge. The cut takes the box of every sample either meets: everything between
/// them goes too, though no mark is over it.
#[test]
fn c5_two_marks_on_one_picture_cut_what_lies_between() {
    let input = upright_with("", "", "", vec![]);
    let marks = vec![
        partial([80.0, 540.0, 120.0, 560.0]),
        partial([260.0, 540.0, 280.0, 560.0]),
    ];
    if let Run::Saved(p, out) = run("c5-two-marks", &input, marks, &[]) {
        // Samples of the old picture under no mark (grown by a point) that no piece draws any more.
        let s = shot(&out);
        let mut lost = 0;
        for x in 125..255 {
            let px = s.pixel(x, 792 - 550);
            if px == [0, 0, 0] || px == [255, 255, 255] {
                lost += 1;
            }
        }
        println!("PROBE   c5-two-marks: items {:?}; points of the row y 550 between the marks (x 125..255) no longer drawn: {lost} of 130", p.items.iter().map(|i| i.rect).collect::<Vec<_>>());
    }
}

/// A picture turned 45 degrees and a partial mark in the empty corner of its bounds (it meets no
/// sample): the picture goes whole.
#[test]
fn c6_a_mark_in_the_empty_corner_of_a_turned_picture() {
    let (c, s45) = (
        std::f32::consts::FRAC_1_SQRT_2 * 100.0,
        std::f32::consts::FRAC_1_SQRT_2 * 100.0,
    );
    let input = drawn_with([c, s45, -s45, c, 300.0, 300.0], "", vec![]);
    // Bounds x 229..371, y 300..441; the corner at the bottom left is empty.
    run(
        "c6-empty-corner",
        &input,
        vec![partial([232.0, 303.0, 245.0, 316.0])],
        &[],
    );
}

/// A region of a third of a point inside a picture: blanked; the verifier cannot look at it.
#[test]
fn c2_a_sub_pixel_region() {
    let input = upright_with("", "", "", vec![]);
    run(
        "c2-subpixel",
        &input,
        vec![partial([150.0, 540.0, 150.3, 540.3])],
        &[],
    );
    run(
        "c2-thin",
        &input,
        vec![partial([150.0, 540.0, 190.0, 540.3])],
        &[],
    );
}

/// A picture that runs off the right edge of the page (x 500..700 on a page 612 wide), a mark that
/// runs off with it; and a picture beyond the crop box (crop x 0..400) under a mark that runs past
/// it. The region is held to the page; the samples under the mark beyond it stay.
#[test]
fn c3_marks_that_run_off_the_page_over_a_picture() {
    let data = placed_rgb(40, 20);
    let off = pdf(
        "q 200 0 0 100 500 300 cm /Im1 Do Q",
        "/XObject << /Im1 10 0 R >>",
        vec![(10, image(40, 20, &rgb(40, 20), &data))],
        "",
        "",
    );
    let mark = [560.0, 320.0, 680.0, 380.0];
    if let Run::Saved(p, out) = run("c3-off-media", &off, vec![partial(mark)], &[sha(&data)]) {
        println!(
            "PROBE   c3-off-media: regions {:?}; output {} bytes",
            p.spec.regions.iter().map(|r| r.rect).collect::<Vec<_>>(),
            out.len()
        );
    }
    let cropped = pdf(
        "q 200 0 0 100 300 300 cm /Im1 Do Q",
        "/XObject << /Im1 10 0 R >>",
        vec![(10, image(40, 20, &rgb(40, 20), &data))],
        "/CropBox [0 0 400 792]",
        "",
    );
    run(
        "c3-off-crop",
        &cropped,
        vec![partial([350.0, 320.0, 480.0, 380.0])],
        &[sha(&data)],
    );
    // A crop box that does not meet the media box: PDFium gives an empty page box, the verifier the
    // media box.
    let apart = pdf(
        "q 200 0 0 100 100 500 cm /Im1 Do Q",
        "/XObject << /Im1 10 0 R >>",
        vec![(10, image(40, 20, &rgb(40, 20), &data))],
        "/CropBox [700 800 900 900]",
        "",
    );
    run("c3-crop-apart", &apart, vec![partial(INSIDE)], &[]);
}

/// A page with no usable media box: PDFium takes 612 x 792 (US Letter); the verifier's own box
/// (`page_box`) has none and leaves the region whole. A picture at y 700..900 and a mark over
/// y 750..850: the engine and the self-check hold the region to y 792, the verifier does not.
#[test]
fn c4_a_page_without_a_usable_media_box() {
    let data = placed_rgb(40, 20);
    for (name, extra) in [
        ("c4-no-media", "/MediaBox null"),
        ("c4-empty-media", "/MediaBox [0 0 0 0]"),
    ] {
        let input = pdf(
            "q 200 0 0 200 100 700 cm /Im1 Do Q",
            "/XObject << /Im1 10 0 R >>",
            vec![(10, image(40, 20, &rgb(40, 20), &data))],
            extra,
            "",
        );
        run(
            name,
            &input,
            vec![partial([150.0, 750.0, 250.0, 850.0])],
            &[],
        );
    }
}

// ---- D. Limits ----------------------------------------------------------------------------------

/// 130 small pictures under one mark (a tiled map): two needles each.
#[test]
fn d1_many_small_pictures_under_one_mark() {
    let mut content = String::new();
    let mut names = String::new();
    let mut objs = Vec::new();
    for i in 0..130u32 {
        let (x, y) = (50 + (i % 13) * 20, 300 + (i / 13) * 20);
        content.push_str(&format!("q 20 0 0 20 {x} {y} cm /T{i} Do Q\n"));
        names.push_str(&format!("/T{i} {} 0 R ", 10 + i));
        let data: Vec<u8> = (0..4 * 4 * 3)
            .map(|k| ((k as u32 * 13 + i * 7) % 251) as u8)
            .collect();
        objs.push((10 + i, image(4, 4, &rgb(4, 4), &data)));
    }
    let input = pdf(&content, &format!("/XObject << {names}>>"), objs, "", "");
    run(
        "d1-130-tiles",
        &input,
        vec![partial([55.0, 305.0, 305.0, 495.0])],
        &[],
    );
}
