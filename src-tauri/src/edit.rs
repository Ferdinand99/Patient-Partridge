//! The commands of the picture tools: list the pictures of a page, move or resize one, delete one,
//! and put a JPEG in the place of one.
//!
//! The window names a page, a place in the list of the pictures of the page and the token it was
//! given for it (a number the engine makes from what the picture is, sent as text because it
//! does not fit a number of the window), and boxes in points. It never names a file: the file of a
//! JPEG is picked in the dialog of the system that this process opens, read here (a plain file, not
//! bigger than the engine takes) and handed to the engine in pieces. The engine looks at the file
//! before PDFium sees it. Every change is made in the engine of the document and is saved with the
//! same commands as any other change; it counts as an unsaved change from the start.

use std::io::Read;
use std::path::Path;

use partridge_engine_client::{
    object_ability, ClientError, ImageFormat, ObjectInfo, MAX_REPLACE_BYTES,
};
use partridge_protocol::ErrorCode;
use serde::Serialize;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_dialog::DialogExt;

use crate::pages::{permit, unsaved, Changing};
use crate::{blocking, round2, CommandError, Engine, UpdateState};

/// What can be done with a picture.
#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PictureAbilities {
    #[serde(rename = "move")]
    movable: bool,
    resize: bool,
    delete: bool,
    replace: bool,
}

/// A picture of a page as the window sees it. `rect` is `[left, top, right, bottom]` in points from
/// the top left of the page as it is drawn; `token` is the text of a number to hand back with every
/// change of the picture.
#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PictureInfo {
    index: u32,
    token: String,
    rect: [f32; 4],
    pixels: [u32; 2],
    format: &'static str,
    can: PictureAbilities,
}

impl From<ObjectInfo> for PictureInfo {
    fn from(item: ObjectInfo) -> Self {
        PictureInfo {
            index: item.index,
            token: item.token.to_string(),
            rect: item.rect.map(round2),
            pixels: item.pixels,
            format: match item.format {
                ImageFormat::Jpeg => "jpeg",
                ImageFormat::Flate => "flate",
                ImageFormat::Special => "special",
                ImageFormat::Other => "other",
            },
            can: PictureAbilities {
                movable: item.abilities & object_ability::MOVE != 0,
                resize: item.abilities & object_ability::RESIZE != 0,
                delete: item.abilities & object_ability::DELETE != 0,
                replace: item.abilities & object_ability::REPLACE != 0,
            },
        }
    }
}

/// A picture that was replaced, and the number of the copy of the document before the change, to go
/// back to it (see `pages_restore`).
#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ReplacedInfo {
    item: PictureInfo,
    snapshot: u32,
}

fn bad(message: &str) -> CommandError {
    CommandError::from(ClientError::Engine {
        code: ErrorCode::InvalidRequest,
        message: message.into(),
    })
}

/// The token the window hands back: the text of a number.
fn token_of(text: &str) -> Result<u64, CommandError> {
    if text.is_empty() || text.len() > 20 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad("the token of the picture is not usable"));
    }
    text.parse::<u64>()
        .map_err(|_| bad("the token of the picture is not usable"))
}

/// The pictures of a page.
#[tauri::command]
pub async fn list_pictures(
    engine: State<'_, Engine>,
    doc: u64,
    page: u32,
) -> Result<Vec<PictureInfo>, CommandError> {
    let pool = engine.0.clone();
    let items = blocking(move || pool.list_objects(doc, page)).await?;
    Ok(items.into_iter().map(PictureInfo::from).collect())
}

/// Moves a picture by `dx` and `dy` points on the page as it is drawn.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn move_picture(
    engine: State<'_, Engine>,
    update_state: State<'_, UpdateState>,
    doc: u64,
    page: u32,
    index: u32,
    token: String,
    dx: f32,
    dy: f32,
) -> Result<PictureInfo, CommandError> {
    let token = token_of(&token)?;
    let _permit = permit(&update_state)?;
    let _changing = Changing::begin(&update_state, doc);
    let pool = engine.0.clone();
    let item = blocking(move || pool.move_image(doc, page, index, token, dx, dy)).await?;
    unsaved(&update_state, doc);
    Ok(item.into())
}

/// Puts a picture in a new box, `[left, top, right, bottom]` in points on the page as it is drawn.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn resize_picture(
    engine: State<'_, Engine>,
    update_state: State<'_, UpdateState>,
    doc: u64,
    page: u32,
    index: u32,
    token: String,
    rect: [f32; 4],
) -> Result<PictureInfo, CommandError> {
    let token = token_of(&token)?;
    let _permit = permit(&update_state)?;
    let _changing = Changing::begin(&update_state, doc);
    let pool = engine.0.clone();
    let item = blocking(move || pool.resize_image(doc, page, index, token, rect)).await?;
    unsaved(&update_state, doc);
    Ok(item.into())
}

/// Takes a picture off the page. The answer is the number of the copy of the document before the
/// change, to go back to it with `pages_restore`.
#[tauri::command]
pub async fn delete_picture(
    engine: State<'_, Engine>,
    update_state: State<'_, UpdateState>,
    doc: u64,
    page: u32,
    index: u32,
    token: String,
) -> Result<u32, CommandError> {
    let token = token_of(&token)?;
    let _permit = permit(&update_state)?;
    let _changing = Changing::begin(&update_state, doc);
    let pool = engine.0.clone();
    let snapshot = blocking(move || pool.delete_object(doc, page, index, token)).await?;
    unsaved(&update_state, doc);
    Ok(snapshot)
}

/// Reads a JPEG file: a plain file, not bigger than the engine takes.
fn read_jpeg_file(path: &Path) -> Result<Vec<u8>, CommandError> {
    let unreadable = || CommandError {
        code: "edit_file_unreadable".into(),
        message: "The picture file could not be read.".into(),
    };
    let meta = std::fs::metadata(path).map_err(|_| unreadable())?;
    if !meta.is_file() {
        return Err(CommandError {
            code: "edit_file_unreadable".into(),
            message: "That is not a file.".into(),
        });
    }
    if meta.len() as usize > MAX_REPLACE_BYTES {
        return Err(CommandError {
            code: "edit_file_too_big".into(),
            message: "The picture file is bigger than 64 MiB.".into(),
        });
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    std::fs::File::open(path)
        .and_then(|f| f.take(MAX_REPLACE_BYTES as u64 + 1).read_to_end(&mut bytes))
        .map_err(|_| unreadable())?;
    if bytes.len() > MAX_REPLACE_BYTES {
        return Err(CommandError {
            code: "edit_file_too_big".into(),
            message: "The picture file is bigger than 64 MiB.".into(),
        });
    }
    Ok(bytes)
}

/// Asks which JPEG file to use, with the dialog of the system that this process opens, and puts
/// it in the place of a picture. `None` when the person cancels the dialog.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn replace_picture(
    app: AppHandle,
    engine: State<'_, Engine>,
    update_state: State<'_, UpdateState>,
    doc: u64,
    page: u32,
    index: u32,
    token: String,
) -> Result<Option<ReplacedInfo>, CommandError> {
    let token = token_of(&token)?;
    // The dialog is the person's to answer for as long as they like; the gate (which an update
    // install closes) is entered only afterwards, so the dialog never holds an update back.
    let dialog_app = app.clone();
    let chosen = tauri::async_runtime::spawn_blocking(move || {
        let mut dialog = dialog_app
            .dialog()
            .file()
            .add_filter("JPEG pictures", &["jpg", "jpeg"]);
        if let Some(window) = dialog_app.get_webview_window("main") {
            dialog = dialog.set_parent(&window);
        }
        dialog.blocking_pick_file()
    })
    .await
    .map_err(|e| CommandError {
        code: "internal".into(),
        message: e.to_string(),
    })?;
    let Some(chosen) = chosen else {
        return Ok(None);
    };
    let Ok(path) = chosen.into_path() else {
        return Err(CommandError {
            code: "edit_file_unreadable".into(),
            message: "That place is not a file on this computer.".into(),
        });
    };
    let jpeg = blocking_read(path).await?;
    let _permit = permit(&update_state)?;
    let _changing = Changing::begin(&update_state, doc);
    let pool = engine.0.clone();
    let (item, snapshot) =
        blocking(move || pool.replace_image(doc, page, index, token, &jpeg)).await?;
    unsaved(&update_state, doc);
    Ok(Some(ReplacedInfo {
        item: item.into(),
        snapshot,
    }))
}

async fn blocking_read(path: std::path::PathBuf) -> Result<Vec<u8>, CommandError> {
    tauri::async_runtime::spawn_blocking(move || read_jpeg_file(&path))
        .await
        .map_err(|e| CommandError {
            code: "internal".into(),
            message: e.to_string(),
        })?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_is_the_text_of_a_number_and_nothing_else() {
        assert_eq!(token_of("0").unwrap(), 0);
        assert_eq!(token_of("18446744073709551615").unwrap(), u64::MAX);
        for bad in [
            "",
            " 1",
            "1 ",
            "-1",
            "+1",
            "1e3",
            "0x10",
            "18446744073709551616",
            "123456789012345678901",
            "\u{661}",
        ] {
            assert!(token_of(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_picture_is_told_with_its_token_as_text_and_its_box_rounded() {
        let item = ObjectInfo {
            index: 4,
            kind: partridge_engine_client::ObjectKind::Image,
            token: u64::MAX,
            rect: [10.123456, 20.0, 110.987, 220.5],
            pixels: [640, 480],
            format: ImageFormat::Jpeg,
            abilities: object_ability::MOVE | object_ability::DELETE,
        };
        let info = PictureInfo::from(item);
        assert_eq!(info.token, "18446744073709551615");
        assert_eq!(info.rect, [10.12, 20.0, 110.99, 220.5]);
        assert_eq!(info.format, "jpeg");
        assert!(info.can.movable && info.can.delete && !info.can.resize && !info.can.replace);
        let text = serde_json::to_string(&info).unwrap();
        assert!(text.contains("\"token\":\"18446744073709551615\""));
        assert!(text.contains("\"move\":true"));
    }

    #[test]
    fn a_jpeg_file_must_be_a_plain_file_that_fits() {
        let dir = std::env::temp_dir().join(format!("pp-edit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.jpg");
        std::fs::write(&file, [0xFF, 0xD8, 0xFF, 0xD9]).unwrap();
        assert_eq!(read_jpeg_file(&file).unwrap(), vec![0xFF, 0xD8, 0xFF, 0xD9]);
        assert_eq!(
            read_jpeg_file(&dir).unwrap_err().code,
            "edit_file_unreadable"
        );
        assert_eq!(
            read_jpeg_file(&dir.join("missing.jpg")).unwrap_err().code,
            "edit_file_unreadable"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
