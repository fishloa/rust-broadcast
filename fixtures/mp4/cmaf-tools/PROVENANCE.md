# Fixture provenance: `fixtures/mp4/cmaf-tools/`

CMAF and fragmented-MP4 output of three independent writers from two-second synthetic sources
generated locally with ffmpeg (testsrc2 + sine): own work, no third-party media, released under the
repository's licence. They are the evidence that `private/specs-verified/de-facto/isobmff/cmaf.md` records
and that `transmux`'s validator, the `isobmff` reader and `media-doctor`'s Apple
`mediastreamvalidator` oracle are tested against.

Tools (Homebrew, macOS): FFmpeg 8.1.2, GPAC 26.07-revrelease (`MP4Box`/`gpac`), Bento4 1.6.0.0
(`mp4fragment` 1.7.0, `mp4dash` 2.0.0-641).

Sources (`src/`):

```bash
ffmpeg -y -f lavfi -i testsrc2=size=160x120:rate=25 -t 2 -f lavfi -i sine=frequency=440:sample_rate=48000 -t 2 \
  -c:v libx264 -profile:v high -level 3.0 -g 25 -keyint_min 25 -sc_threshold 0 -pix_fmt yuv420p -b:v 60k \
  -c:a aac -b:a 32k -ac 2 src/avc-aac.mp4
ffmpeg -y -f lavfi -i testsrc2=size=160x120:rate=25 -t 2 -f lavfi -i sine=frequency=440:sample_rate=48000 -t 2 \
  -c:v libx265 -x265-params keyint=25:min-keyint=25:scenecut=0:open-gop=0:log-level=none -tag:v hvc1 \
  -pix_fmt yuv420p -b:v 60k -c:a ac3 -b:a 96k -ac 2 src/hevc-ac3.mp4
```

Writers (`S` is the `src/` directory; `<s>` is `avc-aac` or `hevc-ac3`):

```bash
# gpac-<s>/            (track1 is video, track2 audio; hevc-ac3 keeps the video track only)
gpac -i $S/<s>.mp4 -o out.mpd:cmaf=cmfc:segdur=1
# ffmpeg-dash-<s>/     (stream0 is video, stream1 audio; the first two chunks of each)
ffmpeg -y -i $S/<s>.mp4 -c copy -f dash -seg_duration 1 -dash_segment_type mp4 -use_template 1 -use_timeline 1 out.mpd
# ffmpeg-hls-<s>/      (one init, audio and video muxed in each segment)
ffmpeg -y -i $S/<s>.mp4 -c copy -f hls -hls_time 1 -hls_segment_type fmp4 -hls_playlist_type vod -hls_flags independent_segments out.m3u8
# ffmpeg-cmaf-file/<s>.mp4
ffmpeg -y -i $S/<s>.mp4 -c copy -movflags +cmaf+frag_keyframe+empty_moov+default_base_moof+delay_moov out.mp4
# bento4-frag-file/<s>.mp4
mp4fragment --fragment-duration 1000 $S/<s>.mp4 out.mp4
# bento4-dash/         (avc-aac only; iframes.m3u8 and the playlists are mp4dash's own)
mp4fragment --fragment-duration 1000 $S/avc-aac.mp4 f.mp4 && mp4dash --force --hls -o out f.mp4
```

| File | Bytes | SHA-256 |
|---|---|---|
| `bento4-dash/audio/und/mp4a.40.2/init.mp4` | 631 | `96a172a9ae818da7e29eb5011cb38bf06852af6c24784f4a0dd56cfe15ddcd39` |
| `bento4-dash/audio/und/mp4a.40.2/media.m3u8` | 339 | `a8ef804dc4d6bb1f35b8a91ba9fb4cec338dd9b17ae3dec04101c144af441f21` |
| `bento4-dash/audio/und/mp4a.40.2/seg-1.m4s` | 4262 | `c87d55c5a0268505d0c868ac494c59ca7c1bdaf0226af76c745537450296bd63` |
| `bento4-dash/audio/und/mp4a.40.2/seg-2.m4s` | 4345 | `da1160376da5c79726945e6d3d3fb7e8cf1e52551be1c57b85ef4d0d359c90a4` |
| `bento4-dash/audio/und/mp4a.40.2/seg-3.m4s` | 193 | `7a8c23bf0ca100c4ac004d91cf47a6e34e82fa543856c8d4b1b72cd8fac90168` |
| `bento4-dash/master.m3u8` | 632 | `b387069f4a85b7f444c2be9a668f5ba5844a1bc421438a626f0865e15e67788a` |
| `bento4-dash/video/avc1/iframes.m3u8` | 354 | `3f4b743e843b1a9c351d7c5acb6759114fb2dd77b5669ecd322419ecfafa17d5` |
| `bento4-dash/video/avc1/init.mp4` | 732 | `d2b9e2aa772a704dfefa2417d0137dc1a52cf51135970f7bb8978a2e10ec2f74` |
| `bento4-dash/video/avc1/media.m3u8` | 282 | `76e25aed8a0690b605ec0b412a47fc5d96cfe8321a0c75630b05886cb5eebc1f` |
| `bento4-dash/video/avc1/seg-1.m4s` | 7067 | `30cd8ef0a72a7f997aff575fa7c9de697d3b378572bce43e44840ae5b863491e` |
| `bento4-dash/video/avc1/seg-2.m4s` | 6911 | `f809d6025a3f17101be8e5f409c6dd3e9734ec05fb5a9afaadc398962ab44fc6` |
| `bento4-frag-file/avc-aac.mp4` | 24092 | `c649790ae4f6574da37d47d963bc0b419c4c80305daee8ab9c7609a9c0414988` |
| `bento4-frag-file/hevc-ac3.mp4` | 41371 | `148f222d4f42ce36692e4d75b7579273c52679f10300bb400f3b8f2631b0084f` |
| `ffmpeg-cmaf-file/avc-aac.mp4` | 24315 | `24edb9efcb805e262f7f5e0009ad7801c3aecf03b67db2ca578829cbb2ffa390` |
| `ffmpeg-cmaf-file/hevc-ac3.mp4` | 41133 | `b36fd4aba2c28b285abb058a844c37b19dde99fb66c0c7a281af3b60a8259626` |
| `ffmpeg-dash-avc-aac/chunk-stream0-00001.m4s` | 7143 | `f6e74601071e6d14cf52b1913ba4b8f45134dd01a9436f4c32aef22ea2977d61` |
| `ffmpeg-dash-avc-aac/chunk-stream0-00002.m4s` | 6987 | `20824895cc3ba2488f3fb3e2dd9189900fc390ae0d11b54dfd48d8e459ca3d1f` |
| `ffmpeg-dash-avc-aac/chunk-stream1-00001.m4s` | 4153 | `b473e11dda9acca5c01d7f00189f9e334872d6521cb11078fd4c41d024472b80` |
| `ffmpeg-dash-avc-aac/chunk-stream1-00002.m4s` | 4446 | `5fa9da51572621b9ea8bdcf8477acf0f078b170771a7f7cd702453d5c3a12e84` |
| `ffmpeg-dash-avc-aac/init-stream0.m4s` | 834 | `b4bdff9bd492015e055eaf3e7c04c5793ad33ec1467507e0b263e669a401629d` |
| `ffmpeg-dash-avc-aac/init-stream1.m4s` | 765 | `f3d7704e6b06cfb94975c57ff2606f58012fd446fa4f291a6776f0e5da19e32a` |
| `ffmpeg-dash-hevc-ac3/chunk-stream0-00001.m4s` | 6339 | `d24b28c7a8cc3b8f1b1dbf591f098bdbeba09f39de630323ac4a18ad4770c44e` |
| `ffmpeg-dash-hevc-ac3/chunk-stream0-00002.m4s` | 6729 | `3955f3375f317b5f46c80ad1df99c075f694547fd8eca840f7b08a41a3d1293b` |
| `ffmpeg-dash-hevc-ac3/chunk-stream1-00001.m4s` | 11320 | `325b0b50876eda792a1957e41503cad312dd069d41aa5246d41fe2c291c1cb8e` |
| `ffmpeg-dash-hevc-ac3/chunk-stream1-00002.m4s` | 12472 | `b161b7016a09c89941c7420afcfd436dad900e19193deea69d8a494d369e5645` |
| `ffmpeg-dash-hevc-ac3/init-stream0.m4s` | 3233 | `48bdb43bd485d8512036b45a98f85d7102be54ff33b4a4e1d3efa69ec5d62e56` |
| `ffmpeg-dash-hevc-ac3/init-stream1.m4s` | 726 | `93c49c9c29e08c3f19b872f50a00d8fc170a1b7e1de2b6f7b913b66cb271bda4` |
| `ffmpeg-hls-avc-aac/init.mp4` | 1373 | `75350fa04612fcd85dc814cb73d27224a5c167ef71c548b60a1875562ef23c91` |
| `ffmpeg-hls-avc-aac/out.m3u8` | 221 | `15975f90709976dc6af1c7769de5b46bfc9760bffc8755bfef0a977b5ce921eb` |
| `ffmpeg-hls-avc-aac/out0.m4s` | 11240 | `d3f6ec70b4bce6eaee4c49886c2313e5271c629bdc950dd41b1fc9d91cd5a392` |
| `ffmpeg-hls-avc-aac/out1.m4s` | 11818 | `22fb1a4139d0f973363769138a9e65ebf24f5e47d270359a84ede3d2e17bb2fb` |
| `ffmpeg-hls-hevc-ac3/init.mp4` | 3733 | `d2962d08d52e4bd80e8d3abead25f21dc81335d655960138ae8811a9328c73e7` |
| `ffmpeg-hls-hevc-ac3/out.m3u8` | 221 | `15975f90709976dc6af1c7769de5b46bfc9760bffc8755bfef0a977b5ce921eb` |
| `ffmpeg-hls-hevc-ac3/out0.m4s` | 17603 | `b5d71cdeaec400797c88427d34ea3ff2fd697f143d1d8e4c9a4050f19d50af91` |
| `ffmpeg-hls-hevc-ac3/out1.m4s` | 19913 | `216541d7fedb7346b8cee976cfe1792ba1d9c2e19ca3437b558183fa75767779` |
| `gpac-avc-aac/avc-aac_dash_track1_1.m4s` | 7075 | `293086cc03390d8ecb80116c7af32aa52c7928040d2e045f4d5c1762e212bd12` |
| `gpac-avc-aac/avc-aac_dash_track1_2.m4s` | 6923 | `59272f29630d0af41100a149bfca9d1a5103725aa3062c8cec31321bbc1c4b2a` |
| `gpac-avc-aac/avc-aac_dash_track1_init.mp4` | 951 | `da4ec5f532428641345e17cfd4745e6ad11e2d2454ea1ff4273d5580d146f479` |
| `gpac-avc-aac/avc-aac_dash_track2_1.m4s` | 4298 | `afbe40f82c850650c77e5c0438a875b10c89f51d1f041ce337953fcba38d8330` |
| `gpac-avc-aac/avc-aac_dash_track2_2.m4s` | 4658 | `cfab990a95bc8ec456b2957c38c2b50810084a0ebab57fa86639e3f55f4ef5d3` |
| `gpac-avc-aac/avc-aac_dash_track2_init.mp4` | 841 | `eb252d5764ab45304ec58c9018458ace96be9d038e81422af1c5ecabb24366a7` |
| `gpac-hevc-ac3/hevc-ac3_dash_track1_1.m4s` | 6367 | `27ab3207fd651b1f064748c3cb61265c0c20a576041fa849370a23991d973853` |
| `gpac-hevc-ac3/hevc-ac3_dash_track1_2.m4s` | 6761 | `8d388c2f3bff67641d1ad002fb1661c6ecc6d5cf6681f9727f2e612d4ab3766c` |
| `gpac-hevc-ac3/hevc-ac3_dash_track1_init.mp4` | 3358 | `c4dd4531a369db7ccda7ab5c1d100848a2bcb015f32f6c51858911ae5550aee3` |
| `src/avc-aac.mp4` | 24357 | `2516eb4a7283eaa79b69037bbc6128e975dce087cd36b7814aadd69a73f7f48f` |
| `src/hevc-ac3.mp4` | 41527 | `eeaee7f702db605eca1d681b4b53c1c5a3049f7377faf2968d8a49f8c5dd893f` |
