use std::env;
use std::io::Read;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use serde::Deserialize;

const BLUR_OPTION: &str = "decoration:blur:enabled";
const QUERY_BUDGET: Duration = Duration::from_millis(200);
const POLL_INTERVAL: Duration = Duration::from_millis(5);
const MAX_REPLY_BYTES: u64 = 4096;

pub(super) fn detect() -> bool {
    let present = |name: &str| env::var_os(name).is_some_and(|value| !value.is_empty());
    probe(
        present("HYPRLAND_INSTANCE_SIGNATURE"),
        present("WAYLAND_DISPLAY") || present("WAYLAND_SOCKET"),
        bounded_query,
    )
}

fn probe(hyprland: bool, wayland: bool, query: impl FnOnce() -> Option<Vec<u8>>) -> bool {
    if !hyprland || !wayland {
        return false;
    }

    #[derive(Deserialize)]
    struct Reply {
        option: String,
        #[serde(rename = "bool")]
        enabled: Option<bool>,
        int: Option<i64>,
    }
    query()
        .and_then(|bytes| serde_json::from_slice::<Reply>(&bytes).ok())
        .is_some_and(|reply| {
            reply.option == BLUR_OPTION && reply.enabled.unwrap_or(reply.int == Some(1))
        })
}

fn bounded_query() -> Option<Vec<u8>> {
    let deadline = Instant::now() + QUERY_BUDGET;
    let (send, receive) = mpsc::channel();

    thread::Builder::new()
        .spawn(move || {
            let _ = send.send(query_hyprctl(deadline));
        })
        .ok()?;
    receive
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .ok()?
}

fn query_hyprctl(deadline: Instant) -> Option<Vec<u8>> {
    let (reader, writer) = UnixStream::pair().ok()?;
    reader.set_nonblocking(true).ok()?;
    let mut child = Command::new("hyprctl")
        .args(["-j", "getoption", BLUR_OPTION])
        .stdin(Stdio::null())
        .stdout(Stdio::from(OwnedFd::from(writer)))
        .stderr(Stdio::null())
        .spawn()
        .ok()?;

    while Instant::now() < deadline {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => {
                let mut bytes = Vec::new();
                reader
                    .take(MAX_REPLY_BYTES + 1)
                    .read_to_end(&mut bytes)
                    .ok()?;
                return (bytes.len() as u64 <= MAX_REPLY_BYTES).then_some(bytes);
            }
            Ok(Some(_)) => return None,
            Ok(None) => {
                thread::sleep(POLL_INTERVAL.min(deadline.saturating_duration_since(Instant::now())))
            }
            Err(_) => break,
        }
    }

    let _ = child.kill();
    let _ = child.wait();
    None
}

pub(super) fn apply(frame: &eframe::Frame, alpha: bool, requested: bool) -> bool {
    effective(
        alpha,
        requested,
        frame.window_handle().ok().map(|handle| handle.as_raw()),
    )
}

fn effective(alpha: bool, requested: bool, window: Option<RawWindowHandle>) -> bool {
    alpha && requested && matches!(window, Some(RawWindowHandle::Wayland(_)))
}

#[cfg(test)]
mod tests {
    use std::ptr::NonNull;

    use raw_window_handle::{WaylandWindowHandle, XlibWindowHandle};

    use super::*;

    const ENABLED: &[u8] = br#"{"option":"decoration:blur:enabled","int":1,"set":false}"#;

    #[test]
    fn only_queries_marked_hyprland_wayland_sessions() {
        for marks in [(false, false), (true, false), (false, true)] {
            assert!(!probe(marks.0, marks.1, || panic!("unexpected query")));
        }
        assert!(probe(true, true, || Some(ENABLED.to_vec())));
    }

    #[test]
    fn probe_uses_the_boolean_reply_from_hyprland() {
        let enabled = br#"{"option":"decoration:blur:enabled","bool":true,"set":true}"#;
        let disabled = br#"{"option":"decoration:blur:enabled","bool":false,"set":true}"#;
        assert!(probe(true, true, || Some(enabled.to_vec())));
        assert!(!probe(true, true, || Some(disabled.to_vec())));
    }

    #[test]
    fn probe_fails_closed_on_disabled_blur_or_query_error() {
        let fail_closed: &[&[u8]] = &[
            br#"{"option":"decoration:blur:enabled","int":0,"set":true}"#,
            br#"{"option":"decoration:blur:enabled","int":2}"#,
            br#"{"option":"decoration:blur:enabled","int":"1"}"#,
            br#"{"option":"decoration:blur:enabled","bool":"true"}"#,
            br#"{"option":"decoration:blur:enabled","bool":false,"int":1}"#,
            br#"{"option":"decoration:blur:enabled"}"#,
            br#"{"option":"decoration:other","int":1}"#,
            b"no such option",
        ];

        for output in fail_closed {
            assert!(!probe(true, true, || Some(output.to_vec())), "{output:?}");
        }
        assert!(!probe(true, true, || None));
        assert!(probe(true, true, || Some(ENABLED.to_vec())));
    }

    #[test]
    fn requires_a_native_wayland_window_and_a_requested_supported_effect() {
        let wayland = RawWindowHandle::Wayland(WaylandWindowHandle::new(NonNull::dangling()));
        let x11 = RawWindowHandle::Xlib(XlibWindowHandle::new(1));

        assert!(!effective(true, true, Some(x11)));
        assert!(!effective(true, true, None));
        assert!(!effective(true, false, Some(wayland)));
        assert!(!effective(false, true, Some(wayland)));
        assert!(effective(true, true, Some(wayland)));
    }
}
