"""An RTSP 2.0 client on GStreamer's `rtspsrc`, for the tests of `rtsp_runtime::v2::Server`.

Plays a URL over the RTSP connection and prints one JSON object per line: `{"playing": true, "version": v}` when it
starts, `{"stream": n, "payload_type": p}` for the first packets of each stream, `{"paused": true}` and
`{"resumed": true}` after the commands `pause` and `play` on standard input, and `{"error": text}`. It tears the session
down when its standard input ends.
"""

import argparse
import json
import sys
import threading

import gi

gi.require_version("Gst", "1.0")
gi.require_version("GstRtsp", "1.0")
from gi.repository import GLib, Gst, GstRtsp  # noqa: E402

PACKETS_TOLD = 20
STATE_CHANGE_SECONDS = 20


def tell(**fields):
    print(json.dumps(fields), flush=True)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--probe", action="store_true", help="print the version and exit")
    parser.add_argument("url", nargs="?")
    args = parser.parse_args()

    Gst.init(None)
    if args.probe:
        missing = [name for name in ["rtspsrc", "fakesink"] if Gst.ElementFactory.find(name) is None]
        if missing:
            sys.exit(f"missing GStreamer elements: {missing}")
        print(Gst.version_string())
        return

    pipeline = Gst.Pipeline.new("player")
    source = Gst.ElementFactory.make("rtspsrc", "source")
    source.set_property("location", args.url)
    source.set_property("default-rtsp-version", GstRtsp.RTSPVersion(0x20))
    source.set_property("protocols", GstRtsp.RTSPLowerTrans.TCP)
    pipeline.add(source)

    def pad_added(_source, pad):
        stream = int(pad.get_name().split("_")[3])
        payload_type = int(pad.get_name().split("_")[-1])
        sink = Gst.ElementFactory.make("fakesink", None)
        sink.set_property("sync", False)
        sink.set_property("async", False)
        pipeline.add(sink)
        sink.sync_state_with_parent()
        told = [0]

        def packet(_pad, _info):
            if told[0] < PACKETS_TOLD:
                told[0] += 1
                tell(stream=stream, payload_type=payload_type)
            return Gst.PadProbeReturn.OK

        pad.add_probe(Gst.PadProbeType.BUFFER, packet)
        pad.link(sink.get_static_pad("sink"))

    source.connect("pad-added", pad_added)
    loop = GLib.MainLoop()

    def message(_bus, message):
        if message.type == Gst.MessageType.ERROR:
            error, debug = message.parse_error()
            tell(error=f"{error.message}: {debug}")
            loop.quit()

    bus = pipeline.get_bus()
    bus.add_signal_watch()
    bus.connect("message", message)

    def commands():
        for line in sys.stdin:
            state, word = {
                "pause": (Gst.State.PAUSED, "paused"),
                "play": (Gst.State.PLAYING, "resumed"),
            }[line.strip()]
            pipeline.set_state(state)
            pipeline.get_state(STATE_CHANGE_SECONDS * Gst.SECOND)
            tell(**{word: True})
        loop.quit()

    pipeline.set_state(Gst.State.PLAYING)
    tell(playing=True, version=Gst.version_string())
    threading.Thread(target=commands, daemon=True).start()
    loop.run()
    pipeline.set_state(Gst.State.NULL)


main()
