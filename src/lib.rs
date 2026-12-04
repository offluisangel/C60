pub mod audio;
#[cfg(feature = "desktop")]
pub mod backdrop;
pub mod library;
#[cfg(all(target_os = "linux", feature = "desktop"))]
pub mod mpris;
pub mod session;
#[cfg(feature = "desktop")]
pub mod updates;

/// Returns whether the filename uses the MP3 extension, ignoring ASCII case.
pub fn is_mp3(path: &std::path::Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("mp3"))
}
