use c60::library::Library;
use id3::{Tag, TagLike, Version};
use std::{
    fs,
    path::Path,
    thread,
    time::{Duration, Instant},
};
use tempfile::tempdir;

fn tagged(path: &Path, title: &str, artist: &str, album: &str) {
    fs::write(path, []).unwrap();
    let mut tag = Tag::new();
    tag.set_title(title);
    tag.set_artist(artist);
    tag.set_album(album);
    tag.write_to_path(path, Version::Id3v24).unwrap();
}

#[test]
fn discovers_flac_and_wav_and_reads_their_tags() {
    let root = tempdir().unwrap();
    let nested = root.path().join("disc");
    fs::create_dir(&nested).unwrap();
    let flac = nested.join("01.FLAC");
    let wav = nested.join("02.WaV");
    let untagged = nested.join("Plain tone.wav");
    fs::write(&flac, include_bytes!("fixtures/audio-test.flac")).unwrap();
    fs::write(&wav, include_bytes!("fixtures/audio-test.wav")).unwrap();
    fs::write(
        &untagged,
        b"RIFF\x26\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\x02\0\0\0\x01\0",
    )
    .unwrap();
    let mut library = Library::new(vec![root.path().into()]);
    await_change(&mut library, |l| l.tracks().len() == 3);
    assert_eq!(library.warning(), None);
    for (path, title, artist, album) in [
        (&flac, "Flac title", "Flac artist", "Flac album"),
        (&wav, "Wave title", "Wave artist", "Wave album"),
        (&untagged, "Plain tone", "", ""),
    ] {
        let track = library.search(title).next().unwrap();
        assert_eq!(&track.path, path);
        assert_eq!(
            (&*track.title, &*track.artist, &*track.album),
            (title, artist, album)
        );
    }
}

fn await_change(library: &mut Library, expected: impl Fn(&Library) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if library.refresh() && expected(library) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "expected a library update; tracks: {:?}; warning: {:?}",
            library.tracks(),
            library.warning(),
        );
        thread::sleep(Duration::from_millis(15));
    }
}

#[test]
fn reconciles_existing_mp3s_and_searches_metadata() {
    let root = tempdir().unwrap();
    let nested = root.path().join("collection/disc");
    fs::create_dir_all(&nested).unwrap();
    let song = nested.join("01.MP3");
    tagged(&song, "Luz de Luna", "Érika", "Noches");
    let untagged = root.path().join("Voice Note.mp3");
    fs::write(&untagged, []).unwrap();
    let legacy = nested.join("legacy.mp3");
    let mut v1 = [0; 128];
    v1[..3].copy_from_slice(b"TAG");
    v1[3..15].copy_from_slice(b"Sunday Drive");
    v1[33..42].copy_from_slice(b"Road Band");
    v1[63..71].copy_from_slice(b"Old Disc");
    fs::write(&legacy, v1).unwrap();
    fs::write(nested.join("ignored.ogg"), []).unwrap();
    fs::create_dir(nested.join("directory.mp3")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.path(), nested.join("loop")).unwrap();

    let mut library = Library::new(vec![root.path().into()]);
    await_change(&mut library, |l| l.tracks().len() == 3);
    assert_eq!(library.warning(), None);
    for query in ["LUZ DE", "éRIKA", "nocHES"] {
        let matches: Vec<_> = library.search(query).collect();
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].path, song);
        assert_eq!(matches[0].title, "Luz de Luna");
        assert_eq!(matches[0].artist, "Érika");
        assert_eq!(matches[0].album, "Noches");
    }
    for query in ["SUNDAY DRIVE", "road band", "old disc"] {
        assert_eq!(library.search(query).next().unwrap().path, legacy);
    }
    assert_eq!(fs::read(&legacy).unwrap(), v1);
    let fallback = library.search("VOICE NOTE").next().unwrap();
    assert_eq!(fallback.path, untagged);
    assert_eq!(fallback.title, "Voice Note");
    assert!(fallback.artist.is_empty());
    assert!(fallback.album.is_empty());
    assert_eq!(library.search("").count(), 3);
    assert_eq!(library.search("ignored").count(), 0);
    assert!(!library.refresh());
}

#[test]
fn tracks_adds_moves_and_removals_below_the_root() {
    let root = tempdir().unwrap();
    let existing = root.path().join("Existing.mp3");
    fs::write(&existing, []).unwrap();
    let mut library = Library::new(vec![root.path().into()]);
    await_change(&mut library, |l| l.tracks().len() == 1);

    let original = root.path().join("new/nested");
    fs::create_dir_all(&original).unwrap();
    let added = original.join("track.mp3");
    tagged(&added, "Added", "Moving Artist", "New Collection");
    await_change(&mut library, |l| {
        l.search("moving artist").any(|t| t.path == added)
    });
    assert_eq!(library.tracks().len(), 2);

    let destination = root.path().join("elsewhere");
    fs::rename(&original, &destination).unwrap();
    let moved = destination.join("track.mp3");
    await_change(&mut library, |l| {
        l.search("new collection").any(|t| t.path == moved)
    });
    assert_eq!(library.search("added").count(), 1);
    assert!(!library.tracks().iter().any(|t| t.path == added));

    fs::remove_file(&moved).unwrap();
    await_change(&mut library, |l| l.search("added").count() == 0);
    assert_eq!(library.tracks().len(), 1);
    assert_eq!(library.tracks()[0].path, existing);
    assert_eq!(library.warning(), None);
}

#[test]
fn replaces_folders_reports_missing_roots_and_recovers() {
    let fixture = tempdir().unwrap();
    let available = fixture.path().join("available");
    let unavailable = fixture.path().join("unavailable");
    fs::create_dir(&available).unwrap();
    fs::write(available.join("Before.mp3"), []).unwrap();
    let mut library = Library::new(vec![available]);
    await_change(&mut library, |l| l.search("before").count() == 1);

    library.set_folders(vec![unavailable.clone()]);
    await_change(&mut library, |l| l.warning().is_some());
    assert!(library.tracks().is_empty());
    assert!(
        library
            .warning()
            .unwrap()
            .contains(&*unavailable.to_string_lossy())
    );

    fs::create_dir(&unavailable).unwrap();
    let restored = unavailable.join("After.mp3");
    fs::write(&restored, []).unwrap();
    await_change(&mut library, |l| {
        l.warning().is_none() && l.tracks().len() == 1
    });
    assert_eq!(library.search("after").next().unwrap().path, restored);
    assert_eq!(library.search("before").count(), 0);

    library.set_folders(Vec::new());
    await_change(&mut library, |l| l.tracks().is_empty());
    assert_eq!(library.warning(), None);
}
