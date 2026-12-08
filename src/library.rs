use crate::{AudioFormat, metadata::read_container_tags};
use id3::TagLike;
use lofty::{file::TaggedFileExt, tag::ItemKey};
use notify::{
    Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher,
    event::{AccessKind, AccessMode, CreateKind, ModifyKind, RemoveKind},
};
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU8, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    thread,
    time::{Duration, Instant},
};
use walkdir::WalkDir;

const COALESCE: Duration = Duration::from_millis(120);
const RETRY: Duration = Duration::from_secs(1);
const CLEAN: u8 = 0;
const RESCAN: u8 = 1;
const REWATCH: u8 = 2;

#[derive(Debug, PartialEq, Eq)]
pub struct Track {
    pub path: PathBuf,
    pub title: String,
    pub artist: String,
    pub album: String,
}

#[derive(Default, PartialEq, Eq)]
struct Snapshot {
    tracks: Vec<Track>,
    warning: Option<String>,
}

enum Command {
    Folders(u64, Vec<PathBuf>),
    Dirty,
    Stop,
}

type Mailbox = Arc<Mutex<Option<(u64, Arc<Snapshot>)>>>;

pub struct Library {
    commands: Sender<Command>,
    latest: Mailbox,
    folders_version: u64,
    snapshot: Arc<Snapshot>,
}

impl Library {
    pub fn new(folders: Vec<PathBuf>) -> Self {
        let (commands, input) = mpsc::channel();
        let latest = Mailbox::default();
        let mut snapshot = Arc::new(Snapshot::default());
        let (worker_commands, worker_latest, worker_snapshot) =
            (commands.clone(), latest.clone(), snapshot.clone());
        if let Err(error) = thread::Builder::new()
            .name("audio-library".into())
            .spawn(move || {
                index(
                    folders,
                    input,
                    worker_commands,
                    worker_latest,
                    worker_snapshot,
                );
            })
        {
            snapshot = Arc::new(Snapshot {
                warning: Some(format!("Cannot start library indexer: {error}")),
                ..Snapshot::default()
            });
        }
        Self {
            commands,
            latest,
            folders_version: 0,
            snapshot,
        }
    }

    pub fn set_folders(&mut self, folders: Vec<PathBuf>) {
        self.folders_version += 1;
        let _ = self
            .commands
            .send(Command::Folders(self.folders_version, folders));
    }

    pub fn clear(&mut self) {
        self.set_folders(Vec::new());
        self.snapshot = Arc::new(Snapshot::default());
    }

    pub fn refresh(&mut self) -> bool {
        let Some((version, next)) = self.latest.try_lock().ok().and_then(|mut slot| slot.take())
        else {
            return false;
        };
        if version != self.folders_version || Arc::ptr_eq(&self.snapshot, &next) {
            return false;
        }
        let changed = self.snapshot != next;
        self.snapshot = next;
        changed
    }

    pub fn tracks(&self) -> &[Track] {
        &self.snapshot.tracks
    }

    pub fn search(&self, query: &str) -> impl Iterator<Item = &Track> {
        let query = query.trim().to_lowercase();
        self.tracks().iter().filter(move |track| {
            query.is_empty()
                || [&track.title, &track.artist, &track.album]
                    .iter()
                    .any(|field| field.to_lowercase().contains(&query))
        })
    }

    pub fn warning(&self) -> Option<&str> {
        self.snapshot.warning.as_deref()
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Stop);
    }
}

fn index(
    mut roots: Vec<PathBuf>,
    input: Receiver<Command>,
    commands: Sender<Command>,
    latest: Mailbox,
    mut current: Arc<Snapshot>,
) {
    let pending = Arc::new(AtomicU8::new(CLEAN));
    let mut watcher = None;
    let mut watch_warnings = Vec::new();
    let mut version = 0;
    let mut rewatch = true;
    let mut deadline = Some(Instant::now());
    loop {
        let request = match deadline {
            Some(due) if due <= Instant::now() => Err(RecvTimeoutError::Timeout),
            Some(due) => input.recv_timeout(due.saturating_duration_since(Instant::now())),
            None => input.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match request {
            Ok(Command::Stop) | Err(RecvTimeoutError::Disconnected) => break,
            Ok(Command::Folders(next_version, next_roots)) => {
                version = next_version;
                roots = next_roots;
                rewatch = true;
                deadline = Some(Instant::now());
            }
            Ok(Command::Dirty) => {
                rewatch |= pending.swap(CLEAN, Ordering::Relaxed) == REWATCH;
                let due = Instant::now() + COALESCE;
                deadline = Some(deadline.map_or(due, |old| old.min(due)));
            }
            Err(RecvTimeoutError::Timeout) => {
                if rewatch {
                    roots.sort_unstable();
                    roots.dedup();
                    drop(watcher.take());
                    (watcher, watch_warnings) = watch(&roots, &commands, &pending);
                }
                let next = scan(&roots, &watch_warnings);
                if *current != next {
                    current = Arc::new(next);
                }
                rewatch = current.warning.is_some();
                deadline = rewatch.then(|| Instant::now() + RETRY);
                // Keep at most one unconsumed snapshot, and drop its data outside the lock.
                let old = latest.lock().unwrap().replace((version, current.clone()));
                drop(old);
            }
        }
    }
}

fn watch(
    roots: &[PathBuf],
    commands: &Sender<Command>,
    pending: &Arc<AtomicU8>,
) -> (Option<RecommendedWatcher>, Vec<String>) {
    let mut warnings = Vec::new();
    if roots.is_empty() {
        return (None, warnings);
    }
    let (commands, pending) = (commands.clone(), pending.clone());
    let watcher = RecommendedWatcher::new(
        move |event| {
            let priority = change_priority(event);
            if priority != CLEAN && pending.fetch_max(priority, Ordering::Relaxed) == CLEAN {
                let _ = commands.send(Command::Dirty);
            }
        },
        Config::default().with_follow_symlinks(false),
    );
    match watcher {
        Ok(mut watcher) => {
            for root in roots {
                if let Err(error) = watcher.watch(root, RecursiveMode::Recursive) {
                    warnings.push(format!("Cannot watch {}: {error}", root.display()));
                }
            }
            (Some(watcher), warnings)
        }
        Err(error) => (None, vec![format!("Cannot start library watcher: {error}")]),
    }
}

fn change_priority(event: notify::Result<Event>) -> u8 {
    let Ok(event) = event else { return REWATCH };
    if event.need_rescan() {
        return REWATCH;
    }
    match event.kind {
        EventKind::Access(AccessKind::Close(AccessMode::Write)) => RESCAN,
        EventKind::Access(_) => CLEAN,
        EventKind::Create(CreateKind::Folder)
        | EventKind::Remove(RemoveKind::Folder | RemoveKind::Any)
        | EventKind::Modify(ModifyKind::Name(_)) => REWATCH,
        _ => RESCAN,
    }
}

fn scan(roots: &[PathBuf], watch_warnings: &[String]) -> Snapshot {
    let mut warnings = watch_warnings.to_vec();
    let mut tracks = Vec::new();
    for root in roots {
        if !root.is_dir() {
            warnings.push(format!("Library folder is unavailable: {}", root.display()));
            continue;
        }
        let mut warned = false;
        for entry in WalkDir::new(root).min_depth(1).follow_links(false) {
            match entry {
                Ok(entry) if entry.file_type().is_file() => {
                    if let Some(format) = AudioFormat::from_path(entry.path()) {
                        tracks.push(read_track(entry.into_path(), format));
                    }
                }
                Err(error) if !warned => {
                    warnings.push(format!("Cannot scan {}: {error}", root.display()));
                    warned = true;
                }
                _ => {}
            }
        }
    }
    tracks.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    tracks.dedup_by(|a, b| a.path == b.path);
    Snapshot {
        tracks,
        warning: (!warnings.is_empty()).then(|| warnings.join("\n")),
    }
}

fn read_track(path: PathBuf, format: AudioFormat) -> Track {
    let (title, artist, album) = if format == AudioFormat::Mp3 {
        let tag = id3::v1v2::read_from_path(&path).unwrap_or_default();
        (
            tag.title().unwrap_or_default().trim().to_owned(),
            tag.artist().unwrap_or_default().to_owned(),
            tag.album().unwrap_or_default().to_owned(),
        )
    } else if let Some(file) = read_container_tags(&path, false) {
        // A WAV may have a primary ID3 tag for cover art and separate RIFF INFO text.
        let field = |key| {
            file.primary_tag()
                .into_iter()
                .chain(file.tags())
                .flat_map(|tag| tag.get_strings(key))
                .map(str::trim)
                .find(|value| !value.is_empty())
                .unwrap_or_default()
                .to_owned()
        };
        (
            field(ItemKey::TrackTitle),
            field(ItemKey::TrackArtist),
            field(ItemKey::AlbumTitle),
        )
    } else {
        Default::default()
    };
    let title = if title.is_empty() {
        path.file_stem()
            .unwrap_or(path.as_os_str())
            .to_string_lossy()
            .into_owned()
    } else {
        title
    };
    Track {
        path,
        title,
        artist,
        album,
    }
}
