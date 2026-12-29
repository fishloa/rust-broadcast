// Headless-Chrome WHIP-publish + WHEP-playback harness for the #4955 area-3
// measurement: plays WHEP while a flood runs against the same origin.
//
// Same two `RTCPeerConnection`s as `whep_playback.mjs` (one publishing a
// fake-video-device H.264 capture over WHIP, one viewing it over WHEP),
// but the viewer is sampled once a second: `framesDecoded`, `framesReceived`,
// `framesDropped`, `packetsLost`, `videoCurrentTime` and a `freeze` flag when
// the decoded frame count did not move in that second.
//
// Usage: node whep_playback_flood.mjs <whipUrl> <whepUrl> <connectTimeoutMs> <holdMs> <firstFrameTimeoutMs>
// Prints one JSON object to stdout:
//   { ok, error, publishConnectionState, viewerConnectionState,
//     samples: [ { at, t, framesDecoded, framesReceived, framesDropped,
//                  packetsLost, videoCurrentTime } ],
//     framesDecoded, framesReceived, framesDropped, packetsLost,
//     bytesSent, bytesReceived, videoCurrentTime, freezes }
// Every stage announces itself on stderr as `STAGE {"stage":"...","at":<epoch ms>}` so the
// caller can see the timeline of a run while it is still going: `browser-launched`,
// `page-open`, `whip-post-sent`, `whip-post-answered`, `publisher-connected`,
// `whep-post-sent`, `whep-post-answered`, `viewer-connected`, `first-frame-decoded`,
// `loop-ended`, `evaluate-returned`, `browser-closed`.

import { chromium } from 'playwright';
import http from 'node:http';

const stage = (name, extra) =>
  console.error(`STAGE ${JSON.stringify({ stage: name, at: Date.now(), ...extra })}`);

const [, , whipUrl, whepUrl, connectTimeoutMsArg, holdMsArg, firstFrameTimeoutMsArg] =
  process.argv;
const connectTimeoutMs = parseInt(connectTimeoutMsArg, 10);
const holdMs = parseInt(holdMsArg, 10);
const firstFrameTimeoutMs = parseInt(firstFrameTimeoutMsArg, 10);

const blankPageServer = http.createServer((_req, res) => {
  res.writeHead(200, { 'Content-Type': 'text/html' });
  res.end('<!doctype html><title>whep flood harness</title><video id="v" autoplay playsinline muted></video>');
});
await new Promise((resolve) => blankPageServer.listen(0, '127.0.0.1', resolve));
const blankPageUrl = `http://127.0.0.1:${blankPageServer.address().port}/`;

const browser = await chromium.launch({
  headless: true,
  args: [
    '--use-fake-ui-for-media-stream',
    '--use-fake-device-for-media-stream',
    '--disable-webrtc-hw-encoding',
    '--no-sandbox',
  ],
});
stage('browser-launched');

let result;
try {
  const page = await browser.newPage();
  page.on('console', (msg) => {
    const text = msg.text();
    if (text.startsWith('STAGE ')) console.error(text);
    else console.error('[page]', text);
  });
  page.on('pageerror', (err) => console.error('[pageerror]', err));
  await page.goto(blankPageUrl);
  stage('page-open');

  result = await page.evaluate(
    async ({ whipUrl, whepUrl, connectTimeoutMs, holdMs, firstFrameTimeoutMs }) => {
      const stage = (name, extra) =>
        console.error(`STAGE ${JSON.stringify({ stage: name, at: Date.now(), ...extra })}`);
      // Every wait on the page is bounded: a stage that never comes is
      // reported as a failure instead of hanging the run.
      const within = (promise, ms, what) =>
        Promise.race([
          promise,
          new Promise((_, reject) =>
            setTimeout(() => reject(new Error(`${what} did not settle within ${ms} ms`)), ms),
          ),
        ]);
      const fetchWithin = async (url, options, ms) => {
        const controller = new AbortController();
        const timer = setTimeout(() => controller.abort(), ms);
        try {
          return await fetch(url, { ...options, signal: controller.signal });
        } finally {
          clearTimeout(timer);
        }
      };
      const waitForIceGatheringComplete = (pc) =>
        within(
          new Promise((resolve) => {
            if (pc.iceGatheringState === 'complete') {
              resolve();
              return;
            }
            const onChange = () => {
              if (pc.iceGatheringState === 'complete') {
                pc.removeEventListener('icegatheringstatechange', onChange);
                resolve();
              }
            };
            pc.addEventListener('icegatheringstatechange', onChange);
          }),
          connectTimeoutMs,
          'ICE gathering',
        );

      const waitForConnected = async (pc, timeoutMs) => {
        const deadline = Date.now() + timeoutMs;
        let state = pc.connectionState;
        while (Date.now() < deadline) {
          state = pc.connectionState;
          if (state === 'connected' || state === 'failed' || state === 'closed') break;
          await new Promise((r) => setTimeout(r, 100));
        }
        return state;
      };

      try {
        const stream = await navigator.mediaDevices.getUserMedia({ video: true });
        const track = stream.getVideoTracks()[0];
        const publishPc = new RTCPeerConnection({ iceServers: [] });
        const senderTransceiver = publishPc.addTransceiver(track, { direction: 'sendonly' });
        const senderCaps = RTCRtpSender.getCapabilities('video');
        const senderH264 = (senderCaps?.codecs ?? []).filter((c) => /H264/i.test(c.mimeType));
        if (senderH264.length === 0) {
          return { ok: false, error: 'browser reports no H264 encode capability' };
        }
        senderTransceiver.setCodecPreferences(senderH264);

        const publishOffer = await publishPc.createOffer();
        await publishPc.setLocalDescription(publishOffer);
        await waitForIceGatheringComplete(publishPc);

        stage('whip-post-sent');
        const publishResp = await fetchWithin(
          whipUrl,
          {
            method: 'POST',
            headers: { 'Content-Type': 'application/sdp' },
            body: publishPc.localDescription.sdp,
          },
          connectTimeoutMs,
        );
        stage('whip-post-answered', { status: publishResp.status });
        if (!publishResp.ok) {
          return { ok: false, error: `WHIP POST failed: ${publishResp.status} ${await publishResp.text()}` };
        }
        const publishAnswerSdp = await publishResp.text();
        await publishPc.setRemoteDescription({ type: 'answer', sdp: publishAnswerSdp });

        const publishConnectionState = await waitForConnected(publishPc, connectTimeoutMs);
        stage('publisher-connected', { state: publishConnectionState });
        if (publishConnectionState !== 'connected') {
          return { ok: false, publishConnectionState, error: 'publisher never reached connectionState=connected' };
        }

        // Report what the publisher's own encoder does while we wait for the
        // viewer's first frame, so a long wait says which side it is.
        let publisherReported = { frame: false, key: false };
        const pollPublisher = async () => {
          for (;;) {
            await new Promise((r) => setTimeout(r, 500));
            let encoded = 0;
            let keys = 0;
            try {
              const stats = await publishPc.getStats();
              stats.forEach((report) => {
                if (report.type === 'outbound-rtp' && report.kind === 'video') {
                  encoded = report.framesEncoded ?? 0;
                  keys = report.keyFramesEncoded ?? 0;
                }
              });
            } catch (e) {
              return;
            }
            if (!publisherReported.frame && encoded > 0) {
              publisherReported.frame = true;
              stage('publisher-first-frame-encoded', { framesEncoded: encoded, keyFramesEncoded: keys });
            }
            if (!publisherReported.key && keys > 0) {
              publisherReported.key = true;
              stage('publisher-first-keyframe-encoded', { framesEncoded: encoded, keyFramesEncoded: keys });
            }
          }
        };
        pollPublisher();

        await new Promise((r) => setTimeout(r, 1000));

        const viewerPc = new RTCPeerConnection({ iceServers: [] });
        viewerPc.addTransceiver('video', { direction: 'recvonly' });

        const videoEl = document.getElementById('v');
        const trackPromise = new Promise((resolve) => {
          viewerPc.addEventListener('track', (ev) => resolve(ev.track), { once: true });
        });

        const viewerOffer = await viewerPc.createOffer();
        await viewerPc.setLocalDescription(viewerOffer);
        await waitForIceGatheringComplete(viewerPc);

        stage('whep-post-sent');
        const viewerResp = await fetchWithin(
          whepUrl,
          {
            method: 'POST',
            headers: { 'Content-Type': 'application/sdp' },
            body: viewerPc.localDescription.sdp,
          },
          connectTimeoutMs,
        );
        stage('whep-post-answered', { status: viewerResp.status });
        if (!viewerResp.ok) {
          return {
            ok: false,
            publishConnectionState,
            error: `WHEP POST failed: ${viewerResp.status} ${await viewerResp.text()}`,
          };
        }
        const viewerAnswerSdp = await viewerResp.text();
        await viewerPc.setRemoteDescription({ type: 'answer', sdp: viewerAnswerSdp });

        const viewerConnectionState = await waitForConnected(viewerPc, connectTimeoutMs);
        stage('viewer-connected', { state: viewerConnectionState });
        if (viewerConnectionState !== 'connected') {
          return {
            ok: false,
            publishConnectionState,
            viewerConnectionState,
            error: 'viewer never reached connectionState=connected',
          };
        }

        // The viewer's own inbound stream: when the first RTP packet and the
        // first frame arrive, before any play() wait has ended.
        let viewerReported = { packet: false, frame: false };
        let waitingForPlay = true;
        let viewerProbes = 0;
        const pollViewer = async () => {
          for (;;) {
            await new Promise((r) => setTimeout(r, 500));
            let packets = 0;
            let received = 0;
            let decoded = 0;
            let dropped = 0;
            let audioLike = 0;
            try {
              const stats = await viewerPc.getStats();
              stats.forEach((report) => {
                if (report.type === 'inbound-rtp' && report.kind === 'video') {
                  packets = report.packetsReceived ?? 0;
                  received = report.framesReceived ?? 0;
                  decoded = report.framesDecoded ?? 0;
                  dropped = report.framesDropped ?? 0;
                }
                if (report.type === 'media-source' && report.kind === 'video') audioLike += 1;
              });
            } catch (e) {
              return;
            }
            viewerProbes += 1;
            if (waitingForPlay && viewerProbes % 4 === 0) {
              stage('viewer-progress', { packetsReceived: packets, framesReceived: received, framesDecoded: decoded, framesDropped: dropped, mediaSource: audioLike });
            }
            if (!viewerReported.packet && packets > 0) {
              viewerReported.packet = true;
              stage('viewer-first-packet', { packetsReceived: packets });
            }
            if (!viewerReported.frame && received > 0) {
              viewerReported.frame = true;
              stage('viewer-first-frame-received', { framesReceived: received, framesDecoded: decoded });
            }
          }
        };
        pollViewer();

        const remoteTrack = await within(trackPromise, connectTimeoutMs, 'the viewer track event');
        stage('viewer-track');
        videoEl.srcObject = new MediaStream([remoteTrack]);
        // `play()` resolves once the element has a decodable frame, which can
        // be long after the viewer connects: it is bounded and never awaited
        // by the sampling loop, so a stream that sends no keyframe is seen as
        // `play-timeout` and a run still ends with a result.
        within(videoEl.play(), connectTimeoutMs, 'videoEl.play()')
          .then(() => {
            waitingForPlay = false;
            stage('video-playing');
          })
          .catch((e) => stage('play-timeout', { error: String(e && e.message) }));

        const start = Date.now();
        stage('loop-start');
        // The hold starts at the first decoded frame: `holdDeadline` is set
        // the moment `framesDecoded` first moves. If no frame ever decodes,
        // the loop ends after `firstFrameTimeoutMs` and the result says so.
        let holdDeadline = null;
        const samples = [];
        let slowestStats = 0;
        let statsCalls = 0;
        let lastFrames = 0;
        let freezes = 0;
        let bytesSent = 0;
        let bytesReceived = 0;
        let framesDecoded = 0;
        let framesReceived = 0;
        let framesDropped = 0;
        let packetsLost = 0;
        let lastSample = 0;
        let firstFrameAt = null;
        // A `getStats()` promise can stay pending when its connection is
        // closed under it, so each read is bounded: a stalled read must not
        // hold the whole measurement.
        const statsWithin = (pc, ms) =>
          Promise.race([
            pc.getStats(),
            new Promise((resolve) => setTimeout(() => resolve(new Map()), ms)),
          ]);
        let noFrame = false;
        for (;;) {
          const now0 = Date.now();
          if (holdDeadline !== null && now0 >= holdDeadline) break;
          if (holdDeadline === null && now0 - start >= firstFrameTimeoutMs) {
            noFrame = true;
            break;
          }
          let keyFrames = 0;
          const senderStats = await statsWithin(publishPc, 1000);
          senderStats.forEach((report) => {
            if (report.type === 'outbound-rtp' && report.kind === 'video') {
              bytesSent = report.bytesSent ?? bytesSent;
              keyFrames = report.keyFramesEncoded ?? 0;
            }
          });
          const statsStart = Date.now();
          const receiverStats = await statsWithin(viewerPc, 1000);
          slowestStats = Math.max(slowestStats, Date.now() - statsStart);
          statsCalls += 1;
          receiverStats.forEach((report) => {
            if (report.type === 'inbound-rtp' && report.kind === 'video') {
              bytesReceived = report.bytesReceived ?? bytesReceived;
              framesDecoded = report.framesDecoded ?? framesDecoded;
              framesReceived = report.framesReceived ?? framesReceived;
              framesDropped = report.framesDropped ?? framesDropped;
              packetsLost = report.packetsLost ?? packetsLost;
            }
          });
          if (firstFrameAt === null && framesDecoded > 0) {
            firstFrameAt = Date.now();
            holdDeadline = firstFrameAt + holdMs;
            stage('first-frame-decoded', { framesDecoded });
          }
          const now = Date.now() - start;
          if (samples.length === 0 || now - lastSample >= 500) {
            const moved = framesDecoded - lastFrames;
            // A freeze is a stalled decoder once decoding has started: the wait
            // for the first decoded frame before that is not a freeze.
            if (firstFrameAt !== null && lastSample > 0 && moved === 0) freezes += 1;
            lastFrames = framesDecoded;
            lastSample = now;
            samples.push({
              at: Date.now(),
              t: now,
              framesDecoded,
              framesReceived,
              framesDropped,
              packetsLost,
              videoCurrentTime: videoEl.currentTime,
              keyFramesEncoded: keyFrames,
            });
          }
          await new Promise((r) => setTimeout(r, 100));
        }

        const loopEnded = Date.now() - start;
        stage('loop-ended', { loopEnded, noFrame });
        if (noFrame) {
          return {
            ok: false,
            loopEnded,
            error: `no decoded frame within ${firstFrameTimeoutMs} ms`,
            publishConnectionState,
            viewerConnectionState,
            samples,
            framesDecoded,
            framesReceived,
            framesDropped,
            packetsLost,
            freezes,
          };
        }
        return {
          loopEnded, slowestStats, statsCalls,
          ok: bytesSent > 0 && bytesReceived > 0 && framesDecoded > 0 && videoEl.currentTime > 0,
          publishConnectionState,
          viewerConnectionState,
          samples,
          framesDecoded,
          framesReceived,
          framesDropped,
          packetsLost,
          bytesSent,
          bytesReceived,
          videoCurrentTime: videoEl.currentTime,
          freezes,
        };
      } catch (e) {
        return { ok: false, error: String((e && e.stack) || e) };
      }
    },
    { whipUrl, whepUrl, connectTimeoutMs, holdMs, firstFrameTimeoutMs },
  );
  stage('evaluate-returned', { ok: result && result.ok });
} finally {
  await browser.close();
  stage('browser-closed');
  blankPageServer.close();
}

console.log(JSON.stringify(result));
