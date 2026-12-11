//! Partial redaction of images (marks of kind `Partial`): only the samples under a mark go, through
//! the image's matrix whatever its turn or mirror; an image a region only partly covers, or one with
//! a mask, is cut so that no image lies under the region; what cannot be changed in part goes
//! whole. Each plan is worked out on the document as a save writes it (`redact::dry_run`), and its
//! result is read back here sample by sample with PDFium, and held to the self-check.

use std::os::raw::{c_int, c_uint};
use std::ptr;
use std::sync::OnceLock;

use partridge_engine::redact::{dry_run, Outcome};
use partridge_engine::selfcheck::scan;
use partridge_protocol::{
    CheckSpec, ForeignRedacts, ItemKind, Mark, MarkKind, NeedleKind, PlanSpec, ScrubSet, Verdict,
};
use partridge_testkit as kit;
use partridge_testkit::scrub::{file, s, v, O};
use pdfium_render::prelude::*;

fn pdfium() -> &'static Pdfium {
    static P: OnceLock<usize> = OnceLock::new();
    let at = *P.get_or_init(|| {
        let lib = Pdfium::pdfium_platform_library_name_at_path(&kit::pdfium_dir());
        let p: &'static Pdfium = Box::leak(Box::new(Pdfium::new(
            Pdfium::bind_to_library(&lib).expect("PDFium"),
        )));
        p as *const Pdfium as usize
    });
    // SAFETY: leaked above, alive for the process; the tests of this file run one at a time.
    unsafe { &*(at as *const Pdfium) }
}

/// One test at a time: PDFium is not to be used from two threads.
fn lock() -> std::sync::MutexGuard<'static, ()> {
    static L: OnceLock<std::sync::Mutex<()>> = OnceLock::new();
    L.get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// A one-page document (612 x 792) with `content`, the resources `resources`, and `extra` objects
/// (numbers from 10).
fn doc(content: &str, resources: &str, extra: Vec<(u32, O)>) -> Vec<u8> {
    let mut objs = vec![
        (1, v("<< /Type /Catalog /Pages 2 0 R >>")),
        (2, v("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")),
        (
            3,
            v(&format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << {resources} >> /Contents 4 0 R >>"
            )),
        ),
        (4, s("", content.as_bytes())),
    ];
    objs.extend(extra);
    file(&objs, "", false, &[])
}

/// An image stream of `w` by `h` samples with these dictionary entries (`/ColorSpace ...`).
fn image(w: u32, h: u32, entries: &str, data: &[u8]) -> O {
    s(
        &format!("/Type /XObject /Subtype /Image /Width {w} /Height {h} {entries}"),
        data,
    )
}

/// RGB samples where each sample tells its place: red its column, green its row, blue 77.
fn placed_rgb(w: u32, h: u32) -> Vec<u8> {
    let mut out = Vec::new();
    for y in 0..h {
        for x in 0..w {
            out.extend_from_slice(&[(x * 7 % 251) as u8, (y * 11 % 251) as u8, 77]);
        }
    }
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

fn objects(rect: [f32; 4]) -> Mark {
    Mark {
        page: 0,
        rect,
        kind: MarkKind::Objects,
        drawn: false,
    }
}

/// The plan of `marks` on `bytes` as a save writes them.
fn plan(bytes: &[u8], marks: Vec<Mark>) -> Outcome {
    plan_filled(bytes, marks, [0, 0, 0])
}

fn plan_filled(bytes: &[u8], marks: Vec<Mark>, fill: [u8; 3]) -> Outcome {
    let p = pdfium();
    let d = p
        .load_pdf_from_byte_slice(bytes, None)
        .expect("the input loads");
    let written = partridge_engine::save::serialise_clean_in_engine(p, &d, None, &mut |_| {})
        .expect("the input is written");
    drop(d);
    let spec = PlanSpec {
        marks,
        fill,
        flatten_refused: false,
        clear_shared_fields: false,
        foreign: ForeignRedacts::Keep,
    };
    dry_run(p, &written, &spec, ScrubSet::NONE, &mut |_| {}).expect("a plan")
}

/// One image of a page as PDFium reads it.
#[derive(Debug, Clone)]
struct Img {
    /// `[a, b, c, d, e, f]`.
    m: [f64; 6],
    w: u32,
    h: u32,
    rgb: Vec<u8>,
    /// The SHA-256 of its stored data.
    data: [u8; 32],
    filters: Vec<String>,
}

/// The images on page `page` (of the page itself, not inside forms).
fn images(bytes: &[u8], page: u16) -> Vec<Img> {
    let p = pdfium();
    let b = p.bindings();
    let d = p.load_pdf_from_byte_slice(bytes, None).expect("loads");
    let h = partridge_engine::annots::raw_document(&d).expect("handle");
    let mut out = Vec::new();
    // SAFETY (the calls below): the document is alive; the page is closed at the end; every
    // bitmap is destroyed.
    unsafe {
        let pg = b.FPDF_LoadPage(h, c_int::from(page));
        assert!(!pg.is_null());
        for i in 0..b.FPDFPage_CountObjects(pg) {
            let o = b.FPDFPage_GetObject(pg, i);
            if b.FPDFPageObj_GetType(o) != 3 {
                continue;
            }
            let mut m = FS_MATRIX {
                a: 0.0,
                b: 0.0,
                c: 0.0,
                d: 0.0,
                e: 0.0,
                f: 0.0,
            };
            b.FPDFPageObj_GetMatrix(o, &mut m);
            let bm = b.FPDFImageObj_GetBitmap(o);
            assert!(!bm.is_null());
            let (w, hh, stride, format) = (
                b.FPDFBitmap_GetWidth(bm) as usize,
                b.FPDFBitmap_GetHeight(bm) as usize,
                b.FPDFBitmap_GetStride(bm) as usize,
                b.FPDFBitmap_GetFormat(bm),
            );
            let bpp = match format {
                1 => 1,
                2 => 3,
                _ => 4,
            };
            let buf =
                std::slice::from_raw_parts(b.FPDFBitmap_GetBuffer(bm).cast::<u8>(), stride * hh);
            let mut rgb = Vec::new();
            for y in 0..hh {
                for x in 0..w {
                    let px = &buf[y * stride + x * bpp..];
                    if bpp == 1 {
                        rgb.extend_from_slice(&[px[0]; 3]);
                    } else {
                        rgb.extend_from_slice(&[px[2], px[1], px[0]]);
                    }
                }
            }
            b.FPDFBitmap_Destroy(bm);
            let len = b.FPDFImageObj_GetImageDataRaw(o, ptr::null_mut(), 0) as usize;
            let mut raw = vec![0u8; len];
            b.FPDFImageObj_GetImageDataRaw(o, raw.as_mut_ptr().cast(), len as _);
            let mut data = [0u8; 32];
            data.copy_from_slice(ring::digest::digest(&ring::digest::SHA256, &raw).as_ref());
            let mut filters = Vec::new();
            for k in 0..b.FPDFImageObj_GetImageFilterCount(o) {
                let mut name = vec![0u8; 64];
                let got =
                    b.FPDFImageObj_GetImageFilter(o, k, name.as_mut_ptr().cast(), 64) as usize;
                name.truncate(got.saturating_sub(1));
                filters.push(String::from_utf8_lossy(&name).into_owned());
            }
            let (mut pw, mut ph) = (0 as c_uint, 0 as c_uint);
            b.FPDFImageObj_GetImagePixelSize(o, &mut pw, &mut ph);
            assert_eq!((pw as usize, ph as usize), (w, hh));
            out.push(Img {
                m: [m.a, m.b, m.c, m.d, m.e, m.f].map(f64::from),
                w: w as u32,
                h: hh as u32,
                rgb,
                data,
                filters,
            });
        }
        b.FPDF_ClosePage(pg);
    }
    out
}

fn apply(m: &[f64; 6], x: f64, y: f64) -> (f64, f64) {
    (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5])
}

/// The bounds on the page of sample `(x, y)` (row 0 the top) of an image drawn with `m`.
fn square(m: &[f64; 6], w: u32, h: u32, x: u32, y: u32) -> [f64; 4] {
    let (wf, hf) = (f64::from(w), f64::from(h));
    let (u0, u1) = (f64::from(x) / wf, f64::from(x + 1) / wf);
    let (v0, v1) = (1.0 - f64::from(y + 1) / hf, 1.0 - f64::from(y) / hf);
    let p = [
        apply(m, u0, v0),
        apply(m, u1, v0),
        apply(m, u0, v1),
        apply(m, u1, v1),
    ];
    [
        p.iter().map(|q| q.0).fold(f64::INFINITY, f64::min),
        p.iter().map(|q| q.1).fold(f64::INFINITY, f64::min),
        p.iter().map(|q| q.0).fold(f64::NEG_INFINITY, f64::max),
        p.iter().map(|q| q.1).fold(f64::NEG_INFINITY, f64::max),
    ]
}

fn meets(a: [f64; 4], r: [f32; 4], grow: f64) -> bool {
    let r = [
        f64::from(r[0]) - grow,
        f64::from(r[1]) - grow,
        f64::from(r[2]) + grow,
        f64::from(r[3]) + grow,
    ];
    a[0] <= r[2] && r[0] <= a[2] && a[1] <= r[3] && r[1] <= a[3]
}

/// The blanked image `after` is `before` with every sample whose square meets a region grown by a
/// point in the fill colour, and every other sample as it was; at least one sample went.
fn assert_blanked(before: &Img, after: &Img, regions: &[[f32; 4]], fill: [u8; 3]) {
    assert_eq!((before.w, before.h), (after.w, after.h));
    for k in 0..6 {
        assert!((before.m[k] - after.m[k]).abs() < 0.01, "same matrix");
    }
    let mut went = 0;
    for y in 0..before.h {
        for x in 0..before.w {
            let i = ((y * before.w + x) * 3) as usize;
            let sq = square(&before.m, before.w, before.h, x, y);
            let got = &after.rgb[i..i + 3];
            if regions.iter().any(|r| meets(sq, *r, 1.0)) {
                assert_eq!(got, fill.as_slice(), "sample {x},{y} under the mark");
                went += 1;
            } else {
                assert_eq!(
                    got,
                    &before.rgb[i..i + 3],
                    "sample {x},{y} outside the mark"
                );
            }
        }
    }
    assert!(went > 0, "some samples went");
}

fn verdict(o: &Outcome) -> &Verdict {
    &o.plan.verdict
}

fn result(o: &Outcome) -> &[u8] {
    o.result.as_deref().unwrap_or_else(|| {
        panic!(
            "the plan applies: {:?} {:?}",
            o.plan.refusals, o.plan.verdict
        )
    })
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && hay.windows(needle.len()).any(|w| w == needle)
}

/// An upright RGB picture of 40 x 20 samples on 200 x 100 points at (100, 500).
fn upright() -> Vec<u8> {
    doc(
        "q 200 0 0 100 100 500 cm /Im1 Do Q",
        "/XObject << /Im1 10 0 R >>",
        vec![(
            10,
            image(
                40,
                20,
                "/ColorSpace /DeviceRGB /BitsPerComponent 8",
                &placed_rgb(40, 20),
            ),
        )],
    )
}

#[test]
fn a_partial_mark_blanks_only_the_samples_under_it_and_the_rest_of_the_picture_stays() {
    let _l = lock();
    let input = upright();
    let before = images(&input, 0);
    let region = [140.0, 530.0, 180.0, 560.0];
    let o = plan(&input, vec![partial(region)]);
    assert!(
        verdict(&o).is_clean(),
        "{:?} {:?}",
        o.plan.verdict,
        o.plan.refusals
    );
    let out = result(&o);
    let after = images(out, 0);
    assert_eq!(after.len(), 1, "one picture still");
    assert_blanked(&before[0], &after[0], &[region], [0, 0, 0]);
    // The plan names one picture, and the part of it that goes (not the whole picture).
    assert_eq!(o.plan.items.len(), 1);
    assert_eq!(o.plan.items[0].kind, ItemKind::Pixels);
    let r = o.plan.items[0].rect;
    assert!(r[2] - r[0] < 60.0 && r[3] - r[1] < 50.0, "{r:?}");
    // The needles: the stored data and the decoded samples of the old picture; neither is in the
    // result, and the self-check of the result says clean with them.
    let hashes: Vec<&[u8]> = o
        .plan
        .spec
        .needles
        .iter()
        .filter(|n| n.kind == NeedleKind::ImageSha256)
        .map(|n| n.bytes.as_slice())
        .collect();
    let samples = ring::digest::digest(&ring::digest::SHA256, &placed_rgb(40, 20));
    assert!(
        hashes.contains(&samples.as_ref()),
        "the samples are a needle"
    );
    assert!(hashes.contains(&before[0].data.as_slice()));
    assert!(!contains(out, &placed_rgb(40, 20)[..120]));
    assert_eq!(scan(out, &o.plan.spec), Verdict::Clean);
}

/// A picture of samples that tell their place, drawn with `m` (a, b, c, d, e, f).
fn drawn_with(m: [f32; 6]) -> Vec<u8> {
    doc(
        &format!(
            "q {} {} {} {} {} {} cm /Im1 Do Q",
            m[0], m[1], m[2], m[3], m[4], m[5]
        ),
        "/XObject << /Im1 10 0 R >>",
        vec![(
            10,
            image(
                30,
                24,
                "/ColorSpace /DeviceRGB /BitsPerComponent 8",
                &placed_rgb(30, 24),
            ),
        )],
    )
}

#[test]
fn mirrored_and_turned_pictures_lose_exactly_the_samples_the_mark_covers() {
    let _l = lock();
    // Upright, mirrored left to right, upside down, both, a quarter turn each way, and 30 degrees.
    let (c, s30) = (0.866_025_4_f32 * 150.0, 0.5_f32 * 150.0);
    let cases: [([f32; 6], [f32; 4]); 7] = [
        (
            [150.0, 0.0, 0.0, 120.0, 100.0, 400.0],
            [110.0, 490.0, 150.0, 510.0],
        ),
        (
            [-150.0, 0.0, 0.0, 120.0, 250.0, 400.0],
            [110.0, 490.0, 150.0, 510.0],
        ),
        (
            [150.0, 0.0, 0.0, -120.0, 100.0, 520.0],
            [110.0, 490.0, 150.0, 510.0],
        ),
        (
            [-150.0, 0.0, 0.0, -120.0, 250.0, 520.0],
            [110.0, 490.0, 150.0, 510.0],
        ),
        (
            [0.0, 150.0, -120.0, 0.0, 220.0, 400.0],
            [110.0, 520.0, 140.0, 540.0],
        ),
        (
            [0.0, -150.0, 120.0, 0.0, 100.0, 550.0],
            [110.0, 520.0, 140.0, 540.0],
        ),
        (
            [c, s30, -s30 * 0.8, c * 0.8, 200.0, 300.0],
            [230.0, 360.0, 260.0, 380.0],
        ),
    ];
    for (m, region) in cases {
        let input = drawn_with(m);
        let before = images(&input, 0);
        let o = plan(&input, vec![partial(region)]);
        assert!(verdict(&o).is_clean(), "{m:?}: {:?}", o.plan.verdict);
        let out = result(&o);
        let after = images(out, 0);
        assert_eq!(after.len(), 1, "{m:?}: blanked, not cut");
        assert_blanked(&before[0], &after[0], &[region], [0, 0, 0]);
        assert_eq!(scan(out, &o.plan.spec), Verdict::Clean, "{m:?}");
    }
}

#[test]
fn a_picture_the_mark_runs_off_is_cut_so_that_no_picture_lies_under_it() {
    let _l = lock();
    let input = upright();
    let before = images(&input, 0);
    // Over the right edge of the picture (100..300), and over its middle across its height.
    for region in [[260.0, 530.0, 340.0, 560.0], [180.0, 480.0, 220.0, 620.0]] {
        let o = plan(&input, vec![partial(region)]);
        assert!(
            verdict(&o).is_clean(),
            "{region:?}: {:?} {:?}",
            o.plan.verdict,
            o.plan.refusals
        );
        let out = result(&o);
        let after = images(out, 0);
        assert!(!after.is_empty() && after.len() <= 4, "{}", after.len());
        // No piece meets the region (grown by a point); every sample of every piece is the sample
        // of the old picture drawn at the same place.
        let inv = invert(&before[0].m);
        for piece in &after {
            for y in 0..piece.h {
                for x in 0..piece.w {
                    let sq = square(&piece.m, piece.w, piece.h, x, y);
                    assert!(
                        !meets(sq, region, 1.0),
                        "{region:?}: a piece under the mark"
                    );
                    let (cx, cy) = ((sq[0] + sq[2]) / 2.0, (sq[1] + sq[3]) / 2.0);
                    let (u, v) = apply(&inv, cx, cy);
                    let ox = (u * f64::from(before[0].w)).floor() as u32;
                    let oy = ((1.0 - v) * f64::from(before[0].h)).floor() as u32;
                    let i = ((y * piece.w + x) * 3) as usize;
                    let j = ((oy * before[0].w + ox) * 3) as usize;
                    assert_eq!(&piece.rgb[i..i + 3], &before[0].rgb[j..j + 3]);
                }
            }
        }
        assert_eq!(scan(out, &o.plan.spec), Verdict::Clean);
    }
}

fn invert(m: &[f64; 6]) -> [f64; 6] {
    let [a, b, c, d, e, f] = *m;
    let det = a * d - b * c;
    [
        d / det,
        -b / det,
        -c / det,
        a / det,
        (c * f - d * e) / det,
        (b * e - a * f) / det,
    ]
}

/// The corpus case `name` (the plain variant) and its regions in user space.
fn case(name: &str) -> (Vec<u8>, Vec<[f32; 4]>) {
    let c = kit::redact::corpus_cases()
        .into_iter()
        .find(|c| c.name == name)
        .unwrap_or_else(|| panic!("{name}"));
    let regions = c
        .marks
        .regions
        .iter()
        .map(|r| r.rect.map(|v| v as f32))
        .collect();
    (c.pdf, regions)
}

#[test]
fn a_secret_in_a_soft_mask_goes_with_the_samples_it_shapes() {
    let _l = lock();
    // A flat image whose soft mask draws a cross: the mark covers the middle of it.
    let (input, regions) = case("image-soft-mask.plain");
    let mask = kit::redact::corpus_cases()
        .into_iter()
        .find(|c| c.name == "image-soft-mask.plain")
        .unwrap()
        .marks
        .image_sha256;
    let o = plan(&input, regions.iter().map(|r| partial(*r)).collect());
    assert!(
        verdict(&o).is_clean(),
        "{:?} {:?}",
        o.plan.verdict,
        o.plan.refusals
    );
    let out = result(&o);
    // Cut: no picture under the region, and the pieces keep their own alpha (a soft mask each,
    // or none where they are opaque). The picture was cut, not taken away whole.
    let pieces = images(out, 0);
    assert!(!pieces.is_empty(), "the pieces around the region stay");
    assert!(
        contains(out, b"/SMask"),
        "the pieces keep the alpha of their samples"
    );
    for piece in pieces {
        for y in 0..piece.h {
            for x in 0..piece.w {
                for r in &regions {
                    assert!(!meets(square(&piece.m, piece.w, piece.h, x, y), *r, 1.0));
                }
            }
        }
    }
    // The old soft mask (its samples) is nowhere in the file, as the corpus needle says.
    let spec = CheckSpec {
        needles: mask
            .iter()
            .map(|h| partridge_protocol::Needle {
                kind: NeedleKind::ImageSha256,
                bytes: (0..32)
                    .map(|i| u8::from_str_radix(&h[i * 2..i * 2 + 2], 16).unwrap())
                    .collect(),
            })
            .collect(),
        ..o.plan.spec.clone()
    };
    assert_eq!(scan(out, &spec), Verdict::Clean);
}

#[test]
fn pictures_of_every_kind_are_blanked_and_stored_without_loss_as_flate() {
    let _l = lock();
    // JPEG (gray), JPEG 2000, JBIG2, CCITT: the corpus; 16-bit RGB, indexed and CMYK: made here.
    let mut inputs: Vec<(String, Vec<u8>, Vec<[f32; 4]>)> = Vec::new();
    for name in [
        "image-jpeg.plain",
        "image-jpx.plain",
        "image-jbig2.plain",
        "image-ccitt.plain",
        "image-two-colours.plain",
    ] {
        let (pdf, regions) = case(name);
        inputs.push((name.to_string(), pdf, regions));
    }
    let wide: Vec<u8> = placed_rgb(20, 20)
        .iter()
        .flat_map(|v| [*v, v.wrapping_mul(3)])
        .collect();
    let cmyk: Vec<u8> = (0..20 * 20)
        .flat_map(|i: u32| [(i % 200) as u8, (i * 3 % 256) as u8, 30, (i / 3 % 60) as u8])
        .collect();
    let indexed: Vec<u8> = (0..20 * 20).map(|i: u32| (i % 4) as u8).collect();
    // Red and green the same in every sample, blue not: a colour picture, not a gray one.
    let red_green: Vec<u8> = (0..20 * 20)
        .flat_map(|i: u32| [(i % 200) as u8, (i % 200) as u8, (i % 200) as u8 ^ 0x55])
        .collect();
    for (name, entries, data) in [
        (
            "red-green",
            "/ColorSpace /DeviceRGB /BitsPerComponent 8".to_string(),
            red_green,
        ),
        (
            "rgb16",
            "/ColorSpace /DeviceRGB /BitsPerComponent 16".to_string(),
            wide,
        ),
        (
            "cmyk",
            "/ColorSpace /DeviceCMYK /BitsPerComponent 8".to_string(),
            cmyk,
        ),
        (
            "indexed",
            "/ColorSpace [/Indexed /DeviceRGB 3 <FF000000FF000000FFFFFF00>] /BitsPerComponent 8"
                .to_string(),
            indexed,
        ),
    ] {
        let pdf = doc(
            "q 100 0 0 100 100 500 cm /Im1 Do Q",
            "/XObject << /Im1 10 0 R >>",
            vec![(10, image(20, 20, &entries, &data))],
        );
        inputs.push((name.to_string(), pdf, vec![[130.0, 530.0, 160.0, 560.0]]));
    }
    for (name, input, regions) in inputs {
        let before = images(&input, 0);
        assert_eq!(before.len(), 1, "{name}");
        let o = plan(&input, regions.iter().map(|r| partial(*r)).collect());
        assert!(verdict(&o).is_clean(), "{name}: {:?}", o.plan.verdict);
        let out = result(&o);
        let after = images(out, 0);
        assert_eq!(after.len(), 1, "{name}: blanked");
        assert_eq!(after[0].filters, ["FlateDecode"], "{name}");
        assert_blanked(&before[0], &after[0], &regions, [0, 0, 0]);
        assert!(
            !contains(out, b"DCTDecode")
                && !contains(out, b"JPXDecode")
                && !contains(out, b"JBIG2"),
            "{name}: the old picture is gone"
        );
        assert_ne!(before[0].data, after[0].data);
        assert_eq!(scan(out, &o.plan.spec), Verdict::Clean, "{name}");
    }
}

#[test]
fn a_fill_that_is_not_gray_turns_a_gray_picture_into_colour() {
    let _l = lock();
    let (input, regions) = case("image-jpeg.plain");
    let before = images(&input, 0);
    let o = plan_filled(
        &input,
        regions.iter().map(|r| partial(*r)).collect(),
        [200, 30, 40],
    );
    assert!(
        verdict(&o).is_clean(),
        "{:?} {:?}",
        o.plan.verdict,
        o.plan.refusals
    );
    let after = images(result(&o), 0);
    assert_blanked(&before[0], &after[0], &regions, [200, 30, 40]);
}

#[test]
fn what_cannot_be_changed_in_part_goes_whole() {
    let _l = lock();
    let rgb = placed_rgb(40, 20);
    let region = [140.0, 530.0, 180.0, 560.0];
    let picture = |entries: &str| {
        image(
            40,
            20,
            &format!("/ColorSpace /DeviceRGB /BitsPerComponent 8{entries}"),
            &rgb,
        )
    };
    let cases: Vec<(&str, Vec<u8>)> = vec![
        // In a layer (optional content on the image), and with a /Decode array.
        (
            "optional content",
            doc(
                "q 200 0 0 100 100 500 cm /Im1 Do Q",
                "/XObject << /Im1 10 0 R >>",
                vec![
                    (10, picture(" /OC 11 0 R")),
                    (11, v("<< /Type /OCG /Name (Layer) >>")),
                ],
            ),
        ),
        (
            "decode",
            doc(
                "q 200 0 0 100 100 500 cm /Im1 Do Q",
                "/XObject << /Im1 10 0 R >>",
                vec![(10, picture(" /Decode [1 0 1 0 1 0]"))],
            ),
        ),
        // Drawn half transparent: a new picture would be drawn opaque.
        (
            "transparency",
            doc(
                "q /G1 gs 200 0 0 100 100 500 cm /Im1 Do Q",
                "/XObject << /Im1 10 0 R >> /ExtGState << /G1 << /ca 0.5 /CA 0.5 >> >>",
                vec![(10, picture(""))],
            ),
        ),
        // Clipped by a circle-ish shape: a new picture has no clip.
        (
            "clip",
            doc(
                "q 120 520 m 280 520 l 200 590 l h W n 200 0 0 100 100 500 cm /Im1 Do Q",
                "/XObject << /Im1 10 0 R >>",
                vec![(10, picture(""))],
            ),
        ),
        // An inline image, a stencil mask, an image in a form.
        ("inline", case("image-inline.plain").0),
        ("stencil", case("image-stencil.plain").0),
        ("in a form", case("image-in-form.plain").0),
    ];
    for (name, input) in cases {
        let regions = if ["inline", "stencil", "in a form"].contains(&name) {
            case(&format!(
                "image-{}.plain",
                if name == "in a form" { "in-form" } else { name }
            ))
            .1
        } else {
            vec![region]
        };
        let o = plan(&input, regions.iter().map(|r| partial(*r)).collect());
        assert!(verdict(&o).is_clean(), "{name}: {:?}", o.plan.verdict);
        let out = result(&o);
        // Nothing of a picture is left on the page (the one inside a form went with the form).
        assert!(images(out, 0).is_empty(), "{name}: the picture went whole");
    }
}

#[test]
fn a_whole_object_mark_over_a_picture_takes_it_whole_even_beside_a_partial_one() {
    let _l = lock();
    let input = upright();
    let o = plan(
        &input,
        vec![
            partial([140.0, 530.0, 160.0, 550.0]),
            objects([250.0, 530.0, 270.0, 550.0]),
        ],
    );
    assert!(
        verdict(&o).is_clean(),
        "{:?} {:?}",
        o.plan.verdict,
        o.plan.refusals
    );
    assert!(images(result(&o), 0).is_empty());
    // Two marks that overlap, one of each kind, are one region of whole objects.
    let o = plan(
        &input,
        vec![
            partial([140.0, 530.0, 160.0, 550.0]),
            objects([150.0, 540.0, 170.0, 560.0]),
        ],
    );
    assert!(images(result(&o), 0).is_empty());
}

#[test]
fn a_picture_drawn_twice_keeps_its_other_placement_and_the_plan_names_it() {
    let _l = lock();
    let (input, regions) = case("image-reused.plain");
    let before = images(&input, 0);
    let o = plan(&input, regions.iter().map(|r| partial(*r)).collect());
    assert!(
        verdict(&o).is_clean(),
        "{:?} {:?}",
        o.plan.verdict,
        o.plan.refusals
    );
    let out = result(&o);
    let after = images(out, 0);
    // The marked placement is blanked, the other one on the page is the old picture.
    assert_eq!(after.len(), 2);
    assert!(after
        .iter()
        .any(|a| a.rgb == before[1].rgb && (a.m[4] - before[1].m[4]).abs() < 0.01));
    assert_blanked(&before[0], &after[0], &regions, [0, 0, 0]);
    // The pages that still show it are named, and its samples are no needle of the result (the
    // hash of the data the copy stored may stay: the rewrite stores it again with Flate alone, so
    // nothing has it).
    assert_eq!(o.plan.also_on, vec![0, 1]);
    let samples = ring::digest::digest(&ring::digest::SHA256, &before[1].rgb);
    let gray: Vec<u8> = before[1].rgb.chunks(3).map(|p| p[0]).collect();
    let gray = ring::digest::digest(&ring::digest::SHA256, &gray);
    assert!(o
        .plan
        .spec
        .needles
        .iter()
        .all(|n| n.bytes != samples.as_ref() && n.bytes != gray.as_ref()));
    assert_eq!(scan(out, &o.plan.spec), Verdict::Clean);
}

#[test]
fn text_over_a_scanned_page_goes_and_the_scan_keeps_all_but_the_mark() {
    let _l = lock();
    let (input, regions) = case("text-ocr-invisible.plain");
    let before = images(&input, 0);
    let o = plan(&input, regions.iter().map(|r| partial(*r)).collect());
    assert!(
        verdict(&o).is_clean(),
        "{:?} {:?}",
        o.plan.verdict,
        o.plan.refusals
    );
    let after = images(result(&o), 0);
    assert_eq!(after.len(), 1, "the scan stays, blanked");
    assert_blanked(&before[0], &after[0], &regions, [0, 0, 0]);
    assert!(o.plan.items.iter().any(|i| i.kind == ItemKind::Text));
}

#[test]
fn a_picture_that_does_not_read_back_as_it_was_written_goes_whole() {
    let _l = lock();
    let input = upright();
    partridge_engine::redact::pixels::spoil_next_read_back_for_tests();
    let o = plan(&input, vec![partial([140.0, 530.0, 180.0, 560.0])]);
    assert!(
        verdict(&o).is_clean(),
        "{:?} {:?}",
        o.plan.verdict,
        o.plan.refusals
    );
    assert!(images(result(&o), 0).is_empty(), "the picture went whole");
    // The plan names the whole picture.
    let r = o.plan.items[0].rect;
    assert!((r[2] - r[0] - 200.0).abs() < 0.5, "{r:?}");
}

/// The check of the result of a plan, against regions of the test's own.
fn check_regions(out: &[u8], regions: &[[f32; 4]]) -> Verdict {
    let spec = CheckSpec {
        scrub: ScrubSet::NONE,
        needles: Vec::new(),
        regions: regions
            .iter()
            .map(|r| partridge_protocol::CheckRegion {
                page: 0,
                rect: *r,
                fill: [0, 0, 0],
            })
            .collect(),
    };
    partridge_engine::selfcheck::check(pdfium(), out, &spec, &mut |_| {})
}

fn found_image(v: &Verdict) -> bool {
    matches!(v, Verdict::Found(f) if f.iter().any(|f| f.place == partridge_protocol::Place::RegionImage))
}

#[test]
fn the_check_finds_samples_blanked_in_the_wrong_rows_or_columns() {
    let _l = lock();
    // A mirrored, upside-down picture blanked under one region: held to that region it is clean;
    // held to the same region one row of samples off (as blanking the rows of an upright picture
    // would leave it), or to its mirror image, it is not.
    let input = drawn_with([-150.0, 0.0, 0.0, -120.0, 250.0, 520.0]);
    let region = [110.0, 450.0, 150.0, 470.0];
    let o = plan(&input, vec![partial(region)]);
    let out = result(&o).to_vec();
    assert_eq!(check_regions(&out, &[region]), Verdict::Clean);
    for wrong in [
        [110.0, 440.0, 150.0, 460.0],
        [110.0, 460.0, 150.0, 480.0],
        [200.0, 450.0, 240.0, 470.0],
        [110.0, 450.0, 150.0, 470.0].map(|v: f32| v + 6.0),
    ] {
        assert!(found_image(&check_regions(&out, &[wrong])), "{wrong:?}");
    }
}

#[test]
fn the_check_holds_a_picture_under_a_region_to_hold_all_of_it_with_no_clip() {
    let _l = lock();
    // Pictures all of the fill colour, so that only where they lie can be wrong. Each document is
    // first written by a plan of a mark far from them, so that it is in the shape the check reads.
    let black = vec![0u8; 10 * 10 * 3];
    let make = |content: &str| {
        let input = doc(
            content,
            "/XObject << /Im1 10 0 R >>",
            vec![(
                10,
                image(10, 10, "/ColorSpace /DeviceRGB /BitsPerComponent 8", &black),
            )],
        );
        let o = plan(&input, vec![objects([500.0, 20.0, 520.0, 40.0])]);
        result(&o).to_vec()
    };
    let whole = make("q 100 0 0 100 100 500 cm /Im1 Do Q");
    // Inside the picture: like a page background; also up to its very edges (and only up to
    // them: a point past the top or the right edge is its edge in the region).
    assert_eq!(
        check_regions(&whole, &[[120.0, 520.0, 180.0, 580.0]]),
        Verdict::Clean
    );
    assert_eq!(
        check_regions(&whole, &[[100.0, 500.0, 200.0, 600.0]]),
        Verdict::Clean
    );
    assert!(found_image(&check_regions(
        &whole,
        &[[120.0, 520.0, 180.0, 601.0]]
    )));
    assert!(found_image(&check_regions(
        &whole,
        &[[120.0, 520.0, 201.0, 580.0]]
    )));
    // Over its edge (the edge is a shape in the region), and over a corner.
    assert!(found_image(&check_regions(
        &whole,
        &[[150.0, 520.0, 250.0, 580.0]]
    )));
    assert!(found_image(&check_regions(
        &whole,
        &[[150.0, 550.0, 250.0, 650.0]]
    )));
    // Clipped into the region: the clip is a shape there.
    let clipped = make("q 100 500 70 100 re W n 100 0 0 100 100 500 cm /Im1 Do Q");
    assert!(found_image(&check_regions(
        &clipped,
        &[[120.0, 520.0, 180.0, 580.0]]
    )));
    // Turned a quarter (x 100..200, y 500..600): inside it, and over its top edge, which is the
    // edge of its own width.
    let turned = make("q 0 100 -100 0 200 500 cm /Im1 Do Q");
    assert_eq!(
        check_regions(&turned, &[[120.0, 520.0, 180.0, 580.0]]),
        Verdict::Clean
    );
    assert!(found_image(&check_regions(
        &turned,
        &[[120.0, 550.0, 180.0, 650.0]]
    )));
    assert!(found_image(&check_regions(
        &turned,
        &[[50.0, 520.0, 150.0, 580.0]]
    )));
    // Clipped by a box that holds the region: no shape in it.
    let wide = make("q 110 510 100 80 re W n 100 0 0 100 100 500 cm /Im1 Do Q");
    assert_eq!(
        check_regions(&wide, &[[120.0, 520.0, 180.0, 580.0]]),
        Verdict::Clean
    );
    // The same inside a form: the check does not place a clip of a form's content, so it cannot
    // tell that the clip holds the region (stricter than it need be, never looser).
    let input = doc(
        "q /Fm1 Do Q",
        "/XObject << /Fm1 11 0 R >>",
        vec![
            (
                10,
                image(10, 10, "/ColorSpace /DeviceRGB /BitsPerComponent 8", &black),
            ),
            (
                11,
                s(
                    "/Type /XObject /Subtype /Form /BBox [0 0 612 792] /Resources << /XObject << /Im1 10 0 R >> >>",
                    b"q 110 510 100 80 re W n 100 0 0 100 100 500 cm /Im1 Do Q",
                ),
            ),
        ],
    );
    let in_form = result(&plan(&input, vec![objects([500.0, 20.0, 520.0, 40.0])])).to_vec();
    assert!(found_image(&check_regions(
        &in_form,
        &[[120.0, 520.0, 180.0, 580.0]]
    )));
}

#[test]
fn a_clip_that_holds_the_whole_picture_is_no_reason_to_take_it_whole() {
    let _l = lock();
    let rgb = placed_rgb(40, 20);
    let region = [140.0, 530.0, 180.0, 560.0];
    let with_clip = |clip: &str| {
        doc(
            &format!("q {clip} re W n 200 0 0 100 100 500 cm /Im1 Do Q"),
            "/XObject << /Im1 10 0 R >>",
            vec![(
                10,
                image(40, 20, "/ColorSpace /DeviceRGB /BitsPerComponent 8", &rgb),
            )],
        )
    };
    // A box round the whole picture: blanked as if there were no clip.
    let input = with_clip("90 490 220 120");
    let before = images(&input, 0);
    let o = plan(&input, vec![partial(region)]);
    assert!(
        verdict(&o).is_clean(),
        "{:?} {:?}",
        o.plan.verdict,
        o.plan.refusals
    );
    let after = images(result(&o), 0);
    assert_eq!(after.len(), 1, "blanked");
    assert_blanked(&before[0], &after[0], &[region], [0, 0, 0]);
    // A box that cuts the picture: a new picture has no clip, so it would show more; it goes
    // whole.
    let input = with_clip("120 510 150 80");
    let o = plan(&input, vec![partial(region)]);
    assert!(
        verdict(&o).is_clean(),
        "{:?} {:?}",
        o.plan.verdict,
        o.plan.refusals
    );
    assert!(images(result(&o), 0).is_empty(), "taken whole");
}

#[test]
fn a_mark_that_runs_off_the_page_is_held_to_the_part_on_it() {
    let _l = lock();
    // A scan that fills the page, and a mark over its left edge and 20 points past it.
    let rgb = placed_rgb(61, 79);
    let input = doc(
        "q 612 0 0 792 0 0 cm /Im1 Do Q",
        "/XObject << /Im1 10 0 R >>",
        vec![(
            10,
            image(61, 79, "/ColorSpace /DeviceRGB /BitsPerComponent 8", &rgb),
        )],
    );
    let mark = [-20.0, 400.0, 30.0, 450.0];
    let o = plan(&input, vec![partial(mark)]);
    assert!(
        verdict(&o).is_clean(),
        "{:?} {:?}",
        o.plan.verdict,
        o.plan.refusals
    );
    // The region of the check is the part on the page; the scan holds it and is blanked there.
    let regions: Vec<[f32; 4]> = o.plan.spec.regions.iter().map(|r| r.rect).collect();
    assert_eq!(regions, vec![[0.0, 400.0, 30.0, 450.0]]);
    let after = images(result(&o), 0);
    assert_eq!(after.len(), 1, "blanked, not cut");
    assert_blanked(&images(&input, 0)[0], &after[0], &regions, [0, 0, 0]);
    // A page that is made flat instead (it fills with a pattern that draws an image): the flat
    // image holds the part of the mark on the page, and the result is clean.
    let (input, _) = case("image-in-pattern.plain");
    let p = pdfium();
    let d = p.load_pdf_from_byte_slice(&input, None).unwrap();
    let written =
        partridge_engine::save::serialise_clean_in_engine(p, &d, None, &mut |_| {}).unwrap();
    drop(d);
    let spec = PlanSpec {
        marks: vec![partial(mark)],
        fill: [0, 0, 0],
        flatten_refused: true,
        clear_shared_fields: false,
        foreign: ForeignRedacts::Keep,
    };
    let o = dry_run(p, &written, &spec, ScrubSet::NONE, &mut |_| {}).unwrap();
    assert_eq!(o.plan.flattened, vec![0]);
    assert!(
        verdict(&o).is_clean(),
        "{:?} {:?}",
        o.plan.verdict,
        o.plan.refusals
    );
    // Nothing of a mark on the page: no region to check, no box.
    let o = plan(&upright(), vec![partial([-80.0, 400.0, -10.0, 450.0])]);
    assert!(o.plan.spec.regions.is_empty());
}

#[test]
fn a_picture_the_mark_takes_all_of_or_that_would_not_change_goes_whole() {
    let _l = lock();
    // A picture exactly under the mark, and a black one under it in the same place (the box of
    // the redaction would be its twin): both go whole, so neither is left with the data the check
    // looks for.
    let rgb = placed_rgb(16, 16);
    let input = doc(
        "q 50 0 0 50 72 400 cm /ImS Do Q q 50 0 0 50 72 400 cm /ImB Do Q",
        "/XObject << /ImS 10 0 R /ImB 11 0 R >>",
        vec![
            (
                10,
                image(16, 16, "/ColorSpace /DeviceRGB /BitsPerComponent 8", &rgb),
            ),
            (
                11,
                image(1, 1, "/ColorSpace /DeviceGray /BitsPerComponent 8", &[0]),
            ),
        ],
    );
    let o = plan(&input, vec![partial([72.0, 400.0, 122.0, 450.0])]);
    assert!(
        verdict(&o).is_clean(),
        "{:?} {:?}",
        o.plan.verdict,
        o.plan.refusals
    );
    assert!(images(result(&o), 0).is_empty());
    // A black picture whose part under the mark is black already: blanking would change nothing.
    let black = doc(
        "q 200 0 0 100 100 500 cm /Im1 Do Q",
        "/XObject << /Im1 10 0 R >>",
        vec![(
            10,
            image(
                40,
                20,
                "/ColorSpace /DeviceRGB /BitsPerComponent 8",
                &[0; 40 * 20 * 3],
            ),
        )],
    );
    let o = plan(&black, vec![partial([140.0, 530.0, 180.0, 560.0])]);
    assert!(
        verdict(&o).is_clean(),
        "{:?} {:?}",
        o.plan.verdict,
        o.plan.refusals
    );
    assert!(images(result(&o), 0).is_empty());
}

/// The picture of `upright` drawn under a graphics state of its own (`gs`, the resources of which
/// are `ext`), with these entries in its dictionary and these objects more.
fn upright_drawn(gs: &str, ext: &str, entries: &str, extra: Vec<(u32, O)>) -> Vec<u8> {
    let mut objs = vec![(
        10,
        image(
            40,
            20,
            &format!("/ColorSpace /DeviceRGB /BitsPerComponent 8 {entries}"),
            &placed_rgb(40, 20),
        ),
    )];
    objs.extend(extra);
    doc(
        &format!("q {gs} 200 0 0 100 100 500 cm /Im1 Do Q"),
        &format!("/XObject << /Im1 10 0 R >> {ext}"),
        objs,
    )
}

/// Inside the picture (blanked) and over its right edge (cut).
const INSIDE: [f32; 4] = [200.0, 530.0, 240.0, 570.0];
const OFF_EDGE: [f32; 4] = [260.0, 530.0, 340.0, 570.0];

#[test]
fn a_picture_whose_rest_would_draw_differently_goes_whole() {
    let _l = lock();
    // A transfer function that inverts the picture, `/Interpolate`, and a stencil mask finer than
    // the picture: the new pictures carry none of them, so what is left of the picture would look
    // different. The drawing of the page outside the regions holds it, cut or blanked: the picture
    // goes whole (its item is its whole box) and the plan applies.
    let tr = (
        21,
        v("<< /FunctionType 2 /Domain [0 1] /C0 [1] /C1 [0] /N 1 >>"),
    );
    let mut fine = Vec::new();
    for y in 0..32u32 {
        for x in 0..8u32 {
            fine.push(if (x + y) % 2 == 0 { 0xAA } else { 0x55 });
        }
    }
    let stencil = (
        22,
        image(64, 32, "/ImageMask true /BitsPerComponent 1", &fine),
    );
    let cases: Vec<(&str, Vec<u8>)> = vec![
        (
            "transfer",
            upright_drawn(
                "/GS1 gs",
                "/ExtGState << /GS1 << /TR 21 0 R >> >>",
                "",
                vec![tr],
            ),
        ),
        (
            "interpolate",
            upright_drawn("", "", "/Interpolate true", vec![]),
        ),
        (
            "fine stencil",
            upright_drawn("", "", "/Mask 22 0 R", vec![stencil]),
        ),
    ];
    for (what, input) in cases {
        for region in [INSIDE, OFF_EDGE] {
            if what != "transfer" && region == INSIDE {
                // Blanking keeps the place and the samples of the picture: `/Interpolate` draws
                // them alike, and a masked picture is never blanked.
                continue;
            }
            let o = plan(&input, vec![partial(region)]);
            assert!(
                verdict(&o).is_clean(),
                "{what} {region:?}: {:?} {:?}",
                o.plan.verdict,
                o.plan.refusals
            );
            let rects: Vec<[i32; 4]> = o
                .plan
                .items
                .iter()
                .map(|i| i.rect.map(|v| v.round() as i32))
                .collect();
            assert_eq!(
                rects,
                vec![[100, 192, 300, 292]],
                "{what} {region:?}: the whole picture goes"
            );
            assert_eq!(o.plan.items[0].kind, ItemKind::Image, "{what} {region:?}");
            assert!(images(result(&o), 0).is_empty(), "{what} {region:?}");
        }
    }
}

#[test]
fn cut_pictures_keep_their_rest_when_it_draws_as_before_whatever_their_turn() {
    let _l = lock();
    // Upright, turned 30 degrees, slanted, and mirrored and turned, each with a region over its
    // edge: PDFium places each piece on the pixels by itself, so the drawing differs a little
    // along the edges of the pieces and between samples, and nothing more; the picture is cut.
    let (c, s30) = (0.866_025_4_f32, 0.5_f32);
    let cases: Vec<([f32; 6], [f32; 4])> = vec![
        ([200.0, 0.0, 0.0, 100.0, 100.0, 500.0], OFF_EDGE),
        (
            [
                150.0 * c,
                150.0 * s30,
                -120.0 * s30,
                120.0 * c,
                200.0,
                300.0,
            ],
            [250.0, 330.0, 420.0, 360.0],
        ),
        (
            [150.0, 0.0, 60.0, 120.0, 100.0, 400.0],
            [260.0, 440.0, 330.0, 470.0],
        ),
        (
            [0.0, -150.0, -120.0, 0.0, 300.0, 550.0],
            [150.0, 380.0, 230.0, 420.0],
        ),
    ];
    for (m, region) in cases {
        let input = drawn_with(m);
        let o = plan(&input, vec![partial(region)]);
        assert!(verdict(&o).is_clean(), "{m:?}: {:?}", o.plan.verdict);
        let pieces = images(result(&o), 0);
        assert!(
            (1..=4).contains(&pieces.len()),
            "{m:?}: cut into {} pieces",
            pieces.len()
        );
        // The plan names the part that goes, not a whole picture.
        assert_eq!(
            o.plan.items.iter().map(|i| i.kind).collect::<Vec<_>>(),
            vec![ItemKind::Pixels]
        );
    }
}

#[test]
fn a_masked_picture_is_read_only_when_it_draws_as_its_samples_say() {
    let _l = lock();
    // The alpha of a masked picture comes from its drawing at one pixel a sample; its colours must
    // then be the decoded ones wherever it is not fully transparent. A soft mask with `/Matte`
    // (colours blended with the matte before) draws other colours: no samples, and the picture goes
    // whole; a plain soft mask gives its samples with their alpha.
    let alpha: Vec<u8> = (0..40 * 20)
        .map(|i| if i % 3 == 0 { 128 } else { 255 })
        .collect();
    for (matte, readable) in [("/Matte [1 1 1]", false), ("", true)] {
        let input = upright_drawn(
            "",
            "",
            "/SMask 12 0 R",
            vec![(
                12,
                image(
                    40,
                    20,
                    &format!("/ColorSpace /DeviceGray /BitsPerComponent 8 {matte}"),
                    &alpha,
                ),
            )],
        );
        let d = pdfium()
            .load_pdf_from_byte_slice(&input, None)
            .expect("the input loads");
        let got = partridge_engine::redact::pixels::masked_samples_for_tests(&d, 0, 0);
        assert_eq!(got, readable.then_some(true), "{matte:?}");
        drop(d);
        let o = plan(&input, vec![partial(INSIDE)]);
        assert!(verdict(&o).is_clean(), "{matte:?}: {:?}", o.plan.verdict);
        assert_eq!(
            images(result(&o), 0).is_empty(),
            !readable,
            "{matte:?}: whole when it cannot be read, cut when it can"
        );
    }
}

#[test]
fn the_mask_of_a_picture_that_goes_is_a_needle_and_a_picture_sharing_it_is_named() {
    let _l = lock();
    let sha = |data: &[u8]| {
        ring::digest::digest(&ring::digest::SHA256, data)
            .as_ref()
            .to_vec()
    };
    let mut mask = Vec::new();
    for y in 0..20u32 {
        for x in 0..40u32 {
            mask.push(if (x / 3 + y / 2) % 2 == 0 { 255 } else { 60 });
        }
    }
    let mask_stream = || image(40, 20, "/ColorSpace /DeviceGray /BitsPerComponent 8", &mask);
    let picture = |data: &[u8]| {
        image(
            40,
            20,
            "/ColorSpace /DeviceRGB /BitsPerComponent 8 /SMask 12 0 R",
            data,
        )
    };
    // One masked picture: whole (a mark of whole objects) or cut (a partial mark). The mask's data
    // is a needle of the plan, and the result holds it nowhere.
    let alone = doc(
        "q 200 0 0 100 100 500 cm /A Do Q",
        "/XObject << /A 10 0 R >>",
        vec![(10, picture(&placed_rgb(40, 20))), (12, mask_stream())],
    );
    for mark in [objects(INSIDE), partial(INSIDE)] {
        let o = plan(&alone, vec![mark]);
        assert!(verdict(&o).is_clean(), "{:?}", o.plan.verdict);
        assert!(
            o.plan
                .spec
                .needles
                .iter()
                .any(|n| n.kind == NeedleKind::ImageSha256 && n.bytes == sha(&mask)),
            "{:?}: the mask is a needle",
            mark.kind
        );
        assert!(o.plan.also_on.is_empty());
    }
    // Two pictures share the mask; only the first is marked. The second keeps it, so the plan
    // names its page (as for a picture drawn twice), and the mask is no needle of the result; the
    // check given the mask's hash finds it, as the verifier would.
    let shared = doc(
        "q 200 0 0 100 100 500 cm /A Do Q q 200 0 0 100 100 150 cm /B Do Q",
        "/XObject << /A 10 0 R /B 11 0 R >>",
        vec![
            (10, picture(&placed_rgb(40, 20))),
            (11, picture(&[200u8; 40 * 20 * 3])),
            (12, mask_stream()),
        ],
    );
    for mark in [objects(INSIDE), partial(INSIDE)] {
        let o = plan(&shared, vec![mark]);
        assert!(verdict(&o).is_clean(), "{:?}", o.plan.verdict);
        assert_eq!(o.plan.also_on, vec![0], "{:?}", mark.kind);
        assert!(!o.plan.spec.needles.iter().any(|n| n.bytes == sha(&mask)));
        let mut more = o.plan.spec.clone();
        more.needles.push(partridge_protocol::Needle {
            kind: NeedleKind::ImageSha256,
            bytes: sha(&mask),
        });
        assert!(matches!(scan(result(&o), &more), Verdict::Found(_)));
    }
}

#[test]
fn a_page_whose_box_readers_show_their_own_way_is_refused_and_cannot_be_checked() {
    let _l = lock();
    // No media box, an empty one, and a crop box apart from it: PDFium shows such a page as US
    // Letter or not at all, the verifier cannot check a region on it. The redaction refuses the
    // page (it has no place for a region, so it cannot be made flat either), and the self-check
    // given a region there cannot check it.
    let data = placed_rgb(40, 20);
    let with = |boxes: &str, content: &[u8]| {
        let objs = vec![
            (1, v("<< /Type /Catalog /Pages 2 0 R >>")),
            (2, v("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")),
            (
                3,
                v(&format!(
                    "<< /Type /Page /Parent 2 0 R {boxes} /Resources << /XObject << /Im1 10 0 R >> >> /Contents 4 0 R >>"
                )),
            ),
            (4, s("", content)),
            (
                10,
                image(40, 20, "/ColorSpace /DeviceRGB /BitsPerComponent 8", &data),
            ),
        ];
        file(&objs, "", false, &[])
    };
    let spec = CheckSpec {
        scrub: ScrubSet::NONE,
        needles: Vec::new(),
        regions: vec![partridge_protocol::CheckRegion {
            page: 0,
            rect: INSIDE,
            fill: [0, 0, 0],
        }],
    };
    // A page as a redaction leaves it (a black box over the region, nothing under it): clean on a
    // page with a box of its own.
    let boxed = b"0 0 0 rg 200 530 40 40 re f";
    assert_eq!(
        partridge_engine::selfcheck::check(
            pdfium(),
            &with("/MediaBox [0 0 612 792]", boxed),
            &spec,
            &mut |_| {}
        ),
        Verdict::Clean
    );
    for (what, boxes) in [
        ("no media box", ""),
        ("an empty media box", "/MediaBox [0 0 0 0]"),
        (
            "a crop box apart",
            "/MediaBox [0 0 612 792] /CropBox [700 800 900 900]",
        ),
    ] {
        let input = with(boxes, b"q 200 0 0 100 100 500 cm /Im1 Do Q");
        for mark in [partial(INSIDE), objects(INSIDE)] {
            let o = plan(&input, vec![mark]);
            assert!(!o.plan.applies(), "{what}");
            assert_eq!(
                o.plan.refusals.iter().map(|r| r.why).collect::<Vec<_>>(),
                vec![partridge_protocol::Refusal::Unreadable],
                "{what}"
            );
            assert!(o.plan.spec.regions.is_empty(), "{what}: nothing to burn in");
        }
        assert_eq!(
            partridge_engine::selfcheck::check(pdfium(), &with(boxes, boxed), &spec, &mut |_| {}),
            Verdict::CouldNotCheck(partridge_protocol::Unchecked::Region),
            "{what}"
        );
    }
}

#[test]
fn a_region_too_small_to_look_under_is_refused_for_that_and_can_be_made_flat() {
    let _l = lock();
    let input = upright();
    for region in [[150.0, 540.0, 150.3, 540.3], [150.0, 540.0, 190.0, 540.3]] {
        for mark in [partial(region), objects(region)] {
            let o = plan(&input, vec![mark]);
            assert_eq!(
                o.plan.refusals.iter().map(|r| r.why).collect::<Vec<_>>(),
                vec![partridge_protocol::Refusal::TooSmall],
                "{region:?}"
            );
        }
    }
}

#[test]
fn many_small_pictures_under_one_mark_refuse_the_page_and_offer_to_make_it_flat() {
    let _l = lock();
    // 130 pictures of 4 x 4 samples under one mark: two needles each, more than one check takes.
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
        objs.push((
            10 + i,
            image(4, 4, "/ColorSpace /DeviceRGB /BitsPerComponent 8", &data),
        ));
    }
    let input = doc(&content, &format!("/XObject << {names}>>"), objs);
    let region = [55.0, 305.0, 305.0, 495.0];
    for mark in [partial(region), objects(region)] {
        let o = plan(&input, vec![mark]);
        assert_eq!(
            o.plan.refusals.iter().map(|r| r.why).collect::<Vec<_>>(),
            vec![partridge_protocol::Refusal::TooManyNeedles]
        );
        // Made flat, the page applies.
        let p = pdfium();
        let d = p.load_pdf_from_byte_slice(&input, None).unwrap();
        let written =
            partridge_engine::save::serialise_clean_in_engine(p, &d, None, &mut |_| {}).unwrap();
        drop(d);
        let spec = PlanSpec {
            marks: vec![mark],
            fill: [0, 0, 0],
            flatten_refused: true,
            clear_shared_fields: false,
            foreign: ForeignRedacts::Keep,
        };
        let flat = dry_run(p, &written, &spec, ScrubSet::NONE, &mut |_| {}).unwrap();
        assert!(flat.plan.applies(), "{:?}", flat.plan.verdict);
        assert_eq!(flat.plan.flattened, vec![0]);
    }
}

#[test]
fn a_page_whose_split_text_fails_takes_its_runs_whole_and_leaves_the_other_pages_partial() {
    let _l = lock();
    // Page 1: "Ola Nordmann" stroked with a 6 pt line (Helvetica 24 at x 20: "Ola" ends at 57.3),
    // a mark from x 59 over "Nordmann": the kept "a" is not met, but its stroke reaches into the
    // region, so the x-ray fails and the run is taken whole on the next rounds. Page 2: a picture
    // with a mark inside it. The plan keeps the rest of the picture: the failure of page 1 is not
    // answered by taking every mark whole.
    let objs = vec![
        (1, v("<< /Type /Catalog /Pages 2 0 R >>")),
        (2, v("<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>")),
        (
            3,
            v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 7 0 R >> >> /Contents 5 0 R >>"),
        ),
        (
            4,
            v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /XObject << /Im1 10 0 R >> >> /Contents 6 0 R >>"),
        ),
        (
            5,
            s(
                "",
                b"BT /F1 24 Tf 2 Tr 6 w 0 0 1 RG 20 300 Td (Ola Nordmann) Tj ET BT /F1 12 Tf 0 Tr 20 100 Td (Kept line) Tj ET",
            ),
        ),
        (6, s("", b"q 200 0 0 100 100 500 cm /Im1 Do Q")),
        (
            7,
            v("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"),
        ),
        (
            10,
            image(
                40,
                20,
                "/ColorSpace /DeviceRGB /BitsPerComponent 8",
                &placed_rgb(40, 20),
            ),
        ),
    ];
    let input = file(&objs, "", false, &[]);
    let text = Mark {
        page: 0,
        rect: [59.0, 292.0, 220.0, 326.0],
        kind: MarkKind::Partial,
        drawn: false,
    };
    let picture = Mark {
        page: 1,
        ..partial(INSIDE)
    };
    let o = plan(&input, vec![text, picture]);
    assert!(
        verdict(&o).is_clean(),
        "{:?} {:?}",
        o.plan.verdict,
        o.plan.refusals
    );
    let mut kinds: Vec<(u32, ItemKind)> = o.plan.items.iter().map(|i| (i.page, i.kind)).collect();
    kinds.sort_by_key(|k| k.0);
    assert_eq!(kinds, vec![(0, ItemKind::Text), (1, ItemKind::Pixels)]);
}

#[test]
fn only_the_picture_whose_rest_looks_different_goes_whole() {
    let _l = lock();
    // Two pictures on one page, each with a mark inside: the first drawn through a transfer
    // function that inverts it (its rest would look different), the second plain. The look check
    // finds the difference in the first one's bounds only: that one goes whole, the second keeps its
    // rest.
    let input = doc(
        "q /GS1 gs 200 0 0 100 100 500 cm /A Do Q q 200 0 0 100 100 200 cm /B Do Q",
        "/XObject << /A 10 0 R /B 11 0 R >> /ExtGState << /GS1 << /TR 21 0 R >> >>",
        vec![
            (
                10,
                image(
                    40,
                    20,
                    "/ColorSpace /DeviceRGB /BitsPerComponent 8",
                    &placed_rgb(40, 20),
                ),
            ),
            (
                11,
                image(
                    40,
                    20,
                    "/ColorSpace /DeviceRGB /BitsPerComponent 8",
                    &placed_rgb(40, 20),
                ),
            ),
            (
                21,
                v("<< /FunctionType 2 /Domain [0 1] /C0 [1] /C1 [0] /N 1 >>"),
            ),
        ],
    );
    let o = plan(
        &input,
        vec![partial(INSIDE), partial([200.0, 230.0, 240.0, 270.0])],
    );
    assert!(
        verdict(&o).is_clean(),
        "{:?} {:?}",
        o.plan.verdict,
        o.plan.refusals
    );
    let mut kinds: Vec<(i32, ItemKind)> = o
        .plan
        .items
        .iter()
        .map(|i| (i.rect[1].round() as i32, i.kind))
        .collect();
    kinds.sort_by_key(|k| k.0);
    // Drawn space: the first picture (y 500..600) is at the top.
    assert_eq!(
        kinds.iter().map(|k| k.1).collect::<Vec<_>>(),
        vec![ItemKind::Image, ItemKind::Pixels],
        "{:?}",
        o.plan.items
    );
}
