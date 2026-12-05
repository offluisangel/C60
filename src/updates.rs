use std::{io::Read, time::Duration};

use semver::Version;
use serde::Deserialize;

const LATEST_RELEASE_API: &str =
    "https://api.github.com/repos/offluisangel/C60/releases/latest";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_RESPONSE_BYTES: u64 = 256 * 1024;

/// Official latest release on GitHub.
pub const RELEASES_URL: &str = "https://github.com/offluisangel/C60/releases/latest";

/// Official C60 downloads page, opened only at the user's request.
pub const DOWNLOADS_URL: &str = "https://offluisangel.github.io/C60/";

/// Checks synchronously for a newer stable release. Call this from a UI worker.
///
/// Returns the release tag as published, or `None` if no newer stable release can be found.
pub fn check_for_newer_release(current: &str) -> Option<String> {
    check_with(current, |url| {
        let config = ureq::Agent::config_builder()
            .https_only(true)
            .max_redirects(0)
            .proxy(None)
            .timeout_global(Some(REQUEST_TIMEOUT))
            .max_response_header_size(16 * 1024)
            .http_status_as_error(false);
        #[cfg(target_os = "windows")]
        let config = config.tls_config(
            ureq::tls::TlsConfig::builder()
                .provider(ureq::tls::TlsProvider::NativeTls)
                .build(),
        );
        let agent: ureq::Agent = config.build().into();
        let response = agent
            .get(url)
            .header("User-Agent", "C60")
            .header("Accept", "application/vnd.github+json")
            .call()
            .ok()?;
        Some((
            response.status().as_u16(),
            response.into_body().into_reader(),
        ))
    })
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
}

fn parse_version(tag: &str) -> Option<Version> {
    Version::parse(tag.strip_prefix('v').unwrap_or(tag)).ok()
}

fn check_with<R: Read>(
    current: &str,
    get: impl FnOnce(&str) -> Option<(u16, R)>,
) -> Option<String> {
    let current = parse_version(current)?;
    let (status, body) = get(LATEST_RELEASE_API)?;
    if status != 200 {
        return None;
    }

    let mut bytes = Vec::new();
    body.take(MAX_RESPONSE_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_RESPONSE_BYTES {
        return None;
    }

    let release: Release = serde_json::from_slice(&bytes).ok()?;
    let version = parse_version(&release.tag_name)?;
    if release.draft || release.prerelease || !version.pre.is_empty() {
        return None;
    }
    version
        .cmp_precedence(&current)
        .is_gt()
        .then_some(release.tag_name)
}

#[cfg(test)]
mod tests;
