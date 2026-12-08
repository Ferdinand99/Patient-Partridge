//! Probes of the review of the picture tools (Task 10, PR #101, head a657e42).
//! Copy to `crates/engine/tests/t10_review_probes.rs` and run
//! `cargo test -p partridge-engine --test t10_review_probes -- --nocapture --test-threads 1`.
//!
//! `variant_*` asserts the safe outcome (a failure is a finding); `info_*` only prints.

mod common;

use std::time::Instant;

use common::{ask, close, contains, engine, open, save_all, Shot};
use partridge_engine::edit::jpeg::{check, check_and_clean};
use partridge_engine::Engine;
use partridge_protocol::{
    EditRequest, EditResponse, ErrorCode, ObjectInfo, RequestBody, Response, ResponseBody,
};
use partridge_testkit as kit;

const RGB_48X32: &[u8] = include_bytes!("fixtures/edit/rgb-48x32.jpg");

// --- helpers ------------------------------------------------------------------------------------

fn pdf(objects: &[Vec<u8>]) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n".to_vec();
    let mut offsets = Vec::new();
    for (i, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1).as_bytes(),
    );
    for o in &offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            offsets.len() + 1
        )
        .as_bytes(),
    );
    out
}

fn v(s: &str) -> Vec<u8> {
    s.as_bytes().to_vec()
}

fn stream(dict: &str, data: &str) -> Vec<u8> {
    format!(
        "<< {dict} /Length {} >>\nstream\n{data}\nendstream",
        data.len()
    )
    .into_bytes()
}

/// A 2x2 RGB picture of one colour, as hex (so the samples can be found in a file).
fn solid(hex: &str) -> Vec<u8> {
    stream(
        "/Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /ASCIIHexDecode",
        &format!("{hex}{hex}{hex}{hex}>"),
    )
}

const RED: &str = "FF0000";
const BLUE: &str = "0000FF";
const GREEN: &str = "00FF00";

fn edit(e: &mut Engine, request: EditRequest) -> ResponseBody {
    ask(e, RequestBody::Edit(request))
}

fn pictures(e: &mut Engine, doc: u32, page: u32) -> Vec<ObjectInfo> {
    match edit(e, EditRequest::ListObjects { doc, page }) {
        ResponseBody::Edit(EditResponse::Objects { items }) => items,
        other => panic!("{other:?}"),
    }
}

fn mv(e: &mut Engine, doc: u32, page: u32, p: &ObjectInfo, dx: f32, dy: f32) -> ResponseBody {
    edit(
        e,
        EditRequest::MoveImage {
            doc,
            page,
            index: p.index,
            token: p.token,
            dx,
            dy,
        },
    )
}

fn delete(e: &mut Engine, doc: u32, page: u32, p: &ObjectInfo) -> ResponseBody {
    edit(
        e,
        EditRequest::DeleteObject {
            doc,
            page,
            index: p.index,
            token: p.token,
        },
    )
}

fn replace(e: &mut Engine, doc: u32, page: u32, p: &ObjectInfo, jpeg: &[u8]) -> ResponseBody {
    let begin = edit(
        e,
        EditRequest::ReplaceImageBegin {
            doc,
            page,
            index: p.index,
            token: p.token,
            size: jpeg.len() as u32,
        },
    );
    if !matches!(begin, ResponseBody::Edit(EditResponse::ReplaceReady)) {
        return begin;
    }
    let mut sent = 0usize;
    for part in jpeg.chunks(1 << 20) {
        let ack = edit(
            e,
            EditRequest::ReplaceImageChunk {
                doc,
                offset: sent as u32,
                data: part.to_vec(),
            },
        );
        sent += part.len();
        assert!(
            matches!(ack, ResponseBody::Edit(EditResponse::ReplaceAck { .. })),
            "{ack:?}"
        );
    }
    edit(e, EditRequest::ReplaceImageEnd { doc })
}

fn unexpected(e: &mut Engine, doc: u32) -> bool {
    match ask(e, RequestBody::DocInfo { doc }) {
        ResponseBody::DocInfo { unexpected, .. } => unexpected,
        other => panic!("{other:?}"),
    }
}

fn outcome(body: &ResponseBody) -> String {
    match body {
        ResponseBody::Edit(r) => format!("ok {r:?}"),
        ResponseBody::Error { code, message } => format!("error {code:?}: {message}"),
        other => format!("{other:?}"),
    }
}

fn text(e: &mut Engine, doc: u32, page: u32) -> String {
    common::page_text(e, doc, page).0
}

/// Two pages sharing a font and two pictures. `pages_extra` goes into the page tree node,
/// `page_a`/`page_b` are the two page dictionaries' extra keys, and the objects from 9 on are the
/// caller's.
fn two_pages(pages_extra: &str, page_a: &str, page_b: &str, rest: Vec<Vec<u8>>) -> Vec<u8> {
    let mut objects = vec![
        v("<< /Type /Catalog /Pages 2 0 R >>"),
        v(&format!(
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 {pages_extra} >>"
        )),
        v(&format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] {page_a} >>"
        )),
        v(&format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] {page_b} >>"
        )),
        v("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>"),
        solid(RED),
        solid(BLUE),
        v("<< /Type /Font /Subtype /Type1 /BaseFont /Courier >>"),
    ];
    objects.extend(rest);
    pdf(&objects)
}

// --- 1. JPEG check and clean --------------------------------------------------------------------

fn seg(code: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![0xFF, code];
    out.extend((body.len() as u16 + 2).to_be_bytes());
    out.extend(body);
    out
}

/// A good JPEG with `extras` after the SOI.
fn with_extras(extras: &[Vec<u8>]) -> Vec<u8> {
    let mut out = vec![0xFF, 0xD8];
    for x in extras {
        out.extend(x);
    }
    out.extend_from_slice(&RGB_48X32[2..]);
    out
}

#[test]
fn variant_01_the_cleaner_keeps_nothing_besides_the_picture() {
    // A JFXX extension (APP0) carrying a JPEG thumbnail of another picture.
    let mut jfxx = b"JFXX\0\x10".to_vec();
    jfxx.extend(b"THUMB-OF-THE-UNCROPPED-PHOTO");
    // A JFIF header (APP0) with an RGB thumbnail of 2x1 pixels.
    let mut jfif_thumb = b"JFIF\0\x01\x02\0\0\x01\0\x01\x02\x01".to_vec();
    jfif_thumb.extend(b"SECRT!");
    // APP14 that is not Adobe's.
    let app14 = b"NOT-ADOBE secret payload".to_vec();
    // An ICC segment with a secret inside the profile.
    let icc = b"ICC_PROFILE\0\x01\x01 desc: SECRET-HOLDER-NAME".to_vec();
    let file = with_extras(&[
        seg(0xE0, &jfxx),
        seg(0xE0, &jfif_thumb),
        seg(0xEE, &app14),
        seg(0xE2, &icc),
    ]);
    let (_, clean) = check_and_clean(&file).expect("accepted");
    for needle in [
        &b"THUMB-OF-THE-UNCROPPED-PHOTO"[..],
        b"SECRT!",
        b"NOT-ADOBE secret payload",
        b"SECRET-HOLDER-NAME",
    ] {
        assert!(
            !contains(&clean, needle),
            "{:?} is still in the cleaned file",
            String::from_utf8_lossy(needle)
        );
    }
}

#[test]
fn variant_02_cleaner_never_drops_a_scan_or_changes_the_picture_data() {
    // Extras between every pair of segments, fill bytes before them, and an extra right after
    // the scan data.
    let mut file = vec![0xFF, 0xD8];
    let body = &RGB_48X32[2..];
    // Insert a COM before every marker of the original (outside the scan data: the scan of this
    // file is the only one and starts at its SOS).
    let sos = body.windows(2).position(|w| w == [0xFF, 0xDA]).unwrap();
    let mut i = 0;
    while i < sos {
        assert_eq!(body[i], 0xFF);
        file.extend([0xFF, 0xFF]);
        file.extend(seg(0xFE, b"c"));
        let len = u16::from_be_bytes([body[i + 2], body[i + 3]]) as usize;
        file.extend(&body[i..i + 2 + len]);
        i += 2 + len;
    }
    let eoi = body.len() - 2;
    file.extend(&body[sos..eoi]);
    file.extend(seg(0xE1, b"Exif\0\0after the scan"));
    file.extend(&body[eoi..]);
    let info = check(&file).expect("accepted");
    let (clean_info, clean) = check_and_clean(&file).expect("cleaned");
    assert_eq!(info, clean_info);
    // The scan data is untouched.
    let scan = &body[sos..eoi];
    assert!(contains(&clean, scan), "the scan data changed");
    assert!(!contains(&clean, b"after the scan"));
    assert_eq!(check(&clean), Ok(info));
}

/// A grey progressive JPEG of `w` x `h` with `scans` DC-first scans and no entropy data.
fn many_scans(w: u16, h: u16, scans: usize) -> Vec<u8> {
    let mut out = vec![0xFF, 0xD8];
    let mut dqt = vec![0u8];
    dqt.extend([1u8; 64]);
    out.extend(seg(0xDB, &dqt));
    let mut sof = vec![8];
    sof.extend(h.to_be_bytes());
    sof.extend(w.to_be_bytes());
    sof.extend([1, 1, 0x11, 0]);
    out.extend(seg(0xC2, &sof));
    let mut dht = vec![0x00, 1];
    dht.extend([0u8; 15]);
    dht.push(0);
    out.extend(seg(0xC4, &dht));
    let sos = seg(0xDA, &[1, 1, 0x00, 0, 0, 0]);
    for _ in 0..scans {
        out.extend(&sos);
    }
    out.extend([0xFF, 0xD9]);
    out
}

#[test]
fn variant_03_the_number_of_scans_is_capped() {
    // 600,000 empty scans in a file of 6 MB: refused by the check, not read to the end.
    let small = many_scans(16, 16, 6_000_000 / 10);
    assert_eq!(
        check(&small).map(|i| i.scans),
        Err(partridge_engine::edit::jpeg::Refusal::TooManyScans)
    );
    let mut guard = engine();
    let e = &mut guard.0;
    for scans in [1usize, 2, 64, 65, 200, 1000] {
        let jpeg = many_scans(16_384, 1_464, scans);
        let allowed = scans <= 64;
        assert_eq!(check(&jpeg).is_ok(), allowed, "{scans} scans");
        let doc = open(e, &kit::pictures_pdf(), None).unwrap();
        let items = pictures(e, doc, 0);
        let r = replace(e, doc, 0, &items[1], &jpeg);
        let ok = matches!(r, ResponseBody::Edit(EditResponse::Replaced { .. }));
        assert_eq!(ok, allowed, "{scans} scans: {}", outcome(&r));
        let t = Instant::now();
        let _ = ask(
            e,
            RequestBody::Render {
                doc,
                page: 0,
                width: 612,
                height: 792,
            },
        );
        println!(
            "variant_03: {scans} scans ({} bytes): replaced {ok}, render {:?}",
            jpeg.len(),
            t.elapsed()
        );
        ask(e, RequestBody::Close { doc });
    }
}

// --- 2. G2: other pages, shared objects ---------------------------------------------------------

const CONTENT_AB: &str = "BT /F1 18 Tf 72 740 Td (Shared) Tj ET\n\
     q 200 0 0 100 72 600 cm /Im1 Do Q\n\
     q 150 0 0 150 300 400 cm /Im2 Do Q\n";

#[test]
fn variant_04_a_content_stream_shared_by_two_pages() {
    let res = "/Resources << /Font << /F1 5 0 R >> /XObject << /Im1 6 0 R /Im2 7 0 R >> >>";
    let bytes = two_pages(
        "",
        &format!("/Contents 9 0 R {res}"),
        &format!("/Contents 9 0 R {res}"),
        vec![stream("", CONTENT_AB)],
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &bytes, None).unwrap();
    let second = pictures(e, doc, 1);
    let first = pictures(e, doc, 0);
    let r = mv(e, doc, 0, &first[0], 20.0, 20.0);
    println!("variant_04 move: {}", outcome(&r));
    let after = pictures(e, doc, 1);
    println!(
        "variant_04 page 2 before {:?}\n            after  {:?}",
        second.iter().map(|p| p.rect).collect::<Vec<_>>(),
        after.iter().map(|p| p.rect).collect::<Vec<_>>()
    );
    let now = pictures(e, doc, 0);
    let r = delete(e, doc, 0, &now[1]);
    println!("variant_04 delete: {}", outcome(&r));
    let after_delete = pictures(e, doc, 1);
    println!(
        "variant_04 page 2 after delete: {} pictures",
        after_delete.len()
    );
    let saved = save_all(e, doc);
    let again = open(e, &saved, None).unwrap();
    let reopened = pictures(e, again, 1);
    println!(
        "variant_04 page 2 of the saved file: {} pictures {:?}",
        reopened.len(),
        reopened.iter().map(|p| p.rect).collect::<Vec<_>>()
    );
    assert_eq!(after, second, "a move on page 1 changed page 2");
    assert_eq!(after_delete, second, "a delete on page 1 changed page 2");
}

fn inherited_or_shared(how: &str) {
    // Page 1 draws Im1 only; page 2 draws Im2 and text in F2 (Courier), which page 1 never uses.
    let (pages_extra, res_a, res_b, mut rest) = match how {
        "inherited" => (
            "/Resources << /Font << /F1 5 0 R /F2 8 0 R >> /XObject << /Im1 6 0 R /Im2 7 0 R >> >>"
                .to_string(),
            String::new(),
            String::new(),
            vec![],
        ),
        _ => (
            String::new(),
            "/Resources 11 0 R".to_string(),
            "/Resources 11 0 R".to_string(),
            vec![],
        ),
    };
    let mut objects = vec![
        stream("", "q 200 0 0 100 72 600 cm /Im1 Do Q\n"),
        stream(
            "",
            "BT /F2 18 Tf 72 740 Td (Second page) Tj ET\nq 150 0 0 150 300 400 cm /Im2 Do Q\n",
        ),
        v("<< /Font << /F1 5 0 R /F2 8 0 R >> /XObject << /Im1 6 0 R /Im2 7 0 R >> >>"),
    ];
    objects.append(&mut rest);
    let bytes = two_pages(
        &pages_extra,
        &format!("/Contents 9 0 R {res_a}"),
        &format!("/Contents 10 0 R {res_b}"),
        objects,
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &bytes, None).unwrap();
    let second = pictures(e, doc, 1);
    let second_text = text(e, doc, 1);
    let shot_before = Shot::take(e, doc, 1, 612, 792);
    let blue_before = shot_before.near([300.0, 242.0, 450.0, 392.0], [0, 0, 255], 40);
    let first = pictures(e, doc, 0);
    let r = mv(e, doc, 0, &first[0], 10.0, 0.0);
    println!("{how}: move on page 1: {}", outcome(&r));
    let first = pictures(e, doc, 0);
    let r = delete(e, doc, 0, &first[0]);
    println!("{how}: delete on page 1: {}", outcome(&r));
    let saved = save_all(e, doc);
    let again = open(e, &saved, None).unwrap();
    let reopened = pictures(e, again, 1);
    let reopened_text = text(e, again, 1);
    let shot = Shot::take(e, again, 1, 612, 792);
    let blue = shot.near([300.0, 242.0, 450.0, 392.0], [0, 0, 255], 40);
    println!(
        "{how}: page 2 pictures {} -> {}, text {:?} -> {:?}, blue pixels {blue_before} -> {blue}",
        second.len(),
        reopened.len(),
        second_text,
        reopened_text
    );
    assert_eq!(reopened.len(), second.len(), "{how}: page 2 lost a picture");
    assert_eq!(reopened_text, second_text, "{how}: page 2 lost its text");
    assert!(
        blue + 100 >= blue_before,
        "{how}: page 2 draws less of its picture"
    );
}

#[test]
fn variant_05_resources_inherited_from_the_page_tree() {
    inherited_or_shared("inherited");
}

#[test]
fn variant_06_one_indirect_resources_dictionary_for_both_pages() {
    inherited_or_shared("shared");
}

#[test]
fn variant_07_the_last_placement_on_this_page_of_a_picture_page_2_also_draws() {
    // Both pages draw Im1 through one shared resources dictionary; page 1 deletes its Im1.
    let bytes = two_pages(
        "/Resources << /Font << /F1 5 0 R >> /XObject << /Im1 6 0 R /Im2 7 0 R >> >>",
        "/Contents 9 0 R",
        "/Contents 10 0 R",
        vec![
            stream(
                "",
                "q 200 0 0 100 72 600 cm /Im1 Do Q\nq 50 0 0 50 400 100 cm /Im2 Do Q\n",
            ),
            stream("", "q 200 0 0 100 72 600 cm /Im1 Do Q\n"),
        ],
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &bytes, None).unwrap();
    let first = pictures(e, doc, 0);
    let r = delete(e, doc, 0, &first[0]);
    println!("variant_07 delete: {}", outcome(&r));
    let saved = save_all(e, doc);
    let again = open(e, &saved, None).unwrap();
    let shot = Shot::take(e, again, 1, 612, 792);
    let red = shot.near([72.0, 92.0, 272.0, 192.0], [255, 0, 0], 40);
    println!("variant_07 page 2 red pixels after save: {red}");
    assert!(red > 10_000, "page 2 lost the picture it draws");
}

#[test]
fn info_08_old_picture_bytes_after_a_replace_and_a_delete_of_its_only_placement() {
    let page = "/Contents 9 0 R /Resources << /XObject << /Im1 6 0 R /Im2 7 0 R /Im3 10 0 R >> >>";
    let bytes = two_pages(
        "",
        page,
        "/Contents 11 0 R",
        vec![
            stream(
                "",
                "q 200 0 0 100 72 600 cm /Im1 Do Q\nq 150 0 0 150 300 400 cm /Im2 Do Q\nq 50 0 0 50 50 50 cm /Im3 Do Q\n",
            ),
            solid(GREEN),
            stream("", ""),
        ],
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &bytes, None).unwrap();
    let items = pictures(e, doc, 0);
    let r = replace(e, doc, 0, &items[0], RGB_48X32);
    println!("info_08 replace red: {}", outcome(&r));
    let items = pictures(e, doc, 0);
    let r = delete(e, doc, 0, &items[1]);
    println!("info_08 delete blue: {}", outcome(&r));
    let saved = save_all(e, doc);
    let has = |hex: &str| contains(&saved, format!("{hex}{hex}{hex}{hex}").as_bytes());
    println!(
        "info_08 saved file holds: red (replaced) {}, blue (deleted) {}, green (kept) {}",
        has(RED),
        has(BLUE),
        has(GREEN)
    );
}

#[test]
fn variant_09_a_page_with_two_content_streams_keeps_the_order_on_a_replace() {
    // Im1 (red) is drawn in the first stream; Im2 (blue) in the second, over the right half of
    // Im1. A replacement of Im1 must stay under Im2, or be refused.
    let bytes = two_pages(
        "",
        "/Contents [9 0 R 10 0 R] /Resources << /Font << /F1 5 0 R >> /XObject << /Im1 6 0 R /Im2 7 0 R >> >>",
        "/Contents 11 0 R",
        vec![
            stream("", "q 200 0 0 100 72 600 cm /Im1 Do Q\n"),
            stream("", "q 100 0 0 100 172 600 cm /Im2 Do Q\nBT /F1 18 Tf 72 740 Td (Two) Tj ET\n"),
            stream("", ""),
        ],
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &bytes, None).unwrap();
    let items = pictures(e, doc, 0);
    let r = replace(e, doc, 0, &items[0], RGB_48X32);
    println!("variant_09 replace: {}", outcome(&r));
    let now = pictures(e, doc, 0);
    println!(
        "variant_09 list after: {:?}",
        now.iter()
            .map(|p| (p.index, p.rect, p.format))
            .collect::<Vec<_>>()
    );
    let shot = Shot::take(e, doc, 0, 612, 792);
    let blue = shot.near([172.0, 92.0, 272.0, 192.0], [0, 0, 255], 40);
    println!("variant_09 blue pixels where Im2 overlaps: {blue}");
    assert!(!unexpected(e, doc));
    assert!(
        blue > 8_000,
        "the replacement was drawn over the picture that was on top of it"
    );
}

#[test]
fn variant_10_a_picture_far_off_the_page_is_listed_with_an_answer_the_client_can_read() {
    let bytes = two_pages(
        "",
        "/Contents 9 0 R /Resources << /XObject << /Im1 6 0 R /Im2 7 0 R >> >>",
        "/Contents 10 0 R",
        vec![
            stream(
                "",
                "q 200 0 0 100 72 600 cm /Im1 Do Q\nq 100 0 0 100 2000000 0 cm /Im2 Do Q\n",
            ),
            stream("", ""),
        ],
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &bytes, None).unwrap();
    let body = edit(e, EditRequest::ListObjects { doc, page: 0 });
    println!("variant_10 list: {}", outcome(&body));
    let frame = Response { id: 7, body }.encode();
    // `encode` gives the frame with its length in front; the decoder takes the payload.
    let payload = frame;
    let decoded = Response::decode(payload);
    println!(
        "variant_10 decoded by the client: {:?}",
        decoded.as_ref().map(|_| "ok")
    );
    assert!(
        decoded.is_ok(),
        "the client cannot read the engine's answer (it stops the engine)"
    );
}

#[test]
fn variant_11_a_move_to_beyond_the_wire_limit() {
    let bytes = two_pages(
        "",
        "/Contents 9 0 R /Resources << /XObject << /Im1 6 0 R >> >>",
        "/Contents 10 0 R",
        vec![
            stream("", "q 100 0 0 100 900000 0 cm /Im1 Do Q\n"),
            stream("", ""),
        ],
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &bytes, None).unwrap();
    let items = pictures(e, doc, 0);
    let body = mv(e, doc, 0, &items[0], 500_000.0, 0.0);
    println!("variant_11 move: {}", outcome(&body));
    let frame = Response { id: 7, body }.encode();
    let decoded = Response::decode(frame);
    println!("variant_11 decoded: {:?}", decoded.as_ref().map(|_| "ok"));
    assert!(
        decoded.is_ok(),
        "the client cannot read the engine's answer (it stops the engine)"
    );
}

#[test]
fn variant_12_a_form_xobject_drawing_a_picture_is_not_touched() {
    let bytes = two_pages(
        "",
        "/Contents 9 0 R /Resources << /XObject << /Im1 6 0 R /Fm1 10 0 R >> >>",
        "/Contents 11 0 R",
        vec![
            stream("", "q 200 0 0 100 72 600 cm /Im1 Do Q\nq 1 0 0 1 300 300 cm /Fm1 Do Q\n"),
            stream(
                "/Type /XObject /Subtype /Form /BBox [0 0 100 100] /Resources << /XObject << /Im2 7 0 R >> >>",
                "q 100 0 0 100 0 0 cm /Im2 Do Q",
            ),
            stream("", ""),
        ],
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &bytes, None).unwrap();
    let items = pictures(e, doc, 0);
    println!("variant_12 listed: {}", items.len());
    let r = delete(e, doc, 0, &items[0]);
    println!("variant_12 delete: {}", outcome(&r));
    let saved = save_all(e, doc);
    let again = open(e, &saved, None).unwrap();
    let shot = Shot::take(e, again, 0, 612, 792);
    let blue = shot.near([300.0, 392.0, 400.0, 492.0], [0, 0, 255], 40);
    println!("variant_12 form picture pixels: {blue}");
    assert!(blue > 9_000);
}

#[test]
fn info_13_snapshot_survives_a_replace_and_restore_round() {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &kit::pictures_pdf(), None).unwrap();
    let items = pictures(e, doc, 0);
    let r = replace(e, doc, 0, &items[1], RGB_48X32);
    let snapshot = match r {
        ResponseBody::Edit(EditResponse::Replaced { snapshot, .. }) => snapshot,
        other => panic!("{other:?}"),
    };
    let r = ask(
        e,
        RequestBody::Pages(partridge_protocol::PagesRequest::Restore { doc, snapshot }),
    );
    println!("info_13 restore: {r:?}");
    let back = pictures(e, doc, 0);
    assert_eq!(back, items);
    // A stale token after the restore.
    let r = mv(e, doc, 0, &items[1], 1.0, 1.0);
    println!(
        "info_13 move with the old token after restore: {}",
        outcome(&r)
    );
    let _ = close;
    let _ = ErrorCode::EditStale;
}

/// Pixels that differ between two shots, outside the given boxes.
fn differ_outside(a: &Shot, b: &Shot, skip: &[[f32; 4]]) -> usize {
    let mut n = 0;
    let h = a.rgba.len() / 4 / a.width;
    for y in 0..h {
        for x in 0..a.width {
            let inside = skip.iter().any(|s| {
                (x as f32) >= s[0] - 2.0
                    && (x as f32) <= s[2] + 2.0
                    && (y as f32) >= s[1] - 2.0
                    && (y as f32) <= s[3] + 2.0
            });
            if inside {
                continue;
            }
            let (p, q) = (a.pixel(x, y), b.pixel(x, y));
            if (0..3).any(|i| (p[i] as i32 - q[i] as i32).abs() > 24) {
                n += 1;
            }
        }
    }
    n
}

fn neighbours_case(name: &str, neighbour: &str, resources: &str, extra: Vec<Vec<u8>>) {
    // The picture is at the top left (drawn box [72, 92, 272, 192]); the neighbour is elsewhere.
    let content = format!("q 200 0 0 100 72 600 cm /Im1 Do Q\n{neighbour}\n");
    let mut rest = vec![stream("", &content), stream("", "")];
    rest.extend(extra);
    let bytes = two_pages(
        "",
        &format!("/Contents 9 0 R /Resources << /Font << /F1 5 0 R >> /XObject << /Im1 6 0 R >> {resources} >>"),
        "/Contents 10 0 R",
        rest,
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &bytes, None).unwrap();
    let before = Shot::take(e, doc, 0, 612, 792);
    let items = pictures(e, doc, 0);
    let r = mv(e, doc, 0, &items[0], 0.0, 30.0);
    let accepted = matches!(r, ResponseBody::Edit(EditResponse::Changed { .. }));
    let after = Shot::take(e, doc, 0, 612, 792);
    let n = differ_outside(&before, &after, &[[72.0, 92.0, 272.0, 222.0]]);
    println!(
        "{name}: move {} ; pixels changed outside the picture: {n}",
        outcome(&r)
    );
    if accepted {
        assert!(
            n < 50,
            "{name}: an accepted move changed {n} pixels of the rest of the page"
        );
    }
}

#[test]
fn variant_14a_a_neighbour_with_a_soft_mask() {
    neighbours_case(
        "variant_14a soft mask",
        "q /GS1 gs 0 0 1 rg 300 300 200 200 re f Q",
        "/ExtGState << /GS1 << /SMask << /Type /Mask /S /Luminosity /G 11 0 R >> >> >>",
        vec![stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 612 792] /Group << /S /Transparency /CS /DeviceGray >>",
            "0 g 300 300 200 200 re f 1 g 300 300 100 200 re f",
        )],
    );
}

#[test]
fn variant_14b_a_neighbour_with_a_blend_mode_and_overprint() {
    neighbours_case(
        "variant_14b blend",
        "1 0 0 rg 300 300 200 200 re f q /GS1 gs 0 0 1 rg 350 350 200 200 re f Q",
        "/ExtGState << /GS1 << /BM /Difference /OP true /op true /OPM 1 >> >>",
        vec![],
    );
}

#[test]
fn variant_14c_text_with_spacing_and_scaling() {
    neighbours_case(
        "variant_14c text",
        "BT /F1 24 Tf 40 Tc 20 Tw 50 Tz 3 Ts 72 300 Td (Spaced words here) Tj ET",
        "",
        vec![],
    );
}

#[test]
fn variant_14d_a_neighbour_drawn_with_a_shading_and_a_pattern() {
    neighbours_case(
        "variant_14d shading",
        "q 300 300 200 200 re W n /Sh1 sh Q q /Pattern cs /P1 scn 300 100 200 150 re f Q",
        "/Shading << /Sh1 << /ShadingType 2 /ColorSpace /DeviceRGB /Coords [300 0 500 0] /Function << /FunctionType 2 /Domain [0 1] /C0 [1 0 0] /C1 [0 0 1] /N 1 >> >> >> /Pattern << /P1 << /PatternType 2 /Shading << /ShadingType 2 /ColorSpace /DeviceRGB /Coords [300 0 500 0] /Function << /FunctionType 2 /Domain [0 1] /C0 [0 1 0] /C1 [1 0 1] /N 1 >> >> >> >>",
        vec![],
    );
}

fn info_case(name: &str, neighbour: &str, resources: &str, extra: Vec<Vec<u8>>, op: &str) {
    let content = format!("q 200 0 0 100 72 600 cm /Im1 Do Q\n{neighbour}\n");
    let mut rest = vec![stream("", &content), stream("", "")];
    rest.extend(extra);
    let bytes = two_pages(
        "",
        &format!("/Contents 9 0 R /Resources << /Font << /F1 5 0 R >> /XObject << /Im1 6 0 R >> {resources} >>"),
        "/Contents 10 0 R",
        rest,
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &bytes, None).unwrap();
    let before = Shot::take(e, doc, 0, 612, 792);
    let items = pictures(e, doc, 0);
    let r = match op {
        "move" => mv(e, doc, 0, &items[0], 0.0, 30.0),
        "delete" => delete(e, doc, 0, &items[0]),
        _ => replace(e, doc, 0, &items[0], RGB_48X32),
    };
    let after = Shot::take(e, doc, 0, 612, 792);
    let n = differ_outside(&before, &after, &[[72.0, 92.0, 272.0, 222.0]]);
    let marked = unexpected(e, doc);
    let short = match &r {
        ResponseBody::Edit(_) => "accepted".to_string(),
        ResponseBody::Error { code, .. } => format!("{code:?}"),
        other => format!("{other:?}"),
    };
    println!("info_15 {name} [{op}]: {short}, marked {marked}, pixels changed elsewhere {n}");
}

#[test]
fn info_15_which_page_content_survives_a_regeneration() {
    let none: Vec<Vec<u8>> = vec![];
    let cases: Vec<(&str, &str, &str, Vec<Vec<u8>>)> = vec![
        ("plain text", "BT /F1 24 Tf 72 300 Td (Plain words here) Tj ET", "", none.clone()),
        ("Tc", "BT /F1 24 Tf 4 Tc 72 300 Td (Spaced words here) Tj ET", "", none.clone()),
        ("Tw", "BT /F1 24 Tf 20 Tw 72 300 Td (Spaced words here) Tj ET", "", none.clone()),
        ("Tz", "BT /F1 24 Tf 50 Tz 72 300 Td (Spaced words here) Tj ET", "", none.clone()),
        ("Ts", "BT /F1 24 Tf 3 Ts 72 300 Td (Spaced words here) Tj ET", "", none.clone()),
        ("TJ kerning", "BT /F1 24 Tf 72 300 Td [(Kern) -500 (ed) 200 (text)] TJ ET", "", none.clone()),
        ("TL T*", "BT /F1 24 Tf 30 TL 72 300 Td (Line one) Tj T* (Line two) Tj ET", "", none.clone()),
        ("render mode 3", "BT /F1 24 Tf 3 Tr 72 300 Td (Invisible OCR) Tj ET", "", none.clone()),
        ("sh", "q 300 300 200 200 re W n /Sh1 sh Q",
         "/Shading << /Sh1 << /ShadingType 2 /ColorSpace /DeviceRGB /Coords [300 0 500 0] /Function << /FunctionType 2 /Domain [0 1] /C0 [1 0 0] /C1 [0 0 1] /N 1 >> >> >>", none.clone()),
        ("pattern fill", "q /Pattern cs /P1 scn 300 100 200 150 re f Q",
         "/Pattern << /P1 << /PatternType 2 /Shading << /ShadingType 2 /ColorSpace /DeviceRGB /Coords [300 0 500 0] /Function << /FunctionType 2 /Domain [0 1] /C0 [0 1 0] /C1 [1 0 1] /N 1 >> >> >> >>", none.clone()),
        ("dash + caps", "q 0 0 1 RG 6 w [12 6] 0 d 1 J 1 j 300 300 m 500 500 l S Q", "", none.clone()),
        ("clip path on a path", "q 300 300 100 100 re W n 0 0 1 rg 300 300 200 200 re f Q", "", none.clone()),
        ("marked content", "/P <</MCID 0>> BDC BT /F1 24 Tf 72 300 Td (Tagged) Tj ET EMC", "", none.clone()),
        ("inline image", "q 100 0 0 100 300 300 cm BI /W 2 /H 2 /CS /RGB /BPC 8 /F /AHx ID 0000FF0000FF0000FF0000FF> EI Q", "", none.clone()),
    ];
    for (name, n, r, x) in &cases {
        info_case(name, n, r, x.clone(), "move");
    }
    for (name, n, r, x) in &cases {
        if ["Tw", "sh", "Tc", "Tz"].contains(name) {
            info_case(name, n, r, x.clone(), "delete");
            info_case(name, n, r, x.clone(), "replace");
        }
    }
    let soft = "q /GS1 gs 0 0 1 rg 300 300 200 200 re f Q";
    let soft_res = "/ExtGState << /GS1 << /SMask << /Type /Mask /S /Luminosity /G 11 0 R >> >> >>";
    let group = || {
        vec![stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 612 792] /Group << /S /Transparency /CS /DeviceGray >>",
        "0 g 300 300 200 200 re f 1 g 300 300 100 200 re f",
    )]
    };
    info_case("soft mask", soft, soft_res, group(), "delete");
    info_case("soft mask", soft, soft_res, group(), "replace");
}
