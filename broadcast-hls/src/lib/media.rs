use super::*;

/// State the whole-playlist writer carries from one segment to the next: the
/// key lines validated so far, and the map each segment gave the next one
/// (value and the key that encrypts it).
#[derive(Default)]
struct RenderState {
    keys: KeyState,
    prev_map: Option<(SharedMap, Option<SharedKey>)>,
}

impl MediaPlaylist {
    /// The `#EXT-X-KEY` in effect for each closed segment (RFC 8216
    /// §4.3.2.4): a tag applies to the segment it precedes and every later
    /// segment until the next `#EXT-X-KEY` with the same `KEYFORMAT` or a
    /// `METHOD` of `NONE` (RFC 8216bis §4.4.4.4), which ends every key
    /// format. Only the `identity` `KEYFORMAT` (absent means identity)
    /// participates; `METHOD=NONE` yields `None`.
    ///
    /// # Errors
    /// [`Error::KeyWithoutUri`] for a non-`NONE` key with no `URI`;
    /// [`Error::UnsupportedKeyFormat`] for a segment to which only
    /// non-identity key formats apply; [`Error::HlsParse`] for a malformed
    /// `#EXT-X-KEY`.
    pub fn segment_keys(&self) -> Result<Vec<Option<SharedKey>>> {
        self.segment_key_results()?.into_iter().collect()
    }

    /// Every `#EXT-X-MAP` line of the Media Playlist text `input`, in written
    /// order, with the identity-`KEYFORMAT` `#EXT-X-KEY` in effect at that
    /// line: `None` when the Media Initialization Section is not encrypted
    /// (RFC 8216bis §4.4.4.4, §4.4.4.5: a key tag applies to an `#EXT-X-MAP`
    /// only when it precedes it).
    ///
    /// It reads the text, not a parsed [`MediaPlaylist`]: a parsed playlist
    /// keeps one map per segment (the last line before it, RFC 8216bis
    /// §4.4.4.5) at the position of its line among the segment's pre-tags
    /// ([`SharedMap::map_position`]), so a map line restating the map in
    /// effect with no change in its key is dropped. Each line is read on its
    /// own: a key line this crate cannot use (a malformed one, one with no
    /// `URI`, or one only in another `KEYFORMAT`) leaves the key in effect
    /// unchanged, `METHOD=NONE` clears it, and a malformed map line is left
    /// out.
    pub fn keys_at_maps(input: &str) -> Vec<(MapTag, Option<SharedKey>)> {
        let mut current: Option<SharedKey> = None;
        let mut maps = Vec::new();
        for (idx, raw_line) in input.lines().enumerate() {
            let line = raw_line.trim();
            if raw_line.starts_with(EXT_X_KEY_PREFIX) {
                let mut state = KeyState::default();
                if state.apply_tags(&[line.to_string()]).is_ok()
                    && let Ok(key) = state.effective()
                {
                    current = key;
                }
            } else if let Some(rest) = raw_line.strip_prefix(EXT_X_MAP_PREFIX)
                && let Ok(map) = parse_map_tag(rest.trim_end(), idx + 1, line)
            {
                maps.push((map, current.clone()));
            }
        }
        maps
    }

    /// Like [`Self::segment_keys`], but a segment to which only
    /// non-identity key formats apply yields its own
    /// [`Error::UnsupportedKeyFormat`] entry instead of failing the whole
    /// playlist, so the clear segments after a `METHOD=NONE` stay usable.
    ///
    /// # Errors
    /// [`Error::KeyWithoutUri`] or [`Error::HlsParse`] for a malformed
    /// `#EXT-X-KEY`, which no segment can be resolved around.
    pub fn segment_key_results(&self) -> Result<Vec<Result<Option<SharedKey>>>> {
        let mut state = KeyState::default();
        let mut keys = Vec::with_capacity(self.segments.len());
        for seg in &self.segments {
            state.apply_tags(&seg.pre_tags)?;
            keys.push(state.effective());
        }
        Ok(keys)
    }

    /// Apply the `#EXT-X-KEY` tags of segment `index` to carried state so a
    /// render never writes a key line `segment_keys` would refuse. The whole
    /// playlist writer carries one state across all segments (issue #4957);
    /// a standalone `render_segment` starts from an empty one.
    ///
    /// # Errors
    ///
    /// [`Error::SegmentIndexOutOfRange`] when the playlist has no segment at
    /// `index`, and the key errors of [`Self::segment_keys`].
    fn validate_keys_with(&self, index: usize, state: &mut KeyState) -> Result<()> {
        let len = self.segments.len();
        let seg = self
            .segments
            .get(index)
            .ok_or(Error::SegmentIndexOutOfRange { index, len })?;
        state.apply_tags(&seg.pre_tags)
    }

    /// The key in effect for the open (in-progress) segment, if any, under
    /// the same rules as [`Self::segment_keys`].
    ///
    /// # Errors
    /// As [`Self::segment_keys`].
    pub fn open_segment_key(&self) -> Result<Option<SharedKey>> {
        let mut state = KeyState::default();
        for seg in &self.segments {
            state.apply_tags(&seg.pre_tags)?;
        }
        if let Some(open) = &self.open_segment {
            state.apply_tags(&open.pre_tags)?;
        }
        state.effective()
    }
}

impl MediaPlaylist {
    /// Render this media playlist as an RFC 8216 `#EXTM3U` string.
    ///
    /// Emits `#EXT-X-DISCONTINUITY-SEQUENCE:<n>` after the media-sequence
    /// header when `discontinuity_sequence > 0` (RFC 8216 §4.3.3.3), and
    /// `#EXT-X-DISCONTINUITY` immediately before the `#EXTINF` of every
    /// segment whose [`MediaSegment::discontinuous`] flag is `true`
    /// (RFC 8216 §4.3.2.3).
    ///
    /// When [`Self::iframes_only`] is `true`, emits `#EXT-X-I-FRAMES-ONLY`
    /// (RFC 8216 §4.3.3.6) in the header block; the version this (and every
    /// other triggering feature) requires is derived by
    /// [`Self::computed_version`] (see the module's "Protocol version
    /// derivation" docs, issue #871) — omitted entirely when nothing in the
    /// playlist triggers a version requirement.
    ///
    /// # Errors
    ///
    /// A field this crate renders inside an RFC 8216 §4.2 quoted-string or
    /// as a URI (a segment/part/map URI, a `#EXT-X-DEFINE` `NAME`/`VALUE`,
    /// a `KEYFORMAT`/`SERVER-URI`, …) that contains `"`, CR or LF is
    /// rejected before any of it reaches the output (audit BH-W7, issue
    /// #1111) — those three characters are forbidden in a quoted-string and
    /// would let a value inject a tag line into the playlist. This renderer
    /// is the guard: it rejects such a value before a single byte of output
    /// is produced, whether the playlist came from `parse` (whose fields are
    /// already wire-valid) or was assembled by hand through the public
    /// fields.
    pub fn to_m3u8(&self) -> Result<String> {
        let mut s = self.render_header()?;
        let mut state = RenderState::default();
        for index in 0..self.segments.len() {
            s.push_str(&self.render_segment_with(index, &mut state)?);
        }
        s.push_str(&self.render_endlist()?);
        Ok(s)
    }

    /// Render the header block of this Media Playlist — everything from
    /// `#EXTM3U` through the playlist-level tags, ending just before the first
    /// segment. Together with `Σ` [`Self::render_segment`] and
    /// [`Self::render_endlist`] this is exactly [`Self::to_m3u8`].
    ///
    /// An append-only writer must **pin [`Self::version`]** to the value the
    /// finished playlist will declare (or, equivalently, to at least
    /// [`Self::computed_version`] over the whole playlist). The effective
    /// version is derived from every segment, so leaving `version` at `0`
    /// lets a later segment that triggers a §8 row change the header a writer
    /// already emitted. With `version` pinned, the header and each
    /// `render_segment(i)` are stable as segments are appended.
    ///
    /// # Errors
    ///
    /// As [`Self::to_m3u8`] for the header's own fields.
    pub fn render_header(&self) -> Result<String> {
        validate_tag_body("playlist-level extra tag", &self.extra_tags)?;
        let mut s = String::new();
        s.push_str("#EXTM3U\n");
        if let Some(version) = self.effective_version() {
            s.push_str(&format!("#EXT-X-VERSION:{version}\n"));
        }
        // #EXT-X-I-FRAMES-ONLY (RFC 8216 §4.3.3.6). A parsed declaration keeps
        // its wire line in `extra_tags` too, so that opaque copy is dropped
        // rather than written twice (issue #4214).
        if self.iframes_only {
            s.push_str(EXT_X_IFRAMES_ONLY_TAG);
            s.push('\n');
        }
        // §4.4.2 tags (valid in either playlist type) — RFC 8216bis
        // §4.4.2.1/.2/.3 (issue #872).
        if self.independent_segments {
            s.push_str("#EXT-X-INDEPENDENT-SEGMENTS\n");
        }
        for def in &self.defines {
            push_define_line(&mut s, def)?;
        }
        if let Some(start) = &self.start {
            push_start_line(&mut s, start);
        }
        s.push_str(&format!("#EXT-X-TARGETDURATION:{}\n", self.target_duration));
        s.push_str(&format!("#EXT-X-MEDIA-SEQUENCE:{}\n", self.msn));
        if self.discontinuity_sequence > 0 || self.always_emit_discontinuity_sequence {
            s.push_str(&format!(
                "#EXT-X-DISCONTINUITY-SEQUENCE:{}\n",
                self.discontinuity_sequence
            ));
        }
        // §4.4.3.5 (issue #872).
        if let Some(pt) = self.playlist_type {
            s.push_str(&format!("#EXT-X-PLAYLIST-TYPE:{}\n", pt.name()));
        }

        // Low-Latency HLS header directives (RFC 8216bis §4.4.3.7/§4.4.3.8),
        // opt-in via `low_latency`.
        if let Some(ll) = &self.low_latency {
            // #EXT-X-SERVER-CONTROL — CAN-BLOCK-RELOAD (the actual value,
            // not always YES) + PART-HOLD-BACK (>= 3x part-target, enforced
            // by effective_part_hold_back) + optional HOLD-BACK +
            // optional CAN-SKIP-UNTIL + optional CAN-SKIP-DATERANGES
            // (RFC 8216bis §4.4.3.8). PART-HOLD-BACK is REQUIRED only if the
            // Playlist contains #EXT-X-PART-INF, so it renders only when
            // present (audit BH-W3, issue #1111): a SERVER-CONTROL-only
            // playlist must not fabricate PART-HOLD-BACK=0.
            s.push_str(&format!(
                "#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD={}",
                if ll.can_block_reload { "YES" } else { "NO" },
            ));
            if let Some(phb) = ll.part_hold_back.and(ll.effective_part_hold_back()) {
                s.push_str(&format!(",PART-HOLD-BACK={}", format_secs(phb)));
            }
            if let Some(hb) = ll.hold_back {
                s.push_str(&format!(",HOLD-BACK={}", format_secs(hb)));
            }
            if let Some(csu) = ll.can_skip_until {
                s.push_str(&format!(",CAN-SKIP-UNTIL={}", format_secs(csu)));
                if ll.can_skip_dateranges {
                    s.push_str(",CAN-SKIP-DATERANGES=YES");
                }
            }
            render_attribute_list(&mut s, &ll.sc_extra_attrs);
            s.push('\n');
            // #EXT-X-PART-INF — the part-target duration, rendered only when
            // a part target exists (audit BH-W3: previously always emitted,
            // rendering a bogus PART-TARGET=0 for a no-parts playlist).
            if let Some(part_target) = ll.part_target {
                s.push_str(&format!(
                    "#EXT-X-PART-INF:PART-TARGET={}",
                    format_secs(part_target),
                ));
                render_attribute_list(&mut s, &ll.pi_extra_attrs);
                s.push('\n');
            } else if !ll.pi_extra_attrs.is_empty() {
                s.push_str("#EXT-X-PART-INF:");
                let mark = s.len();
                render_attribute_list(&mut s, &ll.pi_extra_attrs);
                s.remove(mark);
                s.push('\n');
            }
        }

        // #EXT-X-SKIP (RFC 8216bis §4.4.5.2) — a Playlist Delta Update marker
        // standing in for the segments/tags before the Skip Boundary.
        if let Some(skip) = &self.skip {
            for id in &skip.recently_removed_daterange_ids {
                validate_quoted_string(id, "EXT-X-SKIP RECENTLY-REMOVED-DATERANGES id")?;
                if id.contains('\t') {
                    return Err(Error::InvalidQuotedString {
                        what: "EXT-X-SKIP RECENTLY-REMOVED-DATERANGES id".to_string(),
                        bad_char: '\t',
                        value: id.clone(),
                    });
                }
            }
            s.push_str(&format!(
                "#EXT-X-SKIP:SKIPPED-SEGMENTS={}",
                skip.skipped_segments
            ));
            if skip.states_removed_dateranges || !skip.recently_removed_daterange_ids.is_empty() {
                s.push_str(&format!(
                    ",RECENTLY-REMOVED-DATERANGES=\"{}\"",
                    skip.recently_removed_daterange_ids.join("\t")
                ));
            }
            render_attribute_list(&mut s, &skip.extra_attrs);
            s.push('\n');
        }

        // An I-frame-only declaration also renders from its typed flag above,
        // so a parsed one is not written twice (issue #4214).
        for tag in declarations_without_a_typed_copy(&self.extra_tags, self.iframes_only) {
            s.push_str(&tag);
            s.push('\n');
        }

        Ok(s)
    }

    /// Render one Media Segment record — its segment-scoped tags, the
    /// discontinuity/map/bitrate/PDT tags that apply to it, `#EXTINF`, its
    /// `#EXT-X-BYTERANGE` and its URI line. This is the unit an append-only
    /// writer appends; [`Self::to_m3u8`] is the concatenation.
    ///
    /// A hand-built segment is rendered as the model holds it: one with no
    /// tags at all is just its `#EXTINF` and URI, and no timing or other
    /// tag is required of it. A key tag in [`MediaSegment::pre_tags`] is
    /// written verbatim, once, where the segment carries it.
    ///
    /// # Errors
    ///
    /// [`Error::SegmentIndexOutOfRange`] when the playlist has no segment at
    /// `index`, plus the field-validation errors of [`Self::to_m3u8`].
    pub fn render_segment(&self, index: usize) -> Result<String> {
        let mut state = self.state_before(index)?;
        self.render_segment_with(index, &mut state)
    }

    /// Renders the segments of `range` as [`Self::render_segment`] renders each,
    /// in one pass: what the segments before `range` leave in effect is worked
    /// out once, not once for every segment.
    ///
    /// # Errors
    ///
    /// Those of [`Self::render_segment`].
    pub fn render_segments(&self, range: core::ops::Range<usize>) -> Result<String> {
        let mut state = self.state_before(range.start)?;
        let mut out = String::new();
        for index in range {
            out.push_str(&self.render_segment_with(index, &mut state)?);
        }
        Ok(out)
    }

    /// The map value of `seg` and the key that encrypts it, given the keys in
    /// effect before the segment and the map value the previous segment left
    /// in effect. A map whose line stood before the key lines gets the key in
    /// effect before that line (RFC 8216bis §4.4.4.4); a carried-forward map
    /// keeps the previous one's key.
    fn map_signature_of(
        seg: &MediaSegment,
        keys_before: &KeyState,
        prev: Option<&(SharedMap, Option<SharedKey>)>,
    ) -> Result<Option<(SharedMap, Option<SharedKey>)>> {
        let Some(map) = seg.map.as_ref() else {
            return Ok(None);
        };
        let key = match map.map_position() {
            Some(at) => {
                let mut before = keys_before.at_point();
                before.apply_tags(&seg.pre_tags[..at.min(seg.pre_tags.len())])?;
                before.identity_key()
            }
            None => match prev {
                Some((p, k)) if p == map => k.clone(),
                _ => None,
            },
        };
        Ok(Some((map.clone(), key)))
    }

    /// What the segments before `index` leave in effect, as the whole-playlist
    /// writer has it after rendering them.
    fn state_before(&self, index: usize) -> Result<RenderState> {
        let mut state = RenderState::default();
        for seg in self.segments.iter().take(index) {
            let keys_before = state.keys.at_point();
            state.prev_map = Self::map_signature_of(seg, &keys_before, state.prev_map.as_ref())?;
            state.keys.apply_tags(&seg.pre_tags)?;
        }
        Ok(state)
    }

    /// The segment renderer with key validation state carried forward by the
    /// whole-playlist writer (issue #4957).
    fn render_segment_with(&self, index: usize, state: &mut RenderState) -> Result<String> {
        let len = self.segments.len();
        let seg = self
            .segments
            .get(index)
            .ok_or(Error::SegmentIndexOutOfRange { index, len })?;
        let i = index;
        validate_tag_body("segment pre-tag", &seg.pre_tags)?;
        validate_uri(&seg.uri, "segment URI")?;
        if let Some(title) = &seg.title {
            validate_line(title, "EXTINF title")?;
        }
        let mut s = String::new();
        // Segment-scoped tags in their original position (audit BH-W5).
        // A key tag is written from its one copy here, and its program date
        // time from the typed copy below (issues #4214, #4215).
        let keys_before_segment = state.keys.at_point();
        self.validate_keys_with(i, &mut state.keys)?;
        let pdt_line = seg
            .program_date_time
            .as_ref()
            .map(|pdt| format!("#EXT-X-PROGRAM-DATE-TIME:{pdt}"));
        // #EXT-X-MAP (RFC 8216bis §4.4.4.5) — emitted only when the segment
        // does not get the map its predecessor's line already gave it: a
        // different map, or the same map under another key, because a key
        // applies to an `#EXT-X-MAP` only when it precedes it and encrypts
        // the initialization section differently (RFC 8216bis §4.4.4.4).
        // Where the line goes among the pre-tags is the position the parse
        // recorded with the map: a map written before a key stays before it
        // (RFC 8216bis §4.4.4.4). A map with no position (built by hand) is
        // written after the pre-tags, where it has always been written.
        let map_at = seg
            .map
            .as_ref()
            .and_then(|map| map.map_position())
            .unwrap_or(seg.pre_tags.len())
            .min(seg.pre_tags.len());
        let map_signature =
            Self::map_signature_of(seg, &keys_before_segment, state.prev_map.as_ref())?;
        let mut map_line = if map_signature.is_some() && map_signature != state.prev_map {
            if let Some(map) = &seg.map {
                let mut line = String::new();
                push_map_line(&mut line, map)?;
                Some(line)
            } else {
                None
            }
        } else {
            None
        };
        state.prev_map = map_signature;
        for (tag_index, tag) in seg.pre_tags.iter().enumerate() {
            if tag_index == map_at
                && let Some(line) = map_line.take()
            {
                s.push_str(&line);
            }
            if pdt_line.as_ref() == Some(tag) {
                continue;
            }
            s.push_str(tag);
            s.push('\n');
        }
        if seg.discontinuous {
            s.push_str("#EXT-X-DISCONTINUITY\n");
        }
        if let Some(line) = map_line {
            s.push_str(&line);
        }
        // #EXT-X-BITRATE (RFC 8216bis §4.4.4.8, issue #872) — same
        // carry-forward + dedup-render rule as #EXT-X-MAP above.
        let prev_bitrate = if i == 0 {
            None
        } else {
            self.segments[i - 1].bitrate
        };
        if seg.bitrate != prev_bitrate
            && let Some(kbps) = seg.bitrate
        {
            s.push_str(&format!("#EXT-X-BITRATE:{kbps}\n"));
        }
        // #EXT-X-PROGRAM-DATE-TIME (§4.4.4.6) applies to this segment and
        // MUST precede its first #EXT-X-PART (§4.4.4.9); it follows
        // DISCONTINUITY/MAP/BITRATE, the conventional order.
        if let Some(pdt) = &seg.program_date_time {
            s.push_str(&format!("#EXT-X-PROGRAM-DATE-TIME:{pdt}\n"));
        }
        // LL-HLS partial segments precede the parent's #EXTINF
        // (RFC 8216bis §4.4.4.9), rendered only for a low-latency playlist.
        if self.low_latency.is_some() {
            for part in &seg.parts {
                push_part_line(&mut s, part)?;
            }
        }
        // #EXT-X-GAP (RFC 8216bis §4.4.4.7, issue #872) — applies to
        // exactly this segment; rendered immediately before its #EXTINF.
        if seg.gap {
            s.push_str("#EXT-X-GAP\n");
        }
        // Format with exactly 3 decimal places per RFC 8216 examples.
        match &seg.title {
            Some(title) => {
                s.push_str(&format!(
                    "#EXTINF:{},{title}\n",
                    format_extinf(seg.duration)
                ));
            }
            None => {
                s.push_str(&format!("#EXTINF:{},\n", format_extinf(seg.duration)));
            }
        }
        // #EXT-X-BYTERANGE (RFC 8216bis §4.4.4.2) — after EXTINF, before
        // the URI it applies to.
        if let Some(br) = &seg.byte_range {
            s.push_str(&format!("#EXT-X-BYTERANGE:{}\n", br.render()));
        }
        s.push_str(&seg.uri);
        s.push('\n');
        Ok(s)
    }

    /// Render the trailing block of this Media Playlist: the open (live-edge)
    /// segment if any, the LL-HLS preload hint and rendition reports, and
    /// `#EXT-X-ENDLIST` when [`Self::endlist`] is set. For a closed, non-LL
    /// playlist this is just the `#EXT-X-ENDLIST` line, and it is empty when
    /// there is no endlist; an LL-HLS playlist without an endlist still has
    /// its trailing hints/reports here, so the
    /// `header + Σ segment + endlist == to_m3u8` identity holds for it too.
    ///
    /// # Errors
    ///
    /// As [`Self::to_m3u8`] for the trailing block's own fields.
    pub fn render_endlist(&self) -> Result<String> {
        let mut s = String::new();
        if let Some(open) = &self.open_segment {
            validate_tag_body("open-segment pre-tag", &open.pre_tags)?;
        }
        for report in &self.rendition_reports {
            validate_uri(&report.uri, "EXT-X-RENDITION-REPORT URI")?;
        }
        for hint in self.low_latency.iter().flat_map(|ll| ll.preload_hints()) {
            validate_uri(&hint.uri, "EXT-X-PRELOAD-HINT URI")?;
        }

        // The in-progress (open) segment at the live edge — its parts are
        // known but it has not yet closed, so it carries no #EXTINF/URI
        // (RFC 8216bis §4.4.4.9). Its parts are rendered only for a
        // low-latency playlist (same opt-in gating as the closed segments'
        // parts above), but its segment-scoped pre-tags are always rendered
        // (audit BH-W5, issue #1111): the parse side only accumulates them
        // into an open segment when lines remain after the last URI, and
        // dropping them there would be the round-trip loss BH-W5 fixes.
        if let Some(open) = &self.open_segment {
            // `pre_tags` is the full verbatim list; the lines that followed a
            // part are positioned by `trailing_tags`, so a key rotation stays
            // between the parts it separates. The rest render first, in the
            // same tag order a closed segment's record uses
            // (`render_segment`, issue #3931).
            let mut positions: Vec<Option<usize>> = Vec::new();
            positions.resize(open.pre_tags.len(), None);
            for tag in &open.trailing_tags {
                if let Some(slot) = positions.get_mut(tag.pre_tag_index) {
                    *slot = Some(tag.parts_before);
                }
            }
            for (index, tag) in open.pre_tags.iter().enumerate() {
                if positions[index].is_none() {
                    s.push_str(tag);
                    s.push('\n');
                }
            }
            if open.discontinuous {
                s.push_str("#EXT-X-DISCONTINUITY\n");
            }
            if self.low_latency.is_some() {
                // Same dedup-vs-previous rule as the closed segments' loop
                // above: `#EXT-X-MAP` applies until a new one is seen, so
                // only emit it here if it differs from the last *closed*
                // segment's map (or there were no closed segments at all).
                let prev_map = self.segments.last().and_then(|s| s.map.as_ref());
                if open.map.as_ref() != prev_map
                    && let Some(map) = &open.map
                {
                    push_map_line(&mut s, map)?;
                }
                // PDT precedes the open segment's first #EXT-X-PART (§4.4.4.9).
                if let Some(pdt) = &open.program_date_time {
                    s.push_str(&format!("#EXT-X-PROGRAM-DATE-TIME:{pdt}\n"));
                }
                for (idx, part) in open.parts.iter().enumerate() {
                    for (index, tag) in open.pre_tags.iter().enumerate() {
                        if positions[index] == Some(idx) {
                            s.push_str(tag);
                            s.push('\n');
                        }
                    }
                    push_part_line(&mut s, part)?;
                }
                for (index, tag) in open.pre_tags.iter().enumerate() {
                    if positions[index].is_some_and(|at| at >= open.parts.len()) {
                        s.push_str(tag);
                        s.push('\n');
                    }
                }
            } else {
                if let Some(pdt) = &open.program_date_time {
                    s.push_str(&format!("#EXT-X-PROGRAM-DATE-TIME:{pdt}\n"));
                }
                for (index, tag) in open.pre_tags.iter().enumerate() {
                    if positions[index].is_some() {
                        s.push_str(tag);
                        s.push('\n');
                    }
                }
            }
        }

        // LL-HLS preload hints for the next not-yet-available part and map
        // (RFC 8216bis §4.4.5.3) — after the segment list, before ENDLIST.
        for hint in self.low_latency.iter().flat_map(|ll| ll.preload_hints()) {
            s.push_str(&format!(
                "#EXT-X-PRELOAD-HINT:TYPE={},URI=\"{}\"",
                hint.hint_type.name(),
                hint.uri,
            ));
            if let Some(start) = hint.byte_range_start {
                s.push_str(&format!(",BYTERANGE-START={start}"));
            }
            if let Some(len) = hint.byte_range_length {
                s.push_str(&format!(",BYTERANGE-LENGTH={len}"));
            }
            render_attribute_list(&mut s, &hint.extra_attrs);
            s.push('\n');
        }

        // #EXT-X-RENDITION-REPORT entries (RFC 8216bis §4.4.5.4).
        for rr in &self.rendition_reports {
            s.push_str(&format!(
                "#EXT-X-RENDITION-REPORT:URI=\"{}\",LAST-MSN={}",
                rr.uri, rr.last_msn
            ));
            if let Some(lp) = rr.last_part {
                s.push_str(&format!(",LAST-PART={lp}"));
            }
            render_attribute_list(&mut s, &rr.extra_attrs);
            s.push('\n');
        }

        if self.endlist {
            s.push_str("#EXT-X-ENDLIST\n");
        }

        Ok(s)
    }

    /// Parse an RFC 8216bis `#EXTM3U` Media Playlist — the symmetric inverse
    /// of [`Self::to_m3u8`]. See the module docs for the recognized-tag list
    /// and the documented modeling gaps.
    ///
    /// Unrecognized `#EXT-...` tags are preserved verbatim into
    /// [`Self::extra_tags`] rather than erroring (forward-compat); a
    /// non-`#EXT` comment line (RFC 8216 §4.1) is silently ignored. A known
    /// tag with a missing required attribute or an unparsable value returns
    /// [`crate::Error::HlsParse`].
    /// Parse a Media Playlist under `limits`.
    ///
    /// # Errors
    /// [`crate::Error::TooLarge`] when the input or its segment count exceeds
    /// a bound; [`crate::Error::HlsParse`] for a known tag with a missing
    /// required attribute or an unparsable value.
    pub fn parse(input: &str, limits: &crate::limits::Limits) -> Result<Self> {
        Self::parse_with_options(input, limits, &ParseOptions::default())
    }

    /// Parse a Media Playlist under `limits`, with [`ParseOptions`] naming
    /// vendor tags that apply to one segment instead of the whole playlist.
    ///
    /// A tag named in [`ParseOptions::segment_scoped_tags`] is attached to the
    /// following segment's [`MediaSegment::pre_tags`] (the same treatment
    /// `#EXT-X-KEY` and `#EXT-X-DATERANGE` get), so it re-renders in that
    /// segment's position. With default options this is exactly
    /// [`Self::parse`].
    ///
    /// # Errors
    /// As [`Self::parse`].
    pub fn parse_with_options(
        input: &str,
        limits: &crate::limits::Limits,
        options: &ParseOptions,
    ) -> Result<Self> {
        if input.len() > limits.max_playlist_bytes {
            return Err(Error::TooLarge {
                what: "playlist bytes",
                len: input.len(),
                max: limits.max_playlist_bytes,
            });
        }
        // `0` (not `1`): distinguishes "no #EXT-X-VERSION line was present
        // on the wire at all" from "the wire explicitly said version 1",
        // so a fully-untagged input round-trips back to no tag rather than
        // gaining one (see `effective_version`/issue #871).
        let mut version: u8 = 0;
        let mut saw_version = false;
        let mut target_duration: Option<u32> = None;
        let mut msn = MediaSequence::ZERO;
        let mut discontinuity_sequence: u64 = 0;
        let mut saw_discontinuity_sequence = false;
        let mut iframes_only = false;
        let mut endlist = false;
        let mut pending_title: Option<String> = None;
        let mut extra_tags: Vec<String> = Vec::new();
        let mut segments: Vec<MediaSegment> = Vec::new();
        let mut rendition_reports: Vec<RenditionReport> = Vec::new();
        // The reports without LAST-MSN, which state this playlist's own.
        let mut reports_at_own_edge: Vec<usize> = Vec::new();
        let mut skip: Option<SkipInfo> = None;
        let mut saw_extm3u = false;
        // §4.4.2/§4.4.3.5 accumulators (issue #872).
        let mut independent_segments = false;
        let mut start: Option<StartPoint> = None;
        let mut defines: Vec<Define> = Vec::new();
        let mut playlist_type: Option<PlaylistType> = None;

        // Low-Latency HLS accumulators.
        let mut part_target: Option<DecimalSeconds> = None;
        let mut part_hold_back: Option<DecimalSeconds> = None;
        let mut can_skip_until: Option<DecimalSeconds> = None;
        let mut can_skip_dateranges = false;
        let mut hold_back: Option<DecimalSeconds> = None;
        // RFC 8216bis §4.4.3.8: absent CAN-BLOCK-RELOAD (or an absent
        // #EXT-X-SERVER-CONTROL tag entirely) means the server does NOT
        // support Blocking Playlist Reload — default false, not the
        // `LowLatencyConfig::default()` convenience value of true.
        let mut can_block_reload = false;
        let mut preload_hints: Vec<PreloadHint> = Vec::new();
        let mut saw_ll_tag = false;
        let mut sc_extra_attrs: Vec<(String, AttrValue)> = Vec::new();
        let mut pi_extra_attrs: Vec<(String, AttrValue)> = Vec::new();

        // Per-segment pending state, reset each time a bare URI line closes
        // a segment.
        let mut current_map: Option<SharedMap> = None;
        let mut pending_discontinuous = false;
        let mut pending_byte_range: Option<SubRange> = None;
        let mut pending_byte_range_line: Option<DanglingLine> = None;
        let mut pending_parts: Vec<PartSpec> = Vec::new();
        let mut pending_duration: Option<DecimalSeconds> = None;
        let mut pending_extinf_line: Option<DanglingLine> = None;
        // §4.4.4.7/§4.4.4.8 per-segment state (issue #872): GAP applies only
        // to the next segment; BITRATE carries forward like MAP.
        let mut pending_gap = false;
        let mut current_bitrate: Option<u64> = None;
        // Segment-scoped unmodeled tags accumulated for the next segment
        // (audit BH-W5, issue #1111).
        let mut pending_pre_tags: Vec<String> = Vec::new();
        // Segment-scoped tags seen after at least one pending part (issue
        // #3931): position-bearing, so a tag between two parts keeps its
        // place.
        let mut pending_trailing_tags: Vec<OpenTag> = Vec::new();
        // Typed `#EXT-X-PROGRAM-DATE-TIME` for the next segment (issue #1423).
        let mut pending_program_date_time: Option<ProgramDateTime> = None;
        let mut diagnostics: Vec<ParseDiagnostic> = Vec::new();
        let mut started_date_ranges: BTreeSet<String> = BTreeSet::new();
        // The `#EXT-X-MAP` line written before the pending segment, if any:
        // where it stood among `pending_pre_tags`, and its value. Only the
        // last line before a segment counts (RFC 8216bis §4.4.4.5: a map tag
        // applies until the next EXT-X-MAP tag), and where that line stands
        // relative to the key lines after it decides which of them encrypt
        // the initialization section (RFC 8216bis §4.4.4.4). `None` once a
        // segment has claimed the line.
        let mut pending_map_line: Option<usize> = None;
        let mut pending_map: Option<SharedMap> = None;

        for (idx, raw_line) in input.lines().enumerate() {
            let line_no = idx + 1;
            let mut line = raw_line.trim_end_matches('\r');
            if line_no == 1 {
                line = line.strip_prefix('\u{feff}').unwrap_or(line);
            }
            let line = line.trim();
            if line.is_empty() {
                continue;
            }

            if let Ok(range) = DateRange::parse_tag_line(line) {
                if range.start().is_some() {
                    started_date_ranges.insert(range.id().to_string());
                } else if !started_date_ranges.contains(range.id()) {
                    diagnostics.push(ParseDiagnostic {
                        kind: ParseDiagnosticKind::DateRangeWithoutStartDate,
                        line_no,
                        line: line.to_string(),
                    });
                }
            }

            if line == "#EXTM3U" {
                saw_extm3u = true;
            } else if let Some(rest) = line.strip_prefix("#EXT-X-VERSION:") {
                if saw_version {
                    diagnostics.push(ParseDiagnostic {
                        kind: ParseDiagnosticKind::DuplicateVersion,
                        line_no,
                        line: line.to_string(),
                    });
                }
                saw_version = true;
                version = parse_decimal_int(rest, line_no, line, "EXT-X-VERSION")?;
            } else if let Some(rest) = line.strip_prefix("#EXT-X-TARGETDURATION:") {
                target_duration = Some(parse_decimal_int(
                    rest,
                    line_no,
                    line,
                    "EXT-X-TARGETDURATION",
                )?);
            } else if let Some(rest) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
                msn = MediaSequence::new(parse_decimal_int(
                    rest,
                    line_no,
                    line,
                    "EXT-X-MEDIA-SEQUENCE",
                )?);
            } else if let Some(rest) = line.strip_prefix("#EXT-X-DISCONTINUITY-SEQUENCE:") {
                discontinuity_sequence =
                    parse_decimal_int(rest, line_no, line, "EXT-X-DISCONTINUITY-SEQUENCE")?;
                saw_discontinuity_sequence = true;
            } else if line == EXT_X_IFRAMES_ONLY_TAG {
                iframes_only = true;
            } else if line == "#EXT-X-INDEPENDENT-SEGMENTS" {
                independent_segments = true;
            } else if let Some(rest) = line.strip_prefix("#EXT-X-START:") {
                start = Some(parse_start(rest, line_no, line)?);
            } else if let Some(rest) = line.strip_prefix("#EXT-X-DEFINE:") {
                defines.push(parse_define(rest, line_no, line)?);
            } else if let Some(rest) = line.strip_prefix("#EXT-X-PLAYLIST-TYPE:") {
                playlist_type = Some(match rest.trim() {
                    "EVENT" => PlaylistType::Event,
                    "VOD" => PlaylistType::Vod,
                    other => {
                        return Err(Error::hls_parse(
                            line_no,
                            line,
                            format!("EXT-X-PLAYLIST-TYPE value {other:?} is neither EVENT nor VOD"),
                        ));
                    }
                });
            } else if line == "#EXT-X-ENDLIST" {
                endlist = true;
            } else if line == "#EXT-X-DISCONTINUITY" {
                pending_discontinuous = true;
            } else if line == "#EXT-X-GAP" {
                pending_gap = true;
            } else if let Some(rest) = line.strip_prefix("#EXT-X-BITRATE:") {
                current_bitrate = Some(parse_decimal_int(rest, line_no, line, "EXT-X-BITRATE")?);
            } else if let Some(rest) = line.strip_prefix("#EXT-X-BYTERANGE:") {
                if let Some(dangling) = pending_byte_range_line.take() {
                    place_dangling_line(
                        &mut pending_pre_tags,
                        &mut pending_trailing_tags,
                        &dangling,
                        pending_extinf_line.as_mut(),
                        &mut pending_map_line,
                    );
                    diagnostics.push(dangling.into_diagnostic());
                }
                pending_byte_range = Some(SubRange::parse(rest, line_no, line)?);
                pending_byte_range_line = Some(DanglingLine::new(
                    line_no,
                    line,
                    pending_pre_tags.len(),
                    pending_parts.len(),
                ));
            } else if let Some(rest) = line.strip_prefix(EXT_X_MAP_PREFIX) {
                let map = SharedMap::new(parse_map_tag(rest, line_no, line)?);
                pending_map_line = Some(pending_pre_tags.len());
                pending_map = Some(map.clone());
                current_map = Some(map);
            } else if let Some(rest) = line.strip_prefix("#EXTINF:") {
                if let Some(dangling) = pending_extinf_line.take() {
                    place_dangling_line(
                        &mut pending_pre_tags,
                        &mut pending_trailing_tags,
                        &dangling,
                        pending_byte_range_line.as_mut(),
                        &mut pending_map_line,
                    );
                    diagnostics.push(dangling.into_diagnostic());
                }
                let (dur_str, title) = match rest.split_once(',') {
                    Some((dur, title)) => (dur, title),
                    None => (rest, ""),
                };
                pending_duration = Some(parse_decimal_seconds(
                    dur_str,
                    line_no,
                    line,
                    "EXTINF duration",
                )?);
                pending_extinf_line = Some(DanglingLine::new(
                    line_no,
                    line,
                    pending_pre_tags.len(),
                    pending_parts.len(),
                ));
                // Audit BH-W11 (issue #1111): the title after the comma
                // (RFC 8216bis §4.4.4.1) is part of the tag, so keep it —
                // it used to be split off and thrown away.
                pending_title = (!title.is_empty()).then(|| title.to_string());
            } else if let Some(rest) = line.strip_prefix("#EXT-X-PART-INF:") {
                let (attrs, quoted) = attributes_strict(rest)?;
                if let Some(v) = attrs.get("PART-TARGET") {
                    part_target = Some(parse_decimal_seconds(v, line_no, line, "PART-TARGET")?);
                }
                merge_extra_attrs(
                    &mut pi_extra_attrs,
                    filter_extra_attrs(&attrs, &["PART-TARGET"], &quoted)?,
                );
                saw_ll_tag = true;
            } else if let Some(rest) = line.strip_prefix("#EXT-X-SERVER-CONTROL:") {
                let (attrs, quoted) = attributes_strict(rest)?;
                if let Some(v) = attrs.get("PART-HOLD-BACK") {
                    part_hold_back =
                        Some(parse_decimal_seconds(v, line_no, line, "PART-HOLD-BACK")?);
                }
                if let Some(v) = attrs.get("CAN-SKIP-UNTIL") {
                    can_skip_until =
                        Some(parse_decimal_seconds(v, line_no, line, "CAN-SKIP-UNTIL")?);
                }
                can_skip_dateranges = attr_yes(&attrs, "CAN-SKIP-DATERANGES");
                can_block_reload = attr_yes(&attrs, "CAN-BLOCK-RELOAD");
                if let Some(v) = attrs.get("HOLD-BACK") {
                    hold_back = Some(parse_decimal_seconds(v, line_no, line, "HOLD-BACK")?);
                }
                merge_extra_attrs(
                    &mut sc_extra_attrs,
                    filter_extra_attrs(
                        &attrs,
                        &[
                            "PART-HOLD-BACK",
                            "CAN-SKIP-UNTIL",
                            "CAN-BLOCK-RELOAD",
                            "HOLD-BACK",
                            "CAN-SKIP-DATERANGES",
                        ],
                        &quoted,
                    )?,
                );
                saw_ll_tag = true;
            } else if let Some(rest) = line.strip_prefix("#EXT-X-PART:") {
                let (attrs, quoted) = attributes_strict(rest)?;
                let uri = require_attr(&attrs, "URI", line_no, line, "EXT-X-PART")?;
                let duration_str = attrs.get("DURATION").ok_or_else(|| {
                    Error::hls_parse(
                        line_no,
                        line,
                        "EXT-X-PART missing required DURATION attribute".to_string(),
                    )
                })?;
                let duration =
                    parse_decimal_seconds(duration_str, line_no, line, "EXT-X-PART DURATION")?;
                let independent = attr_yes(&attrs, "INDEPENDENT");
                let gap = attr_yes(&attrs, "GAP");
                let byte_range = attrs
                    .get("BYTERANGE")
                    .map(|v| SubRange::parse(v, line_no, line))
                    .transpose()?;
                let extra_attrs = filter_extra_attrs(
                    &attrs,
                    &["URI", "DURATION", "INDEPENDENT", "GAP", "BYTERANGE"],
                    &quoted,
                )?;
                pending_parts.push(PartSpec {
                    uri,
                    duration,
                    independent,
                    byte_range,
                    gap,
                    extra_attrs,
                });
                saw_ll_tag = true;
            } else if let Some(rest) = line.strip_prefix("#EXT-X-PRELOAD-HINT:") {
                match parse_preload_hint(rest, line_no, line) {
                    Ok(Some(hint)) => {
                        preload_hints.push(hint);
                        saw_ll_tag = true;
                    }
                    Ok(None) => extra_tags.push(line.to_string()),
                    Err(_) => {
                        extra_tags.push(line.to_string());
                        diagnostics.push(ParseDiagnostic {
                            kind: ParseDiagnosticKind::InvalidPreloadHint,
                            line_no,
                            line: line.to_string(),
                        });
                    }
                }
            } else if let Some(rest) = line.strip_prefix("#EXT-X-RENDITION-REPORT:") {
                match parse_rendition_report(rest, line_no, line) {
                    Ok((report, states_last_msn)) => {
                        if !states_last_msn {
                            reports_at_own_edge.push(rendition_reports.len());
                        }
                        rendition_reports.push(report);
                    }
                    Err(_) => {
                        extra_tags.push(line.to_string());
                        diagnostics.push(ParseDiagnostic {
                            kind: ParseDiagnosticKind::InvalidRenditionReport,
                            line_no,
                            line: line.to_string(),
                        });
                    }
                }
            } else if let Some(rest) = line.strip_prefix("#EXT-X-SKIP:") {
                let (attrs, quoted) = attributes_strict(rest)?;
                let skipped_segments_str =
                    require_attr(&attrs, "SKIPPED-SEGMENTS", line_no, line, "EXT-X-SKIP")?;
                let skipped_segments =
                    parse_decimal_int(&skipped_segments_str, line_no, line, "SKIPPED-SEGMENTS")?;
                let removed = attrs.get("RECENTLY-REMOVED-DATERANGES");
                let states_removed_dateranges = removed.is_some();
                let recently_removed_daterange_ids = removed
                    .map(|v| {
                        v.split('\t')
                            .filter(|s| !s.is_empty())
                            .map(ToString::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                let extra_attrs = filter_extra_attrs(
                    &attrs,
                    &["SKIPPED-SEGMENTS", "RECENTLY-REMOVED-DATERANGES"],
                    &quoted,
                )?;
                skip = Some(SkipInfo {
                    skipped_segments,
                    recently_removed_daterange_ids,
                    states_removed_dateranges,
                    extra_attrs,
                });
            } else if let Some(rest) = line.strip_prefix("#EXT-X-PROGRAM-DATE-TIME:") {
                // A value that is not an ISO 8601 date-time does not fail the playlist: it is
                // reported, and its line is kept verbatim so a render reproduces it.
                match ProgramDateTime::parse(rest.trim()) {
                    Ok(pdt) => pending_program_date_time = Some(pdt),
                    Err(_) => {
                        diagnostics.push(ParseDiagnostic {
                            kind: ParseDiagnosticKind::InvalidProgramDateTime,
                            line_no,
                            line: line.to_string(),
                        });
                        push_pre_tag(
                            line,
                            &mut pending_pre_tags,
                            pending_parts.len(),
                            &mut pending_trailing_tags,
                        );
                    }
                }
            } else if line.starts_with("#EXT") {
                // A well-formed but unrecognized tag: preserve verbatim
                // (forward-compat) rather than error or drop. A
                // segment-defining tag (`EXT-X-KEY`/`EXT-X-PROGRAM-DATE-TIME`/
                // `EXT-X-DATERANGE`/`EXT-X-CUE-*`) is attached to the
                // *following* segment so it re-renders in place; everything
                // else is playlist-level and goes in the header block
                // (audit BH-W5, issue #1111).
                if is_segment_defining_tag(line) || options.is_segment_scoped(tag_name(line)) {
                    push_pre_tag(
                        line,
                        &mut pending_pre_tags,
                        pending_parts.len(),
                        &mut pending_trailing_tags,
                    );
                } else {
                    extra_tags.push(line.to_string());
                }
            } else if line.starts_with('#') {
                // RFC 8216 §4.1: a non-"#EXT" '#' line is a comment — ignore.
            } else {
                // A bare (non-'#') line is always a Media Segment URI; parts
                // have no URI line of their own (their URI is an attribute).
                let duration = pending_duration.take().ok_or_else(|| {
                    Error::hls_parse(
                        line_no,
                        line,
                        "media segment URI with no preceding #EXTINF".to_string(),
                    )
                })?;
                if segments.len() >= limits.max_segments {
                    return Err(Error::TooLarge {
                        what: "media segments",
                        len: segments.len() + 1,
                        max: limits.max_segments,
                    });
                }
                // A closed segment's record has one pre-tag block rendered
                // before its parts, so the positional records only describe
                // the still-open segment (issue #3931).
                pending_trailing_tags.clear();
                let map = claim_map_line(&current_map, &mut pending_map, &mut pending_map_line);
                segments.push(MediaSegment {
                    uri: line.to_string(),
                    duration,
                    discontinuous: core::mem::take(&mut pending_discontinuous),
                    parts: core::mem::take(&mut pending_parts),
                    byte_range: pending_byte_range.take(),
                    map,
                    gap: core::mem::take(&mut pending_gap),
                    bitrate: current_bitrate,
                    title: pending_title.take(),
                    pre_tags: core::mem::take(&mut pending_pre_tags),
                    program_date_time: pending_program_date_time.take(),
                });
                pending_extinf_line = None;
                pending_byte_range_line = None;
            }
        }

        if !saw_extm3u {
            return Err(Error::hls_parse(
                1,
                "",
                "missing #EXTM3U header".to_string(),
            ));
        }
        let target_duration = target_duration.ok_or_else(|| {
            Error::hls_parse(0, "", "missing required #EXT-X-TARGETDURATION".to_string())
        })?;

        let mut leftover = [pending_extinf_line, pending_byte_range_line]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>();
        leftover.sort_by_key(|dangling| (dangling.at, dangling.line_no));
        for index in 0..leftover.len() {
            let dangling = leftover[index].clone();
            place_dangling_line(
                &mut pending_pre_tags,
                &mut pending_trailing_tags,
                &dangling,
                leftover.get_mut(index + 1),
                &mut pending_map_line,
            );
            diagnostics.push(dangling.into_diagnostic());
        }

        // Any parts accumulated but never closed by a following #EXTINF/URI
        // are the in-progress (open) segment at the live edge
        // (RFC 8216bis §4.4.4.9).
        let open_segment = if pending_parts.is_empty()
            && pending_pre_tags.is_empty()
            && pending_trailing_tags.is_empty()
            && pending_program_date_time.is_none()
            && !pending_discontinuous
        {
            None
        } else {
            let open = OpenSegment::new(core::mem::take(&mut pending_parts));
            let open = match claim_map_line(&current_map, &mut pending_map, &mut pending_map_line) {
                Some(map) if !open.parts.is_empty() => open.with_map(map),
                _ => open,
            };
            Some(OpenSegment {
                pre_tags: core::mem::take(&mut pending_pre_tags),
                trailing_tags: core::mem::take(&mut pending_trailing_tags),
                program_date_time: pending_program_date_time.take(),
                discontinuous: core::mem::take(&mut pending_discontinuous),
                ..open
            })
        };

        diagnostics.sort_by(|a, b| (a.kind.name(), a.line_no).cmp(&(b.kind.name(), b.line_no)));

        if !reports_at_own_edge.is_empty() {
            let listed = skip
                .as_ref()
                .map_or(0, |skip| skip.skipped_segments)
                .saturating_add(segments.len() as u64);
            let open_has_parts = open_segment
                .as_ref()
                .is_some_and(|open| !open.parts.is_empty());
            let behind_first = if open_has_parts {
                listed
            } else {
                listed.saturating_sub(1)
            };
            let own_edge = MediaSequence::new(msn.value().saturating_add(behind_first));
            for index in reports_at_own_edge {
                rendition_reports[index].last_msn = own_edge;
            }
        }

        let low_latency = if saw_ll_tag {
            let first = preload_hints
                .iter()
                .position(|hint| hint.hint_type == PreloadHintType::Part)
                .unwrap_or_default();
            let hint = (!preload_hints.is_empty()).then(|| preload_hints.remove(first));
            let (preload_hint_byte_range_start, preload_hint_byte_range_length) = hint
                .as_ref()
                .map_or((None, None), |h| (h.byte_range_start, h.byte_range_length));
            let preload_hint_type = hint.as_ref().map(|h| h.hint_type).unwrap_or_default();
            let (preload_hint_part, ph_extra_attrs) =
                hint.map_or((None, Vec::new()), |h| (Some(h.uri), h.extra_attrs));
            let mut config = LowLatencyConfig {
                part_target,
                part_hold_back,
                preload_hint_part,
                preload_hint_type,
                preload_hint_byte_range_start,
                preload_hint_byte_range_length,
                other_preload_hints: preload_hints,
                can_skip_until,
                can_block_reload,
                sc_extra_attrs,
                pi_extra_attrs,
                ph_extra_attrs,
                hold_back,
                can_skip_dateranges,
            };
            // A stated value becomes the one a render would write; an absent
            // one stays absent.
            if config.part_hold_back.is_some() {
                config.part_hold_back = config.effective_part_hold_back();
            }
            Some(config)
        } else {
            None
        };

        Ok(MediaPlaylist {
            version,
            target_duration,
            msn,
            diagnostics,
            discontinuity_sequence,
            always_emit_discontinuity_sequence: saw_discontinuity_sequence,
            segments,
            open_segment,
            endlist,
            extra_tags,
            low_latency,
            iframes_only,
            rendition_reports,
            skip,
            independent_segments,
            start,
            defines,
            playlist_type,
        })
    }
}

/// The map handle for the segment being closed: the map line written before
/// it, with the position of that line, or the carried-forward map with no
/// line of its own. The line is claimed by the first segment that closes
/// after it, so a later segment that only inherits the map does not restate
/// the previous segment's position.
fn claim_map_line(
    current: &Option<SharedMap>,
    pending_map: &mut Option<SharedMap>,
    pending_map_line: &mut Option<usize>,
) -> Option<SharedMap> {
    let at = pending_map_line.take();
    match (pending_map.take(), at) {
        (Some(map), Some(at)) => Some(map.with_map_position(Some(at))),
        (_, _) => current.clone(),
    }
}

fn push_pre_tag(line: &str, tags: &mut Vec<String>, parts_len: usize, trailing: &mut Vec<OpenTag>) {
    tags.push(line.to_string());
    if parts_len > 0 {
        trailing.push(OpenTag {
            pre_tag_index: tags.len() - 1,
            parts_before: parts_len,
        });
    }
}

/// `None` for a `TYPE` this crate does not know, which a client ignores
/// (RFC 8216bis §6.3.8).
fn parse_preload_hint(rest: &str, line_no: usize, line: &str) -> Result<Option<PreloadHint>> {
    let (attrs, quoted) = attributes_strict(rest)?;
    let hint_type = match attrs.get("TYPE").map(String::as_str) {
        Some("PART") | None => PreloadHintType::Part,
        Some("MAP") => PreloadHintType::Map,
        Some(_) => return Ok(None),
    };
    let uri = require_attr(&attrs, "URI", line_no, line, "EXT-X-PRELOAD-HINT")?;
    let number = |name: &'static str| {
        attrs
            .get(name)
            .map(|v| parse_decimal_int(v, line_no, line, name))
            .transpose()
    };
    Ok(Some(PreloadHint {
        hint_type,
        uri,
        byte_range_start: number("BYTERANGE-START")?,
        byte_range_length: number("BYTERANGE-LENGTH")?,
        extra_attrs: filter_extra_attrs(
            &attrs,
            &["TYPE", "URI", "BYTERANGE-START", "BYTERANGE-LENGTH"],
            &quoted,
        )?,
    }))
}

/// The report, and whether it states its `LAST-MSN`: a server may leave out an
/// attribute whose value is that of the playlist the report is in (RFC 8216bis
/// §4.4.5.4).
fn parse_rendition_report(
    rest: &str,
    line_no: usize,
    line: &str,
) -> Result<(RenditionReport, bool)> {
    let (attrs, quoted) = attributes_strict(rest)?;
    let uri = require_attr(&attrs, "URI", line_no, line, "EXT-X-RENDITION-REPORT")?;
    let last_msn = attrs
        .get("LAST-MSN")
        .map(|v| parse_decimal_int(v, line_no, line, "LAST-MSN").map(MediaSequence::new))
        .transpose()?;
    let last_part = attrs
        .get("LAST-PART")
        .map(|v| parse_decimal_int(v, line_no, line, "LAST-PART").map(PartIndex::new))
        .transpose()?;
    let report = RenditionReport {
        uri,
        last_msn: last_msn.unwrap_or_default(),
        last_part,
        extra_attrs: filter_extra_attrs(&attrs, &["URI", "LAST-MSN", "LAST-PART"], &quoted)?,
    };
    Ok((report, last_msn.is_some()))
}

fn attr_yes(attrs: &alloc::collections::BTreeMap<String, String>, key: &str) -> bool {
    attrs.get(key).is_some_and(|value| value == "YES")
}
