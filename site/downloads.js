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

function downloadLabel(name) {
  if (/\.pkg\.tar\.zst$/i.test(name)) return 'Arch Linux — Download package';
  const format = name.match(/(?:\.tar)?\.[^.]+$/)[0];
  const windows = /\.(exe|msi)$/i.test(name) || /win(?:32|64|dows)/i.test(name);
  const platform = windows ? 'Windows' : /\.tar\./i.test(format) ? 'Other Linux distributions' : 'Linux';
  return `${platform} — Download ${format}`;
}

// Only interpolate a canonical release URL, a plain package name and a hex digest.
function archInstallCommand(file) {
  const name = file.name;
  if (!/^[a-zA-Z0-9][a-zA-Z0-9._+-]*\.pkg\.tar\.zst$/.test(name)) return null;
  const hash = /^sha256:([0-9a-f]{64})$/.exec(file.digest)?.[1];
  const url = file.browser_download_url;
  if (!hash || !url.startsWith(`${REPO}/releases/download/`)) return null;
  const [tag, asset, ...rest] = url.slice(`${REPO}/releases/download/`.length).split('/');
  if (!/^v?\d+\.\d+\.\d+(?:(?:%2B|\+)[\w.-]+)?$/.test(tag) || asset !== encodeURIComponent(name) || rest.length) return null;
  return `pkg="$(mktemp -d)/${name}" && curl -fL -o "$pkg" '${url}' && printf '%s  %s\\n' '${hash}' "$pkg" | sha256sum -c - && sudo pacman -U "$pkg"`;
}

function archAction(command) {
  const button = document.createElement('button');
  button.type = 'button';
  button.textContent = 'Arch Linux — Copy install command';
  const feedback = document.createElement('span');
  feedback.setAttribute('role', 'status');
  const manual = document.createElement('textarea');
  manual.readOnly = true;
  manual.hidden = true;
  manual.value = command;
  manual.setAttribute('aria-label', 'Arch Linux install command');
  button.addEventListener('click', async () => {
    try {
      await navigator.clipboard.writeText(command);
      feedback.textContent = 'Command copied. Paste it into your terminal.';
    } catch {
      manual.hidden = false;
      manual.focus();
      manual.select();
      feedback.textContent = 'Copy the selected command and paste it into your terminal.';
    }
  });
  return [button, feedback, manual];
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
  status.textContent = `Stable release ${result.tag} · Choose your system.`;
  const list = document.getElementById('files');
  for (const file of result.files) {
    const item = document.createElement('li');
    const command = archInstallCommand(file);
    if (command) {
      item.append(...archAction(command));
    } else {
      const link = document.createElement('a');
      link.textContent = downloadLabel(file.name);
      link.href = file.browser_download_url;
      item.append(link);
    }
    list.append(item);
  }
}
if (typeof document !== 'undefined') renderDownloads();
if (typeof module !== 'undefined') module.exports = {releaseFiles, loadRelease, downloadLabel, archInstallCommand};
