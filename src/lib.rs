pub mod audio;
#[cfg(feature = "desktop")]
pub mod backdrop;
pub mod library;
pub mod metadata;
#[cfg(all(target_os = "linux", feature = "desktop"))]
pub mod mpris;
pub mod session;
#[cfg(feature = "desktop")]
pub mod updates;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioFormat {
    Mp3,
    Flac,
    Wav,
}

impl AudioFormat {
    /// Classifies supported filename extensions, ignoring ASCII case.
    pub fn from_path(path: &std::path::Path) -> Option<Self> {
        let extension = path.extension()?;
        if extension.eq_ignore_ascii_case("mp3") {
            Some(Self::Mp3)
        } else if extension.eq_ignore_ascii_case("flac") {
            Some(Self::Flac)
        } else if extension.eq_ignore_ascii_case("wav") {
            Some(Self::Wav)
        } else {
            None
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Mp3 => "MP3",
            Self::Flac => "FLAC",
            Self::Wav => "WAV",
        }
    }
}

/// Returns whether the filename uses the MP3 extension, ignoring ASCII case.
pub fn is_mp3(path: &std::path::Path) -> bool {
    AudioFormat::from_path(path) == Some(AudioFormat::Mp3)
}
