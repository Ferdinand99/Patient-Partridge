//! The seeds of the picture tools: one valid message of every kind for the decoders, the JPEG files
//! of the tests for the check of a JPEG, and scripts for the target that runs the tools.

use std::fs;
use std::path::Path;

use partridge_protocol::{
    object_ability, EditRequest, EditResponse, ImageFormat, ObjectInfo, ObjectKind, Request,
    RequestBody, Response, ResponseBody,
};

fn write(dir: &Path, target: &str, name: &str, bytes: &[u8]) {
    let folder = dir.join(target);
    fs::create_dir_all(&folder).expect("a seed folder");
    fs::write(folder.join(name), bytes).expect("a seed");
}

fn info(index: u32) -> ObjectInfo {
    ObjectInfo {
        index,
        kind: ObjectKind::Image,
        token: 0x1234_5678_9abc_def0 + u64::from(index),
        rect: [72.0, 92.0, 272.0, 192.0],
        pixels: [640, 480],
        format: ImageFormat::Jpeg,
        abilities: object_ability::ALL,
    }
}

pub fn write_edit_seeds(dir: &Path) {
    let requests = [
        ("edit_list", EditRequest::ListObjects { doc: 1, page: 0 }),
        (
            "edit_move",
            EditRequest::MoveImage {
                doc: 1,
                page: 0,
                index: 3,
                token: 42,
                dx: 12.5,
                dy: -4.0,
            },
        ),
        (
            "edit_resize",
            EditRequest::ResizeImage {
                doc: 1,
                page: 0,
                index: 3,
                token: 42,
                rect: [10.0, 20.0, 210.0, 120.0],
            },
        ),
        (
            "edit_delete",
            EditRequest::DeleteObject {
                doc: 1,
                page: 0,
                index: 3,
                token: 42,
            },
        ),
        (
            "edit_replace_begin",
            EditRequest::ReplaceImageBegin {
                doc: 1,
                page: 0,
                index: 3,
                token: 42,
                size: 712,
            },
        ),
        (
            "edit_replace_chunk",
            EditRequest::ReplaceImageChunk {
                doc: 1,
                offset: 0,
                data: vec![0xFF, 0xD8, 0xFF, 0xE0, 0, 16],
            },
        ),
        ("edit_replace_end", EditRequest::ReplaceImageEnd { doc: 1 }),
        (
            "edit_replace_abort",
            EditRequest::ReplaceImageAbort { doc: 1 },
        ),
    ];
    for (name, request) in requests {
        let bytes = Request {
            id: 7,
            body: RequestBody::Edit(request),
        }
        .encode();
        write(dir, "protocol_request_decode", name, &bytes);
    }
    let responses = [
        (
            "edit_objects",
            EditResponse::Objects {
                items: vec![info(1), info(3)],
            },
        ),
        ("edit_changed", EditResponse::Changed { item: info(3) }),
        ("edit_removed", EditResponse::Removed { snapshot: 4 }),
        (
            "edit_replaced",
            EditResponse::Replaced {
                item: info(3),
                snapshot: 5,
            },
        ),
        ("edit_ready", EditResponse::ReplaceReady),
        ("edit_ack", EditResponse::ReplaceAck { received: 1024 }),
    ];
    for (name, response) in responses {
        let bytes = Response {
            id: 8,
            body: ResponseBody::Edit(response),
        }
        .encode();
        write(dir, "protocol_response_decode", name, &bytes);
    }
    // The JPEG files of the tests, for the check of a JPEG (the first byte of an input of the
    // target picks the document; the files are inputs as they are as well).
    for (name, bytes) in [
        (
            "rgb_48x32.jpg",
            &include_bytes!("../../crates/engine/tests/fixtures/edit/rgb-48x32.jpg")[..],
        ),
        (
            "rgb_16x48.jpg",
            &include_bytes!("../../crates/engine/tests/fixtures/edit/rgb-16x48.jpg")[..],
        ),
        (
            "gray_48x32.jpg",
            &include_bytes!("../../crates/engine/tests/fixtures/edit/gray-48x32.jpg")[..],
        ),
        (
            "progressive_48x32.jpg",
            &include_bytes!("../../crates/engine/tests/fixtures/edit/progressive-48x32.jpg")[..],
        ),
    ] {
        write(dir, "edit_image", name, bytes);
    }
    // A file with the extras of a camera and of a program (EXIF, a thumbnail, a comment, a profile
    // that is not one), for the cleaner of the target.
    let plain = &include_bytes!("../../crates/engine/tests/fixtures/edit/rgb-48x32.jpg")[..];
    let mut extras = vec![0xFF, 0xD8];
    for (code, body) in [
        (0xE1u8, &b"Exif\0\0a place and a time"[..]),
        (0xE0, b"JFXX\0\x10a thumbnail of the whole photo"),
        (0xFE, b"a comment"),
        (0xE2, b"ICC_PROFILE\0\x01\x01short"),
        (0xED, b"Photoshop 3.0\0more"),
    ] {
        extras.extend([0xFF, code]);
        extras.extend((body.len() as u16 + 2).to_be_bytes());
        extras.extend(body);
    }
    extras.extend(&plain[2..]);
    write(dir, "edit_image", "extras.jpg", &extras);
    // Scripts: the first byte picks the document, the rest is the steps (and the JPEG of a replacement).
    let mut state = 0x9e37_79b9u32;
    for fixture in 0..28u8 {
        let mut script = vec![fixture];
        for _ in 0..200 {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            script.push((state >> 24) as u8);
        }
        write(dir, "edit_image", &format!("script_{fixture}"), &script);
    }
    // A script that moves, resizes, replaces and deletes with the pictures it has listed.
    let planned: Vec<u8> = vec![
        0, 0, 0, 1, 9, 9, 9, 9, 9, 9, 2, 5, 5, 5, 5, 5, 5, 5, 5, 4, 0, 0, 0, 0, 0, 0, 0, 0, 3, 0,
        0, 0, 0, 0, 0, 6, 7, 7, 7,
    ];
    write(dir, "edit_image", "planned", &planned);
}
