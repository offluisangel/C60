#![cfg(all(target_os = "linux", feature = "desktop"))]

use std::{
    collections::HashMap,
    io::{BufRead, BufReader},
    os::unix::net::UnixListener,
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc::{self, TryRecvError},
    },
    thread,
    time::{Duration, Instant},
};

use c60::mpris::{Command as PlaybackCommand, PlaybackStatus, Service, Snapshot, Track};
use zbus::{
    blocking::{Connection, Proxy, connection::Builder, fdo::DBusProxy},
    fdo::RequestNameFlags,
    proxy::CacheProperties,
    zvariant::{ObjectPath, OwnedValue},
};

const NAME: &str = "org.mpris.MediaPlayer2.c60";
const PATH: &str = "/org/mpris/MediaPlayer2";
const ROOT: &str = "org.mpris.MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const TIMEOUT: Duration = Duration::from_secs(3);

struct PrivateBus {
    daemon: Child,
    address: String,
    _directory: tempfile::TempDir,
}

impl PrivateBus {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let daemon = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--nopidfile", "--print-address=1"])
            .arg(format!(
                "--address=unix:path={}/bus",
                directory.path().display()
            ))
            .stdout(Stdio::piped())
            .spawn()
            .expect("start a private dbus-daemon");
        let mut bus = Self {
            daemon,
            address: String::new(),
            _directory: directory,
        };
        BufReader::new(bus.daemon.stdout.take().unwrap())
            .read_line(&mut bus.address)
            .unwrap();
        bus.address.truncate(bus.address.trim_end().len());
        assert!(!bus.address.is_empty(), "daemon did not report its address");
        bus
    }

    fn connect(&self) -> Connection {
        Builder::address(self.address.as_str())
            .unwrap()
            .method_timeout(TIMEOUT)
            .build()
            .unwrap()
    }
}

impl Drop for PrivateBus {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

fn wait_for<T>(context: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(start.elapsed() < TIMEOUT, "{context}");
        thread::sleep(Duration::from_millis(5));
    }
}

fn proxy<'a>(connection: &Connection, interface: &'a str) -> Proxy<'a> {
    zbus::blocking::proxy::Builder::new(connection)
        .destination(NAME)
        .unwrap()
        .path(PATH)
        .unwrap()
        .interface(interface)
        .unwrap()
        .cache_properties(CacheProperties::No)
        .build()
        .unwrap()
}

type Metadata = HashMap<String, OwnedValue>;

#[test]
fn serves_player_properties_and_delivers_bounded_commands_on_private_bus() {
    let bus = PrivateBus::new();
    let client = bus.connect();
    let daemon = DBusProxy::new(&client).unwrap();
    let name: zbus::names::BusName<'_> = NAME.try_into().unwrap();
    let wakes = Arc::new(AtomicUsize::new(0));
    let wake_counter = Arc::clone(&wakes);
    let ui_thread = thread::current().id();
    let service = Service::start_at_address(bus.address.clone(), move || {
        assert_ne!(thread::current().id(), ui_thread);
        assert_eq!(thread::current().name(), Some("c60-mpris"));
        wake_counter.fetch_add(1, Ordering::Relaxed);
    })
    .unwrap();
    wait_for("service did not own the private bus name", || {
        daemon.get_name_owner(name.clone()).ok()
    });

    let root = proxy(&client, ROOT);
    let player = proxy(&client, PLAYER);
    let intro = proxy(&client, "org.freedesktop.DBus.Introspectable");
    let xml: String = intro.call("Introspect", &()).unwrap();
    for entry in [
        format!("<interface name=\"{ROOT}\">"),
        format!("<interface name=\"{PLAYER}\">"),
        "<method name=\"SetPosition\">".into(),
        "<method name=\"OpenUri\">".into(),
        "<property name=\"Rate\" type=\"d\" access=\"readwrite\">".into(),
    ] {
        assert!(xml.contains(&entry), "introspection is missing {entry}");
    }
    let (player_xml, _) = xml
        .split_once(&format!("<interface name=\"{PLAYER}\">"))
        .unwrap()
        .1
        .split_once("</interface>")
        .unwrap();
    let (_, seeked) = player_xml
        .split_once("<signal name=\"Seeked\">")
        .expect("Player introspection is missing the Seeked signal");
    let (seeked, _) = seeked.split_once("</signal>").unwrap();
    let args: Vec<_> = seeked
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("<arg "))
        .collect();
    assert_eq!(args.len(), 1, "Seeked must have one position argument");
    assert!(args[0].contains(" type=\"x\""), "Seeked must take an int64");
    assert_eq!(root.get_property::<String>("Identity").unwrap(), "C60");
    for property in ["CanQuit", "CanRaise", "HasTrackList"] {
        assert!(!root.get_property::<bool>(property).unwrap(), "{property}");
    }
    assert_eq!(
        player.get_property::<String>("PlaybackStatus").unwrap(),
        "Stopped"
    );
    let metadata: Metadata = player.get_property("Metadata").unwrap();
    assert_eq!(
        <&ObjectPath<'_>>::try_from(&metadata["mpris:trackid"])
            .unwrap()
            .as_str(),
        "/org/mpris/MediaPlayer2/TrackList/NoTrack"
    );
    assert_eq!(metadata.len(), 1);
    for property in [
        "CanPlay",
        "CanPause",
        "CanGoNext",
        "CanGoPrevious",
        "CanSeek",
    ] {
        assert!(
            !player.get_property::<bool>(property).unwrap(),
            "{property}"
        );
    }
    assert!(player.get_property::<bool>("CanControl").unwrap());
    assert_eq!(service.try_recv(), Err(TryRecvError::Empty));
    assert_eq!(wakes.load(Ordering::Relaxed), 0);

    let properties = proxy(&client, PROPERTIES);
    let mut changes = properties.receive_signal("PropertiesChanged").unwrap();
    let (signals_tx, signals_rx) = mpsc::channel();
    let listener = thread::spawn(move || {
        for _ in 0..2 {
            let message = changes.next().unwrap();
            let change = message
                .body()
                .deserialize::<(String, Metadata, Vec<String>)>()
                .unwrap();
            signals_tx.send(change).unwrap();
        }
    });
    service.publish(Snapshot {
        playback_status: PlaybackStatus::Playing,
        track: Some(Track {
            id: 37,
            title: "Canción".into(),
            artists: vec!["Artista".into(), "Invitada".into()],
            duration: Some(Duration::from_micros(3_456_789)),
        }),
        position: Duration::from_micros(12_345),
        can_play: true,
        can_pause: true,
        can_go_next: true,
        can_go_previous: true,
    });
    let (interface, mut changed, invalidated) = signals_rx.recv_timeout(TIMEOUT).unwrap();
    assert_eq!(interface, PLAYER);
    assert!(invalidated.is_empty());
    assert_eq!(changed.len(), 6);
    assert_eq!(
        <&str>::try_from(&changed["PlaybackStatus"]).unwrap(),
        "Playing"
    );
    for property in ["CanPlay", "CanPause", "CanGoNext", "CanGoPrevious"] {
        assert!(bool::try_from(&changed[property]).unwrap(), "{property}");
        assert!(player.get_property::<bool>(property).unwrap(), "{property}");
    }
    let metadata = Metadata::try_from(changed.remove("Metadata").unwrap()).unwrap();
    assert_eq!(
        metadata,
        player.get_property::<Metadata>("Metadata").unwrap()
    );
    assert_eq!(metadata.len(), 4);
    assert_eq!(
        <&ObjectPath<'_>>::try_from(&metadata["mpris:trackid"])
            .unwrap()
            .as_str(),
        "/org/mpris/MediaPlayer2/Track/37"
    );
    assert_eq!(
        <&str>::try_from(&metadata["xesam:title"]).unwrap(),
        "Canción"
    );
    assert_eq!(
        Vec::<String>::try_from(metadata["xesam:artist"].try_clone().unwrap()).unwrap(),
        ["Artista", "Invitada"]
    );
    assert_eq!(i64::try_from(&metadata["mpris:length"]).unwrap(), 3_456_789);
    assert_eq!(player.get_property::<i64>("Position").unwrap(), 12_345);

    for (method, command) in [
        ("Play", PlaybackCommand::Play),
        ("Pause", PlaybackCommand::Pause),
        ("PlayPause", PlaybackCommand::PlayPause),
        ("Next", PlaybackCommand::Next),
        ("Previous", PlaybackCommand::Previous),
    ] {
        player.call::<_, _, ()>(method, &()).unwrap();
        assert_eq!(service.try_recv(), Ok(command));
    }
    assert_eq!(service.try_recv(), Err(TryRecvError::Empty));
    assert_eq!(wakes.load(Ordering::Relaxed), 5);

    let mut queued = 0;
    loop {
        match player.call::<_, _, ()>("PlayPause", &()) {
            Ok(()) => {
                queued += 1;
                assert!(queued <= 128, "command queue is not bounded");
            }
            Err(zbus::Error::MethodError(name, _, _)) => {
                assert_eq!(name.as_str(), "org.freedesktop.DBus.Error.LimitsExceeded");
                break;
            }
            Err(error) => panic!("unexpected error: {error}"),
        }
    }
    assert!(queued > 0);
    assert_eq!(wakes.load(Ordering::Relaxed), 5 + queued);
    for _ in 0..queued {
        assert_eq!(service.try_recv(), Ok(PlaybackCommand::PlayPause));
    }
    assert_eq!(service.try_recv(), Err(TryRecvError::Empty));

    service.publish(Snapshot {
        playback_status: PlaybackStatus::Paused,
        ..Snapshot::default()
    });
    let (interface, changed, invalidated) = signals_rx.recv_timeout(TIMEOUT).unwrap();
    assert_eq!(interface, PLAYER);
    assert!(invalidated.is_empty());
    assert_eq!(changed.len(), 6);
    assert_eq!(
        player.get_property::<String>("PlaybackStatus").unwrap(),
        "Paused"
    );
    listener.join().unwrap();

    drop(service);
    wait_for("dropping the service did not release its name", || {
        (!daemon.name_has_owner(name.clone()).unwrap()).then_some(())
    });
}

#[test]
fn forwards_commands_in_fifo_order_despite_stale_snapshot_capabilities() {
    let bus = PrivateBus::new();
    let client = bus.connect();
    let daemon = DBusProxy::new(&client).unwrap();
    let name: zbus::names::BusName<'_> = NAME.try_into().unwrap();
    let wakes = Arc::new(AtomicUsize::new(0));
    let wake_counter = Arc::clone(&wakes);
    let service = Service::start_at_address(bus.address.clone(), move || {
        wake_counter.fetch_add(1, Ordering::Relaxed);
    })
    .unwrap();
    wait_for("service did not own the private bus name", || {
        daemon.get_name_owner(name.clone()).ok()
    });
    let player = proxy(&client, PLAYER);
    service.publish(Snapshot {
        can_play: true,
        can_go_next: true,
        ..Snapshot::default()
    });
    wait_for("service did not publish capabilities", || {
        player
            .get_property::<bool>("CanPlay")
            .unwrap()
            .then_some(())
    });
    assert_eq!(
        player.get_property::<String>("PlaybackStatus").unwrap(),
        "Stopped"
    );
    assert!(player.get_property::<bool>("CanGoNext").unwrap());
    assert!(!player.get_property::<bool>("CanPause").unwrap());
    assert!(!player.get_property::<bool>("CanGoPrevious").unwrap());

    // All calls arrive before the UI can drain the queue or update the snapshot.
    let calls = [
        ("Play", PlaybackCommand::Play),
        ("Pause", PlaybackCommand::Pause),
        ("Next", PlaybackCommand::Next),
        ("Previous", PlaybackCommand::Previous),
    ];
    for (method, _) in calls {
        player.call::<_, _, ()>(method, &()).unwrap();
    }
    assert_eq!(
        calls.map(|_| service.try_recv()),
        calls.map(|(_, command)| Ok(command))
    );
    assert_eq!(service.try_recv(), Err(TryRecvError::Empty));
    assert_eq!(wakes.load(Ordering::Relaxed), calls.len());
}

#[test]
fn splits_nul_delimited_artists_and_filters_empty_values() {
    assert_metadata_keeps_transport_working(
        "Canción",
        &["One\0Two", "", "\0Three\0\0Fóur\0", "Five", "\0"],
        "Canción",
        &["One", "Two", "Three", "Fóur", "Five"],
    );
}

#[test]
fn replaces_embedded_nul_in_title_without_losing_text() {
    assert_metadata_keeps_transport_working(
        "Canción\0Finale",
        &["Artista"],
        "Canción Finale",
        &["Artista"],
    );
}

fn assert_metadata_keeps_transport_working(
    title: &str,
    artists: &[&str],
    expected_title: &str,
    expected_artists: &[&str],
) {
    let bus = PrivateBus::new();
    let client = bus.connect();
    let daemon = DBusProxy::new(&client).unwrap();
    let name: zbus::names::BusName<'_> = NAME.try_into().unwrap();
    let (wakes_tx, wakes_rx) = mpsc::channel();
    let service = Service::start_at_address(bus.address.clone(), move || {
        wakes_tx.send(()).unwrap();
    })
    .unwrap();
    let owner = wait_for("service did not own the private bus name", || {
        daemon.get_name_owner(name.clone()).ok()
    });
    let player = proxy(&client, PLAYER);
    let mut signals = proxy(&client, PROPERTIES)
        .receive_signal("PropertiesChanged")
        .unwrap();
    let (signals_tx, signals_rx) = mpsc::channel();
    let listener = thread::spawn(move || {
        if let Some(message) = signals.next() {
            let change = message
                .body()
                .deserialize::<(String, Metadata, Vec<String>)>();
            signals_tx.send(change).unwrap();
        }
    });

    service.publish(Snapshot {
        playback_status: PlaybackStatus::Paused,
        track: Some(Track {
            id: 37,
            title: title.into(),
            artists: artists.iter().map(|artist| (*artist).into()).collect(),
            duration: None,
        }),
        can_play: true,
        can_pause: true,
        ..Snapshot::default()
    });
    let (interface, mut changed, invalidated) = wait_for("missing metadata change", || {
        let current = daemon
            .get_name_owner(name.clone())
            .expect("publishing metadata disconnected the service from the private bus");
        assert_eq!(current, owner, "publishing metadata changed the name owner");
        signals_rx.try_recv().ok()
    })
    .unwrap();
    listener.join().unwrap();
    assert_eq!(interface, PLAYER);
    assert!(invalidated.is_empty());
    let metadata = Metadata::try_from(changed.remove("Metadata").unwrap()).unwrap();
    assert_eq!(
        metadata,
        player.get_property::<Metadata>("Metadata").unwrap()
    );
    assert_eq!(
        <&str>::try_from(&metadata["xesam:title"]).unwrap(),
        expected_title
    );
    assert_eq!(
        Vec::<String>::try_from(metadata["xesam:artist"].try_clone().unwrap()).unwrap(),
        expected_artists
    );

    for (method, command) in [
        ("Play", PlaybackCommand::Play),
        ("Pause", PlaybackCommand::Pause),
    ] {
        player.call::<_, _, ()>(method, &()).unwrap();
        assert_eq!(service.try_recv(), Ok(command));
        assert_eq!(wakes_rx.try_recv(), Ok(()));
    }
    assert_eq!(service.try_recv(), Err(TryRecvError::Empty));
    assert_eq!(wakes_rx.try_recv(), Err(TryRecvError::Empty));
    assert_eq!(daemon.get_name_owner(name).unwrap(), owner);
}

#[test]
fn collision_does_not_replace_or_queue_for_the_name() {
    let bus = PrivateBus::new();
    let incumbent = bus.connect();
    incumbent
        .request_name_with_flags(NAME, RequestNameFlags::AllowReplacement.into())
        .unwrap();
    let daemon = DBusProxy::new(&incumbent).unwrap();
    let name: zbus::names::BusName<'_> = NAME.try_into().unwrap();
    let contender =
        Service::start_at_address(bus.address.clone(), || panic!("unexpected command")).unwrap();
    wait_for("contender did not exit after the name collision", || {
        (contender.try_recv() == Err(TryRecvError::Disconnected)).then_some(())
    });
    assert_eq!(
        daemon.get_name_owner(name.clone()).unwrap().as_str(),
        incumbent.unique_name().unwrap().as_str()
    );
    assert!(incumbent.release_name(NAME).unwrap());
    assert!(!daemon.name_has_owner(name).unwrap());
}

#[test]
fn handles_missing_bus_and_cancels_stalled_startup() {
    let missing = Service::start_at_address("unix:path=/dev/null/c60-mpris".into(), || {
        panic!("unexpected command")
    })
    .unwrap();
    missing.publish(Snapshot::default());
    wait_for("worker did not exit when the bus was unavailable", || {
        (missing.try_recv() == Err(TryRecvError::Disconnected)).then_some(())
    });
    drop(missing);

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("bus");
    let listener = UnixListener::bind(&path).unwrap();
    listener.set_nonblocking(true).unwrap();
    let service = Service::start_at_address(format!("unix:path={}", path.display()), || {
        panic!("unexpected command")
    })
    .unwrap();
    let (peer, _) = wait_for("worker did not attempt to connect", || {
        listener.accept().ok()
    });
    // A socket that never responds to authentication must not stop the UI or hold up shutdown.
    service.publish(Snapshot::default());
    drop(service);
    peer.set_nonblocking(true).unwrap();
    let mut reader = BufReader::new(peer);
    wait_for(
        "dropping the service did not close its startup connection",
        || match reader.fill_buf() {
            Ok([]) => Some(()),
            Ok(bytes) => {
                let len = bytes.len();
                reader.consume(len);
                None
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => None,
            Err(error) => panic!("unexpected startup socket error: {error}"),
        },
    );
}
