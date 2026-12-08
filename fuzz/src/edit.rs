//! The messages of the picture tools for the fuzz targets: valid messages built from fuzzer bytes
//! and the caps as assertions.

use arbitrary::{Result, Unstructured};
use partridge_protocol::{
    object_ability, EditRequest, EditResponse, ImageFormat, ObjectInfo, ObjectKind,
    MAX_EDIT_COORDINATE, MAX_OBJECTS_LISTED, MAX_REPLACE_BYTES, MAX_SAVE_CHUNK,
};

use crate::{chance, count_up_to};

/// A number a box or a move may hold: finite and inside the bound the decoder keeps.
fn bounded(u: &mut Unstructured) -> Result<f32> {
    if chance(u, 12)? {
        // Exactly on the bound, which the decoder must accept.
        return Ok(if u.arbitrary()? {
            MAX_EDIT_COORDINATE
        } else {
            -MAX_EDIT_COORDINATE
        });
    }
    Ok(u.int_in_range(-4000..=4000i32)? as f32 / 8.0)
}

fn a_box(u: &mut Unstructured) -> Result<[f32; 4]> {
    Ok([bounded(u)?, bounded(u)?, bounded(u)?, bounded(u)?])
}

/// A picture tool request that the encoder writes without cutting anything.
pub fn arb_edit_request(u: &mut Unstructured) -> Result<EditRequest> {
    let doc: u32 = u.arbitrary()?;
    Ok(match u.int_in_range(0..=7u8)? {
        0 => EditRequest::ListObjects {
            doc,
            page: u.arbitrary()?,
        },
        1 => EditRequest::MoveImage {
            doc,
            page: u.arbitrary()?,
            index: u.arbitrary()?,
            token: u.arbitrary()?,
            dx: bounded(u)?,
            dy: bounded(u)?,
        },
        2 => EditRequest::ResizeImage {
            doc,
            page: u.arbitrary()?,
            index: u.arbitrary()?,
            token: u.arbitrary()?,
            rect: a_box(u)?,
        },
        3 => EditRequest::DeleteObject {
            doc,
            page: u.arbitrary()?,
            index: u.arbitrary()?,
            token: u.arbitrary()?,
        },
        4 => EditRequest::ReplaceImageBegin {
            doc,
            page: u.arbitrary()?,
            index: u.arbitrary()?,
            token: u.arbitrary()?,
            size: if chance(u, 8)? {
                MAX_REPLACE_BYTES as u32
            } else {
                u.int_in_range(0..=MAX_REPLACE_BYTES as u32)?
            },
        },
        5 => {
            let len = if chance(u, 8)? {
                MAX_SAVE_CHUNK
            } else {
                count_up_to(u, MAX_SAVE_CHUNK)?.min(4096)
            };
            EditRequest::ReplaceImageChunk {
                doc,
                offset: u.arbitrary()?,
                data: u.bytes(len.min(u.len()))?.to_vec(),
            }
        }
        6 => EditRequest::ReplaceImageEnd { doc },
        _ => EditRequest::ReplaceImageAbort { doc },
    })
}

fn arb_info(u: &mut Unstructured) -> Result<ObjectInfo> {
    let rect = a_box(u)?;
    Ok(ObjectInfo {
        index: u.arbitrary()?,
        kind: ObjectKind::Image,
        token: u.arbitrary()?,
        rect,
        pixels: [u.arbitrary()?, u.arbitrary()?],
        format: ImageFormat::ALL[u.int_in_range(0..=ImageFormat::ALL.len() - 1)?],
        abilities: u.arbitrary::<u8>()? & object_ability::ALL,
    })
}

/// A picture tool answer that the encoder writes without cutting anything.
pub fn arb_edit_response(u: &mut Unstructured) -> Result<EditResponse> {
    Ok(match u.int_in_range(0..=5u8)? {
        0 => {
            let count = count_up_to(u, MAX_OBJECTS_LISTED)?;
            let mut items = Vec::with_capacity(count);
            for _ in 0..count {
                items.push(arb_info(u)?);
            }
            EditResponse::Objects { items }
        }
        1 => EditResponse::Changed { item: arb_info(u)? },
        2 => EditResponse::Removed {
            snapshot: u.arbitrary()?,
        },
        3 => EditResponse::Replaced {
            item: arb_info(u)?,
            snapshot: u.arbitrary()?,
        },
        4 => EditResponse::ReplaceReady,
        _ => EditResponse::ReplaceAck {
            received: u.arbitrary()?,
        },
    })
}

/// Panics when a picture tool request is outside the caps the protocol promises.
pub fn check_edit_request_caps(request: &EditRequest) {
    let number = |v: f32| {
        assert!(
            v.is_finite() && v.abs() <= MAX_EDIT_COORDINATE,
            "number {v}"
        )
    };
    match request {
        EditRequest::MoveImage { dx, dy, .. } => {
            number(*dx);
            number(*dy);
        }
        EditRequest::ResizeImage { rect, .. } => rect.iter().for_each(|v| number(*v)),
        EditRequest::ReplaceImageBegin { size, .. } => {
            assert!(
                *size as usize <= MAX_REPLACE_BYTES,
                "a picture of {size} bytes"
            );
        }
        EditRequest::ReplaceImageChunk { data, .. } => {
            assert!(
                data.len() <= MAX_SAVE_CHUNK,
                "piece of {} bytes",
                data.len()
            );
        }
        EditRequest::ListObjects { .. }
        | EditRequest::DeleteObject { .. }
        | EditRequest::ReplaceImageEnd { .. }
        | EditRequest::ReplaceImageAbort { .. } => {}
    }
}

/// Panics when a picture tool answer is outside the caps the protocol promises.
pub fn check_edit_response_caps(response: &EditResponse) {
    let info = |i: &ObjectInfo| {
        for v in i.rect {
            assert!(
                v.is_finite() && v.abs() <= MAX_EDIT_COORDINATE,
                "number {v}"
            );
        }
        assert_eq!(i.abilities & !object_ability::ALL, 0);
    };
    match response {
        EditResponse::Objects { items } => {
            assert!(
                items.len() <= MAX_OBJECTS_LISTED,
                "{} pictures",
                items.len()
            );
            items.iter().for_each(info);
        }
        EditResponse::Changed { item } | EditResponse::Replaced { item, .. } => info(item),
        EditResponse::Removed { .. }
        | EditResponse::ReplaceReady
        | EditResponse::ReplaceAck { .. } => {}
    }
}
