const test = require('node:test');
const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { join } = require('node:path');

const site = join(__dirname, '../site');
const html = readFileSync(join(site, 'index.html'), 'utf8');

test('shows a playable, opt-in demo instead of the hero animation', () => {
  const hero = html.match(/<section class="hero"[^>]*>([\s\S]*?)<\/section>/)?.[1];
  assert.ok(hero);
  const video = hero.match(/<figure>[\s\S]*?<video\b([^>]*)>([\s\S]*?)<\/video>[\s\S]*?<\/figure>/);
  assert.ok(video, 'the video belongs in the hero figure');
  assert.doesNotMatch(hero, /class="record"/);
  assert.match(video[1], /\bcontrols\b/);
  assert.match(video[1], /\bplaysinline\b/);
  assert.match(video[1], /\bpreload="none"/);
  assert.doesNotMatch(video[1], /\bautoplay\b/);
  assert.match(video[2], /<source src="demo\.mp4" type="video\/mp4">/);
});

test('loads a small WebP poster for the hero video', () => {
  assert.match(html, /<video\b[^>]*\bposter="img\/demo\.webp"/);
  const poster = readFileSync(join(site, 'img/demo.webp'));
  assert.equal(poster.toString('ascii', 8, 12), 'WEBP');
  assert.ok(poster.length < 128 * 1024, 'poster stays under 128 KiB');
});
