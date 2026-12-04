use std::{
    collections::VecDeque,
    fs::{self, File},
    io::{self, BufReader},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Queue {
    #[serde(default, with = "path_format::optional")]
    current: Option<PathBuf>,
    #[serde(with = "path_format::sequence")]
    upcoming: VecDeque<PathBuf>,
    #[serde(with = "path_format::sequence")]
    previous: Vec<PathBuf>,
}

impl Queue {
    pub fn current(&self) -> Option<&Path> {
        self.current.as_deref()
    }

    pub fn upcoming(&self) -> &VecDeque<PathBuf> {
        &self.upcoming
    }

    pub fn has_previous(&self) -> bool {
        !self.previous.is_empty()
    }

    pub fn play_now(&mut self, path: PathBuf) {
        if let Some(current) = self.current.replace(path) {
            self.previous.push(current);
        }
    }

    pub fn enqueue(&mut self, path: PathBuf) {
        self.upcoming.push_back(path);
    }

    pub fn move_upcoming(&mut self, from: usize, to: usize) -> bool {
        if from == to || from >= self.upcoming.len() || to >= self.upcoming.len() {
            return false;
        }
        let path = self.upcoming.remove(from).expect("index checked above");
        self.upcoming.insert(to, path);
        true
    }

    pub fn remove_upcoming(&mut self, index: usize) -> Option<PathBuf> {
        self.upcoming.remove(index)
    }

    pub fn next_track(&mut self) -> Option<&Path> {
        let next = self.upcoming.pop_front()?;
        self.play_now(next);
        self.current()
    }

    /// Goes back through playback history without changing the explicit queue.
    pub fn previous_track(&mut self) -> Option<&Path> {
        self.current = Some(self.previous.pop()?);
        self.current()
    }
}

#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    #[serde(with = "path_format::sequence")]
    pub folders: Vec<PathBuf>,
    pub queue: Queue,
    pub position_ms: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub crossfade: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub frosted_glass: bool,
}

impl Session {
    pub fn load(path: &Path) -> io::Result<Self> {
        let file = match File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => return Err(error),
        };
        serde_json::from_reader(BufReader::new(file)).map_err(io::Error::other)
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent)?;
        let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer(temporary.as_file_mut(), self).map_err(io::Error::other)?;
        temporary.as_file().sync_all()?;
        temporary.persist(path).map_err(|error| error.error)?;
        Ok(())
    }
}

mod path_format {
    use std::path::{Path, PathBuf};
    #[cfg(unix)]
    use std::{
        ffi::OsString,
        os::unix::ffi::{OsStrExt, OsStringExt},
    };

    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    // Keep existing JSON strings for UTF-8 paths. Raw units carry a platform tag.
    #[derive(Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum RawPath<B> {
        UnixBytes(B),
    }

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum WirePath {
        Text(String),
        Raw(RawPath<Vec<u8>>),
    }

    struct SavedPath<P>(P);

    impl Serialize for SavedPath<&Path> {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            if let Some(text) = self.0.to_str() {
                return serializer.serialize_str(text);
            }
            #[cfg(unix)]
            {
                RawPath::UnixBytes(self.0.as_os_str().as_bytes()).serialize(serializer)
            }
            #[cfg(not(unix))]
            {
                Err(serde::ser::Error::custom(
                    "path contains invalid UTF-8 characters",
                ))
            }
        }
    }

    impl<'de> Deserialize<'de> for SavedPath<PathBuf> {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            match WirePath::deserialize(deserializer)? {
                WirePath::Text(text) => Ok(Self(text.into())),
                WirePath::Raw(RawPath::UnixBytes(bytes)) => {
                    #[cfg(unix)]
                    {
                        Ok(Self(OsString::from_vec(bytes).into()))
                    }
                    #[cfg(not(unix))]
                    {
                        let _ = bytes;
                        Err(serde::de::Error::custom(
                            "Unix path bytes are not supported on this platform",
                        ))
                    }
                }
            }
        }
    }

    pub(super) mod optional {
        use super::*;

        pub fn serialize<S: Serializer>(
            path: &Option<PathBuf>,
            serializer: S,
        ) -> Result<S::Ok, S::Error> {
            path.as_deref().map(SavedPath).serialize(serializer)
        }

        pub fn deserialize<'de, D: Deserializer<'de>>(
            deserializer: D,
        ) -> Result<Option<PathBuf>, D::Error> {
            Ok(Option::<SavedPath<PathBuf>>::deserialize(deserializer)?.map(|path| path.0))
        }
    }

    pub(super) mod sequence {
        use super::*;

        pub fn serialize<'a, S, C>(paths: &'a C, serializer: S) -> Result<S::Ok, S::Error>
        where
            S: Serializer,
            &'a C: IntoIterator<Item = &'a PathBuf>,
        {
            serializer.collect_seq(paths.into_iter().map(|path| SavedPath(path.as_path())))
        }

        pub fn deserialize<'de, D, C>(deserializer: D) -> Result<C, D::Error>
        where
            D: Deserializer<'de>,
            C: FromIterator<PathBuf>,
        {
            Ok(Vec::<SavedPath<PathBuf>>::deserialize(deserializer)?
                .into_iter()
                .map(|path| path.0)
                .collect())
        }
    }
}
