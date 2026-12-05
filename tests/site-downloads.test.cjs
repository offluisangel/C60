const test = require('node:test');
const assert = require('node:assert/strict');
const { releaseFiles, loadRelease } = require('../site/downloads.js');
const tag = 'v1.2.0';
const base = `https://github.com/offluisangel/C60/releases/download/${tag}/`;
const asset = (name, url = base + name) => ({name, browser_download_url: url, state: 'uploaded'});
test('offers uploaded desktop downloads for this exact stable release only', () => {
  const file = asset('c60-linux-x86_64.AppImage');
  const release = {tag_name: tag, assets: [file, asset('SHA256SUMS'), asset('c60.exe','https://example.org/c60.exe'), asset('c60.exe', base+'../c60.exe'), asset('c60.exe',base.replace(tag,'v1.1.0')+'c60.exe'), {...asset('c60.exe'),state:'new'}]};
  assert.deepEqual(releaseFiles(release), [file]);
  for (const invalid of [{draft:true},{prerelease:true},{tag_name:'v1.2.0-rc.1'}]) assert.deepEqual(releaseFiles({...release,...invalid}), []);
});
test('distinguishes missing release, unreleased builds, usable files and lookup failure', async () => {
  const request = (status, assets=[]) => async url => {
    assert.equal(url,'https://api.github.com/repos/offluisangel/C60/releases/latest');
    return {status,ok:status===200,json:async()=>({tag_name:tag, assets})};
  };
  assert.equal((await loadRelease(request(404))).state,'pending');
  assert.equal((await loadRelease(request(200))).state,'no-files');
  assert.equal((await loadRelease(request(403))).state,'unavailable');
  assert.equal((await loadRelease(async()=>{throw Error('offline')})).state,'unavailable');
  assert.equal((await loadRelease(request(200,[asset('c60-windows-x64.zip')]))).state,'ready');
});

const { downloadLabel, archInstallCommand } = require('../site/downloads.js');
test('labels downloads by platform and format', () => {
  assert.equal(downloadLabel('c60.exe'), 'Windows — Download .exe');
  assert.equal(downloadLabel('c60-0.1.0-linux-x86_64.tar.gz'), 'Other Linux distributions — Download .tar.gz');
  assert.equal(downloadLabel('c60.pkg.tar.zst'), 'Arch Linux — Download package');
  assert.equal(downloadLabel('c60-windows-x64.zip'), 'Windows — Download .zip');
});
test('offers an Arch install command only with a safe filename and release checksum', () => {
  const file = {...asset('c60-0.1.0-1-x86_64.pkg.tar.zst'), digest:'sha256:'+'a'.repeat(64)};
  const command = archInstallCommand(file);
  assert.ok(command.includes(file.browser_download_url));
  assert.ok(command.includes('a'.repeat(64)));
  assert.match(command,/sha256sum -c - && sudo pacman -U/);
  for (const bad of [{digest:null},{digest:'sha256:bogus'},{name:"x'bad.pkg.tar.zst"},{name:'c60.exe'}]) {
    assert.equal(archInstallCommand({...file,...bad}), null);
  }
});
