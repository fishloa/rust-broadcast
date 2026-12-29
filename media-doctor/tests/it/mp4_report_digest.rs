//! Pin media-doctor's MP4 container report before the streaming check
//! (streaming-first Phase 3 slice 5): the report for every committed MP4
//! fixture must not change when the container check moves onto
//! `transmux::mp4_demux::Mp4Demux`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use media_doctor::{Report, check_container_codec};

const EXTS: &[&str] = &["mp4", "m4a", "m4v", "mov"];

const TABLE: &[(&str, &[&str])] = &[
    ("mp4/avc-slice-headers/b4-cbcs-cabac-444.mp4", &[]),
    ("mp4/avc-slice-headers/b4-cbcs-cabac-b-weightp.mp4", &[]),
    ("mp4/avc-slice-headers/b4-cbcs-cabac-gray.mp4", &[]),
    (
        "mp4/avc-slice-headers/b4-cbcs-cabac-mbaff.mp4",
        &[
            "[info] [avc-interlaced-content] packet=0 pid=0x0001 AVC SPS on track 1 has frame_mbs_only_flag=0 (interlaced coding tools enabled) — ITU-T H.264 §7.3.2.1.1",
        ],
    ),
    ("mp4/avc-slice-headers/b4-cbcs-cabac-slices.mp4", &[]),
    ("mp4/avc-slice-headers/b4-cbcs-cavlc-b-weightp.mp4", &[]),
    ("mp4/avc-slice-headers/b4-cbcs-cavlc-p.mp4", &[]),
    ("mp4/avc-slice-headers/cabac-444.mp4", &[]),
    ("mp4/avc-slice-headers/cabac-b-weightp.mp4", &[]),
    ("mp4/avc-slice-headers/cabac-gray.mp4", &[]),
    (
        "mp4/avc-slice-headers/cabac-mbaff.mp4",
        &[
            "[info] [avc-interlaced-content] packet=0 pid=0x0001 AVC SPS on track 1 has frame_mbs_only_flag=0 (interlaced coding tools enabled) — ITU-T H.264 §7.3.2.1.1",
        ],
    ),
    ("mp4/avc-slice-headers/cabac-slices.mp4", &[]),
    ("mp4/avc-slice-headers/cavlc-b-weightp.mp4", &[]),
    ("mp4/avc-slice-headers/cavlc-p.mp4", &[]),
    ("mp4/avc-slice-headers/gp-cbcs-cabac-444.mp4", &[]),
    ("mp4/avc-slice-headers/gp-cbcs-cabac-b-weightp.mp4", &[]),
    ("mp4/avc-slice-headers/gp-cbcs-cabac-gray.mp4", &[]),
    (
        "mp4/avc-slice-headers/gp-cbcs-cabac-mbaff.mp4",
        &[
            "[info] [avc-interlaced-content] packet=0 pid=0x0001 AVC SPS on track 1 has frame_mbs_only_flag=0 (interlaced coding tools enabled) — ITU-T H.264 §7.3.2.1.1",
        ],
    ),
    ("mp4/avc-slice-headers/gp-cbcs-cabac-slices.mp4", &[]),
    ("mp4/avc-slice-headers/gp-cbcs-cavlc-b-weightp.mp4", &[]),
    ("mp4/avc-slice-headers/gp-cbcs-cavlc-p.mp4", &[]),
    ("mp4/hevc-slice-headers/b4-cbcs-bframes-weighted.mp4", &[]),
    ("mp4/hevc-slice-headers/b4-cbcs-gray.mp4", &[]),
    ("mp4/hevc-slice-headers/b4-cbcs-main10-scaling.mp4", &[]),
    ("mp4/hevc-slice-headers/b4-cbcs-no-wpp.mp4", &[]),
    ("mp4/hevc-slice-headers/b4-cbcs-slices.mp4", &[]),
    ("mp4/hevc-slice-headers/b4-cbcs-yuv444.mp4", &[]),
    ("mp4/hevc-slice-headers/bframes-weighted.mp4", &[]),
    ("mp4/hevc-slice-headers/gp-cbcs-bframes-weighted.mp4", &[]),
    ("mp4/hevc-slice-headers/gp-cbcs-gray.mp4", &[]),
    ("mp4/hevc-slice-headers/gp-cbcs-main10-scaling.mp4", &[]),
    ("mp4/hevc-slice-headers/gp-cbcs-no-wpp.mp4", &[]),
    ("mp4/hevc-slice-headers/gp-cbcs-slices.mp4", &[]),
    ("mp4/hevc-slice-headers/gp-cbcs-yuv444.mp4", &[]),
    ("mp4/hevc-slice-headers/gray.mp4", &[]),
    ("mp4/hevc-slice-headers/main10-scaling.mp4", &[]),
    ("mp4/hevc-slice-headers/no-wpp.mp4", &[]),
    ("mp4/hevc-slice-headers/slices.mp4", &[]),
    ("mp4/hevc-slice-headers/yuv444.mp4", &[]),
    ("mp4/nal-video/bento4-avc-base.mp4", &[]),
    ("mp4/nal-video/bento4-avc-high-inband.mp4", &[]),
    ("mp4/nal-video/bento4-avc-high.mp4", &[]),
    ("mp4/nal-video/bento4-avc-high10.mp4", &[]),
    (
        "mp4/nal-video/bento4-avc-high422.mp4",
        &[
            "[error] [container-sps-dimension-mismatch] packet=0 pid=0x0001 Sample entry declares 320x168 on track 1 but the embedded SPS decodes to 320x180 — ITU-T H.264 §7.4.2.1.1 cropped coded geometry",
        ],
    ),
    (
        "mp4/nal-video/bento4-avc-high444.mp4",
        &[
            "[error] [container-sps-dimension-mismatch] packet=0 pid=0x0001 Sample entry declares 320x168 on track 1 but the embedded SPS decodes to 320x180 — ITU-T H.264 §7.4.2.1.1 cropped coded geometry",
        ],
    ),
    (
        "mp4/nal-video/bento4-hevc-422-10.mp4",
        &[
            "[error] [container-sps-dimension-mismatch] packet=0 pid=0x0001 Sample entry declares 320x184 on track 1 but the embedded SPS decodes to 320x180 — ITU-T H.265 §7.4.3.2.1 cropped coded geometry",
        ],
    ),
    (
        "mp4/nal-video/bento4-hevc-444.mp4",
        &[
            "[error] [container-sps-dimension-mismatch] packet=0 pid=0x0001 Sample entry declares 320x184 on track 1 but the embedded SPS decodes to 320x180 — ITU-T H.265 §7.4.3.2.1 cropped coded geometry",
        ],
    ),
    (
        "mp4/nal-video/bento4-hevc-main-inband.mp4",
        &[
            "[error] [container-sps-dimension-mismatch] packet=0 pid=0x0001 Sample entry declares 320x184 on track 1 but the embedded SPS decodes to 320x180 — ITU-T H.265 §7.4.3.2.1 cropped coded geometry",
        ],
    ),
    (
        "mp4/nal-video/bento4-hevc-main.mp4",
        &[
            "[error] [container-sps-dimension-mismatch] packet=0 pid=0x0001 Sample entry declares 320x184 on track 1 but the embedded SPS decodes to 320x180 — ITU-T H.265 §7.4.3.2.1 cropped coded geometry",
        ],
    ),
    (
        "mp4/nal-video/bento4-hevc-main10.mp4",
        &[
            "[error] [container-sps-dimension-mismatch] packet=0 pid=0x0001 Sample entry declares 320x184 on track 1 but the embedded SPS decodes to 320x180 — ITU-T H.265 §7.4.3.2.1 cropped coded geometry",
        ],
    ),
    ("mp4/nal-video/ffmpeg-avc-base.mp4", &[]),
    ("mp4/nal-video/ffmpeg-avc-high-companions.mp4", &[]),
    ("mp4/nal-video/ffmpeg-avc-high-inband.mp4", &[]),
    ("mp4/nal-video/ffmpeg-avc-high.mp4", &[]),
    ("mp4/nal-video/ffmpeg-avc-high10.mp4", &[]),
    ("mp4/nal-video/ffmpeg-avc-high422.mp4", &[]),
    ("mp4/nal-video/ffmpeg-avc-high444.mp4", &[]),
    ("mp4/nal-video/ffmpeg-hevc-422-10.mp4", &[]),
    ("mp4/nal-video/ffmpeg-hevc-444.mp4", &[]),
    ("mp4/nal-video/ffmpeg-hevc-main-companions.mp4", &[]),
    ("mp4/nal-video/ffmpeg-hevc-main-inband.mp4", &[]),
    ("mp4/nal-video/ffmpeg-hevc-main.mp4", &[]),
    ("mp4/nal-video/ffmpeg-hevc-main10.mp4", &[]),
    ("mp4/nal-video/ffmpeg-vvc-main10-inband.mp4", &[]),
    ("mp4/nal-video/ffmpeg-vvc-main10.mp4", &[]),
    ("mp4/nal-video/gpac-avc-base.mp4", &[]),
    ("mp4/nal-video/gpac-avc-high-companions.mp4", &[]),
    ("mp4/nal-video/gpac-avc-high-inband.mp4", &[]),
    ("mp4/nal-video/gpac-avc-high-len2.mp4", &[]),
    ("mp4/nal-video/gpac-avc-high.mp4", &[]),
    ("mp4/nal-video/gpac-avc-high10.mp4", &[]),
    ("mp4/nal-video/gpac-avc-high422.mp4", &[]),
    ("mp4/nal-video/gpac-avc-high444.mp4", &[]),
    ("mp4/nal-video/gpac-hevc-422-10.mp4", &[]),
    ("mp4/nal-video/gpac-hevc-444.mp4", &[]),
    ("mp4/nal-video/gpac-hevc-main-companions.mp4", &[]),
    ("mp4/nal-video/gpac-hevc-main-inband.mp4", &[]),
    ("mp4/nal-video/gpac-hevc-main-len2.mp4", &[]),
    ("mp4/nal-video/gpac-hevc-main.mp4", &[]),
    ("mp4/nal-video/gpac-hevc-main10.mp4", &[]),
    ("mp4/nal-video/gpac-vvc-main10-inband.mp4", &[]),
    ("mp4/nal-video/gpac-vvc-main10-len2.mp4", &[]),
    ("mp4/nal-video/gpac-vvc-main10.mp4", &[]),
    ("mp4/adobe/gpac-adobe-drm.mp4", &[]),
    ("mp4/3gpp2/gpac-evrc.mp4", &[]),
    ("mp4/3gpp2/gpac-qcelp.mp4", &[]),
    ("mp4/3gpp2/gpac-smv.mp4", &[]),
    ("mp4/dims/gpac-dims.mp4", &[]),
    ("mp4/timed-text/ffmpeg-tx3g-styl.mp4", &[]),
    ("mp4/timed-text/gpac-tx3g-modifiers.mp4", &[]),
    ("mp4/dece/ffmpeg-dece-boxes.mp4", &[]),
    ("mp4/isma/gpac-isma.mp4", &[]),
    ("mp4/oma/bento4-pdcf-ctr.mp4", &[]),
    ("mp4/oma/gpac-pdcf-ctr.mp4", &[]),
    ("mp4/piff/bento4-piff-cbc.mp4", &[]),
    ("mp4/piff/bento4-piff-ctr.mp4", &[]),
    ("mp4/piff/gpac-piff.mp4", &[]),
    ("mp4/smooth/ffmpeg-ismv-lookahead.mp4", &[]),
    ("mp4/uncv/gpac-uncv-rgb.mp4", &[]),
    ("mp4/codecs-4258/ffmpeg-ffv1-v3.mp4", &[]),
    ("mp4/codecs-4258/ffmpeg-fpcm-f32be.mp4", &[]),
    ("mp4/codecs-4258/ffmpeg-iamf-flac.mp4", &[]),
    ("mp4/codecs-4258/ffmpeg-ipcm-s16le.mp4", &[]),
    ("mp4/codecs-4258/ffmpeg-sv3d-cbmp.mp4", &[]),
    ("mp4/codecs-4258/ffmpeg-sv3d-equi.mp4", &[]),
    ("mp4/codecs-4258/ffmpeg-truehd.mp4", &[]),
    ("mp4/codecs-4258/gpac-vp08.mp4", &[]),
    ("mp4/quicktime/qt-h263.mov", &[]),
    ("mp4/quicktime/qt-mjpeg.mov", &[]),
    ("mp4/quicktime/qt-pcm-s16le.mov", &[]),
    ("mp4/quicktime/qt-pcm-s24le.mov", &[]),
    ("mp4/quicktime/qt-prores-ap4h.mov", &[]),
    ("mp4/quicktime/qt-prores-ap4x.mov", &[]),
    ("mp4/quicktime/qt-prores-apch.mov", &[]),
    ("mp4/quicktime/qt-prores-apcn.mov", &[]),
    ("mp4/quicktime/qt-prores-apco.mov", &[]),
    ("mp4/quicktime/qt-prores-apcs.mov", &[]),
    ("mp4/quicktime/qt-svq1.mov", &[]),
    ("mp4/quicktime/hevc-vexu-stereo.mov", &[]),
    ("mp4/quicktime/mp4box-chpl.mp4", &[]),
    ("mp4/quicktime/qt-aac51-wave-chan.mov", &[]),
    ("mp4/quicktime/qt-pcm-chan-descriptions.mov", &[]),
    ("mp4/quicktime/qt-mpeg2-stps-text-tmcd.mov", &[]),
    ("mp4/quicktime/tmcd-av-24-10h.mov", &[]),
    ("mp4/quicktime/tmcd-av-25-1h.mov", &[]),
    ("mp4/quicktime/tmcd-av-2997df-1h.mov", &[]),
    ("mp4/quicktime/tmcd-ff-2398-1h.mov", &[]),
    ("mp4/quicktime/tmcd-ff-24-10h.mov", &[]),
    ("mp4/quicktime/tmcd-ff-25-1h.mov", &[]),
    ("mp4/quicktime/tmcd-ff-25-last.mov", &[]),
    ("mp4/quicktime/tmcd-ff-25-zero.mov", &[]),
    ("mp4/quicktime/tmcd-ff-2997-1h.mov", &[]),
    ("mp4/quicktime/tmcd-ff-2997df-0059.mov", &[]),
    ("mp4/quicktime/tmcd-ff-2997df-0100.mov", &[]),
    ("mp4/quicktime/tmcd-ff-2997df-0959.mov", &[]),
    ("mp4/quicktime/tmcd-ff-2997df-1000.mov", &[]),
    ("mp4/quicktime/tmcd-ff-2997df-1h.mov", &[]),
    ("mp4/quicktime/tmcd-ff-2997df-last.mov", &[]),
    ("mp4/quicktime/tmcd-ff-50-1h.mov", &[]),
    ("mp4/quicktime/tmcd-ff-5994df-0100.mov", &[]),
    ("mp4/quicktime/tmcd-ff-5994df-1000.mov", &[]),
    ("mp4/quicktime/tmcd-ff-60-1h.mov", &[]),
    ("mp4/quicktime/raw-2vuy.mov", &[]),
    ("mp4/quicktime/raw-v210.mov", &[]),
    ("mp4/quicktime/raw-v308.mov", &[]),
    ("mp4/quicktime/raw-v408.mov", &[]),
    ("mp4/quicktime/raw-v410.mov", &[]),
    ("mp4/quicktime/raw-yuv2-gama-tff.mov", &[]),
    ("mp4/quicktime/raw-yuv2.mov", &[]),
    ("mp4/aac-prol.mp4", &[]),
    ("mp4/aac-sgpd.mp4", &[]),
    ("mp4/alac/afconvert-alac.m4a", &[]),
    ("mp4/alac/ffmpeg-alac.m4a", &[]),
    ("mp4/alac/quicktime-wave-alac.mov", &[]),
    ("mp4/av1.mp4", &[]),
    ("mp4/cenc-av-enca.mp4", &[]),
    ("mp4/boxes/chnl-ipcm.mp4", &[]),
    ("mp4/boxes/cprt.mp4", &[]),
    ("mp4/boxes/hint-hmhd.mp4", &[]),
    ("mp4/boxes/hint-latm.mp4", &[]),
    ("mp4/boxes/hint-mtu-copy.mp4", &[]),
    ("mp4/boxes/hint-offsets.mp4", &[]),
    ("mp4/boxes/loudness.m4a", &[]),
    ("mp4/boxes/ssix-sidx.mp4", &[]),
    ("mp4/boxes/track-description.mp4", &[]),
    ("mp4/boxes/track-group-ster.mp4", &[]),
    ("mp4/boxes/tsel.mp4", &[]),
    ("mp4/cenc-boxes/aac-cenc.mp4", &[]),
    ("mp4/cenc-boxes/pcm-clear.mp4", &[]),
    ("mp4/cenc-boxes/v1-mvhd.mp4", &[]),
    ("mp4/cenc-layouts/clear-ffmpeg-base-moof.mp4", &[]),
    ("mp4/cenc-layouts/clear-ffmpeg-default.mp4", &[]),
    ("mp4/cenc-layouts/clear-ffmpeg-omit.mp4", &[]),
    (
        "mp4/cenc-layouts/clear-multitrun-base-moof-implicit.mp4",
        &[],
    ),
    ("mp4/cenc-layouts/clear-multitrun-omit-implicit.mp4", &[]),
    ("mp4/cenc-layouts/clear.mp4", &[]),
    ("mp4/cenc-layouts/enc-base-moof-explicit.mp4", &[]),
    ("mp4/cenc-layouts/enc-base-moof-implicit.mp4", &[]),
    ("mp4/cenc-layouts/enc-base-moof-none.mp4", &[]),
    ("mp4/cenc-layouts/enc-default-explicit.mp4", &[]),
    ("mp4/cenc-layouts/enc-default-implicit.mp4", &[]),
    ("mp4/cenc-layouts/enc-default-none.mp4", &[]),
    ("mp4/cenc-layouts/enc-omit-explicit.mp4", &[]),
    ("mp4/cenc-layouts/enc-omit-implicit.mp4", &[]),
    ("mp4/cenc-layouts/enc-omit-none.mp4", &[]),
    ("mp4/cenc-mixed-tracks.mp4", &[]),
    ("mp4/cenc.mp4", &[]),
    ("mp4/cenc-interop/gpprog-cenc-roll-avc.mp4", &[]),
    ("mp4/cenc-interop/gpprog-cbcs-constiv-roll-avc.mp4", &[]),
    ("mp4/cenc-interop/gpprog-cbcs-constiv-avc.mp4", &[]),
    ("mp4/cenc-interop/gp-cenc-roll-avc.mp4", &[]),
    ("mp4/cenc-interop/gp-cbcs-constiv-roll-avc.mp4", &[]),
    ("mp4/cenc-interop/gp-cbcs-constiv-avc.mp4", &[]),
    ("mp4/cenc-interop/b4-cenc-pssh-avc.mp4", &[]),
    ("mp4/cenc-interop/b4-cenc-iv8-avc.mp4", &[]),
    ("mp4/cenc-interop/b4-cbc1-aac.mp4", &[]),
    ("mp4/cenc-interop/b4-cbc1-ac3.mp4", &[]),
    ("mp4/cenc-interop/b4-cbc1-av1.mp4", &[]),
    ("mp4/cenc-interop/b4-cbc1-avc.mp4", &[]),
    ("mp4/cenc-interop/b4-cbc1-hevc.mp4", &[]),
    ("mp4/cenc-interop/b4-cbcs-aac.mp4", &[]),
    ("mp4/cenc-interop/b4-cbcs-ac3.mp4", &[]),
    ("mp4/cenc-interop/b4-cbcs-av1.mp4", &[]),
    ("mp4/cenc-interop/b4-cbcs-avc.mp4", &[]),
    ("mp4/cenc-interop/b4-cbcs-hevc.mp4", &[]),
    ("mp4/cenc-interop/b4-cenc-aac.mp4", &[]),
    ("mp4/cenc-interop/b4-cenc-ac3.mp4", &[]),
    ("mp4/cenc-interop/gp-cenc-vp9.mp4", &[]),
    ("mp4/cenc-interop/src-vp9.mp4", &[]),
    ("mp4/cenc-interop/src-vp9.mp4", &[]),
    ("mp4/cenc-interop/src-vp9-progressive.mp4", &[]),
    ("mp4/cenc-interop/src-av1-tiles.mp4", &[]),
    ("mp4/cenc-interop/b4-cenc-av1.mp4", &[]),
    ("mp4/cenc-interop/b4-cenc-avc.mp4", &[]),
    ("mp4/cenc-interop/b4-cenc-hevc.mp4", &[]),
    ("mp4/cenc-interop/b4-cens-aac.mp4", &[]),
    ("mp4/cenc-interop/b4-cens-ac3.mp4", &[]),
    ("mp4/cenc-interop/b4-cens-av1.mp4", &[]),
    ("mp4/cenc-interop/b4-cens-avc.mp4", &[]),
    ("mp4/cenc-interop/b4-cens-hevc.mp4", &[]),
    ("mp4/cenc-interop/ff-cenc-aac.mp4", &[]),
    ("mp4/cenc-interop/ff-cenc-av1.mp4", &[]),
    ("mp4/cenc-interop/ff-cenc-avc.mp4", &[]),
    ("mp4/cenc-interop/ff-cenc-hevc.mp4", &[]),
    ("mp4/cenc-interop/gp-cbc1-aac.mp4", &[]),
    ("mp4/cenc-interop/gp-cbc1-ac3.mp4", &[]),
    ("mp4/cenc-interop/gp-cbc1-av1.mp4", &[]),
    ("mp4/cenc-interop/gp-cbc1-avc.mp4", &[]),
    ("mp4/cenc-interop/gp-cbc1-hevc.mp4", &[]),
    ("mp4/cenc-interop/gp-cbcs-aac.mp4", &[]),
    ("mp4/cenc-interop/gp-cbcs-ac3.mp4", &[]),
    ("mp4/cenc-interop/gp-cbcs-av1-tiles.mp4", &[]),
    ("mp4/cenc-interop/gp-cbcs-av1.mp4", &[]),
    ("mp4/cenc-interop/gp-cbcs-avc.mp4", &[]),
    ("mp4/cenc-interop/gp-cbcs-hevc.mp4", &[]),
    ("mp4/cenc-interop/gp-cenc-aac.mp4", &[]),
    ("mp4/cenc-interop/gp-cenc-ac3.mp4", &[]),
    ("mp4/cenc-interop/gp-cenc-av1-tiles.mp4", &[]),
    ("mp4/cenc-interop/gp-cenc-av1.mp4", &[]),
    ("mp4/cenc-interop/gp-cenc-avc.mp4", &[]),
    ("mp4/cenc-interop/gp-cenc-hevc.mp4", &[]),
    ("mp4/cenc-interop/gp-cenc-mkey-avc.mp4", &[]),
    ("mp4/cenc-interop/gp-cens-aac.mp4", &[]),
    ("mp4/cenc-interop/gp-cens-ac3.mp4", &[]),
    ("mp4/cenc-interop/gp-cens-av1.mp4", &[]),
    ("mp4/cenc-interop/gp-cens-avc.mp4", &[]),
    ("mp4/cenc-interop/gp-cens-hevc.mp4", &[]),
    ("mp4/cenc-interop/src-aac.mp4", &[]),
    ("mp4/cenc-interop/src-ac3.mp4", &[]),
    ("mp4/cenc-interop/src-av1.mp4", &[]),
    ("mp4/cenc-interop/src-avc.mp4", &[]),
    ("mp4/cenc-interop/src-hevc.mp4", &[]),
    ("mp4/clap-vs-crop.mp4", &[]),
    ("mp4/cmaf-av-subtitle/av-aac-subtitle-frag.mp4", &[]),
    ("mp4/cmaf-av-subtitle/av-frag.mp4", &[]),
    ("mp4/cmaf-av-subtitle/av-subtitle-frag.mp4", &[]),
    ("mp4/cmaf-brands/cmf2-audio-init.mp4", &[]),
    ("mp4/cmaf-brands/cmf2-video-init.mp4", &[]),
    ("mp4/cmaf-brands/cmfc-video-init.mp4", &[]),
    ("mp4/cmaf/av-frag.mp4", &[]),
    (
        "mp4/cmaf-tools/bento4-dash/audio/und/mp4a.40.2/init.mp4",
        &[],
    ),
    ("mp4/cmaf-tools/bento4-dash/video/avc1/init.mp4", &[]),
    ("mp4/cmaf-tools/bento4-frag-file/avc-aac.mp4", &[]),
    ("mp4/cmaf-tools/bento4-frag-file/hevc-ac3.mp4", &[]),
    ("mp4/cmaf-tools/ffmpeg-cmaf-file/avc-aac.mp4", &[]),
    ("mp4/cmaf-tools/ffmpeg-cmaf-file/hevc-ac3.mp4", &[]),
    ("mp4/cmaf-tools/ffmpeg-hls-avc-aac/init.mp4", &[]),
    ("mp4/cmaf-tools/ffmpeg-hls-hevc-ac3/init.mp4", &[]),
    (
        "mp4/cmaf-tools/gpac-avc-aac/avc-aac_dash_track1_init.mp4",
        &[],
    ),
    (
        "mp4/cmaf-tools/gpac-avc-aac/avc-aac_dash_track2_init.mp4",
        &[],
    ),
    (
        "mp4/cmaf-tools/gpac-hevc-ac3/hevc-ac3_dash_track1_init.mp4",
        &[],
    ),
    ("mp4/cmaf-tools/src/avc-aac.mp4", &[]),
    ("mp4/cmaf-tools/src/hevc-ac3.mp4", &[]),
    ("mp4/colr-hdr.mp4", &[]),
    ("mp4/flac.mp4", &[]),
    ("mp4/frag/av1.frag.mp4", &[]),
    ("mp4/frag/flac.frag.mp4", &[]),
    ("mp4/frag/h264-high.frag.mp4", &[]),
    ("mp4/frag/hevc-main.frag.mp4", &[]),
    ("mp4/frag/mp3.frag.mp4", &[]),
    ("mp4/frag/mpeg2video.frag.mp4", &[]),
    ("mp4/frag/mpegh-stereo.frag.mp4", &[]),
    ("mp4/frag/opus.frag.mp4", &[]),
    ("mp4/frag/vp9.frag.mp4", &[]),
    ("mp4/frag/vvc.frag.mp4", &[]),
    ("mp4/gpac-iod-mpeg4-aac.mp4", &[]),
    ("mp4/cmaf/seg-init.mp4", &[]),
    ("mp4/mpeg4/alac.m4a", &[]),
    ("mp4/mpeg4/mpeg4-visual.mp4", &[]),
    ("mp4/mpeg4/sub-movtext.mp4", &[]),
    ("mp4/mpeg4/two-track.mp4", &[]),
    ("mp4/nalu/hevc-tiles.mp4", &[]),
    ("mp4/cmaf/seg-init.mp4", &[]),
    ("mp4/mpeg4/alac.m4a", &[]),
    ("mp4/mpeg4/frag-mp4v-fragmented.mp4", &[]),
    ("mp4/mpeg4/mpeg4-visual.mp4", &[]),
    ("mp4/mpeg4/sub-movtext.mp4", &[]),
    ("mp4/h264-aac-frag.mp4", &[]),
    ("mp4/h264-aac-prog.mp4", &[]),
    ("mp4/h264-cbcs.mp4", &[]),
    ("mp4/h264-cenc.mp4", &[]),
    ("mp4/h264-high.mp4", &[]),
    ("mp4/h264-sidx.mp4", &[]),
    ("mp4/hevc-frag.mp4", &[]),
    ("mp4/hevc-main.mp4", &[]),
    ("mp4/hevc-vps-timing.mp4", &[]),
    ("mp4/hevc-vui-field-hrd.mp4", &[]),
    ("mp4/hevc-vui-field.mp4", &[]),
    ("mp4/hevc-vui-hrd.mp4", &[]),
    ("mp4/hevc-vui-ntsc.mp4", &[]),
    ("mp4/llcmaf/ll-chunked.mp4", &[]),
    ("mp4/noaud/h264-noaud.mp4", &[]),
    ("mp4/noaud/hevc-noaud.mp4", &[]),
    ("mp4/one-frame.mp4", &[]),
    ("mp4/opus.mp4", &[]),
    ("mp4/piff-sample-encrypted.mp4", &[]),
    ("mp4/prft.mp4", &[]),
    ("mp4/progressive/av-faststart.mp4", &[]),
    ("mp4/progressive/av-prog.mp4", &[]),
    ("mp4/stpp.mp4", &[]),
    ("mp4/tref-avcp.mp4", &[]),
    ("mp4/uuid-boxes/base-clear.mp4", &[]),
    ("mp4/uuid-boxes/moov-uuid.mp4", &[]),
    ("mp4/uuid-boxes/segment-uuid.mp4", &[]),
    ("mp4/vp9.mp4", &[]),
    ("private/fixtures/mp4/camera/gopro-hero6-ble.mp4", &[]),
    (
        "private/fixtures/mp4/camera/gopro-karma.mp4",
        &[
            "[error] [container-sps-dimension-mismatch] packet=0 pid=0x0001 Sample entry declares 854x480 on track 1 but the embedded SPS decodes to 864x480 — ITU-T H.264 §7.4.2.1.1 cropped coded geometry",
        ],
    ),
    ("private/fixtures/mp4/camera/gopro-max-heromode.mp4", &[]),
    (
        "private/fixtures/mp4/melodie-avc3.mp4",
        &[
            "[info] [avc-interlaced-content] packet=0 pid=0x0001 AVC SPS on track 1 has frame_mbs_only_flag=0 (interlaced coding tools enabled) — ITU-T H.264 §7.3.2.1.1",
        ],
    ),
    (
        "private/fixtures/mp4/quicktime/iphone-x-live-photo.mov",
        &[],
    ),
    (
        "private/fixtures/mp4/quicktime/iphone-spatial-video.mov",
        &[
            "[warning] [hvc1-array-completeness] packet=0 pid=0x0001 hvc1 hvcC on track 1 has array_completeness 1 on the NAL_unit_type 39 array; hvc1 requires 0 — ISO/IEC 14496-15:2017 §8.4.1.1.1",
        ],
    ),
    ("private/fixtures/mp4/quicktime/lavf-aac-tmcd.mov", &[]),
    ("private/fixtures/mp4/quicktime/lavf-pcm24.mov", &[]),
    (
        "private/fixtures/mp4/sarswitch-avc3.mp4",
        &[
            "[info] [avc-interlaced-content] packet=0 pid=0x0001 AVC SPS on track 1 has frame_mbs_only_flag=0 (interlaced coding tools enabled) — ITU-T H.264 §7.3.2.1.1",
        ],
    ),
    ("private/fixtures/mp4/tags/afconvert-aac.m4a", &[]),
    ("private/fixtures/mp4/tags/lavf-tagged.m4a", &[]),
    ("private/fixtures/mp4/tags/mp4box-chapters-nero.m4a", &[]),
];

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk(&path, out);
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| EXTS.contains(&e))
        {
            out.push(path);
        }
    }
}

fn digest(bytes: &[u8]) -> Vec<String> {
    let mut report = Report::with_cap(10_000);
    check_container_codec(
        bytes,
        &mut report,
        test_harness::isobmff_limits(),
        &test_harness::limits::vp9(),
    );
    report.findings().iter().map(|f| f.to_string()).collect()
}

fn public_rows() -> Vec<(String, Vec<String>)> {
    let mut paths = Vec::new();
    walk(&test_fixtures::root().join("mp4"), &mut paths);
    paths.sort();
    paths
        .iter()
        .map(|path| {
            let rel = path
                .strip_prefix(test_fixtures::root())
                .map(|rel| rel.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|_| path.display().to_string());
            (
                rel,
                digest(&fs::read(path).expect("read committed MP4 fixture")),
            )
        })
        .collect()
}

fn private_rows() -> Vec<(String, Vec<String>)> {
    let Some(root) = test_fixtures::private_root() else {
        println!("private fixtures are not checked out; skipping the private MP4 rows");
        return Vec::new();
    };
    test_fixtures::private_files("mp4", EXTS)
        .iter()
        .map(|path| {
            let rel = path
                .strip_prefix(&root)
                .map(|rel| rel.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|_| path.display().to_string());
            (
                format!("private/{rel}"),
                digest(&fs::read(path).expect("read private MP4 fixture")),
            )
        })
        .collect()
}

#[test]
fn mp4_fixture_container_reports_are_pinned() {
    let mut actual: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (label, findings) in public_rows().into_iter().chain(private_rows()) {
        actual.insert(label, findings);
    }
    let pinned: BTreeMap<&str, &[&str]> = TABLE.iter().copied().collect();

    for (label, expected) in &pinned {
        match actual.get(*label) {
            Some(got) => {
                let expected: Vec<String> = expected.iter().map(|s| (*s).to_owned()).collect();
                assert_eq!(&expected, got, "container report changed for {label}");
            }
            None => assert!(
                label.starts_with("private/"),
                "committed fixture {label} is not in the pinned report table"
            ),
        }
    }
    for label in actual.keys() {
        assert!(
            pinned.contains_key(label.as_str()),
            "fixture {label} has no pinned container report"
        );
    }
}
