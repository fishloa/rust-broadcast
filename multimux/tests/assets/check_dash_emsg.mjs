// Plays a DASH presentation in headless Chromium and records the inband
// SCTE-35 event both players report: the time each computes for it, and the
// playback time it fires it at. multimux's dash_av_emsg.rs is the caller
// (test-only).
//
// Usage: node check_dash_emsg.mjs <manifestUrl> <playSecs> <timeoutMs> [shakaScript]
//   shakaScript: a Shaka Player build to use instead of the vendored dash.js
//
// Prints one JSON object: { played, currentTime, events: [{scheme, id,
// presentationTime, firedAt, mode}], errors }.
//   presentationTime: what the player computes for the event, in seconds on
//     the presentation timeline — dash.js's `calculatedPresentationTime`,
//     Shaka's SCTE-35 region `startTime`.
//   firedAt: `video.currentTime` when the player dispatched the event at that
//     time (dash.js's on-start dispatch, Shaka's `scte35enter`); null for
//     dash.js's on-receive inband notification, which carries the computed
//     time only.

import { chromium } from 'playwright';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import path from 'node:path';

const here = path.dirname(fileURLToPath(import.meta.url));
const [, , manifestUrl, playSecs, timeoutMs, shakaPath] = process.argv;
if (!manifestUrl) {
  console.error('usage: node check_dash_emsg.mjs <manifestUrl> <playSecs> <timeoutMs> [shakaScript]');
  process.exit(2);
}
const playFor = Number(playSecs ?? '4');
const deadline = Date.now() + Number(timeoutMs ?? '30000');
const source = readFileSync(shakaPath || path.join(here, 'dash.all.min.js'), 'utf8');

const browser = await chromium.launch({ args: ['--autoplay-policy=no-user-gesture-required'] });
try {
  const context = await browser.newContext();
  const page = await context.newPage();
  await page.setContent('<!doctype html><html><body><video id="v" playsinline></video></body></html>');
  await page.addScriptTag({ content: source });
  await page.evaluate(async ({ url, shakaPlayer }) => {
    const video = document.getElementById('v');
    const probe = { errors: [], events: [] };
    window.probe = probe;
    window.video = video;
    window.playedSecs = () => {
      let sum = 0;
      for (let i = 0; i < video.played.length; i += 1) sum += video.played.end(i) - video.played.start(i);
      return sum;
    };
    video.addEventListener('error', () => probe.errors.push(`video: ${video.error?.message}`));
    if (shakaPlayer) {
      shaka.polyfill.installAll();
      const player = new shaka.Player();
      await player.attach(video);
      player.addEventListener('error', (e) => probe.errors.push(`shaka ${e.detail.code}: ${e.detail.data}`));
      // Shaka only parses emsg boxes of a scheme its DASH parser registered,
      // or every box when asked; the test is about the time it computes.
      player.configure({ mediaSource: { dispatchAllEmsgBoxes: true } });
      // In MSE playback Shaka puts a SCTE-35 emsg into its SCTE-35 timeline
      // and dispatches it as `scte35enter` when playback reaches it; its
      // `emsg` event is the src-equals (native) path.
      const note = (region) => {
        if (!region) return;
        probe.events.push({
          scheme: region.schemeIdUri,
          id: String(region.id),
          presentationTime: region.startTime,
          firedAt: video.currentTime,
          mode: 'enter',
        });
      };
      for (const name of ['scte35added', 'scte35enter', 'scte35exit', 'timelineregionadded', 'timelineregionenter']) {
        player.addEventListener(name, (e) => { if (name === 'scte35enter') note(e.detail?.region); });
      }
      player.addEventListener('emsg', (e) => note(e.detail?.emsg));
      player
        .load(url)
        .then(() => video.play())
        .catch((e) => probe.errors.push(`shaka ${e.code}: ${e.data}`));
    } else {
      const player = dashjs.MediaPlayer().create();
      player.on(dashjs.MediaPlayer.events.ERROR, (e) => probe.errors.push(e?.error?.message ?? JSON.stringify(e)));
      // What the player computes for each inband event: the time it will fire it at.
      player.on('inbandEvents', (e) => {
        for (const event of e?.events ?? []) {
          probe.events.push({
            scheme: event.eventStream?.schemeIdUri ?? '',
            id: String(event.id),
            presentationTime: event.calculatedPresentationTime,
            firedAt: null,
            mode: 'parsed',
          });
        }
      });
      // When it fires the event (on-start dispatch): the playback time it reached.
      player.on('urn:scte:scte35:2013:bin', (e) => {
        probe.events.push({
          scheme: e?.event?.eventStream?.schemeIdUri ?? 'urn:scte:scte35:2013:bin',
          id: String(e?.event?.id),
          presentationTime: e?.event?.calculatedPresentationTime,
          firedAt: video.currentTime,
          mode: 'fired',
        });
      });
      player.initialize(video, url, true);
    }
  }, { url: manifestUrl, shakaPlayer: Boolean(shakaPath) });

  const read = () => page.evaluate(() => ({
    played: window.playedSecs(),
    currentTime: window.video.currentTime,
    events: window.probe.events,
    errors: window.probe.errors,
  }));
  let state = await read();
  while (Date.now() < deadline && state.errors.length === 0 && state.played < playFor) {
    await new Promise((resolve) => setTimeout(resolve, 100));
    state = await read();
  }
  const result = { played: state.played, currentTime: state.currentTime, events: state.events, errors: state.errors };
  process.stdout.write(JSON.stringify(result) + '\n');
} finally {
  await browser.close();
}
