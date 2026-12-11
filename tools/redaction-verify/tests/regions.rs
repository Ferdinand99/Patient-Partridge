//! Redacted regions. A region passes when the page, rendered by Poppler, is the fill colour inside
//! it (less an edge of two pixels), and the images under it, with their masks, are one value. Each
//! case is a small file; the tests say which of the two checks sees it, because each must see what
//! the other cannot: the render sees masks, patterns and vector shapes, and the image check sees
//! pixels that something else was painted over.

mod common;

use common::hard_cases::*;
use common::jpeg::*;
use common::*;

const IMAGE_MESSAGE: &str = "inside a redaction region is not blank";
const RENDER_MESSAGE: &str = "rendered pixels inside a redaction region";
const PAINTED_MESSAGE: &str = "x-ray render: ";
/// What the report says of text that pdftotext reads inside a region.
const TEXT_MESSAGE: &str = "text inside a redaction region";
/// What the report says of the text or the shape of an annotation that has no appearance stream.
const BARE_MESSAGE: &str = "painted geometry inside a redaction region";

/// 8 x 8 RGB samples that differ from each other everywhere.
fn original() -> Vec<u8> {
    let mut px = Vec::new();
    for y in 0..8u32 {
        for x in 0..8u32 {
            px.extend([
                ((x * 31 + y * 7) % 256) as u8,
                ((y * 29 + 50) % 256) as u8,
                ((x * y * 13) % 256) as u8,
            ]);
        }
    }
    px
}

/// The samples with these rows and columns set to black.
fn blanked(px: &[u8], rows: std::ops::Range<usize>, cols: std::ops::Range<usize>) -> Vec<u8> {
    let mut px = px.to_vec();
    for y in rows {
        for x in cols.clone() {
            px[(y * 8 + x) * 3..][..3].copy_from_slice(&[0, 0, 0]);
        }
    }
    px
}

fn rgb8(px: &[u8]) -> Bytes {
    Fx::image(8, 8, 3, px)
}

/// The image (object 16) drawn over 100 x 100 points at (72, 400): the lower left quarter of the
/// region below is rows 4 to 7 and columns 0 to 3.
const DRAW: &[u8] = b"q 100 0 0 100 72 400 cm /Im1 Do Q\n";
/// The region of the lower left quarter, with the black that the tests blank images with.
const REGION: &str = r##"{"regions":[{"page":1,"rect":[72,400,122,450],"fill":"#000000"}]}"##;
/// The same region with no fill named: an image under it cannot be compared with a colour.
const REGION_NO_FILL: &str = r#"{"regions":[{"page":1,"rect":[72,400,122,450]}]}"#;

/// A page with this content, media box and turn, an image resource, and these objects.
fn page(content: &[u8], media: &str, rotate: i32, extra: &[(u32, Bytes)]) -> Bytes {
    let mut fx = Fx::new(&[BENIGN, content].concat());
    // The resources name only the objects that the case has: a resource that names nothing is
    // outside the canonical profile.
    let has = |n: u32| extra.iter().any(|(m, _)| *m == n);
    let mut xobjects = String::new();
    for (name, n) in [("Im1", 16), ("Im2", 17)] {
        if has(n) {
            xobjects.push_str(&format!(" /{name} {n} 0 R"));
        }
    }
    let mut res = String::from("/Font << /F1 5 0 R /F2 6 0 R >>");
    if !xobjects.is_empty() {
        res.push_str(&format!(" /XObject <<{xobjects} >>"));
    }
    if has(19) {
        res.push_str(" /Pattern << /P1 19 0 R >>");
    }
    fx.extra.insert(
        3,
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox {media} /Rotate {rotate} /Contents 4 0 R \
             /Resources << {res} >> >>"
        )
        .into_bytes(),
    );
    for (n, b) in extra {
        fx.extra.insert(*n, b.clone());
    }
    fx.build()
}

fn plain_page(content: &[u8], extra: &[(u32, Bytes)]) -> Bytes {
    page(content, "[0 0 612 792]", 0, extra)
}

fn image_page(px: &[u8]) -> Bytes {
    plain_page(DRAW, &[(16, rgb8(px))])
}

fn region(rect: [f64; 4], fill: Option<&str>) -> String {
    let fill = fill.map_or(String::new(), |f| format!(r#","fill":{f}"#));
    format!(
        r#"{{"regions":[{{"page":1,"rect":[{},{},{},{}]{fill}}}]}}"#,
        rect[0], rect[1], rect[2], rect[3]
    )
}

#[derive(Debug)]
enum Expect {
    Clean,
    /// A leak, with the messages that must be in the report and those that must not.
    Leak(&'static [&'static str], &'static [&'static str]),
}
use Expect::*;

#[track_caller]
fn check(name: &str, bytes: &[u8], spec: &str, expect: Expect) {
    let r = cli(bytes, Some(spec), &[], &[]);
    match expect {
        Clean => {
            assert_eq!(r.code, 0, "{name}: not clean\n{}", r.out);
            assert!(r.out.contains("clean"), "{name}\n{}", r.out);
        }
        Leak(with, without) => {
            assert_eq!(r.code, 1, "{name}: not a leak\n{}", r.out);
            assert_eq!(r.layers().len(), 1, "{name}\n{}", r.out);
            assert!(r.layers().contains("images"), "{name}\n{}", r.out);
            for m in with {
                assert!(r.out.contains(m), "{name}: no \"{m}\"\n{}", r.out);
            }
            for m in without {
                assert!(!r.out.contains(m), "{name}: \"{m}\" is there\n{}", r.out);
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Images, as before.

#[test]
fn an_image_that_is_not_redacted_is_a_leak() {
    let orig = original();
    check(
        "unredacted",
        &image_page(&orig),
        REGION,
        Leak(&[IMAGE_MESSAGE, RENDER_MESSAGE], &[]),
    );
    check(
        "wrong rows blanked",
        &image_page(&blanked(&orig, 0..4, 0..4)),
        REGION,
        Leak(&[IMAGE_MESSAGE, RENDER_MESSAGE], &[]),
    );
    check(
        "redacted",
        &image_page(&blanked(&orig, 4..8, 0..4)),
        REGION,
        Clean,
    );
    // Samples under a region are compared with the fill colour of the region: with none named,
    // a blanked image cannot be told from one of another colour.
    let r = cli(
        &image_page(&blanked(&orig, 4..8, 0..4)),
        Some(REGION_NO_FILL),
        &[],
        &[],
    );
    assert_eq!(r.code, 2, "redacted, no fill named\n{}", r.out);
    assert!(
        r.problems()
            .iter()
            .any(|p| p.contains("names no fill colour")),
        "{}",
        r.out
    );
    // With the colour the redaction was painted with.
    check(
        "redacted, fill named",
        &image_page(&blanked(&orig, 4..8, 0..4)),
        &region([72.0, 400.0, 122.0, 450.0], Some("[0,0,0]")),
        Clean,
    );
    check(
        "redacted black, fill named white",
        &image_page(&blanked(&orig, 4..8, 0..4)),
        &region([72.0, 400.0, 122.0, 450.0], Some(r##""#FFFFFF""##)),
        Leak(
            &[
                RENDER_MESSAGE,
                "not the fill colour",
                "do not have the fill colour",
            ],
            &[],
        ),
    );
}

#[test]
fn the_page_geometry_is_followed() {
    let orig = original();
    let ok = blanked(&orig, 4..8, 0..4);
    for rotate in [0, 90, 180, 270] {
        let build = |px: &[u8]| page(DRAW, "[0 0 612 792]", rotate, &[(16, rgb8(px))]);
        check(
            &format!("turned {rotate}, unredacted"),
            &build(&orig),
            REGION,
            Leak(&[IMAGE_MESSAGE, RENDER_MESSAGE], &[]),
        );
        check(
            &format!("turned {rotate}, redacted"),
            &build(&ok),
            REGION,
            Clean,
        );
    }
    // A media box that does not start at the origin: user space is not the render.
    let mb = "[100 100 712 892]";
    let draw = b"q 100 0 0 100 172 500 cm /Im1 Do Q\n";
    let spec = region([172.0, 500.0, 222.0, 550.0], Some("[0,0,0]"));
    check(
        "media box, unredacted",
        &page(draw, mb, 0, &[(16, rgb8(&orig))]),
        &spec,
        Leak(&[IMAGE_MESSAGE, RENDER_MESSAGE], &[]),
    );
    check(
        "media box, redacted",
        &page(draw, mb, 0, &[(16, rgb8(&ok))]),
        &spec,
        Clean,
    );
    // The region in the coordinates of a page that starts at the origin is another place, where
    // nothing was painted: with the fill named, that is seen.
    check(
        "media box, region in the wrong coordinates",
        &page(draw, mb, 0, &[(16, rgb8(&orig))]),
        &region([72.0, 400.0, 122.0, 450.0], Some("[0,0,0]")),
        Leak(&["not the fill colour"], &[]),
    );
    // Upside down: the rows that the region covers are the first ones.
    let flip = b"q 100 0 0 -100 72 500 cm /Im1 Do Q\n";
    check(
        "flipped, the rows of an upright image blanked",
        &plain_page(flip, &[(16, rgb8(&ok))]),
        REGION,
        Leak(&[IMAGE_MESSAGE, RENDER_MESSAGE], &[]),
    );
    check(
        "flipped, the rows of a flipped image blanked",
        &plain_page(flip, &[(16, rgb8(&blanked(&orig, 0..4, 0..4)))]),
        REGION,
        Clean,
    );
    // One image drawn twice, once under the region; and a blanked copy under it.
    let twice = b"q 100 0 0 100 300 400 cm /Im1 Do Q\nq 100 0 0 100 72 400 cm /Im1 Do Q\n";
    check(
        "drawn twice",
        &plain_page(twice, &[(16, rgb8(&orig))]),
        REGION,
        Leak(&[IMAGE_MESSAGE, RENDER_MESSAGE], &[]),
    );
    let copy = b"q 100 0 0 100 300 400 cm /Im1 Do Q\nq 100 0 0 100 72 400 cm /Im2 Do Q\n";
    check(
        "one copy blanked under the region",
        &plain_page(copy, &[(16, rgb8(&orig)), (17, rgb8(&ok))]),
        REGION,
        Clean,
    );
}

/// A region that runs off the page is held to its part on the page (the crop box within the media
/// box, as a reader shows it): a page-sized image blanked there is like a page background.
#[test]
fn a_region_that_runs_off_the_page_is_held_to_its_part_on_the_page() {
    let orig = original();
    // 8 x 8 samples over 612 x 792 points: the part [0, 400, 30, 450] of the region is in row 3
    // (y 396 to 495) and column 0 (x 0 to 76.5).
    let full = b"q 612 0 0 792 0 0 cm /Im1 Do Q\n";
    let spec = region([-20.0, 400.0, 30.0, 450.0], Some("[0,0,0]"));
    check(
        "off the page, blanked on it",
        &plain_page(full, &[(16, rgb8(&blanked(&orig, 3..4, 0..1)))]),
        &spec,
        Clean,
    );
    check(
        "off the page, not blanked",
        &plain_page(full, &[(16, rgb8(&orig))]),
        &spec,
        Leak(&[IMAGE_MESSAGE], &[]),
    );
    // A crop box: the part of the region outside it is not shown either.
    let cropped = page(
        full,
        "[0 0 612 792] /CropBox [10 0 612 792]",
        0,
        &[(16, rgb8(&blanked(&orig, 3..4, 0..1)))],
    );
    check(
        "off the crop box, blanked on it",
        &cropped,
        &region([-20.0, 400.0, 30.0, 450.0], Some("[0,0,0]")),
        Clean,
    );
}

#[test]
fn a_region_on_a_page_whose_box_readers_show_their_own_way_is_could_not_check() {
    let orig = original();
    let full = b"q 612 0 0 792 0 0 cm /Im1 Do Q\n";
    let spec = region([100.0, 400.0, 200.0, 450.0], Some("[0,0,0]"));
    // A crop box apart from the media box, an empty media box: PDFium shows such a page in a size
    // of its own (an empty box, US Letter), so the region has no one place; the redaction refuses
    // such a page, and the self-check cannot check it either.
    for (what, media) in [
        (
            "a crop box apart",
            "[0 0 612 792] /CropBox [700 800 900 900]",
        ),
        (
            "a crop box on an edge",
            "[0 0 612 792] /CropBox [612 0 700 792]",
        ),
        ("an empty media box", "[0 0 0 0]"),
    ] {
        let bytes = page(full, media, 0, &[(16, rgb8(&blanked(&orig, 3..5, 1..3)))]);
        let r = cli(&bytes, Some(&spec), &[], &[]);
        assert_eq!(r.code, 2, "{what}\n{}", r.out);
        assert!(
            r.problems()
                .iter()
                .any(|p| p.contains("no media box of four numbers with an area")),
            "{what}\n{}",
            r.out
        );
    }
}

// ---------------------------------------------------------------------------------------------
// Masks.

/// A gray 8 x 8 mask with a shape in it.
fn shape() -> Vec<u8> {
    (0..64u32).map(|i| ((i * 37 + 11) % 256) as u8).collect()
}

fn gray8(samples: &[u8]) -> Bytes {
    Fx::image(8, 8, 1, samples)
}

/// An 8 x 8 image of black samples with a soft mask (object 18).
fn soft_masked_image() -> Bytes {
    stream_obj(
        "/Type /XObject /Subtype /Image /Width 8 /Height 8 /ColorSpace /DeviceRGB \
         /BitsPerComponent 8 /SMask 18 0 R",
        &[0u8; 8 * 8 * 3],
        true,
    )
}

fn with_soft_mask(mask: &[u8]) -> Bytes {
    plain_page(DRAW, &[(16, soft_masked_image()), (18, gray8(mask))])
}

#[test]
fn a_shape_that_is_only_in_the_soft_mask_is_a_leak() {
    // The colour samples are one colour; the whole picture is in the mask.
    check(
        "shape in the soft mask",
        &with_soft_mask(&shape()),
        REGION,
        Leak(&["its soft mask", RENDER_MESSAGE], &[]),
    );
    // The engine blanked the colour samples and kept the mask: this is that file.
    let mut mask_bottom_kept = vec![255u8; 64];
    for (i, m) in mask_bottom_kept.iter_mut().enumerate().skip(32) {
        *m = shape()[i];
    }
    check(
        "mask kept under the region",
        &with_soft_mask(&mask_bottom_kept),
        REGION,
        Leak(&["its soft mask"], &[]),
    );
    // A mask that is one value is nothing to see, whatever the value. (A clear mask shows the
    // page through the image, so the render is not the black fill: that is the render's leak.)
    check(
        "clear mask",
        &with_soft_mask(&[0u8; 64]),
        REGION,
        Leak(&[RENDER_MESSAGE], &[IMAGE_MESSAGE, "its soft mask"]),
    );
    check("opaque mask", &with_soft_mask(&[255u8; 64]), REGION, Clean);
}

#[test]
fn the_soft_mask_alone_is_seen_when_the_render_is_not_there() {
    // Only the image check has a mask message; with the image drawn and covered by a fill painted
    // over it, the render is clean and the mask still shows.
    let covered = [DRAW, b"0 g 72 400 50 50 re f\n"].concat();
    let bytes = plain_page(
        &covered,
        &[(16, soft_masked_image()), (18, gray8(&shape()))],
    );
    check(
        "covered by a fill",
        &bytes,
        REGION,
        Leak(&["its soft mask"], &[RENDER_MESSAGE]),
    );
}

#[test]
fn a_stencil_mask_is_checked_too() {
    let black = vec![0u8; 8 * 8 * 3];
    let image = |mask: &[u8]| {
        let img = stream_obj(
            "/Type /XObject /Subtype /Image /Width 8 /Height 8 /ColorSpace /DeviceRGB \
             /BitsPerComponent 8 /Mask 18 0 R",
            &black,
            true,
        );
        let stencil = stream_obj(
            "/Type /XObject /Subtype /Image /Width 8 /Height 8 /ImageMask true \
             /BitsPerComponent 1",
            mask,
            true,
        );
        let covered = [DRAW, b"0 g 72 400 50 50 re f\n"].concat();
        plain_page(&covered, &[(16, img), (18, stencil)])
    };
    // One byte is one row of eight samples.
    check(
        "stencil with a shape",
        &image(&[0xAA, 0x55, 0xF0, 0x0F, 0xAA, 0x55, 0xF0, 0x0F]),
        REGION,
        Leak(&["its mask"], &[RENDER_MESSAGE]),
    );
    check("stencil of one value", &image(&[0xFF; 8]), REGION, Clean);
}

// ---------------------------------------------------------------------------------------------
// What the render sees and the images do not.

#[test]
fn an_image_drawn_through_a_pattern_is_seen_by_the_render() {
    let pattern = stream_obj(
        "/Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 100 100] \
         /XStep 100 /YStep 100 /Resources << /XObject << /Im1 16 0 R >> >> \
         /Matrix [1 0 0 1 72 400]",
        b"q 100 0 0 100 0 0 cm /Im1 Do Q",
        true,
    );
    let orig = original();
    let paint = b"/Pattern cs /P1 scn 72 400 100 100 re f\n";
    check(
        "pattern",
        &plain_page(paint, &[(16, rgb8(&orig)), (19, pattern.clone())]),
        REGION,
        Leak(&[RENDER_MESSAGE], &[IMAGE_MESSAGE]),
    );
    // Painted over, the pixels are gone from the page and the image is still in the file: the
    // image check cannot place it, so it says so. The path that the pattern fills is painted
    // geometry under the region, which is a leak of its own.
    let covered = [
        paint.as_slice(),
        b"0 g 72 400 50 50 re f
",
    ]
    .concat();
    let r = cli(
        &plain_page(&covered, &[(16, rgb8(&orig)), (19, pattern)]),
        Some(REGION),
        &[],
        &[],
    );
    assert_eq!(r.code, 1, "{}", r.out);
    assert!(r.out.contains(PAINTED_MESSAGE), "{}", r.out);
    assert!(
        r.problems()
            .iter()
            .any(|p| p.contains("tiling pattern /P1")),
        "{}",
        r.out
    );
}

#[test]
fn a_soft_mask_group_with_an_image_is_followed() {
    let group = stream_obj(
        "/Type /XObject /Subtype /Form /BBox [0 0 612 792] /Group << /S /Transparency >> \
         /Resources << /XObject << /Im1 16 0 R >> >>",
        DRAW,
        true,
    );
    let orig = original();
    // The graphics state names the group, and the page resources need the state.
    let mut fx = Fx::new(&[BENIGN, b"/GS1 gs 0 g 72 400 100 100 re f\n".as_slice()].concat());
    fx.resources_extra
        .push_str(" /ExtGState << /GS1 21 0 R >> /XObject << /Im1 16 0 R >>");
    fx.extra.insert(16, rgb8(&orig));
    fx.extra.insert(20, group);
    fx.extra.insert(
        21,
        b"<< /Type /ExtGState /SMask << /Type /Mask /S /Luminosity /G 20 0 R >> >>".to_vec(),
    );
    check(
        "image in a soft mask group",
        &fx.build(),
        REGION,
        Leak(&[IMAGE_MESSAGE], &[]),
    );
}

#[test]
fn vector_shapes_are_seen_by_the_render() {
    let sig = b"0 0 1 rg 75 405 m 90 440 l 100 410 l 115 445 l 118 405 l f\n";
    check(
        "a signature drawn as a path",
        &plain_page(sig, &[]),
        REGION,
        Leak(&[RENDER_MESSAGE], &[IMAGE_MESSAGE]),
    );
    // Painted over by the fill: the render shows only the fill, and the path is still in the file.
    let covered = [
        sig.as_slice(),
        b"0 g 72 400 50 50 re f
",
    ]
    .concat();
    let black = region([72.0, 400.0, 122.0, 450.0], Some("[0,0,0]"));
    check(
        "covered by a fill",
        &plain_page(&covered, &[]),
        &black,
        Leak(&[PAINTED_MESSAGE], &[RENDER_MESSAGE]),
    );
    check(
        "covered, no fill named",
        &plain_page(&covered, &[]),
        REGION,
        Leak(&[PAINTED_MESSAGE], &[RENDER_MESSAGE]),
    );
    // The box alone is what a redaction paints.
    let boxed = plain_page(
        b"0 g 72 400 50 50 re f
",
        &[],
    );
    check("the box alone", &boxed, &black, Clean);
    check("the box alone, no fill named", &boxed, REGION, Clean);
    let red = region([72.0, 400.0, 122.0, 450.0], Some("[255,0,0]"));
    check(
        "covered by black, red named",
        &plain_page(&covered, &[]),
        &red,
        Leak(
            &[RENDER_MESSAGE, "not the fill colour", PAINTED_MESSAGE],
            &[],
        ),
    );
    check(
        "the box alone, black, red named",
        &boxed,
        &red,
        Leak(&[RENDER_MESSAGE], &[PAINTED_MESSAGE]),
    );
    // Text turned into outlines is a shape like any other.
    check(
        "nothing painted, a fill named",
        &plain_page(b"", &[]),
        &black,
        Leak(&["not the fill colour"], &[]),
    );
    check(
        "nothing painted",
        &plain_page(b"", &[]),
        REGION_NO_FILL,
        Clean,
    );
}

#[test]
fn only_the_edge_of_a_fill_is_forgiven() {
    let fill = b"0 g 72 400 100 100 re f\n";
    let page = plain_page(fill, &[]);
    let spec = |grow: f64| {
        region(
            [72.0 - grow, 400.0 - grow, 172.0 + grow, 500.0 + grow],
            Some("[0,0,0]"),
        )
    };
    check("the region is the fill", &page, &spec(0.0), Clean);
    check("half a point more", &page, &spec(0.5), Clean);
    check(
        "five points more",
        &page,
        &spec(5.0),
        Leak(&["not the fill colour"], &[]),
    );
    // The same on a page that is turned, where a mistake in the mapping moves the fill.
    for rotate in [90, 180, 270] {
        let turned = page_with_rotate(fill, rotate);
        check(&format!("turned {rotate}"), &turned, &spec(0.0), Clean);
        let elsewhere = region([300.0, 600.0, 400.0, 700.0], Some("[0,0,0]"));
        check(
            &format!("turned {rotate}, another place"),
            &turned,
            &elsewhere,
            Leak(&["not the fill colour"], &[]),
        );
    }
}

fn page_with_rotate(content: &[u8], rotate: i32) -> Bytes {
    page(content, "[0 0 612 792]", rotate, &[])
}

// ---------------------------------------------------------------------------------------------
// A region that is too small to check.

#[test]
fn a_region_with_no_pixel_left_to_check_is_could_not_check() {
    let page = image_page(&original());
    for rect in [
        [72.0, 400.0, 74.0, 402.0],
        [72.0, 400.0, 150.0, 401.0],
        [72.0, 400.0, 72.0, 450.0],
    ] {
        let r = cli(&page, Some(&region(rect, None)), &[], &[]);
        assert_eq!(r.code, 2, "{rect:?}\n{}", r.out);
        assert!(
            r.problems().iter().any(|p| p.contains("is smaller than")),
            "{rect:?}\n{}",
            r.out
        );
        assert!(!r.out.contains("clean"), "{}", r.out);
    }
    // A region outside the page.
    let r = cli(
        &page,
        Some(&region([700.0, 900.0, 800.0, 950.0], None)),
        &[],
        &[],
    );
    assert_eq!(r.code, 2, "{}", r.out);
    // A region of one image sample, or less than one, is one value whether or not the image was
    // redacted: without the fill colour that is "could not check". With it, the render tells.
    // (A region off the grid of the samples that holds one whole sample shows several colours in
    // the render: that is a leak with or without the fill.)
    check(
        "one whole sample off the grid",
        &page,
        &region([78.0, 406.0, 103.0, 431.0], None),
        Leak(&[RENDER_MESSAGE, "of one colour"], &[]),
    );
    for rect in [[72.0, 400.0, 84.5, 412.5], [75.0, 403.0, 80.0, 408.0]] {
        let r = cli(&page, Some(&region(rect, None)), &[], &[]);
        assert_eq!(r.code, 2, "{rect:?}\n{}", r.out);
        assert!(
            r.problems()
                .iter()
                .any(|p| p.contains("names no fill colour")),
            "{rect:?}\n{}",
            r.out
        );
        check(
            &format!("{rect:?}, fill named"),
            &page,
            &region(rect, Some("[0,0,0]")),
            Leak(&[RENDER_MESSAGE], &[]),
        );
    }
    // The same small region over a sample that was blanked is clean when the fill is named.
    let blank = image_page(&blanked(&original(), 7..8, 0..1));
    check(
        "one sample, blanked",
        &blank,
        &region([72.0, 400.0, 84.5, 412.5], Some("[0,0,0]")),
        Clean,
    );
}

// ---------------------------------------------------------------------------------------------
// JPEG.

fn jpeg48(hex: &str) -> Bytes {
    stream_obj(
        "/Type /XObject /Subtype /Image /Width 48 /Height 48 /ColorSpace /DeviceRGB \
         /BitsPerComponent 8 /Filter /DCTDecode",
        &unhex(hex),
        false,
    )
}

fn jpeg_page(hex: &str) -> Bytes {
    plain_page(b"q 48 0 0 48 72 400 cm /Im1 Do Q\n", &[(16, jpeg48(hex))])
}

/// The samples 5 to 36 of the picture, in points.
const JPEG_REGION: [f64; 4] = [77.0, 411.0, 109.0, 443.0];

/// The samples 8 to 31 of the picture, in points: three whole blocks of 8 x 8 samples across and
/// down, inside the black square of the redacted pictures.
const JPEG_BLOCKS: [f64; 4] = [80.0, 416.0, 104.0, 440.0];

/// The message of an image under a region whose samples are not all compared.
const NOT_COVERED: &str = "could not be compared one by one";

#[track_caller]
fn could_not_check(name: &str, bytes: &[u8], spec: &str, msg: &str) {
    let r = cli(bytes, Some(spec), &[], &[]);
    assert_eq!(r.code, 2, "{name}: not could-not-check\n{}", r.out);
    assert!(!r.out.contains("LEAK"), "{name}\n{}", r.out);
    assert!(
        r.problems().iter().any(|p| p.contains(msg)),
        "{name}: no problem with \"{msg}\"\n{}",
        r.out
    );
}

#[test]
fn a_jpeg_that_was_redacted_and_encoded_again_passes_where_whole_blocks_are_under_the_region() {
    // The x-ray copy draws no image, so every sample under the region must be compared. The
    // samples of a block that the edge of the region cuts have the ringing of the codec and cannot
    // be: such a region is "could not check", whatever the picture.
    let spec = region(JPEG_REGION, None);
    for (name, hex) in [
        ("quality 75, 4:2:0", Q75_420_REDACTED_HEX),
        ("quality 90, 4:2:0", Q90_420_REDACTED_HEX),
        ("quality 75, 4:4:4", Q75_444_REDACTED_HEX),
    ] {
        could_not_check(name, &jpeg_page(hex), &spec, NOT_COVERED);
    }
    // A region of whole blocks (8 x 8, the colour not subsampled) is covered sample by sample.
    // Without the fill colour the samples cannot be compared with it.
    could_not_check(
        "quality 75, 4:4:4, whole blocks, no fill named",
        &jpeg_page(Q75_444_REDACTED_HEX),
        &region(JPEG_BLOCKS, None),
        "names no fill colour",
    );
    // With the colour that was painted, and with the tolerance of a coarse table.
    check(
        "fill named",
        &jpeg_page(Q75_444_REDACTED_HEX),
        &region(JPEG_BLOCKS, Some("[0,0,0]")),
        Clean,
    );
    // Blocks of 16 x 16 whose colour spreads two samples into the next: a region of one block is
    // not covered.
    could_not_check(
        "quality 75, 4:2:0, one block",
        &jpeg_page(Q75_420_REDACTED_HEX),
        &region([88.0, 408.0, 104.0, 424.0], None),
        NOT_COVERED,
    );
}

#[test]
fn a_jpeg_that_was_not_redacted_or_redacted_in_the_wrong_rows_fails() {
    let spec = region(JPEG_REGION, None);
    for (name, hex) in [
        ("quality 75, original", Q75_420_ORIGINAL_HEX),
        ("quality 90, original", Q90_420_ORIGINAL_HEX),
        ("quality 75, wrong rows", Q75_420_WRONG_ROWS_HEX),
        ("quality 90, wrong rows", Q90_420_WRONG_ROWS_HEX),
    ] {
        check(
            name,
            &jpeg_page(hex),
            &spec,
            Leak(&[IMAGE_MESSAGE, RENDER_MESSAGE], &[]),
        );
    }
}

#[test]
fn a_jpeg_is_compared_with_the_fill_that_the_region_names() {
    // The picture was blanked to black; the region says it was filled with white.
    check(
        "black, white named",
        &jpeg_page(Q75_420_REDACTED_HEX),
        &region(JPEG_REGION, Some("[255,255,255]")),
        Leak(&[IMAGE_MESSAGE, RENDER_MESSAGE], &[]),
    );
    // A gray fill that is close to the black of the picture, within what the table allows, is not
    // a leak; one that is far from it is.
    check(
        "black, a dark gray named",
        &jpeg_page(Q75_444_REDACTED_HEX),
        &region(JPEG_BLOCKS, Some("[2,2,2]")),
        Clean,
    );
    check(
        "black, a mid gray named",
        &jpeg_page(Q75_444_REDACTED_HEX),
        &region(JPEG_BLOCKS, Some("[128,128,128]")),
        Leak(&[IMAGE_MESSAGE, RENDER_MESSAGE], &[]),
    );
}

#[test]
fn a_jpeg_region_with_no_whole_block_is_could_not_check() {
    // Ten samples across: no block of 16 lies inside it.
    let spec = region([77.0, 411.0, 87.0, 421.0], None);
    let r = cli(&jpeg_page(Q75_420_REDACTED_HEX), Some(&spec), &[], &[]);
    assert_eq!(r.code, 2, "{}", r.out);
    assert!(
        r.problems().iter().any(|p| p.contains("straddle")),
        "{}",
        r.out
    );
}

#[test]
fn the_soft_mask_of_a_jpeg_is_checked() {
    let image = |mask: &[u8]| {
        let jpeg = stream_obj(
            "/Type /XObject /Subtype /Image /Width 48 /Height 48 /ColorSpace /DeviceRGB \
             /BitsPerComponent 8 /Filter /DCTDecode /SMask 18 0 R",
            &unhex(Q75_444_REDACTED_HEX),
            false,
        );
        let mask = stream_obj(
            "/Type /XObject /Subtype /Image /Width 48 /Height 48 /ColorSpace /DeviceGray \
             /BitsPerComponent 8",
            mask,
            true,
        );
        plain_page(
            b"q 48 0 0 48 72 400 cm /Im1 Do Q\n",
            &[(16, jpeg), (18, mask)],
        )
    };
    let varied: Vec<u8> = (0..48 * 48u32)
        .map(|i| ((i * 7 + i / 48 * 13) % 256) as u8)
        .collect();
    check(
        "soft mask kept",
        &image(&varied),
        &region(JPEG_BLOCKS, None),
        Leak(&["its soft mask"], &[]),
    );
    check(
        "soft mask of one value",
        &image(&[255u8; 48 * 48]),
        &region(JPEG_BLOCKS, Some("[0,0,0]")),
        Clean,
    );
}

#[test]
fn an_image_drawn_by_the_glyphs_of_a_type3_font_is_placed() {
    let names = vec!["a".to_owned()];
    let page = |at: &str| {
        let mut fx = Fx::new(
            &[
                BENIGN,
                format!("BT /F2 12 Tf {at} Td (A) Tj ET\n").as_bytes(),
            ]
            .concat(),
        );
        fx.extra.insert(6, fonts::type3_font(65, &names, 20, None));
        fx.extra.insert(
            20,
            stream_obj(
                "",
                b"1000 0 d0 q 500 0 0 500 0 0 cm BI /W 2 /H 2 /BPC 8 /CS /G ID abcd EI Q",
                false,
            ),
        );
        fx.build()
    };
    // The glyph procedure is walked, so its image lies where the glyph is shown: a picture that
    // is not blank under the region is a leak, and one elsewhere is nobody's business.
    check(
        "an image of a glyph under the region",
        &page("80 410"),
        REGION,
        Leak(&[IMAGE_MESSAGE], &[]),
    );
    check(
        "an image of a glyph elsewhere",
        &page("300 100"),
        REGION_NO_FILL,
        Clean,
    );
}

// ---------------------------------------------------------------------------------------------
// Painted geometry: paths, shadings and glyphs under a region are in the file whatever hides them.

const SIG: &[u8] = b"0 0 1 rg 75 405 m 90 440 l 100 410 l 115 445 l 118 405 l f\n";
const BOX: &[u8] = b"0 0 0 rg 72 400 50 50 re f\n";

fn black_region() -> String {
    region([72.0, 400.0, 122.0, 450.0], Some("[0,0,0]"))
}

fn white_region() -> String {
    region([72.0, 400.0, 122.0, 450.0], Some("[255,255,255]"))
}

/// A page with the benign text, this content, and these entries in its resources.
fn drawn(content: &[u8], resources: &str) -> Bytes {
    let mut fx = Fx::new(&[BENIGN, content].concat());
    fx.resources_extra.push_str(resources);
    fx.build()
}

#[test]
fn a_signature_under_the_box_is_a_leak() {
    let under = [SIG, BOX].concat();
    check(
        "under a black box, fill named",
        &plain_page(&under, &[]),
        &black_region(),
        Leak(&[PAINTED_MESSAGE], &[RENDER_MESSAGE]),
    );
    check(
        "under a black box, no fill named",
        &plain_page(&under, &[]),
        REGION,
        Leak(&[PAINTED_MESSAGE], &[RENDER_MESSAGE]),
    );
    // The box alone is what a redaction paints.
    check(
        "the box alone",
        &plain_page(BOX, &[]),
        &black_region(),
        Clean,
    );
    // One colour over the whole region carries nothing: a box that is the page is no leak.
    check(
        "a box that is the page",
        &plain_page(b"0 g 0 0 612 792 re f\n", &[]),
        &black_region(),
        Clean,
    );
    // A box that does not cover the whole region is geometry like any other.
    check(
        "a box that covers half the region",
        &plain_page(b"0 g 72 400 25 50 re f\n", &[]),
        &black_region(),
        Leak(&[PAINTED_MESSAGE], &[]),
    );
    // A box in the wrong colour paints nothing that tells; the render sees that it is not the
    // colour that the region names.
    check(
        "a white box, black named",
        &plain_page(b"1 g 72 400 50 50 re f\n", &[]),
        &black_region(),
        Leak(&[RENDER_MESSAGE], &[PAINTED_MESSAGE]),
    );
    // A stroke round the region is painted there too.
    check(
        "the box and its outline",
        &plain_page(b"0 g 72 400 50 50 re B\n", &[]),
        &black_region(),
        Leak(&[PAINTED_MESSAGE], &[]),
    );
}

#[test]
fn geometry_that_nothing_shows_is_still_there() {
    let alpha = " /ExtGState << /GS0 << /ca 0 /CA 0 >> >>";
    check(
        "alpha 0",
        &drawn(&[b"/GS0 gs ", SIG].concat(), alpha),
        &white_region(),
        Leak(&[PAINTED_MESSAGE], &[RENDER_MESSAGE]),
    );
    check(
        "clipped away",
        &drawn(&[b"q 300 300 10 10 re W n ", SIG, b"Q\n"].concat(), ""),
        &white_region(),
        Leak(&[PAINTED_MESSAGE], &[RENDER_MESSAGE]),
    );
    check(
        "hidden optional content",
        &Fx::new(BENIGN).hidden(SIG).build(),
        &white_region(),
        Leak(&[PAINTED_MESSAGE], &[RENDER_MESSAGE]),
    );
    let white_sig = String::from_utf8_lossy(SIG).replace("0 0 1 rg", "1 1 1 rg");
    check(
        "white on white",
        &drawn(white_sig.as_bytes(), ""),
        &white_region(),
        Leak(&[PAINTED_MESSAGE], &[RENDER_MESSAGE]),
    );
    // A blend mode that leaves the page as it was.
    check(
        "a blend mode that leaves the white",
        &drawn(
            &[b"/GS0 gs ", SIG].concat(),
            " /ExtGState << /GS0 << /BM /Lighten >> >>",
        ),
        &white_region(),
        Leak(&[PAINTED_MESSAGE], &[]),
    );
}

#[test]
fn geometry_that_is_not_under_the_region_is_not_a_leak() {
    check(
        "a signature elsewhere",
        &plain_page(b"0 0 1 rg 300 300 40 40 re f\n", &[]),
        &white_region(),
        Clean,
    );
    // A thin line above the region does not reach it: the stroke is widened by the line.
    check(
        "a line just above",
        &plain_page(b"0 0 1 RG 2 w 80 455 m 110 455 l S\n", &[]),
        &white_region(),
        Clean,
    );
    check(
        "a wide line that reaches in",
        &plain_page(b"0 0 1 RG 6 w 80 451 m 110 451 l S\n", &[]),
        &white_region(),
        Leak(&[PAINTED_MESSAGE], &[]),
    );
    // A path that is built and not painted paints nothing.
    check(
        "a path that is ended with n",
        &plain_page(b"72 400 50 50 re W n\n", &[]),
        &white_region(),
        Clean,
    );
}

#[test]
fn geometry_in_a_form_follows_the_matrices() {
    let form = stream_obj(
        "/Type /XObject /Subtype /Form /BBox [0 0 50 50]",
        b"0 0 1 rg 3 5 40 40 re f",
        false,
    );
    let page = |at: &str| {
        let draw = format!("q 1 0 0 1 {at} cm /Fm1 Do Q\n");
        let mut fx = Fx::new(&[BENIGN, draw.as_bytes()].concat());
        fx.resources_extra.push_str(" /XObject << /Fm1 10 0 R >>");
        fx.extra.insert(10, form.clone());
        fx.build()
    };
    check(
        "a form drawn on the region",
        &page("72 400"),
        &white_region(),
        Leak(&[PAINTED_MESSAGE], &[]),
    );
    check(
        "a form drawn elsewhere",
        &page("300 100"),
        &white_region(),
        Clean,
    );
}

#[test]
fn a_shading_is_painted_where_its_box_is() {
    let shading = |bbox: &str| {
        format!(
            " /Shading << /Sh1 << /ShadingType 2 /ColorSpace /DeviceRGB /Coords [0 0 100 0] \
             /Function << /FunctionType 2 /Domain [0 1] /C0 [0 0 1] /C1 [1 0 0] /N 1 >> \
             /Extend [true true] {bbox}>> >>"
        )
    };
    check(
        "a shading with a box over the region",
        &drawn(b"/Sh1 sh\n", &shading("/BBox [72 400 122 450] ")),
        &white_region(),
        Leak(&[PAINTED_MESSAGE], &[]),
    );
    check(
        "a shading with a box elsewhere",
        &drawn(b"/Sh1 sh\n", &shading("/BBox [300 300 400 400] ")),
        &white_region(),
        Clean,
    );
    // Without a box the shading paints the whole page.
    check(
        "a shading with no box",
        &drawn(b"/Sh1 sh\n", &shading("")),
        &white_region(),
        Leak(&[PAINTED_MESSAGE], &[]),
    );
    // A shading that is not there: where it paints is not known.
    let r = cli(
        &drawn(b"/Nothing sh\n", ""),
        Some(&white_region()),
        &[],
        &[],
    );
    assert_eq!(r.code, 2, "{}", r.out);
    assert!(
        r.problems().iter().any(|p| p.contains("shading /Nothing")),
        "{}",
        r.out
    );
}

#[test]
fn what_the_glyphs_of_a_type3_font_paint_is_placed_where_they_are_shown() {
    let names = vec!["a".to_owned()];
    let page = |text: &str| {
        let mut fx = Fx::new(&[BENIGN, text.as_bytes()].concat());
        fx.extra.insert(6, fonts::type3_font(65, &names, 20, None));
        fx.extra
            .insert(20, stream_obj("", b"1000 0 d0 0 0 800 800 re f", false));
        fx.build()
    };
    check(
        "shown on the region",
        &page("BT /F2 12 Tf 80 410 Td (A) Tj ET\n"),
        &white_region(),
        Leak(&[PAINTED_MESSAGE], &[]),
    );
    // The position is the one after the moves of the text.
    check(
        "shown on the region after a move",
        &page("BT /F2 12 Tf 14 TL 80 560 Td 0 -150 Td (A) Tj ET\n"),
        &white_region(),
        Leak(&[PAINTED_MESSAGE], &[]),
    );
    check(
        "shown elsewhere",
        &page("BT /F2 12 Tf 300 100 Td (A) Tj ET\n"),
        &white_region(),
        Clean,
    );
    check("never shown", &page(""), &white_region(), Clean);
    // A font that cannot be placed: no widths, no glyph names, a procedure that is not there.
    let font = String::from_utf8_lossy(&fonts::type3_font(65, &names, 20, None)).into_owned();
    let broken = |font: &str, filter: &str| {
        let mut fx = Fx::new(&[BENIGN, b"BT /F2 12 Tf 300 100 Td (A) Tj ET\n".as_slice()].concat());
        fx.extra.insert(6, font.as_bytes().to_vec());
        fx.extra
            .insert(20, stream_obj(filter, b"1000 0 d0 0 0 800 800 re f", false));
        fx.build()
    };
    for (what, bytes, expect) in [
        (
            "no widths",
            broken(&font.replace("/Widths", "/Wdths"), ""),
            "no /Widths",
        ),
        (
            "no glyph names",
            broken(&font.replace("/Differences", "/Diffs"), ""),
            "no /Encoding with /Differences",
        ),
        (
            "a procedure that cannot be read",
            broken(&font, "/Filter /FooDecode"),
            "cannot be read",
        ),
    ] {
        let r = cli(&bytes, Some(&white_region()), &[], &[]);
        assert_eq!(r.code, 2, "{what}\n{}", r.out);
        assert!(
            r.problems().iter().any(|p| p.contains(expect)),
            "{what}\n{}",
            r.out
        );
    }
}

// ---------------------------------------------------------------------------------------------
// Every appearance that a viewer can draw.

const PAINTER: &str = "0 0 1 rg 3 5 40 40 re f";

fn form50(content: &str, resources: &str) -> Bytes {
    stream_obj(
        &format!("/Type /XObject /Subtype /Form /BBox [0 0 50 50] /Resources << {resources} >>"),
        content.as_bytes(),
        false,
    )
}

/// A page with a push button over the region. `ap` is the content of its `/AP` dictionary, `mk`
/// the entries of its `/MK`.
fn button_page(ap: &str, mk: &str, extra: &[(u32, Bytes)]) -> Bytes {
    let mut fx = Fx::new(BENIGN);
    fx.page_extra.push_str(" /Annots [30 0 R]");
    fx.extra.insert(
        30,
        format!(
            "<< /Type /Annot /Subtype /Widget /FT /Btn /Ff 65536 /Rect [72 400 122 450] \
             /P 3 0 R /MK << {mk} >> /AP << {ap} >> /AS /Off >>"
        )
        .into_bytes(),
    );
    for (n, b) in extra {
        fx.extra.insert(*n, b.clone());
    }
    fx.build()
}

#[test]
fn every_state_of_every_appearance_is_walked_for_geometry() {
    let blank = (31, form50("q Q", ""));
    let painter = (32, form50(PAINTER, ""));
    let none = button_page("/N 31 0 R", "", std::slice::from_ref(&blank));
    check("a blank normal appearance", &none, &white_region(), Clean);
    for (name, ap, mk) in [
        ("the down appearance", "/N 31 0 R /D 32 0 R", ""),
        ("the rollover appearance", "/N 31 0 R /R 32 0 R", ""),
        (
            "a state of the normal appearance",
            "/N << /Off 31 0 R /Yes 32 0 R >>",
            "",
        ),
        (
            "a state of the down appearance",
            "/N 31 0 R /D << /Off 31 0 R /Yes 32 0 R >>",
            "",
        ),
        ("the icon of the button", "/N 31 0 R", "/I 32 0 R"),
        ("the rollover icon", "/N 31 0 R", "/RI 32 0 R"),
        ("the alternate icon", "/N 31 0 R", "/IX 32 0 R"),
    ] {
        check(
            name,
            &button_page(ap, mk, &[blank.clone(), painter.clone()]),
            &white_region(),
            Leak(&[PAINTED_MESSAGE], &[]),
        );
    }
}

#[test]
fn the_pixels_of_every_appearance_are_checked() {
    let image_form = |im: u32| {
        form50(
            "q 50 0 0 50 0 0 cm /Im Do Q",
            &format!("/XObject << /Im {im} 0 R >>"),
        )
    };
    let black = rgb8(&[0u8; 8 * 8 * 3]);
    let orig = rgb8(&original());
    let page = |down_image: &Bytes| {
        button_page(
            "/N 31 0 R /D 32 0 R",
            "",
            &[
                (16, down_image.clone()),
                (17, black.clone()),
                (31, image_form(17)),
                (32, image_form(16)),
            ],
        )
    };
    let spec = black_region();
    check(
        "the down appearance keeps the image",
        &page(&orig),
        &spec,
        Leak(&[IMAGE_MESSAGE], &[RENDER_MESSAGE]),
    );
    check("both appearances are blank", &page(&black), &spec, Clean);
}

// ---------------------------------------------------------------------------------------------
// JPEG that is turned, and a tolerance that comes from the tables that the image uses.

/// The matrix of a picture of 48 points turned by one degree about (100, 420).
fn turned() -> (f64, f64) {
    (
        1.0f64.to_radians().cos() * 48.0,
        1.0f64.to_radians().sin() * 48.0,
    )
}

/// A JPEG of 48 x 48 samples drawn 48 points wide, turned by one degree about (100, 420).
fn turned_jpeg_page(hex: &str, content_after: &[u8]) -> Bytes {
    let (c, s) = turned();
    let draw = format!("q {c:.4} {s:.4} {:.4} {c:.4} 100 420 cm /Im1 Do Q\n", -s);
    plain_page(
        &[draw.as_bytes(), content_after].concat(),
        &[(16, jpeg48(hex))],
    )
}

/// The page position of a point of the unit square of the turned image.
fn on_turned_page(u: f64, v: f64) -> (f64, f64) {
    let (c, s) = turned();
    (100.0 + c * u - s * v, 420.0 + s * u + c * v)
}

#[test]
fn a_jpeg_that_is_turned_is_checked_like_one_that_is_not() {
    // A region that covers the whole picture, with the box painted over it.
    let big = region([60.0, 400.0, 200.0, 500.0], Some("[0,0,0]"));
    let boxed = b"0 g 60 400 140 100 re f\n";
    check(
        "turned, not redacted",
        &turned_jpeg_page(Q75_420_ORIGINAL_HEX, boxed),
        &big,
        Leak(&[IMAGE_MESSAGE], &[RENDER_MESSAGE]),
    );
    // Without the colour of the fill, too.
    check(
        "turned, not redacted, no fill named",
        &turned_jpeg_page(Q75_420_ORIGINAL_HEX, boxed),
        &region([60.0, 400.0, 200.0, 500.0], None),
        Leak(&[IMAGE_MESSAGE], &[]),
    );
    // The black square of the redacted picture, turned with it, less a point at each edge.
    let corners = [(5.0, 11.0), (37.0, 11.0), (5.0, 43.0), (37.0, 43.0)]
        .map(|(col, v)| on_turned_page(col / 48.0, v / 48.0));
    let x0 = corners[0].0.max(corners[2].0) + 1.0;
    let x1 = corners[1].0.min(corners[3].0) - 1.0;
    let y0 = corners[0].1.max(corners[1].1) + 1.0;
    let y1 = corners[2].1.min(corners[3].1) - 1.0;
    let inside = region([x0, y0, x1, y1], Some("[0,0,0]"));
    // The edge of a region that is not turned with the picture cuts blocks of it all along: their
    // samples cannot be compared, and the x-ray copy draws no image, so this is "could not check".
    could_not_check(
        "turned, redacted",
        &turned_jpeg_page(Q75_420_REDACTED_HEX, b""),
        &inside,
        NOT_COVERED,
    );
    could_not_check(
        "turned, redacted, no fill named",
        &turned_jpeg_page(Q75_420_REDACTED_HEX, b""),
        &region([x0, y0, x1, y1], None),
        NOT_COVERED,
    );
    check(
        "turned, wrong rows",
        &turned_jpeg_page(Q75_420_WRONG_ROWS_HEX, b""),
        &inside,
        Leak(&[IMAGE_MESSAGE, RENDER_MESSAGE], &[]),
    );
}

#[test]
fn a_jpeg_that_no_whole_block_lies_in_is_could_not_check_even_with_the_fill_named() {
    // Ten points of black inside the black square: less than one block.
    let fill = Some("[0,0,0]");
    for (name, bytes, rect) in [
        (
            "not turned",
            jpeg_page(Q75_420_REDACTED_HEX),
            [85.0, 420.0, 95.0, 430.0],
        ),
        (
            "turned",
            turned_jpeg_page(Q75_420_REDACTED_HEX, b""),
            [110.0, 440.0, 120.0, 450.0],
        ),
    ] {
        let r = cli(&bytes, Some(&region(rect, fill)), &[], &[]);
        assert_eq!(
            r.code, 2,
            "{name}
{}",
            r.out
        );
        assert!(
            r.problems()
                .iter()
                .any(|p| p.contains("no whole block of it")),
            "{name}
{}",
            r.out
        );
        assert!(
            !r.out.contains("LEAK"),
            "{name}
{}",
            r.out
        );
    }
}

/// The JPEG with one more quantisation table (number 3) right after the start marker. No
/// component uses it.
fn with_unused_table(jpeg: &[u8], wide: bool, value: u16) -> Vec<u8> {
    let mut seg = vec![if wide { 0x13 } else { 0x03 }];
    for _ in 0..64 {
        if wide {
            seg.extend(value.to_be_bytes());
        } else {
            seg.push(value as u8);
        }
    }
    let mut out = jpeg[..2].to_vec();
    out.extend([0xFF, 0xDB]);
    out.extend(u16::try_from(seg.len() + 2).unwrap().to_be_bytes());
    out.extend(seg);
    out.extend(&jpeg[2..]);
    out
}

fn jpeg_page_of(bytes: &[u8]) -> Bytes {
    plain_page(
        b"q 48 0 0 48 72 400 cm /Im1 Do Q\n",
        &[(
            16,
            stream_obj(
                "/Type /XObject /Subtype /Image /Width 48 /Height 48 /ColorSpace /DeviceRGB \
                 /BitsPerComponent 8 /Filter /DCTDecode",
                bytes,
                false,
            ),
        )],
    )
}

#[test]
fn a_table_that_no_component_uses_does_not_loosen_the_check() {
    let spec = region(JPEG_BLOCKS, Some("[0,0,0]"));
    for (name, wide, value) in [("8-bit", false, 255), ("16-bit", true, 65535)] {
        check(
            &format!("not redacted, {name} table that nothing uses"),
            &jpeg_page_of(&with_unused_table(
                &unhex(Q75_420_ORIGINAL_HEX),
                wide,
                value,
            )),
            &spec,
            Leak(&[IMAGE_MESSAGE, RENDER_MESSAGE], &[]),
        );
        check(
            &format!("redacted, {name} table that nothing uses"),
            &jpeg_page_of(&with_unused_table(
                &unhex(Q75_444_REDACTED_HEX),
                wide,
                value,
            )),
            &spec,
            Clean,
        );
    }
}

fn gray48_page(hex: &str) -> Bytes {
    plain_page(
        b"q 48 0 0 48 72 400 cm /Im1 Do Q\n",
        &[(
            16,
            stream_obj(
                "/Type /XObject /Subtype /Image /Width 48 /Height 48 /ColorSpace /DeviceGray \
                 /BitsPerComponent 8 /Filter /DCTDecode",
                &unhex(hex),
                false,
            ),
        )],
    )
}

#[test]
fn a_jpeg_with_coarse_tables_is_could_not_check() {
    let spec = region(JPEG_BLOCKS, Some("[0,0,0]"));
    // Quality 15 is the coarsest that the check accepts; below it a scan is too coarse for the
    // check to tell faint content from the rounding of the codec.
    check("quality 15", &gray48_page(BLACK_48_Q15_HEX), &spec, Clean);
    for (name, hex) in [
        ("quality 10", BLACK_48_Q10_HEX),
        ("quality 5", BLACK_48_Q5_HEX),
    ] {
        let r = cli(&gray48_page(hex), Some(&spec), &[], &[]);
        assert_eq!(r.code, 2, "{name}\n{}", r.out);
        assert!(
            r.problems().iter().any(|p| p.contains("so coarse")),
            "{name}\n{}",
            r.out
        );
    }
}

#[test]
fn the_tolerance_of_a_jpeg_is_for_its_own_pixels_only() {
    // A white JPEG with a table of 255 that nothing uses, and light gray text in the region, not
    // over the picture. The text is no geometry: only the render sees it.
    let jpeg = with_unused_table(&unhex(WHITE_16_HEX), false, 255);
    let page = |text: &[u8]| {
        let mut fx = Fx::new(&[BENIGN, b"q 16 0 0 16 72 400 cm /Im1 Do Q\n", text].concat());
        fx.resources_extra.push_str(" /XObject << /Im1 16 0 R >>");
        fx.extra.insert(
            16,
            stream_obj(
                "/Type /XObject /Subtype /Image /Width 16 /Height 16 /ColorSpace /DeviceGray \
                 /BitsPerComponent 8 /Filter /DCTDecode",
                &jpeg,
                false,
            ),
        );
        fx.build()
    };
    // The text is a glyph under the region (a leak by the geometry); the render sees how it looks,
    // and with a JPEG beside it the tolerance of the picture must not hide it.
    let spec = region([72.0, 400.0, 172.0, 500.0], Some("[255,255,255]")).replacen(
        '{',
        r#"{"text":["Zyxwv"],"#,
        1,
    );
    // The picture lies inside the region and does not hold it: its square is ink in the x-ray
    // copy (where images are and what shape they make is drawing), whatever its samples are.
    check(
        "the white picture alone",
        &page(b""),
        &spec,
        Leak(&[PAINTED_MESSAGE], &[]),
    );
    check(
        "light gray text beside it",
        &page(b"0.9 g BT /F1 24 Tf 110 460 Td (X) Tj ET\n"),
        &spec,
        Leak(&[RENDER_MESSAGE, "not the fill colour"], &[]),
    );
}

#[test]
fn an_annotation_that_a_viewer_draws_from_its_own_entries_is_could_not_check() {
    let page = |rect: &str, ink: &str| {
        let mut fx = Fx::new(BENIGN);
        fx.page_extra.push_str(" /Annots [30 0 R]");
        fx.extra.insert(
            30,
            format!(
                "<< /Type /Annot /Subtype /Ink /Rect [{rect}] /InkList [[{ink}]]                  /C [0 0 1] /F 2 >>"
            )
            .into_bytes(),
        );
        fx.build()
    };
    // The annotation is hidden, so the render shows nothing; a viewer can show it again. The walk
    // does not place what a viewer makes of its entries ("could not check"), and the x-ray copy,
    // with the hidden flag cleared, has the renderers draw it (a leak): never clean.
    let r = cli(
        &page("72 400 122 450", "75 405 90 440 100 410"),
        Some(&white_region()),
        &[],
        &[],
    );
    assert_eq!(r.code, 1, "{}", r.out);
    assert!(r.out.contains(PAINTED_MESSAGE), "{}", r.out);
    assert!(
        r.problems()
            .iter()
            .any(|p| p.contains("Ink annotation with no appearance stream")),
        "{}",
        r.out
    );
    // Elsewhere on the page it is no business of the region.
    check(
        "an ink annotation elsewhere",
        &page("300 300 350 350", "305 305 320 340 330 310"),
        &white_region(),
        Clean,
    );
}

// ---------------------------------------------------------------------------------------------
// One interpreter: the glyphs of every font, the clip, the text state, the box and the geometry
// that carries nothing.

/// The same region with a text to look for that is not in the file.
fn with_text_needle(spec: &str) -> String {
    spec.replacen('{', r#"{"text":["Zyxwv"],"#, 1)
}

const TXT_IN: &[u8] = b"BT /F1 12 Tf 80 420 Td (Ola Nordmann) Tj ET\n";

#[test]
fn text_under_a_region_is_a_leak_in_every_font() {
    // Helvetica, which the renderers draw with a font of the system, and the composite font of Fx
    // with a program in the file whose glyphs draw.
    let cid = Fx::new(b"").show("Ola Nordmann");
    let cid_text = format!("BT /F2 12 Tf 80 420 Td {cid} Tj ET\n").into_bytes();
    let drawn_with = |content: &[u8], program: Option<Bytes>| {
        let mut fx = Fx::new(&[BENIGN, content].concat());
        fx.program = program;
        fx.build()
    };
    let inked = || Some(ink_program());
    for (font, text) in [("Helvetica", TXT_IN.to_vec()), ("CID", cid_text.clone())] {
        // Under the box that redacts it: the text is still there.
        check(
            &format!("{font} text under the box"),
            &drawn_with(&[text.as_slice(), BOX].concat(), inked()),
            &black_region(),
            Leak(&[PAINTED_MESSAGE], &[]),
        );
        // Not painted over at all.
        check(
            &format!("{font} text, no box"),
            &drawn_with(&text, inked()),
            &black_region(),
            Leak(&[PAINTED_MESSAGE], &[]),
        );
        // A text needle in the spec changes nothing for what is drawn under the region: the text
        // layers look for the needle only, and a part of it (Ola of Ola Nordmann) is not the needle.
        check(
            &format!("{font} text under the box, a text needle in the spec"),
            &drawn_with(&[text.as_slice(), BOX].concat(), inked()),
            &with_text_needle(&black_region()),
            Leak(&[PAINTED_MESSAGE], &[]),
        );
    }
    // Nothing shows it: no render mode that draws, hidden optional content, white on white, a
    // clip that cuts it away. The x-ray copy draws it.
    let invisible = String::from_utf8_lossy(TXT_IN).replace("BT ", "BT 3 Tr ");
    check(
        "render mode 3",
        &drawn(invisible.as_bytes(), ""),
        &white_region(),
        Leak(&[PAINTED_MESSAGE], &[RENDER_MESSAGE]),
    );
    check(
        "hidden optional content",
        &Fx::new(BENIGN).hidden(TXT_IN).build(),
        &white_region(),
        Leak(&[PAINTED_MESSAGE], &[RENDER_MESSAGE]),
    );
    check(
        "white text",
        &drawn(b"1 g BT /F1 12 Tf 80 420 Td (Ola Nordmann) Tj ET\n", ""),
        &white_region(),
        Leak(&[PAINTED_MESSAGE], &[RENDER_MESSAGE]),
    );
    check(
        "text in a clip that cuts it away",
        &drawn(
            b"q 300 300 10 10 re W n BT /F1 12 Tf 80 420 Td (Ola Nordmann) Tj ET Q\n",
            "",
        ),
        &white_region(),
        Leak(&[PAINTED_MESSAGE], &[RENDER_MESSAGE]),
    );
    // Text that is somewhere else, and a region with no text.
    check(
        "text elsewhere",
        &drawn(b"BT /F1 12 Tf 300 300 Td (Ola Nordmann) Tj ET\n", ""),
        &white_region(),
        Clean,
    );
    check("no text", &drawn(b"", ""), &white_region(), Clean);
    // A glyph of a text clip is drawn in the x-ray copy like any other.
    check(
        "text added to the clip, then the box",
        &drawn(
            b"q BT /F1 40 Tf 7 Tr 80 410 Td (Ola) Tj ET 0 g 72 400 50 50 re f Q\n",
            "",
        ),
        &black_region(),
        Leak(&[PAINTED_MESSAGE], &[]),
    );
    // Glyphs that draw no ink (a program with empty outlines) are not seen by the x-ray render; the
    // text positions are: the words that pdftotext reads lie in the region. The text layers find
    // the text too when the spec names it.
    let inkless = drawn_with(
        &[cid_text.as_slice(), BOX].concat(),
        Some(fonts::cid_program()),
    );
    check(
        "glyphs that draw nothing",
        &inkless,
        &black_region(),
        Leak(&[TEXT_MESSAGE], &[PAINTED_MESSAGE]),
    );
    let r = cli(
        &inkless,
        Some(&black_region().replacen('{', r#"{"text":["Ola Nordmann"],"#, 1)),
        &[],
        &[],
    );
    assert_eq!(
        r.code, 1,
        "glyphs that draw nothing, the text named\n{}",
        r.out
    );
    assert!(r.layers().contains("text"), "{}", r.out);
}

/// A program for the composite font of `Fx` whose glyphs draw a letter-sized rectangle each.
fn ink_program() -> Bytes {
    fonts::outline_truetype(&[fonts::Glyph::LETTER; 400], Some([0, -200, 1000, 900]))
}

#[test]
fn the_glyphs_of_a_text_are_drawn_where_the_text_state_puts_them() {
    // (name, content, whether ink falls in the region 72 400 122 450). Helvetica at 10 points: A
    // is 6.67 points wide, a space 2.78.
    let cases: &[(&str, &str, bool)] = &[
        ("inside", "BT /F1 10 Tf 100 420 Td (A) Tj ET", true),
        (
            "left of the region",
            "BT /F1 10 Tf 20 420 Td (AAA) Tj ET",
            false,
        ),
        (
            "character spacing moves the third glyph in",
            "BT /F1 10 Tf 40 Tc 20 420 Td (AAA) Tj ET",
            true,
        ),
        (
            "word spacing moves the glyph after a space in",
            "BT /F1 10 Tf 50 Tw 20 420 Td (A A) Tj ET",
            true,
        ),
        (
            "without word spacing it does not get there",
            "BT /F1 10 Tf 20 420 Td (A A) Tj ET",
            false,
        ),
        (
            "the horizontal scale widens the advance",
            "BT /F1 10 Tf 200 Tz 20 420 Td (AAAAA) Tj ET",
            true,
        ),
        (
            "kerning to the right",
            "BT /F1 10 Tf 20 420 Td [(A) -5000 (A)] TJ ET",
            true,
        ),
        (
            "kerning back, over the region",
            "BT /F1 10 Tf 150 420 Td [(A) 5000 (A)] TJ ET",
            true,
        ),
        (
            "text rise lifts the glyph in",
            "BT /F1 10 Tf 80 300 Td 105 Ts (A) Tj ET",
            true,
        ),
        (
            "without the rise it stays below",
            "BT /F1 10 Tf 80 300 Td (A) Tj ET",
            false,
        ),
        (
            "the next line with T*",
            "BT /F1 10 Tf 80 500 Td 60 TL T* (A) Tj ET",
            true,
        ),
        (
            "the line above is not the region",
            "BT /F1 10 Tf 80 500 Td 60 TL (A) Tj ET",
            false,
        ),
        (
            "the next line with the quote operator",
            "BT /F1 10 Tf 80 500 Td 60 TL (A) ' ET",
            true,
        ),
        (
            "the next line with the double quote operator",
            "BT /F1 10 Tf 80 500 Td 60 TL 0 0 (A) \" ET",
            true,
        ),
        (
            "TD sets the leading and moves",
            "BT /F1 10 Tf 80 500 Td 0 -60 TD (A) Tj ET",
            true,
        ),
        (
            "turned text",
            "BT /F1 10 Tf 0 1 -1 0 100 380 Tm (AAAAA) Tj ET",
            true,
        ),
        (
            "q and Q give the text state back",
            "/F1 10 Tf q /F1 50 Tf 40 Tc 200 Tz 100 Ts Q BT 20 420 Td (AAA) Tj ET",
            false,
        ),
    ];
    for (name, content, leak) in cases {
        let page = drawn(format!("{content}\n").as_bytes(), "");
        if *leak {
            check(name, &page, &white_region(), Leak(&[PAINTED_MESSAGE], &[]));
        } else {
            check(name, &page, &white_region(), Clean);
        }
    }
}

#[test]
fn a_font_is_judged_by_the_ink_that_the_renderers_draw() {
    // Helvetica A is 667 wide: at 20 points three glyphs end at 60.0, and the fifth is drawn from
    // 73.4 to 86.7, inside the region that starts at 72.
    let page = |content: &str, font: &str| {
        let mut fx = Fx::new(&[BENIGN, content.as_bytes()].concat());
        fx.extra.insert(
            5,
            format!("<< /Type /Font /Subtype /Type1 /BaseFont /{font} >>").into_bytes(),
        );
        fx.build()
    };
    let leak = || Leak(&[PAINTED_MESSAGE], &[]);
    check(
        "three glyphs end at 60",
        &page("BT /F1 20 Tf 20 420 Td (AAA) Tj ET\n", "Helvetica"),
        &white_region(),
        Clean,
    );
    check(
        "the fifth is inside the region",
        &page("BT /F1 20 Tf 20 420 Td (AAAAA) Tj ET\n", "Helvetica"),
        &white_region(),
        leak(),
    );
    // Courier A is 600 wide: four glyphs end at 68, the sixth is drawn from 80 to 92.
    check(
        "Courier: four glyphs end at 68",
        &page("BT /F1 20 Tf 20 420 Td (AAAA) Tj ET\n", "Courier"),
        &white_region(),
        Clean,
    );
    check(
        "Courier: the sixth is inside the region",
        &page("BT /F1 20 Tf 20 420 Td (AAAAAA) Tj ET\n", "Courier"),
        &white_region(),
        leak(),
    );
    // A font that is not a standard font and is not in the file: the renderers draw it with a font
    // of the system, wherever that puts it.
    check(
        "a font that is not in the file, over the region",
        &page("BT /F1 20 Tf 80 420 Td (AAA) Tj ET\n", "Mystery"),
        &white_region(),
        leak(),
    );
    check(
        "the same far from the region",
        &page("BT /F1 20 Tf 300 600 Td (AAA) Tj ET\n", "Mystery"),
        &white_region(),
        Clean,
    );
    // A space draws nothing: one over the region is no ink.
    check(
        "a space over the region",
        &page("BT /F1 12 Tf 66 420 Td (x ) Tj ET\n", "Helvetica"),
        &white_region(),
        Clean,
    );
    // Up and down: A at 20 points is drawn from the baseline to about 14 points above it.
    for (what, y, leaks) in [
        ("well below the region", 370.0, false),
        ("its top inside the region", 395.0, true),
        ("its foot inside the region", 445.0, true),
        ("well above the region", 460.0, false),
    ] {
        let bytes = page(&format!("BT /F1 20 Tf 80 {y} Td (A) Tj ET\n"), "Helvetica");
        if leaks {
            check(what, &bytes, &white_region(), leak());
        } else {
            check(what, &bytes, &white_region(), Clean);
        }
    }
}

#[test]
fn the_glyphs_of_a_type3_font_are_placed_like_all_others() {
    let names = vec!["a".to_owned()];
    let page = |text: &str| {
        let mut fx = Fx::new(&[BENIGN, text.as_bytes(), b"\n", BOX].concat());
        fx.extra.insert(6, fonts::type3_font(65, &names, 20, None));
        fx.extra
            .insert(20, stream_obj("", b"500 0 d0 0 0 400 400 re f", false));
        fx.build()
    };
    let type3 = || Leak(&[PAINTED_MESSAGE], &[]);
    check(
        "a glyph under the box",
        &page("BT /F2 12 Tf 80 420 Td (A) Tj ET"),
        &black_region(),
        type3(),
    );
    // Shown at 300 and kerned back by 228 points: the second glyph is at 78.
    check(
        "kerned back into the region",
        &page("BT /F2 12 Tf 300 420 Td [(A) 19000 (A) -19000] TJ ET"),
        &black_region(),
        type3(),
    );
    check(
        "raised into the region",
        &page("BT /F2 12 Tf 80 300 Td 110 Ts (A) Tj ET"),
        &black_region(),
        type3(),
    );
    // The font is set outside the text object, changed inside a q .. Q, and the glyph is shown
    // after the Q: it is the Type 3 font again.
    check(
        "the font that Q gives back",
        &page("/F2 12 Tf q BT /F1 12 Tf 300 300 Td (x) Tj ET Q BT 80 420 Td (A) Tj ET"),
        &black_region(),
        type3(),
    );
    check(
        "the same glyph far from the region",
        &page("BT /F2 12 Tf 300 420 Td (A) Tj ET"),
        &black_region(),
        Clean,
    );
    check(
        "a painting glyph, with a text needle",
        &page("BT /F2 12 Tf 80 420 Td (A) Tj ET"),
        &with_text_needle(&black_region()),
        type3(),
    );
    // A glyph that paints nothing draws no ink, but it is text that a reader copies (its glyph name
    // is a letter), and it lies in the region.
    let silent = {
        let mut fx = Fx::new(
            &[
                BENIGN,
                b"BT /F2 12 Tf 80 420 Td (A) Tj ET\n".as_slice(),
                BOX,
            ]
            .concat(),
        );
        fx.extra.insert(6, fonts::type3_font(65, &names, 20, None));
        fx.extra.insert(20, stream_obj("", b"500 0 d0", false));
        fx.build()
    };
    check(
        "a glyph that paints nothing",
        &silent,
        &black_region(),
        Leak(&[TEXT_MESSAGE], &[PAINTED_MESSAGE]),
    );
    // A glyph procedure with d1 and a glyph box: a renderer that caches the glyph in a bitmap of
    // that box clips what the procedure paints outside it. The x-ray copy makes it d0.
    let boxed = {
        let mut fx = Fx::new(
            &[
                BENIGN,
                b"BT /F2 12 Tf 40 300 Td (A) Tj ET\n".as_slice(),
                BOX,
            ]
            .concat(),
        );
        fx.extra.insert(6, fonts::type3_font(65, &names, 20, None));
        fx.extra.insert(
            20,
            stream_obj("", b"500 0 0 0 10 10 d1 3000 8500 3000 3000 re f", false),
        );
        fx.build()
    };
    check(
        "a d1 procedure that paints outside its glyph box",
        &boxed,
        &black_region(),
        type3(),
    );
}

#[test]
fn text_that_a_viewer_draws_from_an_annotation_is_a_leak() {
    let page = |annot: &str| {
        let mut fx = Fx::new(BENIGN);
        fx.page_extra.push_str(" /Annots [30 0 R]");
        fx.extra.insert(30, annot.as_bytes().to_vec());
        fx.build()
    };
    let freetext = |contents: &str, rect: &str| {
        page(&format!(
            "<< /Type /Annot /Subtype /FreeText /F 2 /Rect [{rect}] /P 3 0 R /Contents ({contents}) \
             /DA (/Helv 9 Tf 0 g) >>"
        ))
    };
    // Hidden, with no appearance: a viewer draws the text from /Contents.
    check(
        "a free text annotation with text",
        &freetext("Ola Nordmann", "72 400 122 450"),
        &white_region(),
        Leak(&[PAINTED_MESSAGE, "text of a FreeText annotation"], &[]),
    );
    // Also when the spec has a text to look for: the entry is not a glyph.
    check(
        "the same, with a text needle",
        &freetext("Ola Nordmann", "72 400 122 450"),
        &with_text_needle(&white_region()),
        Leak(&[PAINTED_MESSAGE, "text of a FreeText annotation"], &[]),
    );
    check(
        "a free text annotation elsewhere",
        &freetext("Ola Nordmann", "300 300 350 350"),
        &white_region(),
        Clean,
    );
    // No text: the viewer still draws something (a frame), and where is not known to the walk;
    // the renderers draw it in the x-ray copy. Never clean.
    let r = cli(
        &freetext("", "72 400 122 450"),
        Some(&white_region()),
        &[],
        &[],
    );
    assert!(r.code == 1 || r.code == 2, "{}", r.out);
    assert!(
        r.problems()
            .iter()
            .any(|p| p.contains("FreeText annotation with no appearance stream")),
        "{}",
        r.out
    );
    check(
        "a widget with a value",
        &page(
            "<< /Type /Annot /Subtype /Widget /FT /Tx /T (f1) /Rect [72 400 122 450] /P 3 0 R \
             /V (Ola Nordmann) /DA (/Helv 9 Tf 0 g) >>",
        ),
        &white_region(),
        Leak(&[PAINTED_MESSAGE, "text of a Widget annotation"], &[]),
    );
    check(
        "a note with text",
        &page(
            "<< /Type /Annot /Subtype /Text /Rect [72 400 122 450] /P 3 0 R /Contents (secret) >>",
        ),
        &white_region(),
        Leak(&[PAINTED_MESSAGE, "text of a Text annotation"], &[]),
    );
    // A pop-up shows the text of the annotation that it belongs to.
    let popup = {
        let mut fx = Fx::new(BENIGN);
        fx.page_extra.push_str(" /Annots [30 0 R 31 0 R]");
        fx.extra.insert(
            30,
            b"<< /Type /Annot /Subtype /Text /Rect [300 300 320 320] /P 3 0 R /Contents (secret) \
              /Popup 31 0 R >>"
                .to_vec(),
        );
        fx.extra.insert(
            31,
            b"<< /Type /Annot /Subtype /Popup /Rect [72 400 122 450] /Parent 30 0 R /Open true >>"
                .to_vec(),
        );
        fx.build()
    };
    check(
        "a pop-up over the region",
        &popup,
        &white_region(),
        Leak(&[BARE_MESSAGE, "text of a Popup annotation"], &[]),
    );
}

#[test]
fn a_clip_path_is_geometry() {
    let sigpath = b"75 405 m 90 440 l 100 410 l 115 445 l 118 405 l";
    let boxed = |inner: &[u8]| plain_page(&[inner, BOX].concat(), &[]);
    // The signature is the clip, and the box fills the region through it: with a second box on
    // top, the render is black, and the file still paints the signature.
    let shaped = [b"q ".as_slice(), sigpath, b" W n 0 g 72 400 50 50 re f Q\n"].concat();
    check(
        "a signature as a clip, filled by the box, then the box",
        &boxed(&shaped),
        &black_region(),
        Leak(&[PAINTED_MESSAGE], &[]),
    );
    check(
        "the same without a box on top",
        &plain_page(&shaped, &[]),
        &black_region(),
        Leak(&[PAINTED_MESSAGE], &[]),
    );
    // The box and a hairline that stops inside the region, and the box and a small rectangle in
    // the same path.
    check(
        "the box and a hairline that does not cross",
        &plain_page(&[BOX, b"0 w 0 g 80 430 m 110 430 l S\n"].concat(), &[]),
        &black_region(),
        Leak(&[PAINTED_MESSAGE], &[]),
    );
    check(
        "the box and a small rectangle in one path",
        &plain_page(b"0 g 72 400 50 50 re 80 410 5 5 re f\n", &[]),
        &black_region(),
        Leak(&[PAINTED_MESSAGE], &[]),
    );
    // A clip that is one rectangle that holds the region cuts nothing.
    check(
        "a clip that is the page",
        &boxed(b"q 0 0 612 792 re W n 0 g 72 400 50 50 re f Q\n"),
        &black_region(),
        Clean,
    );
    check(
        "a clip round the region",
        &boxed(b"q 60 390 80 70 re W* n 0 g 72 400 50 50 re f Q\n"),
        &black_region(),
        Clean,
    );
    // A clip that is a rectangle inside the region cuts into it.
    check(
        "a clip inside the region",
        &boxed(b"q 80 410 20 20 re W n 0 g 72 400 50 50 re f Q\n"),
        &black_region(),
        Leak(&[PAINTED_MESSAGE], &[]),
    );
    // A clip of two rectangles is not one rectangle.
    check(
        "a clip of two rectangles",
        &boxed(b"q 0 0 612 792 re 100 100 5 5 re W n 0 g 72 400 50 50 re f Q\n"),
        &black_region(),
        Leak(&[PAINTED_MESSAGE], &[]),
    );
    // The clip ends with Q: a box after it is clipped by nothing. A clip path that nothing is
    // painted through draws no ink, so it is no leak.
    check(
        "a box after the clip ended",
        &boxed(b"q 80 410 20 20 re W n Q 0 g 72 400 50 50 re f\n"),
        &black_region(),
        Clean,
    );
    // A soft mask shapes what the box paints.
    let mask = stream_obj(
        "/Type /XObject /Subtype /Form /BBox [0 0 612 792] \
         /Group << /S /Transparency /CS /DeviceGray >>",
        b"1 g 0 0 612 792 re f",
        false,
    );
    let masked = {
        let mut fx = Fx::new(&[BENIGN, b"/GS0 gs 0 g 72 400 50 50 re f\n".as_slice()].concat());
        fx.resources_extra.push_str(
            " /ExtGState << /GS0 << /SMask << /Type /Mask /S /Luminosity /G 10 0 R >> >> >>",
        );
        fx.extra.insert(10, mask);
        fx.build()
    };
    check(
        "a box under a soft mask",
        &masked,
        &black_region(),
        Leak(&[PAINTED_MESSAGE], &[]),
    );
    // The group of the mask paints a fill that holds the region, which carries nothing: set and
    // not used, the mask is no leak.
    let unused = {
        let mut fx = Fx::new(&[BENIGN, b"/GS0 gs\n".as_slice()].concat());
        fx.resources_extra.push_str(
            " /ExtGState << /GS0 << /SMask << /Type /Mask /S /Luminosity /G 10 0 R >> >> >>",
        );
        fx.extra.insert(
            10,
            stream_obj(
                "/Type /XObject /Subtype /Form /BBox [0 0 612 792] \
                 /Group << /S /Transparency /CS /DeviceGray >>",
                b"1 g 0 0 612 792 re f",
                false,
            ),
        );
        fx.build()
    };
    check(
        "a soft mask that paints nothing",
        &unused,
        &white_region(),
        Clean,
    );
}

/// The line `Contact: Ola Nordmann, Storgata 1` with `Nordmann,` taken out and the rest kept where
/// it was, and the box on the word.
///
/// `Contact: Ola ` is 70.032 points wide at 12 points and `Nordmann,` is 59.352, so the word is
/// from 142.032 to 201.384, and the kept text ends and starts exactly there.
const KEPT: &[u8] = b"BT /F1 12 Tf 72 420 Td (Contact: Ola ) Tj ET\n\
                      BT /F1 12 Tf 201.384 420 Td ( Storgata 1) Tj ET\n";
const CR_BOX: &[u8] = b"0 g 142.032 416 59.352 16 re f\n";

fn word_spec() -> String {
    r##"{"text":["Nordmann"],"regions":[{"page":1,"rect":[142.032,416,201.384,432],"fill":"#000000"}]}"##
        .to_owned()
}

#[test]
fn geometry_that_carries_nothing_about_the_region_is_not_a_leak() {
    let page = |before: &[u8], after: &[u8]| {
        plain_page(&[before, BENIGN, KEPT, after, CR_BOX].concat(), &[])
    };
    let spec = word_spec();
    check("the plain page", &page(b"", b""), &spec, Clean);
    // A page that is painted white first, a table cell shaded, a table rule through the row.
    check(
        "a white page background",
        &page(b"1 g 0 0 612 792 re f 0 g\n", b""),
        &spec,
        Clean,
    );
    check(
        "a cell shading that holds the region",
        &page(b"0.9 g 60 410 440 28 re f 0 g\n", b""),
        &spec,
        Clean,
    );
    check(
        "a table rule through the row",
        &page(b"", b"0.5 w 0 G 60 424 m 500 424 l S\n"),
        &spec,
        Clean,
    );
    check(
        "a vertical table rule",
        &page(b"", b"0.5 w 0 G 160 300 m 160 500 l S\n"),
        &spec,
        Clean,
    );
    check(
        "a thin rectangle across the row",
        &page(b"", b"0 g 60 423 440 1.5 re f\n"),
        &spec,
        Clean,
    );
    check(
        "rules above and below the row",
        &page(
            b"",
            b"0.5 w 0 G 60 414 m 500 414 l S 60 434 m 500 434 l S\n",
        ),
        &spec,
        Clean,
    );
    // Whatever is not one of these is a leak.
    check(
        "a shading that only reaches into the region",
        &page(b"0.9 g 100 410 50 28 re f 0 g\n", b""),
        &spec,
        Leak(&[PAINTED_MESSAGE], &[]),
    );
    check(
        "a rule that ends in the region",
        &page(b"", b"0.5 w 0 G 60 424 m 150 424 l S\n"),
        &spec,
        Leak(&[PAINTED_MESSAGE], &[]),
    );
    check(
        "a rule thicker than two points",
        &page(b"", b"3 w 0 G 60 424 m 500 424 l S\n"),
        &spec,
        Leak(&[PAINTED_MESSAGE], &[]),
    );
    check(
        "a rule that is slanted",
        &page(b"", b"0.5 w 0 G 60 410 m 500 438 l S\n"),
        &spec,
        Leak(&[PAINTED_MESSAGE], &[]),
    );
    check(
        "a rule with a bend",
        &page(b"", b"0.5 w 0 G 60 424 m 150 424 l 500 424 l S\n"),
        &spec,
        Leak(&[PAINTED_MESSAGE], &[]),
    );
    check(
        "a thick rectangle across the row",
        &page(b"", b"0 g 60 420 440 6 re f\n"),
        &spec,
        Leak(&[PAINTED_MESSAGE], &[]),
    );
    // A rectangle written as a path of lines is a rectangle, and the stroke of a frame is where
    // its sides are, not all over its bounds.
    check(
        "a shading drawn as lines that holds the region",
        &page(
            b"0.9 g 60 410 m 500 410 l 500 438 l 60 438 l h f 0 g\n",
            b"",
        ),
        &spec,
        Clean,
    );
    check(
        "a frame round the row",
        &page(b"", b"0.5 w 0 G 60 405 440 40 re S\n"),
        &spec,
        Clean,
    );
    check(
        "a frame round the row, drawn as lines and closed",
        &page(b"", b"0.5 w 0 G 60 405 m 500 405 l 500 445 l 60 445 l s\n"),
        &spec,
        Clean,
    );
    check(
        "a frame with a side through the region",
        &page(b"", b"0.5 w 0 G 150 300 200 150 re S\n"),
        &spec,
        Leak(&[PAINTED_MESSAGE], &[]),
    );
    check(
        "a frame that is filled as well",
        &page(b"", b"0.5 w 0 G 60 405 440 40 re B\n"),
        &spec,
        Leak(&[PAINTED_MESSAGE], &[]),
    );
    check(
        "a background that a shape clips",
        &page(
            b"q 140 410 m 160 430 l 180 410 l 185 435 l W n 1 g 0 0 612 792 re f Q 0 g\n",
            b"",
        ),
        &spec,
        Leak(&[PAINTED_MESSAGE], &[]),
    );
    check(
        "a rule that a clip cuts",
        &page(
            b"",
            b"q 150 420 20 8 re W n 0.5 w 0 G 60 424 m 500 424 l S Q\n",
        ),
        &spec,
        Leak(&[PAINTED_MESSAGE], &[]),
    );
    check(
        "a background and a stroke round it",
        &page(b"0.9 g 0 G 60 410 440 28 re B 0 g\n", b""),
        &spec,
        Leak(&[PAINTED_MESSAGE], &[]),
    );
    let pattern = stream_obj(
        "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 4 4] /XStep 4 /YStep 4 \
         /Resources << >>",
        b"0 0 2 2 re f",
        false,
    );
    check(
        "a background in a pattern colour",
        &plain_page(
            &[
                b"/Pattern cs /P1 scn 60 410 440 28 re f 0 g\n".as_slice(),
                CR_BOX,
            ]
            .concat(),
            &[(19, pattern)],
        ),
        &spec,
        Leak(&[PAINTED_MESSAGE], &[]),
    );
}

#[test]
fn a_page_with_a_great_deal_of_content_loses_no_geometry() {
    // 100 000 small fills, and then a signature under the box.
    let line = b"0 g 500 700 1 1 re f\n";
    let page = |n: usize| {
        let fills = line.repeat(n);
        plain_page(&[fills.as_slice(), SIG, BOX].concat(), &[])
    };
    check(
        "99 000 fills and a signature",
        &page(99_000),
        &black_region(),
        Leak(&[PAINTED_MESSAGE], &[]),
    );
    check(
        "100 000 fills and a signature",
        &page(100_000),
        &black_region(),
        Leak(&[PAINTED_MESSAGE], &[]),
    );
    // The same page, with a budget that is too small: not a pass, but "could not check".
    let bytes = page(100_000);
    let r = cli(
        &bytes,
        Some(&black_region()),
        &["--walk-steps", "50000"],
        &[],
    );
    assert_eq!(r.code, 2, "{}", r.out);
    assert!(
        r.problems()
            .iter()
            .any(|p| p.contains("budget of 50000 steps")),
        "{}",
        r.out
    );
    let r = cli(
        &bytes,
        Some(&black_region()),
        &["--walk-budget", "0.001"],
        &[],
    );
    assert_eq!(r.code, 2, "{}", r.out);
    assert!(
        r.problems().iter().any(|p| p.contains("0.001 s")),
        "{}",
        r.out
    );
    assert!(!r.out.contains("clean"), "{}", r.out);
    let r = cli(&bytes, Some(&black_region()), &["--walk-steps", "0"], &[]);
    assert_eq!(r.code, 2, "{}", r.out);
    assert!(r.out.contains("--walk-steps wants"), "{}", r.out);
}

#[test]
fn forms_that_draw_forms_are_held_to_the_budget() {
    // Each level draws the next one ten times: 1000 leaf forms with four levels.
    let mut extra: Vec<(u32, Bytes)> = Vec::new();
    for lvl in 0..4u32 {
        let (body, res) = if lvl < 3 {
            (
                "/N Do\n".repeat(10),
                format!(" /Resources << /XObject << /N {} 0 R >> >>", 41 + lvl),
            )
        } else {
            ("0 g 500 700 1 1 re f\n".to_owned(), String::new())
        };
        extra.push((
            40 + lvl,
            stream_obj(
                &format!("/Type /XObject /Subtype /Form /BBox [0 0 612 792]{res}"),
                body.as_bytes(),
                false,
            ),
        ));
    }
    let mut fx = Fx::new(&[BENIGN, b"/N Do\n".as_slice(), BOX].concat());
    fx.resources_extra.push_str(" /XObject << /N 40 0 R >>");
    for (n, b) in extra {
        fx.extra.insert(n, b);
    }
    let bytes = fx.build();
    check("forms that draw forms", &bytes, &black_region(), Clean);
    let r = cli(&bytes, Some(&black_region()), &["--walk-steps", "300"], &[]);
    assert_eq!(r.code, 2, "{}", r.out);
    assert!(
        r.problems()
            .iter()
            .any(|p| p.contains("budget of 300 steps")),
        "{}",
        r.out
    );
}

/// 64 bytes of image data that hold ` EI (`.
fn tricky_image_data() -> Vec<u8> {
    let mut data = b"\x80 EI (".to_vec();
    data.extend(std::iter::repeat_n(0x80u8, 58));
    assert_eq!(data.len(), 64);
    data
}

fn inline_image(data: &[u8]) -> Vec<u8> {
    [
        b"q 50 0 0 1 300 300 cm BI /W 64 /H 1 /BPC 8 /CS /G ID ".as_slice(),
        data,
        b"\nEI Q\n",
    ]
    .concat()
}

#[test]
fn inline_image_data_with_an_ei_in_it_does_not_hide_what_follows() {
    // The data has ` EI (` in it; the size of the image says how long it is.
    let after = [SIG, b"% )\n".as_slice(), BOX].concat();
    check(
        "a signature after an inline image, under the box",
        &plain_page(&[inline_image(&tricky_image_data()), after].concat(), &[]),
        &black_region(),
        Leak(&[PAINTED_MESSAGE], &[]),
    );
    // Hidden text after such an image is read by the decode layer, as after any other.
    let cid = Fx::new(b"").show("Ola Nordmann");
    let ops = format!("BT /F2 12 Tf 72 600 Td {cid} Tj ET\n% )\n");
    for (name, data) in [
        ("with the bytes", tricky_image_data()),
        ("plain", vec![0x80u8; 64]),
    ] {
        let fx = Fx::new(&[BENIGN, &inline_image(&data)].concat()).hidden(ops.as_bytes());
        let r = cli(&fx.build(), Some(r#"{"text":["Ola Nordmann"]}"#), &[], &[]);
        assert_eq!(r.code, 1, "{name}\n{}", r.out);
        assert!(r.layers().contains("decode"), "{name}\n{}", r.out);
    }
}

#[test]
fn an_inline_image_whose_end_is_in_doubt_is_could_not_check() {
    // Filtered, no length, and no EI at all: where the image ends is not known.
    let content =
        b"q 50 0 0 50 300 300 cm BI /W 4 /H 4 /BPC 8 /CS /G /F /AHx ID 0000000000000000>\n";
    let r = cli(&plain_page(content, &[]), Some(REGION_NO_FILL), &[], &[]);
    assert_eq!(r.code, 2, "{}", r.out);
    assert!(
        r.problems()
            .iter()
            .any(|p| p.contains("inline image") && p.contains("not certain")),
        "{}",
        r.out
    );
    // The decode layer says it too.
    let r = cli(
        &plain_page(content, &[]),
        Some(r#"{"text":["Ola Nordmann"]}"#),
        &["--only", "decode"],
        &[],
    );
    assert_eq!(r.code, 2, "{}", r.out);
    // With the end where it should be, nothing is in doubt.
    let ok =
        b"q 50 0 0 50 300 300 cm BI /W 4 /H 4 /BPC 8 /CS /G /F /AHx ID 0000000000000000> EI Q\n";
    let r = cli(&plain_page(ok, &[]), Some(REGION), &[], &[]);
    assert!(
        !r.problems()
            .iter()
            .any(|p| p.contains("inline image") && !p.starts_with(PROFILE)),
        "{}",
        r.out
    );
}

// ---------------------------------------------------------------------------------------------
// What the walk does not fully understand is "could not check", and what a region covers is
// counted whatever the spec holds.

#[test]
fn text_under_a_region_counts_in_every_spec_by_its_ink() {
    // The spec has the text that was removed (Nordmann) and the box; Ola is still under it.
    let spec = r##"{"text":["Nordmann"],"regions":[{"page":1,"rect":[72,400,122,450],"fill":"#000000"}]}"##;
    let ola = drawn(
        &[b"BT /F1 12 Tf 76 420 Td (Ola) Tj ET\n".as_slice(), BOX].concat(),
        "",
    );
    check(
        "a part of the needle under the box",
        &ola,
        spec,
        Leak(&[PAINTED_MESSAGE], &[]),
    );
    check(
        "the same, region only",
        &ola,
        &black_region(),
        Leak(&[PAINTED_MESSAGE], &[]),
    );
    // The page after a redaction of the word, with the neighbours kept and the box on it: the text
    // before ends with a space where the region starts (72.000), the text after starts past its
    // end. No ink of them is inside the region.
    check(
        "the neighbours of the word",
        &drawn(
            &[
                b"BT /F1 12 Tf 1.968 420 Td (Contact: Ola ) Tj ET BT /F1 12 Tf 126 420 Td (Storgata) Tj ET\n"
                    .as_slice(),
                BOX,
            ]
            .concat(),
            "",
        ),
        spec,
        Clean,
    );
    // A glyph next to the region: A at 20 points is 13.34 wide.
    let helv = |at: f64| {
        drawn(
            format!("BT /F1 20 Tf {at} 420 Td (A) Tj ET\n").as_bytes(),
            "",
        )
    };
    check(
        "ends before the region",
        &helv(56.0),
        &white_region(),
        Clean,
    );
    check(
        "reaches well into the region",
        &helv(64.0),
        &white_region(),
        Leak(&[PAINTED_MESSAGE], &[]),
    );
}

#[test]
fn the_metrics_of_a_standard_font_are_not_the_word_of_the_file() {
    // Helvetica that is not embedded, with a descriptor and widths of its own: what the file says
    // of the font does not decide; the renderers draw the glyph, and its ink is over the region.
    let font = |descriptor: &str, widths: &str, at: &str| {
        let mut fx = Fx::new(
            &[
                BENIGN,
                format!("BT /F1 80 Tf {at} Td (O) Tj ET\n").as_bytes(),
            ]
            .concat(),
        );
        let widths = if widths.is_empty() {
            String::new()
        } else {
            format!(" /FirstChar 32 /LastChar 126 /Widths [{widths}]")
        };
        fx.extra.insert(
            5,
            format!(
                "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding\
                 {widths}{descriptor} >>"
            )
            .into_bytes(),
        );
        fx.extra.insert(
            61,
            b"<< /Type /FontDescriptor /FontName /Helvetica /Flags 32 /FontBBox [0 -4000 1000 1000] \
              /ItalicAngle 0 /Ascent 718 /Descent -207 /CapHeight 718 /StemV 88 >>"
                .to_vec(),
        );
        fx.build()
    };
    let w778 = "778 ".repeat(95);
    let w1 = "1 ".repeat(95);
    // The glyph is 80 points: O at (75, 380) is drawn from about y 380 to 438, over the region.
    for (what, descriptor, widths) in [
        (
            "a descriptor box that is 5 em tall",
            " /FontDescriptor 61 0 R",
            "",
        ),
        ("widths of 778", "", w778.as_str()),
        ("widths of one unit", "", w1.as_str()),
    ] {
        check(
            what,
            &font(descriptor, widths, "75 380"),
            &white_region(),
            Leak(&[PAINTED_MESSAGE], &[]),
        );
    }
    // Far from the region the same font is no business of it.
    check(
        "the same far away",
        &font(" /FontDescriptor 61 0 R", "", "400 380"),
        &white_region(),
        Clean,
    );
}

#[test]
fn a_type3_glyph_is_placed_by_what_its_procedure_paints() {
    // The font box says 10 units, and the procedure fills a square of 3000 units at (3000, 8500):
    // at 12 points that is 36 points wide, 76 points up from where the glyph is shown.
    let names = vec!["a".to_owned()];
    let font = String::from_utf8_lossy(&fonts::type3_font(65, &names, 20, None))
        .replace("/FontBBox [0 0 1000 1000]", "/FontBBox [0 0 10 10]");
    let page = |at: &str| {
        let mut fx = Fx::new(
            &[
                BENIGN,
                format!("BT /F2 12 Tf {at} Td (A) Tj ET\n").as_bytes(),
                BOX,
            ]
            .concat(),
        );
        fx.extra.insert(6, font.clone().into_bytes());
        fx.extra.insert(
            20,
            stream_obj("", b"500 0 d0 0 0 1 rg 3000 8500 3000 3000 re f", false),
        );
        fx.build()
    };
    // Shown at (40, 300): the square covers x 76 to 112 and y 402 to 438.
    check(
        "a procedure that paints outside the font box",
        &page("40 300"),
        &black_region(),
        Leak(&[PAINTED_MESSAGE], &[]),
    );
    check(
        "the same glyph shown elsewhere",
        &page("340 300"),
        &black_region(),
        Clean,
    );
}

#[test]
fn a_token_that_a_viewer_reads_differently_is_could_not_check() {
    // Poppler reads 1+19000 as 1 and 19000, and 110.-0 as 110, and says nothing that stops it.
    let page = |content: &[u8]| drawn(&[content, BOX].concat(), "");
    for (what, content) in [
        (
            "a kern written 1+19000",
            b"BT /F1 12 Tf 300 420 Td [(X) 1+19000 (Ola Nordmann)] TJ ET\n".as_slice(),
        ),
        (
            "a rise written 110.-0",
            b"BT /F1 12 Tf 80 300 Td 110.-0 Ts (Ola Nordmann) Tj ET\n",
        ),
        (
            "a number with a letter",
            b"BT /F1 12 Tf 80 3e2 Td (x) Tj ET\n",
        ),
        (
            "a name with a bad escape",
            b"BT /F#1 12 Tf 300 420 Td (x) Tj ET\n",
        ),
        (
            "a string that does not end",
            b"BT /F1 12 Tf 300 420 Td (x Tj ET\n",
        ),
        ("a sign alone", b"q 1 0 0 1 - 0 cm Q\n"),
    ] {
        let r = cli(&page(content), Some(&black_region()), &[], &[]);
        assert_eq!(r.code, 2, "{what}\n{}", r.out);
        assert!(
            r.problems().iter().any(|p| p.contains("clean PDF token")),
            "{what}\n{}",
            r.out
        );
        // The decode layer says it too, for a file that is read for text.
        let r = cli(
            &page(content),
            Some(r#"{"text":["Zyxwv Absent"]}"#),
            &["--only", "decode"],
            &[],
        );
        assert_eq!(r.code, 2, "{what} (decode)\n{}", r.out);
    }
    // Numbers as the grammar has them are numbers.
    let ok = page(b"BT /F1 12 Tf +300. 420 Td -.5 Ts (x) Tj ET\n");
    check("numbers with signs and points", &ok, &black_region(), Clean);
}

/// A Stamp over the region whose appearance has these contents and no resources of its own, and
/// a form (object 31) in the resources of the page that holds the signature.
fn stamp_page(ap_content: &[u8], annot_extra: &str) -> Bytes {
    let mut fx = Fx::new(BENIGN);
    fx.page_extra.push_str(" /Annots [44 0 R]");
    fx.resources_extra.push_str(" /XObject << /Fm1 31 0 R >>");
    fx.extra.insert(
        31,
        stream_obj(
            "/Type /XObject /Subtype /Form /BBox [0 0 612 792]",
            SIG,
            false,
        ),
    );
    fx.extra.insert(
        44,
        format!(
            "<< /Type /Annot /Subtype /Stamp /Rect [72 400 122 450] /P 3 0 R /F 4 /AP << /N 45 0 R >>{annot_extra} >>"
        )
        .into_bytes(),
    );
    fx.extra.insert(
        45,
        stream_obj(
            "/Type /XObject /Subtype /Form /BBox [0 0 50 50]",
            ap_content,
            false,
        ),
    );
    fx.build()
}

#[test]
fn an_appearance_without_resources_uses_the_resources_of_the_page() {
    // The appearance draws the page's form (the signature) and a box over it.
    let ap = b"q 1 0 0 1 -72 -400 cm /Fm1 Do Q 0 g 0 0 50 50 re f";
    check(
        "a form of the page, drawn by an appearance with no resources",
        &stamp_page(ap, ""),
        &black_region(),
        Leak(&[PAINTED_MESSAGE], &[]),
    );
    // A name that nothing has is "could not check", in a page and in an appearance.
    for (what, bytes) in [
        ("an appearance", stamp_page(b"/Nope Do", "")),
        (
            "a page",
            drawn(&[b"/Nope Do\n".as_slice(), BOX].concat(), ""),
        ),
        (
            "a graphics state",
            drawn(&[b"/GSnope gs\n".as_slice(), BOX].concat(), ""),
        ),
        (
            "a font",
            drawn(
                &[b"BT /Fnope 12 Tf 300 420 Td (x) Tj ET\n".as_slice(), BOX].concat(),
                "",
            ),
        ),
        (
            "a pattern",
            drawn(&[b"/Pattern cs /Pnope scn\n".as_slice(), BOX].concat(), ""),
        ),
    ] {
        let r = cli(&bytes, Some(&black_region()), &[], &[]);
        assert_eq!(r.code, 2, "{what}\n{}", r.out);
        assert!(
            r.problems().iter().any(|p| p.contains("cannot be found")),
            "{what}\n{}",
            r.out
        );
    }
}

/// A text field with this value and an appearance that draws nothing, and the box in the content
/// of the page. The field has no name: a widget over a region may have no text at all (a name is
/// text too, re-review 8, I51).
fn field_page(value: &str, need_appearances: bool, ap: bool, rect: &str) -> Bytes {
    let mut fx = Fx::new(&[BENIGN, b"0 g 72 400 50 50 re f\n".as_slice()].concat());
    fx.page_extra.push_str(" /Annots [40 0 R]");
    fx.catalog_extra.push_str(" /AcroForm 49 0 R");
    let ap = if ap { " /AP << /N 41 0 R >>" } else { "" };
    fx.extra.insert(
        40,
        format!(
            "<< /Type /Annot /Subtype /Widget /FT /Tx {value} /DA (/Helv 9 Tf 0 g) \
             /Rect [{rect}] /P 3 0 R /F 4{ap} >>"
        )
        .into_bytes(),
    );
    fx.extra.insert(
        41,
        stream_obj(
            "/Type /XObject /Subtype /Form /BBox [0 0 50 50]",
            b"",
            false,
        ),
    );
    if ap.is_empty() {
        fx.extra.remove(&41);
    }
    let need = if need_appearances {
        " /NeedAppearances true"
    } else {
        ""
    };
    fx.extra.insert(
        49,
        format!("<< /Fields [40 0 R]{need} /DA (/Helv 9 Tf 0 g) >>").into_bytes(),
    );
    fx.build()
}

#[test]
fn a_widget_that_a_viewer_draws_again_from_its_value_shows_the_value() {
    let value = "/V (Ola Nordmann)";
    // The walk reports the text that a viewer draws from the value (the renderers of the x-ray
    // copy draw the appearance, which is empty, unless the form asks them to make it again).
    let leak = || Leak(&[BARE_MESSAGE, "text of a Widget annotation"], &[]);
    check(
        "NeedAppearances, a value and an empty appearance",
        &field_page(value, true, true, "72 400 122 450"),
        &black_region(),
        leak(),
    );
    check(
        "an empty appearance and a value",
        &field_page(value, false, true, "72 400 122 450"),
        &black_region(),
        leak(),
    );
    check(
        "no appearance and a value",
        &field_page(value, false, false, "72 400 122 450"),
        &black_region(),
        leak(),
    );
    // No text: what the viewer makes of it is not known.
    let r = cli(
        &field_page("", true, true, "72 400 122 450"),
        Some(&black_region()),
        &[],
        &[],
    );
    assert_eq!(r.code, 2, "{}", r.out);
    assert!(
        r.problems().iter().any(|p| p.contains("Widget annotation")),
        "{}",
        r.out
    );
    // A form that does not say NeedAppearances, with an appearance that has been drawn: the
    // appearance is what is drawn, and it is walked.
    check(
        "a value, an empty appearance, no NeedAppearances, elsewhere",
        &field_page(value, false, true, "300 300 350 350"),
        &black_region(),
        Clean,
    );
}

#[test]
fn a_rule_that_is_dashed_carries_a_picture_and_is_not_the_exception() {
    let rule = |setup: &str| {
        drawn(
            &[
                setup.as_bytes(),
                b"0.5 w 0 G 0 424 m 612 424 l S\n".as_slice(),
                BOX,
            ]
            .concat(),
            " /ExtGState << /GD << /D [[3 3] 0] >> /GS << /D [[] 0] >> /GA << /ca 0.5 >> \
             /GB << /BM /Multiply >> >>",
        )
    };
    check("a solid rule", &rule(""), &black_region(), Clean);
    for (what, setup) in [
        ("the d operator", "[3 3] 0 d\n"),
        ("the dash of a graphics state", "/GD gs\n"),
        ("a constant alpha below 1", "/GA gs\n"),
        ("a blend mode", "/GB gs\n"),
    ] {
        check(
            what,
            &rule(setup),
            &black_region(),
            Leak(&[PAINTED_MESSAGE], &[]),
        );
    }
    // A solid dash array is a solid line, and the dash is part of the state that q and Q keep.
    check(
        "an empty dash array",
        &rule("[] 0 d\n"),
        &black_region(),
        Clean,
    );
    check(
        "a dash that Q took back",
        &rule("q [3 3] 0 d Q\n"),
        &black_region(),
        Clean,
    );
    check(
        "a solid dash set by a state",
        &rule("[3 3] 0 d /GS gs\n"),
        &black_region(),
        Clean,
    );
    // Bars that cross the region through a clip that is the region (a barcode) carry a picture.
    let bars = |clip: &str| {
        let mut c = format!("q {clip} re W n 0 g\n");
        for i in 0..15 {
            c.push_str(&format!(
                "{:.1} 380 {:.1} 90 re f\n",
                74.0 + f64::from(i) * 3.1,
                0.8 + f64::from(i * 7 % 5) * 0.25
            ));
        }
        c.push_str("Q\n");
        drawn(&[c.as_bytes(), BOX].concat(), "")
    };
    check(
        "bars through a clip that is the region",
        &bars("72 400 50 50"),
        &black_region(),
        Leak(&[PAINTED_MESSAGE], &[]),
    );
    // Through a clip that reaches past the region they are still fifteen positions and widths:
    // only two rules across a region carry nothing (m30).
    check(
        "the same bars through a clip that reaches past the region",
        &bars("60 300 80 200"),
        &black_region(),
        Leak(&[PAINTED_MESSAGE], &[]),
    );
}

#[test]
fn a_stroke_of_a_point_paints_a_dot_with_a_round_cap() {
    let dots = {
        let mut c = String::from("1 J 3 w 0 0 1 RG 300 300 m 301 300 l\n");
        for i in 0..10 {
            c.push_str(&format!("{} {} m h\n", 78 + 4 * i, 408 + 3 * (i % 9)));
        }
        c.push_str("S\n");
        c
    };
    check(
        "dots of subpaths with no segment, and one far segment",
        &drawn(&[dots.as_bytes(), BOX].concat(), ""),
        &black_region(),
        Leak(&[PAINTED_MESSAGE], &[]),
    );
    // A lone move with no closing segment draws nothing in either renderer.
    check(
        "a lone move",
        &drawn(
            &[b"1 J 3 w 0 0 1 RG 100 420 m S\n".as_slice(), BOX].concat(),
            "",
        ),
        &black_region(),
        Clean,
    );
    check(
        "the same far away",
        &drawn(
            &[
                b"1 J 3 w 0 0 1 RG 300 300 m 301 300 l 400 400 m h S\n".as_slice(),
                BOX,
            ]
            .concat(),
            "",
        ),
        &black_region(),
        Clean,
    );
}

#[test]
fn work_that_is_done_before_the_walk_is_counted_against_its_budget() {
    // A tiling pattern whose content draws a form 60 times, which draws the next 60 times: the
    // scan for an image in it would read 60 to the fourth streams.
    let mut extra: Vec<(u32, Bytes)> = Vec::new();
    for lvl in 0..4u32 {
        let (body, res) = if lvl < 3 {
            (
                "/N Do\n".repeat(60),
                format!(" /Resources << /XObject << /N {} 0 R >> >>", 71 + lvl),
            )
        } else {
            ("0 0 m\n".to_owned(), String::new())
        };
        extra.push((
            70 + lvl,
            stream_obj(
                &format!("/Type /XObject /Subtype /Form /BBox [0 0 10 10]{res}"),
                body.as_bytes(),
                false,
            ),
        ));
    }
    let pattern = stream_obj(
        "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 10 10] /XStep 10 /YStep 10 \
         /Resources << /XObject << /N 70 0 R >> >>",
        "/N Do\n".repeat(60).as_bytes(),
        false,
    );
    let mut fx = Fx::new(
        &[
            BENIGN,
            b"/Pattern cs /P1 scn
"
            .as_slice(),
            BOX,
        ]
        .concat(),
    );
    fx.resources_extra.push_str(" /Pattern << /P1 19 0 R >>");
    fx.extra.insert(19, pattern);
    for (n, b) in extra {
        fx.extra.insert(n, b);
    }
    let bytes = fx.build();
    let started = std::time::Instant::now();
    let r = cli(
        &bytes,
        Some(&black_region()),
        &["--only", "images", "--walk-steps", "200000"],
        &[],
    );
    assert_eq!(r.code, 2, "{}", r.out);
    assert!(
        r.problems()
            .iter()
            .any(|p| p.contains("budget of 200000 steps")),
        "{}",
        r.out
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(20));
}
