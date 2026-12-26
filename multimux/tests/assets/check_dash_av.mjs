// Plays a DASH presentation in headless Chromium and measures what was really
// decoded (multimux/src/seam_tests/dash_av_dashjs.rs is the caller; test-only).
//
// Usage: node check_dash_av.mjs <manifestUrl> <playSecs> <timeoutMs> [audioTrack] [shakaScript] [cpuThrottle]
//   audioTrack:  index of the audio track the player is changed to, or -
//   shakaScript: a Shaka Player build to use instead of the vendored dash.js
//   cpuThrottle: CDP Emulation.setCPUThrottlingRate factor, or 1
//
// Prints one JSON object: { played, waited, currentTime, videoFrames,
// audioBytes, level, pitch, audioTracks, videoTracks, chosenAudio, tone,
// errors }. The two-audio fixture is two tones (440 Hz and 1500 Hz), one for
// each audio track in the order the manifest lists them. When a track is asked
// for, it is chosen in the player, and the sound is measured only once the
// analyser has heard that track's tone for a whole second: `waited` is
// milliseconds from the choice until then, or null when no track was asked
// for; `tone` says whether the measurement held the asked tone throughout
// (null when no track was asked for). `chosenAudio` is the index of the audio
// track the player plays at the end, -1 when unknown. `level` is the loudest
// RMS the analyser saw on the element's decoded audio and `pitch` the loudest
// frequency (Hz) of the reading `level` was taken from, so silence reads 0.
// Exits non-zero only when the harness itself cannot run. With DASH_AV_RESULTS
// naming a file, the result line is appended to it too.

import { chromium } from 'playwright';
import { appendFileSync, readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import path from 'node:path';

const here = path.dirname(fileURLToPath(import.meta.url));
const [, , manifestUrl, playSecs, timeoutMs, audioTrackArg, shakaPath, cpuThrottleArg] = process.argv;
if (!manifestUrl) {
  console.error('usage: node check_dash_av.mjs <manifestUrl> <playSecs> <timeoutMs> [audioTrack|-] [shakaScript] [cpuThrottle]');
  process.exit(2);
}
const playFor = Number(playSecs ?? '2');
const deadline = Date.now() + Number(timeoutMs ?? '20000');
const source = readFileSync(shakaPath || path.join(here, 'dash.all.min.js'), 'utf8');
const audioTrack = audioTrackArg === undefined || audioTrackArg === '-' ? null : Number(audioTrackArg);
const cpuThrottle = Number(cpuThrottleArg ?? '1');
// The analyser's window: 4096 samples at 48 kHz puts the FFT bins 11.7 Hz
// apart, so the 440 Hz tone reads as 445 Hz and the 1500 Hz tone as itself.
const FFT_SIZE = 4096;
const SAMPLE_MS = 50;
const MEASURE_MS = 1000;
// The two tones of the two-audio fixture, one per audio track in the order
// the manifest lists them; a bin within TONE_TOLERANCE_HZ is that tone.
const TONES = [440, 1500];
const TONE_TOLERANCE_HZ = 25;

const browser = await chromium.launch({ args: ['--autoplay-policy=no-user-gesture-required'] });
try {
  const context = await browser.newContext();
  const page = await context.newPage();
  if (cpuThrottle > 1) {
    const cdp = await context.newCDPSession(page);
    await cdp.send('Emulation.setCPUThrottlingRate', { rate: cpuThrottle });
  }
  await page.setContent('<!doctype html><html><body><video id="v" playsinline></video></body></html>');
  await page.addScriptTag({ content: source });
  await page.evaluate(async ({ url, shakaPlayer, fftSize }) => {
    const video = document.getElementById('v');
    const context = new AudioContext();
    const analyser = context.createAnalyser();
    analyser.fftSize = fftSize;
    context.createMediaElementSource(video).connect(analyser);
    analyser.connect(context.destination);
    const samples = new Float32Array(analyser.fftSize);
    const bins = new Float32Array(analyser.frequencyBinCount);
    const probe = { errors: [] };
    window.probe = probe;
    window.video = video;
    video.addEventListener('error', () => probe.errors.push(`video: ${video.error?.message}`));
    // One reading of the decoded audio over one analysis window.
    window.readAudio = () => {
      analyser.getFloatTimeDomainData(samples);
      const rms = Math.sqrt(samples.reduce((sum, s) => sum + s * s, 0) / samples.length);
      if (rms <= 0) return { rms: 0, pitch: 0, loudness: -Infinity };
      analyser.getFloatFrequencyData(bins);
      let best = 0;
      for (let i = 1; i < bins.length; i += 1) if (bins[i] > bins[best]) best = i;
      return { rms, pitch: (best * context.sampleRate) / analyser.fftSize, loudness: bins[best] };
    };
    if (shakaPlayer) {
      shaka.polyfill.installAll();
      const player = new shaka.Player();
      await player.attach(video);
      player.addEventListener('error', (e) => probe.errors.push(`shaka ${e.detail.code}: ${e.detail.data}`));
      window.tracks = () => ({ audio: player.getAudioTracks().length, video: player.getVideoTracks().length });
      window.chosenAudio = () => player.getAudioTracks().findIndex((track) => track.active);
      window.selectAudio = (i) => {
        const tracks = player.getAudioTracks();
        if (tracks[i]) player.selectAudioTrack(tracks[i]);
      };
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
      window.chosenAudio = () => {
        try {
          return tracksOf('audio').indexOf(player.getCurrentTrackFor('audio'));
        } catch {
          return -1;
        }
      };
      window.selectAudio = (i) => {
        const tracks = tracksOf('audio');
        if (tracks[i]) player.setCurrentTrack(tracks[i]);
      };
      player.initialize(video, url, true);
    }
  }, { url: manifestUrl, shakaPlayer: Boolean(shakaPath), fftSize: FFT_SIZE });

  const read = () => page.evaluate(() => ({
    currentTime: window.video.currentTime,
    videoFrames: window.video.getVideoPlaybackQuality().totalVideoFrames,
    audioBytes: window.video.webkitAudioDecodedByteCount,
    audioTracks: window.tracks().audio,
    videoTracks: window.tracks().video,
    chosenAudio: window.chosenAudio(),
    errors: window.probe.errors,
  }));
  const until = async (enough) => {
    let state = await read();
    while (Date.now() < deadline && state.errors.length === 0 && !enough(state)) {
      await new Promise((resolve) => setTimeout(resolve, SAMPLE_MS));
      state = await read();
    }
    return state;
  };
  // One measurement of the sound over MEASURE_MS: the pitch of each reading
  // and the loudest reading.
  const measure = async () => {
    const pitches = [];
    let loudest = { rms: 0, pitch: 0, loudness: -Infinity };
    for (const end = Date.now() + MEASURE_MS; Date.now() < end;) {
      const audio = await page.evaluate(() => window.readAudio());
      pitches.push(audio.pitch);
      if (audio.loudness > loudest.loudness) loudest = audio;
      await new Promise((resolve) => setTimeout(resolve, SAMPLE_MS));
    }
    return { pitches, loudest };
  };
  // Whether a measurement heard the tone of `track` in every reading.
  const hearsTone = (pitches, track) =>
    track < TONES.length &&
    pitches.length > 0 &&
    pitches.every((p) => Math.abs(p - TONES[track]) <= TONE_TOLERANCE_HZ);

  let from = null;
  let state = await until((s) => {
    if (s.currentTime > 0 && from === null) from = s.currentTime;
    return from !== null && s.currentTime - from >= playFor;
  });
  let waited = null;
  let tone = null;
  let heard = null;
  if (audioTrack !== null && state.errors.length === 0) {
    const chosen = Date.now();
    await page.evaluate((i) => window.selectAudio(i), audioTrack);
    // A measurement that starts before the player has made the switch holds
    // the old tone for part of the second: the choice took effect when two
    // measurements in a row held the asked tone, the second one being the
    // sound measured from then on.
    let streak = 0;
    for (;;) {
      heard = await measure();
      state = await read();
      if (state.errors.length > 0 || Date.now() >= deadline) break;
      streak = hearsTone(heard.pitches, audioTrack) ? streak + 1 : 0;
      if (streak === 2) break;
    }
    waited = Date.now() - chosen;
    tone = streak >= 2;
  } else {
    heard = await measure();
    state = await read();
  }
  const played = from === null ? 0 : state.currentTime - from;
  const result = {
    played,
    waited,
    tone,
    currentTime: state.currentTime,
    videoFrames: state.videoFrames,
    audioBytes: state.audioBytes,
    level: heard.loudest.rms,
    pitch: heard.loudest.pitch,
    audioTracks: state.audioTracks,
    videoTracks: state.videoTracks,
    chosenAudio: state.chosenAudio,
    errors: state.errors,
  };
  const line = JSON.stringify(result) + '\n';
  if (process.env.DASH_AV_RESULTS) appendFileSync(process.env.DASH_AV_RESULTS, line);
  process.stdout.write(line);
} finally {
  await browser.close();
}
