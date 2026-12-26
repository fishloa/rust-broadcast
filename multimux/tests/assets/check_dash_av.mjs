// Plays a DASH presentation in headless Chromium and measures what was really
// decoded (multimux/src/seam_tests/dash_av_dashjs.rs is the caller; test-only).
//
// Usage: node check_dash_av.mjs <manifestUrl> <playSecs> <timeoutMs> [audioTrack] [shakaScript]
//   audioTrack:  index of the audio track to change to once playback runs, or -
//   shakaScript: a Shaka Player build to use instead of the vendored dash.js
// Prints one JSON object: { played, currentTime, videoFrames, audioBytes,
// level, pitch, audioTracks, videoTracks, errors }. `level` is the loudest RMS
// the analyser saw on the element's decoded audio, so silence reads 0; `pitch`
// is the loudest frequency (Hz) in the last such reading. Exits non-zero only
// when the harness itself cannot run.

import { chromium } from 'playwright';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import path from 'node:path';

const here = path.dirname(fileURLToPath(import.meta.url));
const [, , manifestUrl, playSecs, timeoutMs, audioTrackArg, shakaPath] = process.argv;
if (!manifestUrl) {
  console.error('usage: node check_dash_av.mjs <manifestUrl> <playSecs> <timeoutMs> [audioTrack|-] [shakaScript]');
  process.exit(2);
}
const playFor = Number(playSecs ?? '2');
const deadline = Date.now() + Number(timeoutMs ?? '20000');
const source = readFileSync(shakaPath || path.join(here, 'dash.all.min.js'), 'utf8');
const audioTrack = audioTrackArg === undefined || audioTrackArg === '-' ? null : Number(audioTrackArg);

const browser = await chromium.launch({ args: ['--autoplay-policy=no-user-gesture-required'] });
try {
  const page = await browser.newPage();
  await page.setContent('<!doctype html><html><body><video id="v" playsinline></video></body></html>');
  await page.addScriptTag({ content: source });
  await page.evaluate(async ({ url, shakaPlayer }) => {
    const video = document.getElementById('v');
    const context = new AudioContext();
    const analyser = context.createAnalyser();
    context.createMediaElementSource(video).connect(analyser);
    analyser.connect(context.destination);
    const samples = new Float32Array(analyser.fftSize);
    const bins = new Float32Array(analyser.frequencyBinCount);
    const probe = { errors: [], level: 0, pitch: 0 };
    window.probe = probe;
    window.video = video;
    video.addEventListener('error', () => probe.errors.push(`video: ${video.error?.message}`));
    setInterval(() => {
      analyser.getFloatTimeDomainData(samples);
      const rms = Math.sqrt(samples.reduce((sum, s) => sum + s * s, 0) / samples.length);
      probe.level = Math.max(probe.level, rms);
      if (rms > 0) {
        analyser.getFloatFrequencyData(bins);
        const loudest = bins.reduce((best, db, i) => (db > bins[best] ? i : best), 0);
        probe.pitch = (loudest * context.sampleRate) / analyser.fftSize;
      }
    }, 50);
    if (shakaPlayer) {
      shaka.polyfill.installAll();
      const player = new shaka.Player();
      await player.attach(video);
      player.addEventListener('error', (e) => probe.errors.push(`shaka ${e.detail.code}: ${e.detail.data}`));
      window.tracks = () => ({ audio: player.getAudioTracks().length, video: player.getVideoTracks().length });
      window.selectAudio = (i) => player.selectAudioTrack(player.getAudioTracks()[i]);
      player
        .load(url)
        .then(() => video.play())
        .catch((e) => probe.errors.push(`shaka ${e.code}: ${e.data}`));
    } else {
      const player = dashjs.MediaPlayer().create();
      player.on(dashjs.MediaPlayer.events.ERROR, (e) => probe.errors.push(e?.error?.message ?? JSON.stringify(e)));
      const tracksOf = (type) => {
        try {
          return player.getTracksFor(type);
        } catch {
          return [];
        }
      };
      window.tracks = () => ({ audio: tracksOf('audio').length, video: tracksOf('video').length });
      window.selectAudio = (i) => player.setCurrentTrack(tracksOf('audio')[i]);
      player.initialize(video, url, true);
    }
  }, { url: manifestUrl, shakaPlayer: Boolean(shakaPath) });

  const read = () => page.evaluate(() => ({
    currentTime: window.video.currentTime,
    videoFrames: window.video.getVideoPlaybackQuality().totalVideoFrames,
    audioBytes: window.video.webkitAudioDecodedByteCount,
    level: window.probe.level,
    pitch: window.probe.pitch,
    audioTracks: window.tracks().audio,
    videoTracks: window.tracks().video,
    errors: window.probe.errors,
  }));
  const until = async (enough) => {
    let state = await read();
    while (Date.now() < deadline && state.errors.length === 0 && !enough(state)) {
      await new Promise((resolve) => setTimeout(resolve, 100));
      state = await read();
    }
    return state;
  };

  let from = null;
  let state = await until((s) => {
    if (s.currentTime > 0 && from === null) from = s.currentTime;
    return from !== null && s.currentTime - from >= playFor;
  });
  if (audioTrack !== null && state.errors.length === 0) {
    const at = state.currentTime;
    await page.evaluate((i) => window.selectAudio(i), audioTrack);
    state = await until((s) => s.currentTime - at >= 2 * playFor);
  }
  console.log(JSON.stringify({ ...state, played: from === null ? 0 : state.currentTime - from }));
} finally {
  await browser.close();
}
