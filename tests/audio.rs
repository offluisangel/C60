use std::fs;
use std::path::Path;
use std::time::Duration;

use c60::audio::{Audio, CROSSFADE_DURATION, open_mp3};
use rodio::Source;
use rodio::mixer::{MixerSource, mixer};

// 440 Hz sine, 0.4 s, mono at 48 kHz, 64 kbps CBR with an Info header, no ID3.
const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/audio-test.mp3");
const START: Duration = Duration::from_millis(100);

fn fixture() -> &'static Path {
    Path::new(FIXTURE)
}

fn player() -> (Audio, MixerSource) {
    let (mixer, samples) = mixer(1, 48_000);
    (Audio::with_mixer(mixer), samples)
}

fn assert_idle(audio: &Audio) {
    assert_eq!(audio.position(), Duration::ZERO);
    assert_eq!(audio.duration(), None);
    assert!(audio.is_paused());
    assert!(!audio.finished());
}

#[test]
fn accepts_mp3_case_insensitively_and_rejects_invalid_or_misnamed_files() {
    let root = tempfile::tempdir().unwrap();
    let mp3 = root.path().join("tone.MP3");
    fs::copy(fixture(), &mp3).unwrap();
    let decoder = open_mp3(&mp3).unwrap();
    let duration = decoder.total_duration().unwrap();
    assert!((Duration::from_millis(380)..=Duration::from_millis(440)).contains(&duration));
    assert!(decoder.take(4800).any(|sample| sample.abs() > 0.01));

    let other = root.path().join("tone.wav");
    fs::copy(fixture(), &other).unwrap();
    assert!(matches!(open_mp3(&other), Err(e) if e.starts_with("Not an MP3 file:")));

    let invalid = root.path().join("invalid.mp3");
    fs::write(&invalid, b"not audio").unwrap();
    assert!(matches!(open_mp3(&invalid), Err(e) if e.starts_with("Cannot decode MP3")));

    let no_audio = root.path().join("info-only.mp3");
    let bytes = fs::read(fixture()).unwrap();
    fs::write(&no_audio, &bytes[..192]).unwrap();
    assert!(matches!(open_mp3(&no_audio), Err(e) if e.starts_with("Cannot decode MP3")));
}

#[test]
fn tagged_mp3_keeps_duration_and_seek_samples() {
    use id3::{Tag, TagLike, Version};

    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("Tagged.MP3");
    let mut tag = Tag::new();
    tag.set_title("  existing title  ");
    tag.set_artist("MP3 artist");
    let mut bytes = Vec::new();
    tag.write_to(&mut bytes, Version::Id3v24).unwrap();
    bytes.extend(fs::read(fixture()).unwrap());
    fs::write(&path, &bytes).unwrap();

    let mut tagged = open_mp3(&path).unwrap();
    let mut untagged = open_mp3(fixture()).unwrap();
    let duration = tagged.total_duration();
    assert_eq!(duration, untagged.total_duration());
    let position = Duration::from_millis(119);
    tagged.try_seek(position).unwrap();
    untagged.try_seek(position).unwrap();
    let samples: Vec<_> = tagged.take(1280).collect();
    assert_eq!(samples.len(), 1280);
    let fingerprint = samples.iter().fold(0_u64, |hash, sample| {
        hash.wrapping_mul(131)
            .wrapping_add(u64::from(sample.to_bits()))
    });
    eprintln!("MP3 snapshot: {duration:?} {fingerprint:016x}");
    assert!(samples.into_iter().eq(untagged.take(1280)));
    assert_eq!(fs::read(path).unwrap(), bytes);
}

#[test]
fn mp3_entry_point_rejects_flac_with_leading_padding() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("padded.mp3");
    let mut bytes = vec![0; 16];
    bytes.extend(include_bytes!("fixtures/audio-test.flac"));
    fs::write(&path, &bytes).unwrap();
    assert!(matches!(open_mp3(&path), Err(error) if error.starts_with("Cannot decode MP3")));
    assert_eq!(fs::read(path).unwrap(), bytes);
}

#[test]
fn double_tagged_flac_does_not_pass_as_mp3() {
    use id3::{Tag, TagLike, Version};

    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("double-tagged.mp3");
    let mut tag = Tag::new();
    tag.set_title("Album re-tagged twice");
    let mut bytes = Vec::new();
    tag.write_to(&mut bytes, Version::Id3v23).unwrap();
    tag.write_to(&mut bytes, Version::Id3v24).unwrap();
    bytes.extend(include_bytes!("fixtures/audio-test.flac"));
    fs::write(&path, &bytes).unwrap();
    assert!(matches!(open_mp3(&path), Err(error) if error.starts_with("Cannot decode MP3")));
    assert_eq!(fs::read(path).unwrap(), bytes);
}

#[test]
fn plays_and_seeks_flac_and_wav_without_losing_playback_state() {
    let root = tempfile::tempdir().unwrap();
    for (name, bytes, other_name) in [
        (
            "tone.FlAc",
            &include_bytes!("fixtures/audio-test.flac")[..],
            "wrong.wav",
        ),
        (
            "tone.WAV",
            &include_bytes!("fixtures/audio-test.wav")[..],
            "wrong.mp3",
        ),
    ] {
        // Sink stops are polled by Rodio; don't carry an outgoing sink into the next case.
        let (mut audio, mut output) = player();
        let path = root.path().join(name);
        fs::write(&path, bytes).unwrap();
        audio.load(&path, Duration::ZERO, true).unwrap();
        assert_eq!(audio.duration(), Some(Duration::from_millis(400)));
        audio.seek(START).unwrap();
        assert_eq!(audio.position(), START);
        assert!(audio.is_paused());
        assert!(output.by_ref().take(960).all(|sample| sample == 0.0));
        audio.play();
        assert!(output.by_ref().take(2400).any(|sample| sample.abs() > 0.01));
        assert!(!audio.finished());

        let wrong = root.path().join(other_name);
        fs::write(&wrong, bytes).unwrap();
        for invalid in [wrong, root.path().join(name.replace("tone", "corrupt"))] {
            if !invalid.exists() {
                fs::write(&invalid, b"not audio").unwrap();
            }
            let position = audio.position();
            assert!(audio.load(&invalid, Duration::ZERO, false).is_err());
            assert_eq!(audio.duration(), Some(Duration::from_millis(400)));
            assert_eq!(audio.position(), position);
            assert!(!audio.is_paused());
        }
        audio.stop();
    }
}

#[test]
fn default_is_idle_and_invalid_loads_fail_before_output_is_needed() {
    let mut audio = Audio::default();
    assert_idle(&audio);
    audio.pause();
    audio.play();
    audio.stop();
    assert_eq!(audio.seek(START), Err("No audio loaded".into()));

    let missing = tempfile::tempdir().unwrap().path().join("missing.mp3");
    assert!(
        matches!(audio.load(&missing, START, false), Err(e) if e.starts_with("Cannot open MP3"))
    );
    assert_idle(&audio);
}

#[test]
fn paused_load_is_silent_and_plays_from_the_requested_sample_at_saved_volume() {
    let (mut audio, mut output) = player();
    audio.set_volume(0.25);
    audio.load(fixture(), START, true).unwrap();
    assert_eq!(audio.position(), START);
    assert!(audio.is_paused());
    assert!(!audio.finished());
    assert!(
        output
            .by_ref()
            .take(2048)
            .eq(std::iter::repeat_n(0.0, 2048))
    );
    assert_eq!(audio.position(), START);

    let mut expected = open_mp3(fixture()).unwrap();
    expected.try_seek(START).unwrap();
    audio.play();
    assert!(!audio.is_paused());
    // Rodio polls the play flag every ~5ms. Skip the silence before it takes effect.
    let actual = output.by_ref().take(512).skip_while(|&s| s == 0.0).take(64);
    let expected = expected
        .skip_while(|&s| s == 0.0)
        .take(64)
        .map(|s| s * 0.25);
    assert_eq!(actual.collect::<Vec<_>>(), expected.collect::<Vec<_>>());
    assert!(output.by_ref().skip(512).take(1024).any(|s| s.abs() > 0.01));
    assert!(audio.position() > START);

    audio.set_volume(0.0);
    assert!(
        output
            .by_ref()
            .skip(512)
            .take(512)
            .eq(std::iter::repeat_n(0.0, 512))
    );
    audio.set_volume(1.0);
    assert!(output.by_ref().skip(512).take(512).any(|s| s.abs() > 0.01));
    audio.pause();
    assert!(audio.is_paused());
    assert!(
        output
            .by_ref()
            .skip(512)
            .take(512)
            .eq(std::iter::repeat_n(0.0, 512))
    );
    let paused_position = audio.position();
    assert!(output.by_ref().take(2048).all(|s| s == 0.0));
    assert_eq!(audio.position(), paused_position);
}

#[test]
fn seek_keeps_pause_state_and_failed_replacement_leaves_the_current_track() {
    let (mut audio, mut output) = player();
    audio.load(fixture(), Duration::ZERO, true).unwrap();
    let duration = audio.duration().unwrap();
    audio.seek(START).unwrap();
    assert_eq!(audio.position(), START);
    assert!(audio.is_paused());
    assert!(
        output
            .by_ref()
            .take(2048)
            .eq(std::iter::repeat_n(0.0, 2048))
    );

    let root = tempfile::tempdir().unwrap();
    let invalid = root.path().join("invalid.mp3");
    fs::write(&invalid, b"not audio").unwrap();
    assert!(
        matches!(audio.load(&invalid, Duration::ZERO, false), Err(e) if e.starts_with("Cannot decode MP3"))
    );
    let truncated = root.path().join("truncated.mp3");
    fs::write(&truncated, &fs::read(fixture()).unwrap()[..192 * 5]).unwrap();
    assert!(open_mp3(&truncated).is_ok());
    assert!(matches!(
        audio.load(&truncated, Duration::from_millis(300), false),
        Err(e) if e.starts_with("Cannot seek MP3")
    ));
    assert_eq!(audio.duration(), Some(duration));
    assert_eq!(audio.position(), START);
    assert!(audio.is_paused());
    assert!(!audio.finished());
    assert!(
        output
            .by_ref()
            .take(2048)
            .eq(std::iter::repeat_n(0.0, 2048))
    );

    audio.play();
    assert!(output.by_ref().take(1024).any(|s| s.abs() > 0.01));
    audio.seek(Duration::ZERO).unwrap();
    assert_eq!(audio.position(), Duration::ZERO);
    assert!(!audio.is_paused());
    assert!(output.by_ref().take(48_000).any(|s| s.abs() > 0.01));
    // Pull enough samples to drive the source to EOS without a device or sleeps.
    output.by_ref().take(48_000).for_each(drop);
    assert!(audio.finished());
    assert_eq!(audio.position(), duration);

    audio.seek(duration + Duration::from_secs(1)).unwrap();
    assert!(audio.finished());
    assert_eq!(audio.position(), duration);

    audio.load(fixture(), Duration::ZERO, false).unwrap();
    assert!(!audio.is_paused());
    assert!(!audio.finished());
    assert!(output.by_ref().take(4800).any(|s| s.abs() > 0.01));
    audio.stop();
    assert_idle(&audio);
    assert!(output.by_ref().skip(512).take(512).all(|s| s == 0.0));
}

const RATE: usize = 48_000;
// About 250 ms plus half a 440-Hz cycle, so the two fixture copies are
// out of phase and the mixed output is distinguishable from either track.
const SHORT_FADE_START: usize = RATE / 4 + 55;

fn samples(output: &mut MixerSource, count: usize) -> Vec<f32> {
    let samples: Vec<_> = output.take(count).collect();
    assert_eq!(samples.len(), count);
    samples
}

fn assert_samples_close(actual: &[f32], expected: impl IntoIterator<Item = f32>, tolerance: f32) {
    let mut expected = expected.into_iter();
    for (i, actual) in actual.iter().enumerate() {
        let expected = expected.next().unwrap();
        assert!(
            (actual - expected).abs() <= tolerance,
            "sample {i}: got {actual}, expected {expected} (tolerance {tolerance})"
        );
    }
    assert!(expected.next().is_none());
}

fn long_fixture(path: &Path, copies: usize) {
    // Remove the short fixture's Info header, so the MP3 reader derives the
    // duration from the actual number of 192-byte CBR frames in the file.
    let bytes = fs::read(fixture()).unwrap();
    fs::write(path, bytes[192..].repeat(copies)).unwrap();
}

#[test]
fn short_crossfade_mixes_both_tracks_with_linear_gain_and_leaves_a_solo_tail() {
    let root = tempfile::tempdir().unwrap();
    let incoming = root.path().join("incoming.mp3");
    fs::copy(fixture(), &incoming).unwrap();
    let next = root.path().join("next.mp3");
    long_fixture(&next, 4);
    let (mut audio, mut output) = player();
    let (mut reference, mut dry) = player();
    audio.load(fixture(), Duration::ZERO, false).unwrap();
    reference.load(fixture(), Duration::ZERO, false).unwrap();
    let duration = audio.duration().unwrap();
    let end = (duration.as_secs_f64() * RATE as f64).round() as usize;
    let window = end - SHORT_FADE_START;
    assert!(window < end / 2);

    // Deferred attempts do not touch the current track and reuse an open decoder.
    assert!(!audio.crossfade_to(&incoming).unwrap());
    fs::rename(&incoming, root.path().join("prepared.mp3")).unwrap();
    let clean = samples(&mut dry, end);
    assert_eq!(
        samples(&mut output, SHORT_FADE_START),
        clean[..SHORT_FADE_START]
    );
    assert!(audio.crossfade_to(&incoming).unwrap());
    assert_eq!(audio.position(), Duration::ZERO);
    assert_eq!(audio.duration(), Some(duration));
    assert!(!audio.is_paused());
    assert!(!audio.finished());
    // This longer candidate would otherwise be eligible, but no third sink
    // may start while the original outgoing track is still audible.
    assert!(!audio.crossfade_to(&next).unwrap());
    assert_eq!(audio.duration(), Some(duration));

    let mixed = samples(&mut output, window);
    let expected = (0..window).map(|i| {
        let progress = i as f32 / window as f32;
        clean[SHORT_FADE_START + i] * (1.0 - progress) + clean[i] * progress
    });
    assert_samples_close(&mixed, expected, 0.004);
    assert!(
        mixed[window / 2..3 * window / 4]
            .iter()
            .zip(&clean[SHORT_FADE_START + window / 2..])
            .any(|(&a, &dry_outgoing)| (a - dry_outgoing).abs() > 0.02)
    );
    assert!(!audio.finished());
    // Allow the sink's position poll at the boundary; the remainder is the
    // untouched incoming track at full gain, with no outgoing contribution.
    let tail = samples(&mut output, 2400);
    assert_samples_close(
        &tail[480..],
        clean[window + 480..window + 2400].iter().copied(),
        0.00001,
    );
    output.take(end).for_each(drop);
    assert!(audio.finished());
    assert_eq!(audio.position(), duration);
    assert!(!audio.crossfade_to(fixture()).unwrap());
}

#[test]
fn long_tracks_use_the_eight_second_window() {
    let root = tempfile::tempdir().unwrap();
    let outgoing = root.path().join("outgoing.mp3");
    let incoming = root.path().join("incoming.mp3");
    long_fixture(&outgoing, 24);
    // The next track must be at least 16 s long for the full eight-second overlap.
    long_fixture(&incoming, 40);
    let (mut audio, mut output) = player();
    audio.load(&outgoing, Duration::ZERO, false).unwrap();
    let end = audio.duration().unwrap();
    let incoming_duration = open_mp3(&incoming).unwrap().total_duration().unwrap();
    assert_eq!(CROSSFADE_DURATION, Duration::from_secs(8));
    assert!(end > CROSSFADE_DURATION);
    assert!(incoming_duration >= CROSSFADE_DURATION * 2);
    let before_threshold = end - CROSSFADE_DURATION - Duration::from_millis(20);
    samples(
        &mut output,
        (before_threshold.as_secs_f64() * RATE as f64) as usize,
    );
    assert!(!audio.crossfade_to(&incoming).unwrap());
    assert_eq!(audio.duration(), Some(end));
    samples(&mut output, RATE / 25);
    assert!(audio.crossfade_to(&incoming).unwrap());
    assert_eq!(audio.duration(), Some(incoming_duration));
    assert_eq!(audio.position(), Duration::ZERO);

    let (mut reference, mut dry) = player();
    reference.load(&incoming, Duration::ZERO, false).unwrap();
    // At 7.5 s the outgoing track must still affect the mix.
    let count = RATE * 15 / 2;
    let mixed = samples(&mut output, count);
    let clean = samples(&mut dry, count);
    assert!(
        mixed[count - 2400..]
            .iter()
            .zip(&clean[count - 2400..])
            .any(|(&a, &b)| (a - b).abs() > 0.001)
    );
    // After eight seconds the envelope is fully open and the previous sink is gone.
    let mixed = samples(&mut output, RATE);
    let clean = samples(&mut dry, RATE);
    assert_samples_close(
        &mixed[3 * RATE / 4..],
        clean[3 * RATE / 4..].iter().copied(),
        0.00001,
    );
    assert!(!audio.finished());
}

fn fading_player() -> (Audio, MixerSource) {
    let (mut audio, mut output) = player();
    audio.load(fixture(), Duration::ZERO, false).unwrap();
    samples(&mut output, SHORT_FADE_START);
    assert!(audio.crossfade_to(fixture()).unwrap());
    samples(&mut output, 1200);
    (audio, output)
}

#[test]
fn master_volume_and_pause_apply_to_both_tracks_without_spending_the_overlap() {
    let (mut audio, mut output) = fading_player();
    let (mut reference, mut dry) = fading_player();
    audio.set_volume(0.25);
    let mixed = samples(&mut output, 1200);
    let clean = samples(&mut dry, 1200);
    assert_samples_close(
        &mixed[480..],
        clean[480..].iter().map(|sample| sample * 0.25),
        0.00001,
    );
    audio.set_volume(0.0);
    assert!(samples(&mut output, 960)[480..].iter().all(|&s| s == 0.0));
    samples(&mut dry, 960);

    audio.set_volume(1.0);
    audio.pause();
    reference.pause();
    assert!(audio.is_paused());
    samples(&mut output, 960);
    samples(&mut dry, 960);
    let position = audio.position();
    // Extra silence is a multiple of Rodio's 240-sample sink control poll.
    assert!(samples(&mut output, 24_000).iter().all(|&s| s == 0.0));
    assert_eq!(audio.position(), position);
    assert!(!audio.finished());
    assert!(!audio.crossfade_to(fixture()).unwrap());
    audio.play();
    reference.play();
    assert!(!audio.is_paused());
    let resumed = samples(&mut output, 2400);
    let expected = samples(&mut dry, 2400);
    assert!(resumed.iter().any(|s| s.abs() > 0.01));
    assert_samples_close(&resumed, expected, 0.00001);
}

#[test]
fn unavailable_or_invalid_crossfade_keeps_the_current_track_and_samples() {
    let root = tempfile::tempdir().unwrap();
    let invalid = root.path().join("invalid.mp3");
    fs::write(&invalid, b"not audio").unwrap();
    let expected_error = open_mp3(&invalid).err().unwrap();
    let unknown = root.path().join("unknown.mp3");
    let mut bytes = fs::read(fixture()).unwrap();
    let info = bytes[..192]
        .windows(4)
        .position(|tag| tag == b"Info")
        .unwrap();
    bytes[info + 4..info + 8].fill(0); // No frame count in the Info header.
    fs::write(&unknown, bytes).unwrap();
    assert_eq!(open_mp3(&unknown).unwrap().total_duration(), None);

    let (mut audio, mut output) = player();
    assert!(!audio.crossfade_to(&invalid).unwrap());
    assert_idle(&audio);
    audio.load(fixture(), Duration::ZERO, true).unwrap();
    assert!(!audio.crossfade_to(&invalid).unwrap());
    assert_eq!(audio.position(), Duration::ZERO);
    assert!(audio.is_paused());
    assert!(samples(&mut output, 960).iter().all(|&s| s == 0.0));

    for (current, next, expected) in [
        (fixture(), invalid.as_path(), Err(expected_error)),
        (fixture(), unknown.as_path(), Ok(false)),
        (unknown.as_path(), fixture(), Ok(false)),
    ] {
        let (mut audio, mut output) = player();
        let (mut reference, mut dry) = player();
        audio.load(current, Duration::ZERO, false).unwrap();
        reference.load(current, Duration::ZERO, false).unwrap();
        assert_eq!(
            samples(&mut output, SHORT_FADE_START),
            samples(&mut dry, SHORT_FADE_START)
        );
        let duration = audio.duration();
        let position = audio.position();
        assert_eq!(audio.crossfade_to(next), expected);
        assert_eq!(audio.duration(), duration);
        assert_eq!(audio.position(), position);
        assert!(!audio.is_paused());
        assert!(!audio.finished());
        assert_eq!(samples(&mut output, 2400), samples(&mut dry, 2400));
    }
}

#[test]
fn successful_seek_load_and_stop_cancel_overlap_but_failed_seek_and_load_do_not() {
    let root = tempfile::tempdir().unwrap();
    let incoming = root.path().join("incoming.mp3");
    fs::copy(fixture(), &incoming).unwrap();
    let (mut audio, mut output) = player();
    let (mut reference, mut dry) = fading_player();
    audio.load(fixture(), Duration::ZERO, false).unwrap();
    samples(&mut output, SHORT_FADE_START);
    assert!(audio.crossfade_to(&incoming).unwrap());
    samples(&mut output, 1200);
    fs::rename(&incoming, root.path().join("renamed.mp3")).unwrap();
    let position = audio.position();
    let duration = audio.duration();
    let error = open_mp3(&incoming).err().unwrap();
    assert_eq!(
        audio.load(&incoming, Duration::ZERO, false),
        Err(error.clone())
    );
    assert_eq!(audio.seek(START), Err(error));
    assert_eq!(audio.duration(), duration);
    assert_eq!(audio.position(), position);
    assert!(!audio.is_paused());
    assert!(!audio.finished());
    assert_eq!(samples(&mut output, 2400), samples(&mut dry, 2400));
    reference.stop();

    for seek in [true, false] {
        let (mut audio, mut output) = fading_player();
        let (mut reference, mut dry) = player();
        reference.load(fixture(), START, false).unwrap();
        if seek {
            audio.seek(START).unwrap();
        } else {
            audio.load(fixture(), START, false).unwrap();
        }
        assert_eq!(audio.duration(), reference.duration());
        assert_eq!(audio.position(), START);
        assert!(!audio.is_paused());
        assert!(!audio.finished());
        assert_eq!(
            samples(&mut output, 2400)[480..],
            samples(&mut dry, 2400)[480..]
        );
    }

    let (mut audio, output) = fading_player();
    audio.stop();
    assert_idle(&audio);
    assert!(output.skip(480).take(1200).all(|s| s == 0.0));
}
