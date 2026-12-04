use std::{fs, path::Path};

use c60::session::{Queue, Session};

#[test]
fn reordering_upcoming_tracks_keeps_the_current_track_and_changes_next() {
    let mut queue = Queue::default();
    queue.play_now("current.mp3".into());
    queue.enqueue("first.mp3".into());
    queue.enqueue("second.mp3".into());
    queue.enqueue("third.mp3".into());
    assert!(queue.move_upcoming(2, 0));
    assert_eq!(queue.current(), Some(Path::new("current.mp3")));
    assert_eq!(queue.next_track(), Some(Path::new("third.mp3")));
    assert_eq!(queue.next_track(), Some(Path::new("first.mp3")));
    assert_eq!(queue.next_track(), Some(Path::new("second.mp3")));
}

#[test]
fn rejected_upcoming_edits_leave_playback_and_queue_unchanged() {
    let mut queue = Queue::default();
    queue.play_now("previous.mp3".into());
    queue.play_now("current.mp3".into());
    queue.enqueue("first.mp3".into());
    queue.enqueue("second.mp3".into());
    let before = queue.clone();
    let len = queue.upcoming().len();

    for (from, to) in [(0, 0), (len, 0), (0, len)] {
        assert!(!queue.move_upcoming(from, to), "move {from} → {to}");
        assert_eq!(queue, before, "move {from} → {to} changed the queue");
    }
    assert_eq!(queue.remove_upcoming(len), None);
    assert_eq!(queue, before);
}

#[test]
fn previous_without_history_keeps_the_current_and_upcoming_tracks() {
    let mut queue = Queue::default();
    queue.play_now("current.mp3".into());
    queue.enqueue("next.mp3".into());
    let before = queue.clone();

    assert_eq!(queue.previous_track(), None);
    assert_eq!(queue, before);
    assert_eq!(queue.current(), Some(Path::new("current.mp3")));
    assert_eq!(queue.next_track(), Some(Path::new("next.mp3")));
}

#[test]
fn session_round_trip_restores_queue_and_position() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("settings").join("session.json");
    let mut session = Session::load(&path).unwrap();
    assert!(session.queue.current().is_none());
    session.queue.play_now("current.mp3".into());
    session.queue.enqueue("next.mp3".into());
    session.folders.push("music".into());
    session.position_ms = 17_543;
    session.save(&path).unwrap();
    assert_eq!(Session::load(&path).unwrap(), session);
    session.position_ms = 21_008;
    session.save(&path).unwrap();
    assert_eq!(Session::load(&path).unwrap(), session);
}

#[cfg(unix)]
#[test]
fn session_round_trip_preserves_non_utf8_path_bytes() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("session.json");
    let current = OsStr::from_bytes(b"legacy-\xe9.mp3");
    let upcoming = OsStr::from_bytes(b"next-\xff.mp3");
    let previous = OsStr::from_bytes(b"previous-\xf1.mp3");
    let folder = OsStr::from_bytes(b"music-\xfe");
    let mut session = Session::default();
    session.queue.play_now(previous.into());
    session.queue.play_now(current.into());
    session.queue.enqueue("second.mp3".into());
    session.queue.enqueue(upcoming.into());
    session.folders.push(folder.into());
    session.position_ms = 1_985;

    session.save(&path).unwrap();
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(
        saved["queue"]["current"],
        serde_json::json!({ "unix_bytes": current.as_bytes() })
    );
    let mut restored = Session::load(&path).unwrap();
    assert_eq!(restored, session);
    assert_eq!(restored.queue.current().unwrap().as_os_str(), current);
    assert_eq!(restored.queue.upcoming()[1].as_os_str(), upcoming);
    assert_eq!(restored.folders[0].as_os_str(), folder);
    assert_eq!(
        restored.queue.previous_track().unwrap().as_os_str(),
        previous
    );
}

#[test]
fn legacy_utf8_session_paths_still_load_and_save_as_json_strings() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("session.json");
    let legacy = serde_json::json!({
        "folders": ["música"],
        "queue": {
            "current": "canción.mp3",
            "upcoming": ["mañana.mp3"],
            "previous": ["ayer.mp3"]
        },
        "position_ms": 12_345
    });
    fs::write(&path, legacy.to_string()).unwrap();
    let mut queue = Queue::default();
    queue.play_now("ayer.mp3".into());
    queue.play_now("canción.mp3".into());
    queue.enqueue("mañana.mp3".into());

    let restored = Session::load(&path).unwrap();
    assert_eq!(
        restored,
        Session {
            folders: vec!["música".into()],
            queue,
            position_ms: 12_345,
            crossfade: false,
            frosted_glass: false,
        }
    );
    restored.save(&path).unwrap();
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(saved, legacy);
}

#[test]
fn frosted_glass_in_session_json_is_optional_and_preserves_crossfade() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("session.json");
    let without_glass = serde_json::json!({
        "folders": ["music"],
        "queue": { "current": "current.mp3", "upcoming": ["next.mp3"], "previous": [] },
        "position_ms": 12_345,
        "crossfade": true
    });

    for value in [Some(true), Some(false), None] {
        let mut saved = without_glass.clone();
        if let Some(value) = value {
            saved["frosted_glass"] = value.into();
        }
        let bytes = saved.to_string();
        fs::write(&path, &bytes).unwrap();
        let session = Session::load(&path).unwrap();
        assert_eq!(
            fs::read(&path).unwrap(),
            bytes.as_bytes(),
            "load must not rewrite"
        );
        assert!(session.crossfade);
        assert_eq!(session.frosted_glass, value.unwrap_or(false));
        session.save(&path).unwrap();
        let actual: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let expected = if value == Some(true) {
            saved
        } else {
            without_glass.clone()
        };
        assert_eq!(actual, expected);
    }
}

#[test]
fn legacy_session_without_current_track_loads_as_none() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("session.json");
    fs::write(
        &path,
        br#"{"folders":[],"queue":{"upcoming":[],"previous":[]},"position_ms":0}"#,
    )
    .unwrap();
    assert_eq!(Session::load(&path).unwrap(), Session::default());
}

#[test]
fn session_rejects_an_unsupported_raw_path_encoding() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("session.json");
    let foreign = br#"{"folders":[],"queue":{"current":{"windows_wide":[55296]},"upcoming":[],"previous":[]},"position_ms":0}"#;
    fs::write(&path, foreign).unwrap();
    assert_eq!(
        Session::load(&path).unwrap_err().kind(),
        std::io::ErrorKind::Other
    );
    assert_eq!(fs::read(&path).unwrap(), foreign);
}

#[test]
fn a_malformed_session_is_not_treated_as_an_empty_one() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("session.json");
    fs::write(&path, b"broken").unwrap();
    assert!(Session::load(&path).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"broken");
}

#[test]
fn previous_track_leaves_the_explicit_queue_unchanged() {
    let mut queue = Queue::default();
    queue.play_now("first.mp3".into());
    queue.enqueue("second.mp3".into());
    queue.enqueue("third.mp3".into());
    queue.enqueue("fourth.mp3".into());
    queue.next_track();
    let before = queue.upcoming().clone();
    assert_eq!(queue.previous_track(), Some(Path::new("first.mp3")));
    assert_eq!(queue.upcoming(), &before);
    assert_eq!(queue.next_track(), Some(Path::new("third.mp3")));
    assert_eq!(queue.next_track(), Some(Path::new("fourth.mp3")));
}
