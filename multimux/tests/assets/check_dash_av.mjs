// Plays a DASH presentation in headless Chromium and measures what was really
// decoded (multimux/src/seam_tests/dash_av_dashjs.rs is the caller; test-only).
//
// Usage: node check_dash_av.mjs <manifestUrl> <playSecs> <timeoutMs> [audioTrack] [shakaScript] [cpuThrottle]
//   audioTrack:  index of the audio track the player is changed to, or -
//   shakaScript: a Shaka Player build to use instead of the vendored dash.js
//   cpuThrottle: CDP Emulation.setCPUThrottlingRate factor, or 1
//
// Prints one JSON object: { played, waited, tone, currentTime, videoFrames,
// audioBytes, level, pitch, audioTracks, videoTracks, chosenAudio, errors }.
// The two-audio fixture is two tones (440 Hz and 1500 Hz), one for each audio
// track in the order the manifest lists them. When a track is asked for, it is
// chosen in the player, and the sound is measured only once the analyser
// hears that track's tone. Every measurement covers a second of media played
// (not a second of wall clock): `pitch` is the median of the pitch readings of
// the measured second, `level` the loudest RMS of them (silence reads 0), and
// `tone` says whether those readings were all a tone and the median the asked
// track's. `waited` is milliseconds from the choice until that tone was heard
// for the measured second (or until the timeout); `tone` is then false when
// the choice never took effect (`waited` is null when no track was asked
// for). `chosenAudio` is the index of the audio track the player plays at
// the end, -1 when unknown. Exits non-zero only when the harness itself
// cannot run. With DASH_AV_RESULTS naming a file, the result line is appended
// to it too.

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
// One measurement of the sound is over this many seconds of media played.
const MEASURE_SECS = 1;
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
    window.playedStart = null;
    video.addEventListener('timeupdate', () => {
      if (window.playedStart === null && video.currentTime > 0) window.playedStart = video.currentTime;
    });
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
  // One measurement of the sound: every reading of the analyser over
  // MEASURE_SECS of media played, the loudest reading and the median pitch.
  const measure = async (track) => {
    const pitches = [];
    let loudest = { rms: 0, pitch: 0, loudness: -Infinity };
    const start = (await read()).currentTime;
    while (Date.now() < deadline) {
      const audio = await page.evaluate((i) => {
        if (i !== null) window.selectAudio(i);
        return window.readAudio();
      }, track);
      pitches.push(audio.pitch);
      if (audio.loudness > loudest.loudness) loudest = audio;
      const now = (await read()).currentTime;
      if (now - start >= MEASURE_SECS) break;
    }
    const sorted = [...pitches].sort((a, b) => a - b);
    return {
      pitches,
      loudest,
      median: sorted.length === 0 ? 0 : sorted[Math.floor(sorted.length / 2)],
    };
  };
  // Whether a measurement heard the tone of `track`: the median pitch is
  // within TONE_TOLERANCE_HZ of it and most readings were that tone. A brief
  // stall inside the measured second can leave a reading or two silent or
  // stale; readings of another tone are never a majority.
  const heardTone = (measurement, track) => {
    if (track >= TONES.length || measurement.pitches.length === 0) return false;
    const tone = TONES[track];
    const good = measurement.pitches.filter((p) => Math.abs(p - tone) <= TONE_TOLERANCE_HZ).length;
    return Math.abs(measurement.median - tone) <= TONE_TOLERANCE_HZ && good * 2 > measurement.pitches.length;
  };

  // The media played counts from a moment the page itself notes: the browser
  // may have started somewhere else (a live window's join point), and a
  // currentTime read one round trip later would take that elsewhere for
  // media played.
  let from = null;
  let state = await until((s) => {
    if (s.currentTime > 0 && from === null) from = s.currentTime;
    return from !== null && s.currentTime - from >= playFor;
  });
  let waited = null;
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
      heard = await measure(audioTrack);
      state = await read();
      if (state.errors.length > 0 || Date.now() >= deadline) break;
      streak = heardTone(heard, audioTrack) ? streak + 1 : 0;
      if (streak === 2) break;
    }
    waited = Date.now() - chosen;
  } else {
    heard = await measure(null);
    state = await read();
  }
  const played = from === null
    ? 0
    : await page.evaluate(() => window.video.currentTime - (window.playedStart ?? 0));
  const result = {
    played,
    waited,
    tone: audioTrack !== null && heardTone(heard, audioTrack),
    currentTime: state.currentTime,
    videoFrames: state.videoFrames,
    audioBytes: state.audioBytes,
    level: heard.loudest.rms,
    pitch: heard.median,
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
