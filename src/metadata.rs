use std::{
    fs::File,
    io::{self, BufReader, Read, Seek, SeekFrom},
    panic::catch_unwind,
    path::Path,
};

use lofty::{
    config::ParseOptions,
    file::{FileType, TaggedFile},
    probe::Probe,
};

use crate::AudioFormat;

pub const MAX_TAG_SIZE: usize = 12 * 1024 * 1024;

/// Reads native FLAC and WAV metadata without reading audio properties.
pub fn read_container_tags(path: &Path, artwork: bool) -> Option<TaggedFile> {
    let file_type = match AudioFormat::from_path(path)? {
        AudioFormat::Flac => FileType::Flac,
        AudioFormat::Wav => FileType::Wav,
        AudioFormat::Mp3 => return None,
    };
    if !path.metadata().ok()?.is_file() {
        return None;
    }
    let reader = MetadataReader {
        file: BufReader::new(File::open(path).ok()?),
        remaining: MAX_TAG_SIZE,
    };
    let options = ParseOptions::new()
        .read_properties(false)
        .read_cover_art(artwork);
    catch_unwind(|| {
        Probe::with_file_type(reader, file_type)
            .options(options)
            .read()
            .ok()
    })
    .ok()
    .flatten()
}

// Lofty limits single allocations. Also cap the total bytes read across tags,
// without preventing seeks over audio data to metadata at the end of a WAV.
struct MetadataReader {
    file: BufReader<File>,
    remaining: usize,
}

impl Read for MetadataReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let limit = self.remaining.min(buffer.len());
        if limit == 0 && !buffer.is_empty() {
            return Err(io::Error::other("metadata read limit exceeded"));
        }
        let count = self.file.read(&mut buffer[..limit])?;
        self.remaining -= count;
        Ok(count)
    }
}

impl Seek for MetadataReader {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.file.seek(position)
    }
}
