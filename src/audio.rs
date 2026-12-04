use std::fs::File;
use std::io::BufReader;
use std::panic::catch_unwind;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use rodio::mixer::Mixer;
use rodio::{Decoder, OutputStream, OutputStreamBuilder, Sink, Source};

pub const CROSSFADE_DURATION: Duration = Duration::from_secs(8);

pub fn open_mp3(path: &Path) -> Result<Decoder<BufReader<File>>, String> {
    if !crate::is_mp3(path) {
        return Err(format!("Not an MP3 file: {}", path.display()));
    }
    let file =
        File::open(path).map_err(|e| format!("Cannot open MP3 '{}': {e}", path.display()))?;
    let decode_error = |reason: &str| format!("Cannot decode MP3 '{}': {reason}", path.display());
    let mut decoder = catch_unwind(|| Decoder::try_from(file))
        .map_err(|_| decode_error("invalid MP3 data"))?
        .map_err(|e| decode_error(&e.to_string()))?;
    if decoder.current_span_len() == Some(0) {
        if decoder.next().is_none() {
            return Err(decode_error("no audio frames"));
        }
        decoder
            .try_seek(Duration::ZERO)
            .map_err(|e| decode_error(&e.to_string()))?;
    }
    Ok(decoder)
}

pub struct Audio {
    track: Option<Track>,
    outgoing: Option<Track>,
    prepared: Option<PreparedTrack>,
    output: Option<Output>,
    volume: f32,
}

struct Track {
    sink: Sink,
    path: PathBuf,
    start: Duration,
    duration: Option<Duration>,
    clock: Arc<TrackClock>,
}

impl Track {
    fn remaining(&self) -> Option<Duration> {
        let elapsed = Duration::from_nanos(self.clock.elapsed_ns.load(Ordering::Relaxed));
        self.duration?.checked_sub(self.start + elapsed)
    }
}

struct PreparedTrack {
    path: PathBuf,
    decoder: Decoder<BufReader<File>>,
    duration: Option<Duration>,
}

impl PreparedTrack {
    fn open(path: &Path) -> Result<Self, String> {
        let decoder = open_mp3(path)?;
        let duration = decoder.total_duration();
        Ok(Self {
            path: path.to_owned(),
            decoder,
            duration,
        })
    }
}

#[derive(Default)]
struct TrackClock {
    elapsed_ns: AtomicU64,
    fade_out_ns: AtomicU64,
}

struct FadeIn {
    outgoing: Option<Arc<TrackClock>>,
    window: Duration,
}

struct FadingSource {
    decoder: Decoder<BufReader<File>>,
    clock: Arc<TrackClock>,
    fade_in: Option<FadeIn>,
    fade_out: Option<(f64, f64)>, // source time at fade start, window in seconds
    elapsed: f64,
    channels_left: u16,
    gain: f32,
}

impl Iterator for FadingSource {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        let sample = self.decoder.next()?;
        if self.channels_left == 0 {
            let mut gain = 1.0;
            if let Some(fade) = &mut self.fade_in {
                if let Some(outgoing) = fade.outgoing.take() {
                    outgoing
                        .fade_out_ns
                        .store(fade.window.as_nanos() as u64, Ordering::Relaxed);
                }
                gain = (self.elapsed / fade.window.as_secs_f64()).min(1.0);
                if gain == 1.0 {
                    self.fade_in = None;
                }
            }
            if self.fade_out.is_none() {
                let window = self.clock.fade_out_ns.load(Ordering::Relaxed);
                if window != 0 {
                    self.fade_out =
                        Some((self.elapsed, Duration::from_nanos(window).as_secs_f64()));
                }
            }
            if let Some((start, window)) = self.fade_out {
                let progress = (self.elapsed - start) / window;
                if progress >= 1.0 {
                    return None;
                }
                gain *= 1.0 - progress;
            }
            self.gain = gain as f32;
            self.channels_left = self.decoder.channels();
        }
        self.channels_left -= 1;
        if self.channels_left == 0 {
            self.elapsed += 1.0 / f64::from(self.decoder.sample_rate());
            self.clock
                .elapsed_ns
                .store((self.elapsed * 1e9).round() as u64, Ordering::Relaxed);
        }
        Some(sample * self.gain)
    }
}

impl Source for FadingSource {
    fn current_span_len(&self) -> Option<usize> {
        self.decoder.current_span_len()
    }

    fn channels(&self) -> u16 {
        self.decoder.channels()
    }

    fn sample_rate(&self) -> u32 {
        self.decoder.sample_rate()
    }

    fn total_duration(&self) -> Option<Duration> {
        self.decoder.total_duration()
    }
}

enum Output {
    Device(OutputStream),
    Mixer(Mixer),
}

impl Output {
    fn mixer(&self) -> &Mixer {
        match self {
            Self::Device(stream) => stream.mixer(),
            Self::Mixer(mixer) => mixer,
        }
    }
}

impl Default for Audio {
    fn default() -> Self {
        Self {
            track: None,
            outgoing: None,
            prepared: None,
            output: None,
            volume: 1.0,
        }
    }
}

impl Audio {
    pub fn with_mixer(mixer: Mixer) -> Self {
        Self {
            output: Some(Output::Mixer(mixer)),
            ..Self::default()
        }
    }

    pub fn load(&mut self, path: &Path, position: Duration, paused: bool) -> Result<(), String> {
        let mut prepared = PreparedTrack::open(path)?;
        let start = prepared.duration.map_or(position, |end| position.min(end));
        let at_end = prepared.duration == Some(start);
        if !start.is_zero() && !at_end {
            prepared
                .decoder
                .try_seek(start)
                .map_err(|e| format!("Cannot seek MP3 '{}': {e}", path.display()))?;
        }

        if !at_end && self.output.is_none() {
            let mut stream = OutputStreamBuilder::open_default_stream()
                .map_err(|e| format!("Cannot open audio output: {e}"))?;
            stream.log_on_drop(false);
            self.output = Some(Output::Device(stream));
        }

        self.stop();
        self.track = Some(self.attach(prepared, start, paused, None));
        Ok(())
    }

    pub fn crossfade_to(&mut self, path: &Path) -> Result<bool, String> {
        if let Some(outgoing) = &self.outgoing {
            if !outgoing.sink.empty() {
                return Ok(false);
            }
            self.outgoing = None;
        }
        let Some(current) = self.track.as_ref() else {
            return Ok(false);
        };
        if current.sink.is_paused() || current.sink.empty() {
            return Ok(false);
        }
        if !current
            .remaining()
            .is_some_and(|left| !left.is_zero() && left <= CROSSFADE_DURATION)
        {
            return Ok(false);
        }

        let prepared = match &self.prepared {
            Some(prepared) if prepared.path == path => prepared,
            _ => self.prepared.insert(PreparedTrack::open(path)?),
        };
        let Some(duration) = prepared.duration else {
            return Ok(false);
        };
        let limit = CROSSFADE_DURATION.min(duration / 2);
        let Some(window) = current.remaining() else {
            return Ok(false);
        };
        if window.is_zero() || window > limit || current.sink.empty() {
            return Ok(false);
        }

        let fade = FadeIn {
            outgoing: Some(current.clock.clone()),
            window,
        };
        let prepared = self.prepared.take().expect("incoming decoder was prepared");
        self.outgoing = self.track.take();
        self.track = Some(self.attach(prepared, Duration::ZERO, false, Some(fade)));
        Ok(true)
    }

    fn attach(
        &self,
        prepared: PreparedTrack,
        start: Duration,
        paused: bool,
        fade_in: Option<FadeIn>,
    ) -> Track {
        let PreparedTrack {
            path,
            decoder,
            duration,
        } = prepared;
        let (sink, samples) = Sink::new();
        sink.set_volume(self.volume);
        if paused {
            sink.pause();
        }
        let clock = Arc::new(TrackClock::default());
        if duration != Some(start) {
            sink.append(FadingSource {
                decoder,
                clock: clock.clone(),
                fade_in,
                fade_out: None,
                elapsed: 0.0,
                channels_left: 0,
                gain: 1.0,
            });
            self.output
                .as_ref()
                .expect("audio output was prepared")
                .mixer()
                .add(samples);
        }
        Track {
            sink,
            path,
            start,
            duration,
            clock,
        }
    }

    pub fn pause(&mut self) {
        for track in self.track.iter().chain(&self.outgoing) {
            track.sink.pause();
        }
    }

    pub fn play(&mut self) {
        for track in self.track.iter().chain(&self.outgoing) {
            track.sink.play();
        }
    }

    pub fn stop(&mut self) {
        self.track = None;
        self.outgoing = None;
        self.prepared = None;
    }

    pub fn set_volume(&mut self, volume: f32) {
        if volume.is_nan() {
            return;
        }
        self.volume = volume.clamp(0.0, 1.0);
        for track in self.track.iter().chain(&self.outgoing) {
            track.sink.set_volume(self.volume);
        }
    }

    pub fn seek(&mut self, position: Duration) -> Result<(), String> {
        let track = self.track.as_ref().ok_or("No MP3 loaded")?;
        self.load(&track.path.clone(), position, track.sink.is_paused())
    }

    pub fn position(&self) -> Duration {
        let Some(track) = &self.track else {
            return Duration::ZERO;
        };
        let elapsed = track.start.saturating_add(track.sink.get_pos());
        match track.duration {
            Some(end) if track.sink.empty() => end,
            Some(end) => elapsed.min(end),
            None => elapsed,
        }
    }

    pub fn duration(&self) -> Option<Duration> {
        self.track.as_ref().and_then(|track| track.duration)
    }

    pub fn is_paused(&self) -> bool {
        self.track
            .as_ref()
            .is_none_or(|track| track.sink.is_paused())
    }

    pub fn finished(&self) -> bool {
        self.track.as_ref().is_some_and(|track| track.sink.empty())
    }
}
