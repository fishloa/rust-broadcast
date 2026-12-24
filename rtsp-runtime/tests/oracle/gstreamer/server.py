"""An RTSP server on GStreamer's own server library, for the tests of `rtsp_runtime::v2`.

Serves `/test` with two streams on a free loopback port and prints one JSON object per line:
`{"port": n, "version": v}` once it listens, `{"session": id, "timeout": s}` for a new session and `{"ended": id}`
when one is gone. It ends with its standard input.
"""

import argparse
import json
import sys
import threading

import gi

gi.require_version("Gst", "1.0")
gi.require_version("GstRtsp", "1.0")
gi.require_version("GstRtspServer", "1.0")
from gi.repository import GLib, Gst, GstRtspServer  # noqa: E402

PIPELINE = (
    "( videotestsrc is-live=true ! video/x-raw,width=64,height=48,framerate=25/1"
    " ! rtpvrawpay name=pay0 pt=96"
    " audiotestsrc is-live=true ! audio/x-raw,rate=8000,channels=1"
    " ! mulawenc ! rtppcmupay name=pay1 pt=0 )"
)


def tell(**fields):
    print(json.dumps(fields), flush=True)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--probe", action="store_true", help="print the version and exit")
    parser.add_argument("--session-timeout", type=int, default=60)
    args = parser.parse_args()

    Gst.init(None)
    if args.probe:
        needed = ["videotestsrc", "rtpvrawpay", "audiotestsrc", "mulawenc", "rtppcmupay"]
        missing = [name for name in needed if Gst.ElementFactory.find(name) is None]
        if missing:
            sys.exit(f"missing GStreamer elements: {missing}")
        print(Gst.version_string())
        return

    server = GstRtspServer.RTSPServer.new()
    server.set_address("127.0.0.1")
    server.set_service("0")
    factory = GstRtspServer.RTSPMediaFactory.new()
    factory.set_launch(PIPELINE)
    server.get_mount_points().add_factory("/test", factory)

    pool = server.get_session_pool()

    def new_session(_client, session):
        session.set_timeout(args.session_timeout)
        # The library adds some seconds of its own to the timeout it announces.
        session.set_property("extra-timeout", 0)
        tell(session=session.get_sessionid(), timeout=args.session_timeout)

    def removed(_pool, session):
        tell(ended=session.get_sessionid())

    pool.connect("session-removed", removed)
    server.connect(
        "client-connected",
        lambda _server, client: client.connect("new-session", new_session),
    )

    loop = GLib.MainLoop()

    def expire():
        pool.cleanup()
        return True

    GLib.timeout_add(100, expire)
    server.attach(None)
    tell(port=server.get_bound_port(), version=Gst.version_string())

    def until_parent_ends():
        sys.stdin.read()
        loop.quit()

    threading.Thread(target=until_parent_ends, daemon=True).start()
    loop.run()


main()
