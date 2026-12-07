//! The client against an engine that misbehaves in the picture tools (see
//! examples/fake_edit_engine.rs). None of this may hurt the app: every case ends in an error for
//! that request, the engine is stopped, and the client stays usable.

use std::path::PathBuf;
use std::time::Duration;

use partridge_engine_client::{ClientError, EngineClient, EngineConfig};
use partridge_protocol::{ErrorCode, MAX_REPLACE_BYTES, MAX_SAVE_CHUNK};

fn fake_engine() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let dir = exe.parent().unwrap().parent().unwrap().join("examples");
    dir.join(format!("fake_edit_engine{}", std::env::consts::EXE_SUFFIX))
}

fn doc_path() -> String {
    static FILE: std::sync::OnceLock<partridge_testkit::TempFile> = std::sync::OnceLock::new();
    FILE.get_or_init(|| partridge_testkit::TempFile::new("doc.pdf", b"%PDF-1.7\n"))
        .path_str()
}

fn client_with(mode: &str) -> EngineClient {
    let mut config = EngineConfig::new(fake_engine());
    config.args = vec![mode.into()];
    config.timeout = Duration::from_secs(20);
    EngineClient::new(config)
}

fn assert_stopped<T: std::fmt::Debug>(result: Result<T, ClientError>, needle: &str) {
    match result {
        Err(ClientError::EngineStopped(why)) => {
            assert!(why.contains(needle), "wanted '{needle}' in '{why}'")
        }
        other => panic!("expected EngineStopped, got {other:?}"),
    }
}

#[test]
fn the_good_stand_in_works_through_every_tool() {
    let client = client_with("good");
    let doc = client.open(&doc_path(), None).unwrap().doc;
    let items = client.list_objects(doc, 0).unwrap();
    assert_eq!(items.iter().map(|p| p.index).collect::<Vec<_>>(), [1, 3]);
    assert_eq!(
        client.move_image(doc, 0, 3, 1003, 5.0, -5.0).unwrap().index,
        3
    );
    assert_eq!(
        client
            .resize_image(doc, 0, 1, 1001, [1.0, 2.0, 30.0, 40.0])
            .unwrap()
            .index,
        1
    );
    assert_eq!(client.delete_object(doc, 0, 1, 1001).unwrap(), 5);
    // A JPEG of more than one piece.
    let jpeg = vec![7u8; MAX_SAVE_CHUNK * 2 + 10];
    let (item, snapshot) = client.replace_image(doc, 0, 1, 1001, &jpeg).unwrap();
    assert_eq!((item.index, snapshot), (1, 6));
    // The engine is still the same one.
    assert_eq!(client.spawn_count(), 1);
}

#[test]
fn numbers_the_protocol_cannot_carry_are_refused_before_the_engine_is_asked() {
    let client = client_with("good");
    let doc = client.open(&doc_path(), None).unwrap().doc;
    for dx in [f32::NAN, f32::INFINITY, 2.0e6] {
        match client.move_image(doc, 0, 1, 1001, dx, 0.0) {
            Err(ClientError::Engine { code, .. }) => assert_eq!(code, ErrorCode::InvalidRequest),
            other => panic!("{other:?}"),
        }
    }
    for rect in [
        [0.0, 0.0, f32::NAN, 10.0],
        [10.0, 0.0, 0.0, 10.0],
        [0.0, 10.0, 10.0, 0.0],
        [0.0, 0.0, 10.0, 2.0e6],
    ] {
        assert!(matches!(
            client.resize_image(doc, 0, 1, 1001, rect),
            Err(ClientError::Engine {
                code: ErrorCode::InvalidRequest,
                ..
            })
        ));
    }
    assert!(client.replace_image(doc, 0, 1, 1001, &[]).is_err());
    let too_big = vec![0u8; MAX_REPLACE_BYTES + 1];
    assert!(client.replace_image(doc, 0, 1, 1001, &too_big).is_err());
    // None of that reached the engine, which is still the one that was started.
    assert_eq!(client.spawn_count(), 1);
    assert_eq!(client.list_objects(doc, 1).unwrap().len(), 2);
}

#[test]
fn an_engine_error_is_passed_on_as_it_is() {
    let client = client_with("good");
    let doc = client.open(&doc_path(), None).unwrap().doc;
    match client.list_objects(doc, 9) {
        Err(ClientError::Engine { code, .. }) => assert_eq!(code, ErrorCode::PageOutOfRange),
        other => panic!("{other:?}"),
    }
}

#[test]
fn pictures_with_a_box_that_is_not_a_box_stop_the_engine() {
    // A box of NaN does not even decode; a box with its sides the wrong way round decodes and is
    // not shown.
    for (mode, why) in [
        ("bad-rect", "unreadable"),
        ("inverted", "unexpected answer"),
    ] {
        let client = client_with(mode);
        let doc = client.open(&doc_path(), None).unwrap().doc;
        assert_stopped(client.list_objects(doc, 0), why);
        let client = client_with(mode);
        let doc = client.open(&doc_path(), None).unwrap().doc;
        assert_stopped(client.move_image(doc, 0, 1, 1001, 1.0, 1.0), why);
    }
}

#[test]
fn a_list_out_of_the_order_of_the_page_stops_the_engine() {
    let client = client_with("unordered");
    let doc = client.open(&doc_path(), None).unwrap().doc;
    assert_stopped(client.list_objects(doc, 0), "unexpected answer");
}

#[test]
fn an_answer_about_another_picture_than_the_one_asked_for_stops_the_engine() {
    let client = client_with("wrong-picture");
    let doc = client.open(&doc_path(), None).unwrap().doc;
    assert_stopped(
        client.move_image(doc, 0, 1, 1001, 1.0, 1.0),
        "unexpected answer",
    );
    let client = client_with("wrong-picture");
    let doc = client.open(&doc_path(), None).unwrap().doc;
    assert_stopped(
        client.resize_image(doc, 0, 1, 1001, [0.0, 0.0, 10.0, 10.0]),
        "unexpected answer",
    );
}

#[test]
fn an_answer_of_the_wrong_kind_stops_the_engine() {
    let client = client_with("wrong-kind");
    let doc = client.open(&doc_path(), None).unwrap().doc;
    assert_stopped(client.delete_object(doc, 0, 1, 1001), "unexpected answer");
    // The client is not stuck: opening again starts a new engine.
    assert!(client.open(&doc_path(), None).is_ok());
    assert_eq!(client.spawn_count(), 2);
}

#[test]
fn a_piece_that_is_acknowledged_with_another_count_stops_the_engine() {
    let client = client_with("ack-wrong");
    let doc = client.open(&doc_path(), None).unwrap().doc;
    assert_stopped(
        client.replace_image(doc, 0, 1, 1001, &[1, 2, 3]),
        "unexpected answer",
    );
}

#[test]
fn an_engine_that_never_answers_ends_with_a_time_out_for_that_request() {
    let mut config = EngineConfig::new(fake_engine());
    config.args = vec!["hang".into()];
    config.timeout = Duration::from_millis(500);
    let client = EngineClient::new(config);
    let doc = client.open(&doc_path(), None).unwrap().doc;
    assert!(client.list_objects(doc, 0).is_err());
}
