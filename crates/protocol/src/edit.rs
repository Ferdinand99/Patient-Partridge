//! The messages of the picture tools: list the pictures of a page, move or resize one, delete one,
//! and put a JPEG file in the place of one.
//!
//! A picture is named by its place in the list of the objects of its page (`index`) and by a
//! `token`, a number that the engine makes from what the picture is and where it sits. Every change
//! carries both, and the engine makes the token again from the page as it is: a picture that is not
//! at that place any more, or is not the one the window listed (another tool moved, replaced or
//! deleted something since), is refused as [`crate::ErrorCode::EditStale`] and nothing is changed.
//!
//! Boxes are `[left, top, right, bottom]` in points from the top left of the page as it is drawn
//! (after the page's own rotation), like the boxes of annotations. A change is made about the
//! picture's own box: a move shifts it, a resize puts it in a new box with the picture stretched to
//! fit (and a clip it has stretched with it).
//!
//! A JPEG that replaces a picture travels in pieces of at most [`MAX_SAVE_CHUNK`], up to
//! [`MAX_REPLACE_BYTES`] altogether, like the document of an insert: `ReplaceImageBegin` says the size,
//! the pieces follow, `ReplaceImageEnd` makes the change. The engine looks at the header of the JPEG
//! before PDFium sees any of it.
//!
//! Every list and every number has a cap that the decoder checks before it reserves anything.

use super::{put_f32, put_u32, ProtocolError, Reader, MAX_SAVE_CHUNK};

/// Most pictures the engine lists for one page. A page with more is refused (the answer says so
/// with an error), because a list that long could not be shown or told apart.
pub const MAX_OBJECTS_LISTED: usize = 1_000;

/// Most bytes of a JPEG that replaces a picture.
pub const MAX_REPLACE_BYTES: usize = 64 * 1024 * 1024;

/// Smallest side of a picture after a resize, in points.
pub const MIN_OBJECT_SIDE: f32 = 1.0;

/// Largest side of a picture after a resize, in points (200 inches, what PDF allows a page).
pub const MAX_OBJECT_SIDE: f32 = 14_400.0;

/// Largest number a place or a box may hold on the wire, in points.
pub const MAX_EDIT_COORDINATE: f32 = 1_000_000.0;

pub(crate) const FIRST_REQUEST_TAG: u8 = 140;
pub(crate) const LAST_REQUEST_TAG: u8 = 147;
pub(crate) const FIRST_RESPONSE_TAG: u8 = 240;
pub(crate) const LAST_RESPONSE_TAG: u8 = 245;

const TAG_LIST_OBJECTS: u8 = 140;
const TAG_MOVE_IMAGE: u8 = 141;
const TAG_RESIZE_IMAGE: u8 = 142;
const TAG_DELETE_OBJECT: u8 = 143;
const TAG_REPLACE_BEGIN: u8 = 144;
const TAG_REPLACE_CHUNK: u8 = 145;
const TAG_REPLACE_END: u8 = 146;
const TAG_REPLACE_ABORT: u8 = 147;

const TAG_OBJECTS: u8 = 240;
const TAG_CHANGED: u8 = 241;
const TAG_REMOVED: u8 = 242;
const TAG_REPLACED: u8 = 243;
const TAG_REPLACE_READY: u8 = 244;
const TAG_REPLACE_ACK: u8 = 245;

// The tags of the picture tools are not the tags of the page tools, the form designer, signing or
// redaction.
const _: () = assert!(
    LAST_REQUEST_TAG < crate::pages::FIRST_REQUEST_TAG
        || FIRST_REQUEST_TAG > crate::pages::LAST_REQUEST_TAG
);
const _: () = assert!(
    LAST_REQUEST_TAG < crate::author::FIRST_REQUEST_TAG
        || FIRST_REQUEST_TAG > crate::author::LAST_REQUEST_TAG
);
const _: () = assert!(
    LAST_REQUEST_TAG < crate::sign::FIRST_REQUEST_TAG
        || FIRST_REQUEST_TAG > crate::sign::LAST_REQUEST_TAG
);
const _: () = assert!(
    LAST_REQUEST_TAG < crate::redact::FIRST_REQUEST_TAG
        || FIRST_REQUEST_TAG > crate::redact::LAST_REQUEST_TAG
);
const _: () = assert!(
    LAST_RESPONSE_TAG < crate::pages::FIRST_RESPONSE_TAG
        || FIRST_RESPONSE_TAG > crate::pages::LAST_RESPONSE_TAG
);
const _: () = assert!(
    LAST_RESPONSE_TAG < crate::author::FIRST_RESPONSE_TAG
        || FIRST_RESPONSE_TAG > crate::author::LAST_RESPONSE_TAG
);
const _: () = assert!(
    LAST_RESPONSE_TAG < crate::sign::FIRST_RESPONSE_TAG
        || FIRST_RESPONSE_TAG > crate::sign::LAST_RESPONSE_TAG
);
const _: () = assert!(
    LAST_RESPONSE_TAG < crate::redact::FIRST_RESPONSE_TAG
        || FIRST_RESPONSE_TAG > crate::redact::LAST_RESPONSE_TAG
);

/// What a listed object is. Only pictures are listed in 0.4.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ObjectKind {
    Image = 1,
}

impl ObjectKind {
    pub fn from_u8(v: u8) -> Result<ObjectKind, ProtocolError> {
        match v {
            1 => Ok(ObjectKind::Image),
            other => Err(ProtocolError::UnknownValue(other)),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            ObjectKind::Image => "image",
        }
    }
}

/// How the data of a picture is stored in the file, for a label: the engine tells a JPEG from the
/// rest, nothing here decides what can be done with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ImageFormat {
    /// Stored as it is, or in a form the engine has no name for.
    Other = 0,
    /// A JPEG (DCT).
    Jpeg = 1,
    /// Compressed with Flate: what PDF writers use for lossless pictures.
    Flate = 2,
    /// Another compression (JPEG 2000, CCITT, JBIG2, LZW, run length).
    Special = 3,
}

impl ImageFormat {
    pub const ALL: [ImageFormat; 4] = [
        ImageFormat::Other,
        ImageFormat::Jpeg,
        ImageFormat::Flate,
        ImageFormat::Special,
    ];

    pub fn from_u8(v: u8) -> Result<ImageFormat, ProtocolError> {
        ImageFormat::ALL
            .into_iter()
            .find(|f| *f as u8 == v)
            .ok_or(ProtocolError::UnknownValue(v))
    }

    pub fn name(self) -> &'static str {
        match self {
            ImageFormat::Other => "other",
            ImageFormat::Jpeg => "jpeg",
            ImageFormat::Flate => "flate",
            ImageFormat::Special => "special",
        }
    }
}

/// The bits of [`ObjectInfo::abilities`].
pub mod object_ability {
    /// The picture can be moved.
    pub const MOVE: u8 = 1;
    /// The picture can be given another size.
    pub const RESIZE: u8 = 2;
    /// The picture can be deleted.
    pub const DELETE: u8 = 4;
    /// The picture can be replaced by a JPEG.
    pub const REPLACE: u8 = 8;
    /// All of them.
    pub const ALL: u8 = MOVE | RESIZE | DELETE | REPLACE;
}

/// A picture of a page as the window sees it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ObjectInfo {
    /// The place of the picture in the list of the objects of its page.
    pub index: u32,
    pub kind: ObjectKind,
    /// A number made from what the picture is and where it sits (see the module comment).
    pub token: u64,
    /// The box of the picture, `[left, top, right, bottom]` in points on the page as it is drawn.
    pub rect: [f32; 4],
    /// The size of the picture in pixels.
    pub pixels: [u32; 2],
    pub format: ImageFormat,
    /// What can be done with it (see [`object_ability`]): nothing when the document does not allow
    /// its pages to be changed.
    pub abilities: u8,
}

/// A request of the picture tools.
#[derive(Debug, Clone, PartialEq)]
pub enum EditRequest {
    /// The pictures of a page, at most [`MAX_OBJECTS_LISTED`].
    ListObjects { doc: u32, page: u32 },
    /// Moves a picture by `dx` and `dy`, in points on the page as it is drawn (right and down are
    /// positive).
    MoveImage {
        doc: u32,
        page: u32,
        index: u32,
        token: u64,
        dx: f32,
        dy: f32,
    },
    /// Puts a picture in a new box, `[left, top, right, bottom]` on the page as it is drawn.
    ResizeImage {
        doc: u32,
        page: u32,
        index: u32,
        token: u64,
        rect: [f32; 4],
    },
    /// Takes a picture off the page. The engine keeps a copy of the document as it was, and says
    /// its number. Only the picture goes: the same picture drawn elsewhere on the page or on
    /// another page stays.
    DeleteObject {
        doc: u32,
        page: u32,
        index: u32,
        token: u64,
    },
    /// Begins to hand over a JPEG that replaces a picture: `size` bytes follow in pieces.
    ReplaceImageBegin {
        doc: u32,
        page: u32,
        index: u32,
        token: u64,
        size: u32,
    },
    /// The next piece of the JPEG, which must start at `offset`.
    ReplaceImageChunk {
        doc: u32,
        offset: u32,
        data: Vec<u8>,
    },
    /// The JPEG is complete: check it and put it in the place of the picture.
    ReplaceImageEnd { doc: u32 },
    /// Drop what `ReplaceImageBegin` and `ReplaceImageChunk` have gathered.
    ReplaceImageAbort { doc: u32 },
}

/// An answer of the picture tools.
#[derive(Debug, Clone, PartialEq)]
pub enum EditResponse {
    /// The pictures of a page.
    Objects {
        items: Vec<ObjectInfo>,
    },
    /// The picture after a move or a resize.
    Changed {
        item: ObjectInfo,
    },
    /// The picture is gone. `snapshot` is the number of the copy of the document before the
    /// delete, to go back to it (0 when the document is too big to keep a copy: then the delete is
    /// refused, so a 0 here means a copy was lost).
    Removed {
        snapshot: u32,
    },
    /// The picture after it was replaced, with the number of the copy of the document before.
    Replaced {
        item: ObjectInfo,
        snapshot: u32,
    },
    ReplaceReady,
    /// How many bytes of the JPEG the engine holds now.
    ReplaceAck {
        received: u32,
    },
}

fn put_box(out: &mut Vec<u8>, b: &[f32; 4]) {
    for v in b {
        put_f32(out, *v);
    }
}

fn get_number(r: &mut Reader<'_>) -> Result<f32, ProtocolError> {
    let v = r.f32()?;
    if !v.is_finite() || v.abs() > MAX_EDIT_COORDINATE {
        return Err(ProtocolError::InvalidLength);
    }
    Ok(v)
}

fn get_box(r: &mut Reader<'_>) -> Result<[f32; 4], ProtocolError> {
    Ok([
        get_number(r)?,
        get_number(r)?,
        get_number(r)?,
        get_number(r)?,
    ])
}

fn put_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn get_u64(r: &mut Reader<'_>) -> Result<u64, ProtocolError> {
    let b = r.take(8)?;
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(b);
    Ok(u64::from_le_bytes(bytes))
}

/// Bytes of one [`ObjectInfo`] on the wire.
const INFO_LEN: usize = 4 + 1 + 8 + 16 + 8 + 1 + 1;

fn put_info(out: &mut Vec<u8>, item: &ObjectInfo) {
    put_u32(out, item.index);
    out.push(item.kind as u8);
    put_u64(out, item.token);
    put_box(out, &item.rect);
    put_u32(out, item.pixels[0]);
    put_u32(out, item.pixels[1]);
    out.push(item.format as u8);
    out.push(item.abilities);
}

fn get_info(r: &mut Reader<'_>) -> Result<ObjectInfo, ProtocolError> {
    let index = r.u32()?;
    let kind = ObjectKind::from_u8(r.u8()?)?;
    let token = get_u64(r)?;
    let rect = get_box(r)?;
    let pixels = [r.u32()?, r.u32()?];
    let format = ImageFormat::from_u8(r.u8()?)?;
    let abilities = r.u8()?;
    if abilities & !object_ability::ALL != 0 {
        return Err(ProtocolError::UnknownValue(abilities));
    }
    Ok(ObjectInfo {
        index,
        kind,
        token,
        rect,
        pixels,
        format,
        abilities,
    })
}

impl EditRequest {
    /// Writes the request: tag, id, fields.
    pub(crate) fn encode(&self, id: u32, out: &mut Vec<u8>) {
        match self {
            EditRequest::ListObjects { doc, page } => {
                out.push(TAG_LIST_OBJECTS);
                put_u32(out, id);
                put_u32(out, *doc);
                put_u32(out, *page);
            }
            EditRequest::MoveImage {
                doc,
                page,
                index,
                token,
                dx,
                dy,
            } => {
                out.push(TAG_MOVE_IMAGE);
                put_u32(out, id);
                put_u32(out, *doc);
                put_u32(out, *page);
                put_u32(out, *index);
                put_u64(out, *token);
                put_f32(out, *dx);
                put_f32(out, *dy);
            }
            EditRequest::ResizeImage {
                doc,
                page,
                index,
                token,
                rect,
            } => {
                out.push(TAG_RESIZE_IMAGE);
                put_u32(out, id);
                put_u32(out, *doc);
                put_u32(out, *page);
                put_u32(out, *index);
                put_u64(out, *token);
                put_box(out, rect);
            }
            EditRequest::DeleteObject {
                doc,
                page,
                index,
                token,
            } => {
                out.push(TAG_DELETE_OBJECT);
                put_u32(out, id);
                put_u32(out, *doc);
                put_u32(out, *page);
                put_u32(out, *index);
                put_u64(out, *token);
            }
            EditRequest::ReplaceImageBegin {
                doc,
                page,
                index,
                token,
                size,
            } => {
                out.push(TAG_REPLACE_BEGIN);
                put_u32(out, id);
                put_u32(out, *doc);
                put_u32(out, *page);
                put_u32(out, *index);
                put_u64(out, *token);
                put_u32(out, *size);
            }
            EditRequest::ReplaceImageChunk { doc, offset, data } => {
                let data = &data[..data.len().min(MAX_SAVE_CHUNK)];
                out.reserve(data.len() + 16);
                out.push(TAG_REPLACE_CHUNK);
                put_u32(out, id);
                put_u32(out, *doc);
                put_u32(out, *offset);
                put_u32(out, data.len() as u32);
                out.extend_from_slice(data);
            }
            EditRequest::ReplaceImageEnd { doc } => {
                out.push(TAG_REPLACE_END);
                put_u32(out, id);
                put_u32(out, *doc);
            }
            EditRequest::ReplaceImageAbort { doc } => {
                out.push(TAG_REPLACE_ABORT);
                put_u32(out, id);
                put_u32(out, *doc);
            }
        }
    }

    /// Reads the fields of the request with this tag (the tag and the id are read already).
    pub(crate) fn decode(tag: u8, r: &mut Reader<'_>) -> Result<EditRequest, ProtocolError> {
        Ok(match tag {
            TAG_LIST_OBJECTS => EditRequest::ListObjects {
                doc: r.u32()?,
                page: r.u32()?,
            },
            TAG_MOVE_IMAGE => EditRequest::MoveImage {
                doc: r.u32()?,
                page: r.u32()?,
                index: r.u32()?,
                token: get_u64(r)?,
                dx: get_number(r)?,
                dy: get_number(r)?,
            },
            TAG_RESIZE_IMAGE => EditRequest::ResizeImage {
                doc: r.u32()?,
                page: r.u32()?,
                index: r.u32()?,
                token: get_u64(r)?,
                rect: get_box(r)?,
            },
            TAG_DELETE_OBJECT => EditRequest::DeleteObject {
                doc: r.u32()?,
                page: r.u32()?,
                index: r.u32()?,
                token: get_u64(r)?,
            },
            TAG_REPLACE_BEGIN => {
                let doc = r.u32()?;
                let page = r.u32()?;
                let index = r.u32()?;
                let token = get_u64(r)?;
                let size = r.u32()?;
                if size as usize > MAX_REPLACE_BYTES {
                    return Err(ProtocolError::InvalidLength);
                }
                EditRequest::ReplaceImageBegin {
                    doc,
                    page,
                    index,
                    token,
                    size,
                }
            }
            TAG_REPLACE_CHUNK => {
                let doc = r.u32()?;
                let offset = r.u32()?;
                let len = r.u32()? as usize;
                if len > MAX_SAVE_CHUNK {
                    return Err(ProtocolError::InvalidLength);
                }
                EditRequest::ReplaceImageChunk {
                    doc,
                    offset,
                    data: r.take(len)?.to_vec(),
                }
            }
            TAG_REPLACE_END => EditRequest::ReplaceImageEnd { doc: r.u32()? },
            TAG_REPLACE_ABORT => EditRequest::ReplaceImageAbort { doc: r.u32()? },
            other => return Err(ProtocolError::UnknownTag(other)),
        })
    }
}

impl EditResponse {
    pub(crate) fn encode(&self, id: u32, out: &mut Vec<u8>) {
        match self {
            EditResponse::Objects { items } => {
                out.push(TAG_OBJECTS);
                put_u32(out, id);
                let items = &items[..items.len().min(MAX_OBJECTS_LISTED)];
                put_u32(out, items.len() as u32);
                for item in items {
                    put_info(out, item);
                }
            }
            EditResponse::Changed { item } => {
                out.push(TAG_CHANGED);
                put_u32(out, id);
                put_info(out, item);
            }
            EditResponse::Removed { snapshot } => {
                out.push(TAG_REMOVED);
                put_u32(out, id);
                put_u32(out, *snapshot);
            }
            EditResponse::Replaced { item, snapshot } => {
                out.push(TAG_REPLACED);
                put_u32(out, id);
                put_info(out, item);
                put_u32(out, *snapshot);
            }
            EditResponse::ReplaceReady => {
                out.push(TAG_REPLACE_READY);
                put_u32(out, id);
            }
            EditResponse::ReplaceAck { received } => {
                out.push(TAG_REPLACE_ACK);
                put_u32(out, id);
                put_u32(out, *received);
            }
        }
    }

    pub(crate) fn decode(tag: u8, r: &mut Reader<'_>) -> Result<EditResponse, ProtocolError> {
        Ok(match tag {
            TAG_OBJECTS => {
                let count = r.u32()? as usize;
                if count > MAX_OBJECTS_LISTED {
                    return Err(ProtocolError::InvalidLength);
                }
                if count > r.remaining() / INFO_LEN {
                    return Err(ProtocolError::Truncated);
                }
                let items = (0..count)
                    .map(|_| get_info(r))
                    .collect::<Result<Vec<_>, _>>()?;
                EditResponse::Objects { items }
            }
            TAG_CHANGED => EditResponse::Changed { item: get_info(r)? },
            TAG_REMOVED => EditResponse::Removed { snapshot: r.u32()? },
            TAG_REPLACED => EditResponse::Replaced {
                item: get_info(r)?,
                snapshot: r.u32()?,
            },
            TAG_REPLACE_READY => EditResponse::ReplaceReady,
            TAG_REPLACE_ACK => EditResponse::ReplaceAck { received: r.u32()? },
            other => return Err(ProtocolError::UnknownTag(other)),
        })
    }
}
