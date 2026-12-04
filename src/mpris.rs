//! Linux desktop MPRIS bridge. Only the worker owns a D-Bus connection.

use std::{
    collections::HashMap,
    future::{Future, poll_fn},
    io,
    pin::pin,
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError},
    },
    task::{Poll, Waker},
    thread::{self, JoinHandle},
    time::Duration,
};

use zbus::{
    Connection,
    connection::Builder,
    fdo::{self, Properties},
    object_server::{Interface, SignalEmitter},
    zvariant::{ObjectPath, Value},
};

const BUS_NAME: &str = "org.mpris.MediaPlayer2.c60";
const OBJECT_PATH: &str = "/org/mpris/MediaPlayer2";
const NO_TRACK: &str = "/org/mpris/MediaPlayer2/TrackList/NoTrack";
const COMMAND_CAPACITY: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Play,
    Pause,
    PlayPause,
    Next,
    Previous,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackStatus {
    Playing,
    Paused,
    #[default]
    Stopped,
}

impl PlaybackStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Playing => "Playing",
            Self::Paused => "Paused",
            Self::Stopped => "Stopped",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Track {
    pub id: u64,
    pub title: String,
    pub artists: Vec<String>,
    pub duration: Option<Duration>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub playback_status: PlaybackStatus,
    pub track: Option<Track>,
    pub position: Duration,
    pub can_play: bool,
    pub can_pause: bool,
    pub can_go_next: bool,
    pub can_go_previous: bool,
}

pub struct Service {
    mailbox: Arc<Mutex<Mailbox>>,
    commands: Receiver<Command>,
    worker: Option<JoinHandle<()>>,
}

#[derive(Default)]
struct Mailbox {
    snapshot: Option<Snapshot>,
    stop: bool,
    waker: Option<Waker>,
}

impl Service {
    pub fn start(wake_ui: impl Fn() + Send + Sync + 'static) -> io::Result<Self> {
        Self::spawn(None, wake_ui)
    }

    #[doc(hidden)]
    pub fn start_at_address(
        address: String,
        wake_ui: impl Fn() + Send + Sync + 'static,
    ) -> io::Result<Self> {
        Self::spawn(Some(address), wake_ui)
    }

    fn spawn(
        address: Option<String>,
        wake_ui: impl Fn() + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let mailbox = Arc::new(Mutex::new(Mailbox::default()));
        let updates = Arc::clone(&mailbox);
        let (tx, commands) = mpsc::sync_channel(COMMAND_CAPACITY);
        let worker = thread::Builder::new()
            .name("c60-mpris".into())
            .spawn(move || {
                let mut service = pin!(serve(&updates, address, tx, Box::new(wake_ui)));
                let _ = zbus::block_on(poll_fn(|cx| {
                    let mut mailbox = updates.lock().unwrap();
                    if mailbox.stop {
                        return Poll::Ready(Ok(()));
                    }
                    if let Some(waker) = &mut mailbox.waker {
                        waker.clone_from(cx.waker());
                    } else {
                        mailbox.waker = Some(cx.waker().clone());
                    }
                    drop(mailbox);
                    service.as_mut().poll(cx)
                }));
            })?;
        Ok(Self {
            mailbox,
            commands,
            worker: Some(worker),
        })
    }

    pub fn publish(&self, snapshot: Snapshot) {
        let waker = {
            let mut mailbox = self.mailbox.lock().unwrap();
            mailbox.snapshot = Some(snapshot);
            mailbox.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    pub fn try_recv(&self) -> Result<Command, TryRecvError> {
        self.commands.try_recv()
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        let waker = {
            let mut mailbox = self.mailbox.lock().unwrap();
            mailbox.stop = true;
            mailbox.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

async fn serve(
    updates: &Mutex<Mailbox>,
    address: Option<String>,
    commands: SyncSender<Command>,
    wake_ui: Box<dyn Fn() + Send + Sync>,
) -> zbus::Result<()> {
    let builder = match address {
        Some(address) => Builder::address(address.as_str())?,
        None => Builder::session()?,
    };
    let snapshot = updates.lock().unwrap().snapshot.take().unwrap_or_default();
    let connection = builder
        .internal_executor(false)
        .serve_at(OBJECT_PATH, Root)?
        .serve_at(
            OBJECT_PATH,
            Player {
                snapshot,
                commands,
                wake_ui,
            },
        )?
        .allow_name_replacements(false)
        .replace_existing_names(false)
        .name(BUS_NAME)?
        .build()
        .await?;
    drive(&connection, publish_updates(&connection, updates)).await
}

async fn drive(
    connection: &Connection,
    work: impl Future<Output = zbus::Result<()>>,
) -> zbus::Result<()> {
    let mut work = pin!(work);
    let mut closed = pin!(connection.closed());
    let mut tick = pin!(connection.executor().tick());
    poll_fn(|cx| {
        if closed.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Ok(()));
        }
        if let Poll::Ready(result) = work.as_mut().poll(cx) {
            return Poll::Ready(result);
        }
        if tick.as_mut().poll(cx).is_ready() {
            // Give cancellation a chance to run even if the bus stays busy.
            tick.set(connection.executor().tick());
            cx.waker().wake_by_ref();
        }
        Poll::Pending
    })
    .await
}

async fn publish_updates(connection: &Connection, updates: &Mutex<Mailbox>) -> zbus::Result<()> {
    let player = connection
        .object_server()
        .interface::<_, Player>(OBJECT_PATH)
        .await?;
    loop {
        let snapshot = poll_fn(|_| {
            updates
                .lock()
                .unwrap()
                .snapshot
                .take()
                .map_or(Poll::Pending, Poll::Ready)
        })
        .await;
        let changes = player.get_mut().await.update(snapshot);
        if !changes.is_empty() {
            Properties::properties_changed(
                player.signal_emitter(),
                Player::name(),
                changes,
                Default::default(),
            )
            .await?;
        }
    }
}

struct Root;

#[zbus::interface(name = "org.mpris.MediaPlayer2", spawn = false)]
impl Root {
    fn raise(&self) -> fdo::Result<()> {
        unsupported()
    }

    fn quit(&self) -> fdo::Result<()> {
        unsupported()
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn can_quit(&self) -> bool {
        false
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn can_raise(&self) -> bool {
        false
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn has_track_list(&self) -> bool {
        false
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn identity(&self) -> &str {
        "C60"
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn supported_uri_schemes(&self) -> Vec<&str> {
        vec![]
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn supported_mime_types(&self) -> Vec<&str> {
        vec![]
    }
}

type PropertiesMap = HashMap<&'static str, Value<'static>>;

struct Player {
    snapshot: Snapshot,
    commands: SyncSender<Command>,
    wake_ui: Box<dyn Fn() + Send + Sync>,
}

impl Player {
    fn enqueue(&self, command: Command) -> fdo::Result<()> {
        self.commands
            .try_send(command)
            .map_err(|error| match error {
                TrySendError::Full(_) => {
                    fdo::Error::LimitsExceeded("C60 command queue is full".into())
                }
                TrySendError::Disconnected(_) => {
                    fdo::Error::Failed("C60 player is unavailable".into())
                }
            })?;
        (self.wake_ui)();
        Ok(())
    }

    fn update(&mut self, next: Snapshot) -> PropertiesMap {
        let old = std::mem::replace(&mut self.snapshot, next);
        let mut changes = PropertiesMap::new();
        if old.playback_status != self.snapshot.playback_status {
            changes.insert(
                "PlaybackStatus",
                self.snapshot.playback_status.as_str().into(),
            );
        }
        if old.track != self.snapshot.track {
            changes.insert("Metadata", self.metadata().into());
        }
        for (name, before, after) in [
            ("CanPlay", old.can_play, self.snapshot.can_play),
            ("CanPause", old.can_pause, self.snapshot.can_pause),
            ("CanGoNext", old.can_go_next, self.snapshot.can_go_next),
            (
                "CanGoPrevious",
                old.can_go_previous,
                self.snapshot.can_go_previous,
            ),
        ] {
            if before != after {
                changes.insert(name, after.into());
            }
        }
        changes
    }
}

fn micros(duration: Duration) -> i64 {
    i64::try_from(duration.as_micros()).unwrap_or(i64::MAX)
}

fn unsupported() -> fdo::Result<()> {
    Err(fdo::Error::NotSupported("Not supported by C60".into()))
}

#[zbus::interface(name = "org.mpris.MediaPlayer2.Player", spawn = false)]
impl Player {
    fn next(&self) -> fdo::Result<()> {
        self.enqueue(Command::Next)
    }

    fn previous(&self) -> fdo::Result<()> {
        self.enqueue(Command::Previous)
    }

    fn pause(&self) -> fdo::Result<()> {
        self.enqueue(Command::Pause)
    }

    fn play_pause(&self) -> fdo::Result<()> {
        self.enqueue(Command::PlayPause)
    }

    fn play(&self) -> fdo::Result<()> {
        self.enqueue(Command::Play)
    }

    fn stop(&self) -> fdo::Result<()> {
        unsupported()
    }

    fn seek(&self, _offset: i64) {}

    fn set_position(&self, _track_id: ObjectPath<'_>, _position: i64) {}

    #[zbus(signal)]
    async fn seeked(emitter: &SignalEmitter<'_>, position: i64) -> zbus::Result<()>;

    fn open_uri(&self, _uri: &str) -> fdo::Result<()> {
        unsupported()
    }

    #[zbus(property)]
    fn playback_status(&self) -> &'static str {
        self.snapshot.playback_status.as_str()
    }

    #[zbus(property)]
    fn metadata(&self) -> PropertiesMap {
        let mut metadata = PropertiesMap::new();
        let path = if let Some(track) = &self.snapshot.track {
            let artists: Vec<_> = track
                .artists
                .iter()
                .flat_map(|artist| artist.split('\0'))
                .filter(|artist| !artist.is_empty())
                .map(str::to_owned)
                .collect();
            metadata.insert("xesam:title", track.title.replace('\0', " ").into());
            metadata.insert("xesam:artist", artists.into());
            if let Some(duration) = track.duration {
                metadata.insert("mpris:length", micros(duration).into());
            }
            ObjectPath::try_from(format!("{OBJECT_PATH}/Track/{}", track.id))
        } else {
            ObjectPath::try_from(NO_TRACK)
        };
        metadata.insert(
            "mpris:trackid",
            path.expect("valid MPRIS track path").into(),
        );
        metadata
    }

    #[zbus(property(emits_changed_signal = "false"))]
    fn position(&self) -> i64 {
        micros(self.snapshot.position)
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn rate(&self) -> f64 {
        1.0
    }

    #[zbus(property)]
    fn set_rate(&self, value: f64) -> fdo::Result<()> {
        if value == self.rate() {
            Ok(())
        } else {
            unsupported()
        }
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn volume(&self) -> f64 {
        1.0
    }

    #[zbus(property)]
    fn set_volume(&self, value: f64) -> fdo::Result<()> {
        if value == self.volume() {
            Ok(())
        } else {
            unsupported()
        }
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn minimum_rate(&self) -> f64 {
        self.rate()
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn maximum_rate(&self) -> f64 {
        self.rate()
    }

    #[zbus(property)]
    fn can_go_next(&self) -> bool {
        self.snapshot.can_go_next
    }

    #[zbus(property)]
    fn can_go_previous(&self) -> bool {
        self.snapshot.can_go_previous
    }

    #[zbus(property)]
    fn can_play(&self) -> bool {
        self.snapshot.can_play
    }

    #[zbus(property)]
    fn can_pause(&self) -> bool {
        self.snapshot.can_pause
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn can_seek(&self) -> bool {
        false
    }

    #[zbus(property(emits_changed_signal = "false"))]
    fn can_control(&self) -> bool {
        true
    }
}
