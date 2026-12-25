"""An RTSP server on GStreamer's own server library, for the RTSP 2.0 tests of `broadcast-client`.

Serves `/h264` and `/hevc` from the Matroska files named on the command line, each as one video stream and
one AAC stream, and prints one JSON object per line: `{"port": n, "version": v}` once it listens. With
`--user` and `--password` every request needs Digest credentials. It ends with its standard input.
"""

import argparse
import json
import sys
import threading

import gi

gi.require_version("Gst", "1.0")
gi.require_version("GstRtsp", "1.0")
gi.require_version("GstRtspServer", "1.0")
from gi.repository import GLib, Gst, GstRtsp, GstRtspServer  # noqa: E402

LAUNCH = (
    "( filesrc location={path} ! matroskademux name=d"
    " d.video_0 ! queue ! {parse} ! {pay} name=pay0 pt=96"
    " d.audio_0 ! queue ! aacparse ! rtpmp4gpay name=pay1 pt=97 )"
)
NEEDED = ["filesrc", "matroskademux", "h264parse", "h265parse", "rtph264pay", "rtph265pay", "aacparse", "rtpmp4gpay"]


def tell(**fields):
    print(json.dumps(fields), flush=True)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--probe", action="store_true", help="print the version and exit")
    parser.add_argument("--h264")
    parser.add_argument("--hevc")
    parser.add_argument("--user")
    parser.add_argument("--password")
    args = parser.parse_args()

    Gst.init(None)
    if args.probe:
        missing = [name for name in NEEDED if Gst.ElementFactory.find(name) is None]
        if missing:
            sys.exit(f"missing GStreamer elements: {missing}")
        print(Gst.version_string())
        return

    server = GstRtspServer.RTSPServer.new()
    server.set_address("127.0.0.1")
    server.set_service("0")

    if args.user:
        auth = GstRtspServer.RTSPAuth.new()
        token = GstRtspServer.RTSPToken.new()
        token.set_string("media.factory.role", "viewer")
        auth.add_digest(args.user, args.password, token)
        auth.set_supported_methods(GstRtsp.RTSPAuthMethod.DIGEST)
        server.set_auth(auth)

    mounts = server.get_mount_points()
    for mount, path, parse, pay in (
        ("/h264", args.h264, "h264parse", "rtph264pay"),
        ("/hevc", args.hevc, "h265parse", "rtph265pay"),
    ):
        if path is None:
            continue
        factory = GstRtspServer.RTSPMediaFactory.new()
        factory.set_launch(LAUNCH.format(path=path, parse=parse, pay=pay))
        factory.set_shared(False)
        if args.user:
            factory.add_role_from_structure(
                Gst.Structure.new_from_string(
                    "viewer,media.factory.access=(boolean)true,media.factory.construct=(boolean)true"
                )
            )
        mounts.add_factory(mount, factory)

    loop = GLib.MainLoop()
    server.attach(None)
    tell(port=server.get_bound_port(), version=Gst.version_string())

    def until_parent_ends():
        sys.stdin.read()
        loop.quit()

    threading.Thread(target=until_parent_ends, daemon=True).start()
    loop.run()


main()
