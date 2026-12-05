use std::io::{self, Read};

use super::{DOWNLOADS_URL, MAX_RESPONSE_BYTES, RELEASES_URL, check_with};

fn lookup(current: &str, status: u16, json: &str) -> Option<String> {
    check_with(current, |_| Some((status, json.as_bytes())))
}

#[test]
fn release_lookup_and_download_use_the_official_project_urls() {
    assert_eq!(DOWNLOADS_URL, "https://offluisangel.github.io/C60/");
    assert_eq!(
        RELEASES_URL,
        "https://github.com/offluisangel/C60/releases/latest"
    );
    let mut requested = None;
    let _ = check_with("1.0.0", |url| {
        requested = Some(url.to_owned());
        Some((404, Unreadable))
    });
    assert_eq!(
        requested.as_deref(),
        Some("https://api.github.com/repos/offluisangel/C60/releases/latest")
    );
}

#[test]
fn returns_only_the_newer_stable_tag_ignoring_urls_in_the_response() {
    assert_eq!(
        lookup(
            "v1.9.9",
            200,
            r#"{"tag_name":"v1.10.0","prerelease":false,"draft":false,"html_url":"http://example.invalid","assets":[{"browser_download_url":"http://example.invalid"}]}"#,
        ),
        Some("v1.10.0".to_owned())
    );
    assert_eq!(
        lookup("1.10.0-rc.1", 200, r#"{"tag_name":"1.10.0+build.5"}"#),
        Some("1.10.0+build.5".to_owned())
    );
}

#[test]
fn equal_older_and_unstable_releases_are_silent() {
    for json in [
        r#"{"tag_name":"v1.10.0"}"#,
        r#"{"tag_name":"v1.10.0+newbuild"}"#,
        r#"{"tag_name":"v1.9.9"}"#,
        r#"{"tag_name":"2.0.0-rc.1"}"#,
        r#"{"tag_name":"2.0.0","prerelease":true}"#,
        r#"{"tag_name":"2.0.0","draft":true}"#,
    ] {
        assert_eq!(lookup("1.10.0+oldbuild", 200, json), None, "{json}");
    }
}

#[test]
fn malformed_or_unsupported_versions_and_responses_are_silent() {
    for json in [
        "",
        r#"{"tag_name":"2.0.0""#,
        r#"{}"#,
        r#"{"tag_name":2}"#,
        r#"{"tag_name":"release-2.0.0"}"#,
        r#"{"tag_name":"V2.0.0"}"#,
        r#"{"tag_name":" 2.0.0"}"#,
        r#"{"tag_name":"2.0"}"#,
        r#"{"tag_name":"02.0.0"}"#,
        r#"{"tag_name":"2.0.0","prerelease":"false"}"#,
    ] {
        assert_eq!(lookup("1.0.0", 200, json), None, "{json}");
    }
    let result = check_with("not a version", |_| -> Option<(u16, io::Empty)> {
        panic!("no request is needed when the current version cannot be compared")
    });
    assert_eq!(result, None);
}

#[test]
fn no_release_redirect_http_error_and_transport_failure_are_silent() {
    for status in [204, 301, 404, 429, 500] {
        let result = check_with("1.0.0", |_| Some((status, Unreadable)));
        assert_eq!(result, None, "HTTP {status}");
    }
    assert_eq!(check_with("1.0.0", |_| None::<(u16, io::Empty)>), None);
}

#[test]
fn a_read_failure_rejects_even_a_valid_json_prefix() {
    let valid_json = br#"{"tag_name":"2.0.0"}"#;
    assert_eq!(
        check_with("1.0.0", |_| Some((
            200,
            valid_json.as_slice().chain(ReadError)
        ))),
        None
    );
}

#[test]
fn response_limit_accepts_the_boundary_and_never_reads_past_the_sentinel_byte() {
    let mut body = br#"{"tag_name":"2.0.0"}"#.to_vec();
    body.resize(MAX_RESPONSE_BYTES as usize, b' ');
    assert_eq!(
        check_with("1.0.0", |_| Some((200, body.as_slice()))),
        Some("2.0.0".to_owned())
    );
    body.push(b' ');
    assert_eq!(
        check_with("1.0.0", |_| Some((200, body.as_slice().chain(Unreadable)))),
        None
    );
}

struct Unreadable;
impl Read for Unreadable {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        panic!("the body must not be read here")
    }
}

struct ReadError;
impl Read for ReadError {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        Err(io::Error::new(io::ErrorKind::TimedOut, "fixture timeout"))
    }
}
