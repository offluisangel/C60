'use strict';

const REPO = 'https://github.com/offluisangel/C60';
const API = 'https://api.github.com/repos/offluisangel/C60/releases/latest';

function releaseFiles(release) {
  const tag = release?.tag_name;
  if (release?.draft || release?.prerelease || !/^v?\d+\.\d+\.\d+(?:\+[\w.-]+)?$/.test(tag) || !Array.isArray(release.assets)) return [];
  return release.assets.filter(file => {
    if (!file || file.state !== 'uploaded' || typeof file.name !== 'string') return false;
    const name = file.name;
    const supported = /\.(?:appimage|deb|rpm|pkg\.tar\.zst|exe|msi)$/i.test(name) ||
      (/(?:win(?:32|64|dows)|linux)/i.test(name) && /\.(?:zip|tar\.(?:gz|xz|zst))$/i.test(name));
    if (!supported || /[\\/%?#\x00-\x1f]/.test(name)) return false;
    const expected = `${REPO}/releases/download/${encodeURIComponent(tag)}/${encodeURIComponent(name)}`;
    try { return new URL(file.browser_download_url).href === expected; } catch { return false; }
  });
}

async function loadRelease(request) {
  try {
    const response = await request(API);
    if (response.status === 404) return {state: 'pending'};
    if (!response.ok) return {state: 'unavailable'};
    const release = await response.json();
    const files = releaseFiles(release);
    return files.length ? {state: 'ready', tag: release.tag_name, files} : {state: 'no-files'};
  } catch { return {state: 'unavailable'}; }
}

async function renderDownloads() {
  const status = document.getElementById('status');
  const result = await loadRelease(url => fetch(url, {signal: AbortSignal.timeout(6500)}));
  const messages = {
    pending: 'The first stable release has not been published yet.',
    'no-files': 'No desktop downloads are attached to the latest release yet.',
    unavailable: 'Could not check for downloads. Reload this page to try again.'
  };
  if (result.state !== 'ready') { status.textContent = messages[result.state]; return; }
  status.textContent = `Stable release ${result.tag} · Choose the file for your system.`;
  const list = document.getElementById('files');
  for (const file of result.files) {
    const link = document.createElement('a');
    link.textContent = `Download ${file.name}`;
    link.href = file.browser_download_url;
    const item = document.createElement('li'); item.append(link); list.append(item);
  }
}
if (typeof document !== 'undefined') renderDownloads();
if (typeof module !== 'undefined') module.exports = {releaseFiles, loadRelease};
