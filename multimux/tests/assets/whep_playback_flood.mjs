// Headless-Chrome WHIP-publish + WHEP-playback harness for the #4955 area-3
// measurement: plays WHEP while a flood runs against the same origin.
//
// Same two `RTCPeerConnection`s as `whep_playback.mjs` (one publishing a
// fake-video-device H.264 capture over WHIP, one viewing it over WHEP),
// but the viewer is sampled once a second: `framesDecoded`, `framesReceived`,
// `framesDropped`, `packetsLost`, `videoCurrentTime` and a `freeze` flag when
// the decoded frame count did not move in that second.
//
// Usage: node whep_playback_flood.mjs <whipUrl> <whepUrl> <connectTimeoutMs> <holdMs>
// Prints one JSON object to stdout:
//   { ok, error, publishConnectionState, viewerConnectionState,
//     samples: [ { t, framesDecoded, framesReceived, framesDropped,
//                  packetsLost, videoCurrentTime } ],
//     framesDecoded, framesReceived, framesDropped, packetsLost,
//     bytesSent, bytesReceived, videoCurrentTime, freezes }

import { chromium } from 'playwright';
import http from 'node:http';


const [, , whipUrl, whepUrl, connectTimeoutMsArg, holdMsArg] = process.argv;
const connectTimeoutMs = parseInt(connectTimeoutMsArg, 10);
const holdMs = parseInt(holdMsArg, 10);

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

let result;
try {
  const page = await browser.newPage();
  page.on('console', (msg) => console.error('[page]', msg.text()));
  page.on('pageerror', (err) => console.error('[pageerror]', err));
  await page.goto(blankPageUrl);

  result = await page.evaluate(
    async ({ whipUrl, whepUrl, connectTimeoutMs, holdMs }) => {
      const waitForIceGatheringComplete = (pc) =>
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
        });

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

        const publishResp = await fetch(whipUrl, {
          method: 'POST',
          headers: { 'Content-Type': 'application/sdp' },
          body: publishPc.localDescription.sdp,
        });
        if (!publishResp.ok) {
          return { ok: false, error: `WHIP POST failed: ${publishResp.status} ${await publishResp.text()}` };
        }
        const publishAnswerSdp = await publishResp.text();
        await publishPc.setRemoteDescription({ type: 'answer', sdp: publishAnswerSdp });

        const publishConnectionState = await waitForConnected(publishPc, connectTimeoutMs);
        if (publishConnectionState !== 'connected') {
          return { ok: false, publishConnectionState, error: 'publisher never reached connectionState=connected' };
        }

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

        const viewerResp = await fetch(whepUrl, {
          method: 'POST',
          headers: { 'Content-Type': 'application/sdp' },
          body: viewerPc.localDescription.sdp,
        });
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
        if (viewerConnectionState !== 'connected') {
          return {
            ok: false,
            publishConnectionState,
            viewerConnectionState,
            error: 'viewer never reached connectionState=connected',
          };
        }

        const remoteTrack = await trackPromise;
        videoEl.srcObject = new MediaStream([remoteTrack]);
        await videoEl.play().catch(() => {});

        const start = Date.now();
        const holdDeadline = start + holdMs;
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
        // A `getStats()` promise can stay pending when its connection is
        // closed under it, so each read is bounded: a stalled read must not
        // hold the whole measurement.
        const statsWithin = (pc, ms) =>
          Promise.race([
            pc.getStats(),
            new Promise((resolve) => setTimeout(() => resolve(new Map()), ms)),
          ]);
        while (Date.now() < holdDeadline) {
          const senderStats = await statsWithin(publishPc, 1000);
          senderStats.forEach((report) => {
            if (report.type === 'outbound-rtp' && report.kind === 'video') {
              bytesSent = report.bytesSent ?? bytesSent;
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
          const now = Date.now() - start;
          if (now - lastSample >= 500) {
            const moved = framesDecoded - lastFrames;
            if (lastSample > 0 && moved === 0) freezes += 1;
            lastFrames = framesDecoded;
            lastSample = now;
            samples.push({
              t: now,
              framesDecoded,
              framesReceived,
              framesDropped,
              packetsLost,
              videoCurrentTime: videoEl.currentTime,
            });
          }
          await new Promise((r) => setTimeout(r, 100));
        }

        const loopEnded = Date.now() - start;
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
    { whipUrl, whepUrl, connectTimeoutMs, holdMs },
  );
} finally {
  await browser.close();
  blankPageServer.close();
}

console.log(JSON.stringify(result));
