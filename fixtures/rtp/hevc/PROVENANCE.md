# fixtures/rtp/hevc: provenance

RTP/H.265 (RFC 7798) captures of one synthetic clip from two independent packetisers. Made 2026-12-24 for issue #5132.

| File | Content | sha256 |
|---|---|---|
| `source.hevc` | Annex B elementary stream, 75 access units, 640x360, 25 fps, B-frames, IRAP every 25 | `4897d410dd5966ef72569b10f86783e4ff65be597379091cdc29b480bbd75f4f` |
| `ffmpeg-hevc-bframes.rtpdump` | 189 packets, 75 access units: 185 fragmentation units, 3 aggregation packets, 1 single NAL unit packet; starts at an IRAP picture part-way through a looped source, so the picture order is a rotation of source.hevc | `783d989ae96b2dc999c3198a1369e67ef477321e4f8691f0b2c12e845573341f` |
| `ffmpeg-hevc-bframes.sdp` | the DESCRIBE body as MediaMTX served it | `7792a002cc84c02b3c50815902fd426d9789f2f9818c8f133886607bbb333848` |
| `gpac-hevc-bframes.rtpdump` | 189 packets, 75 access units, fragmentation units only; starts at the first picture | `42b8365b85d1a4c42bdfdd5f51e7ed7de79e05aabc244160b981524cba323959` |
| `gpac-hevc-bframes.sdp` | SDP as GPAC wrote it, including its stray semicolon after the payload type in a=fmtp | `3c956b99064b00890f509220d7ee727efd2045448522e05bf73a4fab173b6d24` |

`.rtpdump` is a sequence of: u16 big-endian length, then one RTP packet, in wire order.

## Source and licence

The picture is FFmpeg's own `testsrc2` pattern. No third-party content. Released with this repository under its licence. The tools were run; none of their source is included.

## How it was made

Tools: ffmpeg 8.1.2 with libx265, MediaMTX v1.21.1, GPAC 26.07-revrelease.

    ffmpeg -f lavfi -i testsrc2=s=640x360:r=25 -frames:v 75 -pix_fmt yuv420p -c:v libx265 \
        -x265-params "keyint=25:min-keyint=25:scenecut=0:bframes=3" -tag:v hvc1 src.mp4
    ffmpeg -i src.mp4 -c copy -bsf:v hevc_mp4toannexb -f hevc source.hevc
    ffmpeg -re -stream_loop 2 -i src.mp4 -c copy -f rtsp -rtsp_transport tcp rtsp://127.0.0.1:18554/h265   # through MediaMTX
    gpac -i src.mp4 -o gpac.sdp:ip=127.0.0.1:port=17000:mtu=1400                                          # to a UDP recorder

The RTSP capture was recorded from the interleaved channel, then cut to 75 whole access units from the first IRAP after the join. Packets are otherwise untouched.
