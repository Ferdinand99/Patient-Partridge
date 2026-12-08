//! The picture tools with the real engine process in its sandbox: every change goes to the engine
//! of a document through the pool, a JPEG travels in pieces and is checked by the engine before
//! PDFium sees it, and the result is saved with the save path of the app (a new file, checked by a
//! second sandboxed engine, put in place in one step).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use partridge_engine_client::{
    ClientError, EngineConfig, EnginePool, ImageFormat, SandboxPolicy, SaveOptions,
};
use partridge_protocol::ErrorCode;
use partridge_testkit as kit;

const RGB_48X32: &[u8] = include_bytes!("fixtures/edit/rgb-48x32.jpg");

fn config() -> EngineConfig {
    let mut config = EngineConfig::new(env!("CARGO_BIN_EXE_partridge-engine"));
    config.args = vec!["--pdfium-dir".into(), kit::pdfium_dir().into_os_string()];
    config.sandbox = SandboxPolicy::Required;
    config
}

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "partridge-editproc-{name}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        Dir(dir)
    }

    fn write(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, bytes).unwrap();
        path
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn code_of(e: ClientError) -> ErrorCode {
    match e {
        ClientError::Engine { code, .. } => code,
        other => panic!("{other:?}"),
    }
}

#[test]
fn every_picture_tool_works_in_the_sandbox_and_a_save_writes_the_result() {
    let dir = Dir::new("all");
    let path = dir.write("a.pdf", &kit::pictures_pdf());
    let pool = EnginePool::new(config(), 6);
    let (handle, _) = pool.open(&text(&path), None).unwrap();

    let items = pool.list_objects(handle, 0).unwrap();
    assert_eq!(items.len(), 4);
    let moved = pool
        .move_image(handle, 0, items[1].index, items[1].token, 20.0, 10.0)
        .unwrap();
    assert!((moved.rect[0] - (items[1].rect[0] + 20.0)).abs() < 0.1);
    let sized = pool
        .resize_image(
            handle,
            0,
            items[2].index,
            items[2].token,
            [80.0, 400.0, 180.0, 440.0],
        )
        .unwrap();
    assert!((sized.rect[3] - 440.0).abs() < 0.1);
    // A JPEG replaces the first picture; a delete takes the last off.
    let (replaced, snapshot) = pool
        .replace_image(handle, 0, items[0].index, items[0].token, RGB_48X32)
        .unwrap();
    assert_eq!(replaced.format, ImageFormat::Jpeg);
    assert_ne!(snapshot, 0);
    let items = pool.list_objects(handle, 0).unwrap();
    let last = items[3];
    let snapshot = pool
        .delete_object(handle, 0, last.index, last.token)
        .unwrap();
    assert_ne!(snapshot, 0);
    assert_eq!(pool.list_objects(handle, 0).unwrap().len(), 3);
    // The delete is taken back with the copy of the page tools.
    pool.pages_restore(handle, snapshot).unwrap();
    assert_eq!(pool.list_objects(handle, 0).unwrap().len(), 4);

    pool.save(handle, SaveOptions::default()).unwrap();
    let saved = fs::read(&path).unwrap();
    assert!(
        saved.windows(RGB_48X32.len()).any(|w| w == RGB_48X32),
        "the JPEG is not in the saved file as it was sent"
    );
    // The saved file is opened by another engine, with the pictures where they were put.
    let (again, _) = pool.open(&text(&path), None).unwrap();
    let back = pool.list_objects(again, 0).unwrap();
    assert_eq!(back.len(), 4);
    assert_eq!(back[0].format, ImageFormat::Jpeg);
    assert!((back[1].rect[0] - moved.rect[0]).abs() < 0.1);
    assert!((back[2].rect[3] - 440.0).abs() < 0.1);
}

#[test]
fn a_file_that_is_not_a_good_jpeg_is_refused_by_the_engine_and_the_engine_goes_on() {
    let dir = Dir::new("bad");
    let path = dir.write("a.pdf", &kit::pictures_pdf());
    let pool = EnginePool::new(config(), 6);
    let (handle, _) = pool.open(&text(&path), None).unwrap();
    let items = pool.list_objects(handle, 0).unwrap();
    let p = items[1];
    for bytes in [
        b"\x89PNG\r\n\x1a\n and then some".to_vec(),
        RGB_48X32[..RGB_48X32.len() - 9].to_vec(),
        vec![0xFF, 0xD8, 0xFF, 0xD9],
    ] {
        let e = pool
            .replace_image(handle, 0, p.index, p.token, &bytes)
            .unwrap_err();
        assert_eq!(code_of(e), ErrorCode::EditRefused);
    }
    // The engine is the same one, and the picture is as it was.
    assert_eq!(pool.list_objects(handle, 0).unwrap(), items);
    let stale = pool
        .move_image(handle, 0, p.index, p.token ^ 1, 1.0, 1.0)
        .unwrap_err();
    assert_eq!(code_of(stale), ErrorCode::EditStale);
}

#[test]
fn a_page_with_pictures_drawn_far_off_is_listed_and_the_engine_goes_on() {
    // A picture drawn two million points to the right, and one at 900,000: the first is left out of
    // the list (its box is not a number the protocol carries), the second is listed, and a move that
    // would take it past the limit is refused. The client decodes every answer, and the engine is
    // the one that was started.
    let content = "q 100 0 0 100 2000000 500 cm /Im1 Do Q
q 100 0 0 100 900000 400 cm /Im1 Do Q
q 100 0 0 100 72 300 cm /Im1 Do Q
";
    let dir = Dir::new("far");
    let path = dir.write("a.pdf", &kit::pictures_with_content_pdf(content));
    let pool = EnginePool::new(config(), 6);
    let (handle, _) = pool.open(&text(&path), None).unwrap();
    let items = pool.list_objects(handle, 0).unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].index, 1);
    let e = pool
        .move_image(handle, 0, items[0].index, items[0].token, 500_000.0, 0.0)
        .unwrap_err();
    assert_eq!(code_of(e), ErrorCode::EditRefused);
    assert_eq!(pool.list_objects(handle, 0).unwrap(), items);
    let moved = pool
        .move_image(handle, 0, items[1].index, items[1].token, 5.0, 5.0)
        .unwrap();
    assert!((moved.rect[0] - items[1].rect[0] - 5.0).abs() < 0.1);
}
