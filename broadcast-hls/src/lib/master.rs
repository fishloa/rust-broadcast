use super::*;

impl MasterPlaylist {
    /// Render this master playlist as an RFC 8216 `#EXTM3U` string.
    ///
    /// After the regular `#EXT-X-STREAM-INF` variant lines, emits one
    /// `#EXT-X-I-FRAME-STREAM-INF` line per entry in
    /// [`Self::iframe_variants`] (RFC 8216 §4.3.4.3).  The URI is rendered
    /// as an attribute on the tag line itself — *not* on a following line.
    /// # Errors
    ///
    /// A field this crate renders inside an RFC 8216 §4.2 quoted-string
    /// or as a URI — a variant/I-frame-variant URI, a `CODECS`, a
    /// `#EXT-X-CONTENT-STEERING` `SERVER-URI`/`PATHWAY-ID`, a
    /// `#EXT-X-SESSION-DATA` `DATA-ID`/`VALUE`/`URI`/`LANGUAGE`, a
    /// `#EXT-X-SESSION-KEY` `URI`/`KEYFORMAT`/`KEYFORMATVERSIONS`, a
    /// `#EXT-X-DEFINE` `NAME`/`VALUE` — that contains `"`, CR or LF is
    /// rejected before any of it reaches the output (audit BH-W7, issue
    /// #1111): those three are forbidden in a quoted-string, and a
    /// newline would let a value inject a tag line into the playlist.
    pub fn to_m3u8(&self) -> Result<String> {
        self.validate_for_render()?;
        let mut s = String::new();
        s.push_str("#EXTM3U\n");
        if let Some(version) = self.effective_version() {
            s.push_str(&format!("#EXT-X-VERSION:{version}\n"));
        }

        for tag in &self.extra_tags {
            s.push_str(tag);
            s.push('\n');
        }

        // #EXT-X-MEDIA renditions (RFC 8216bis §4.4.6.1), before variants.
        for m in &self.media {
            s.push_str("#EXT-X-MEDIA:TYPE=");
            s.push_str(m.media_type.name());
            if let Some(uri) = &m.uri {
                validate_uri(uri, "EXT-X-MEDIA URI")?;
                s.push_str(&format!(",URI=\"{uri}\""));
            }
            s.push_str(&format!(",GROUP-ID=\"{}\"", m.group_id));
            if let Some(l) = &m.language {
                validate_quoted_string(l, "EXT-X-MEDIA LANGUAGE")?;
                s.push_str(&format!(",LANGUAGE=\"{l}\""));
            }
            if let Some(l) = &m.assoc_language {
                validate_quoted_string(l, "EXT-X-MEDIA ASSOC-LANGUAGE")?;
                s.push_str(&format!(",ASSOC-LANGUAGE=\"{l}\""));
            }
            validate_quoted_string(&m.name, "EXT-X-MEDIA NAME")?;
            s.push_str(&format!(",NAME=\"{}\"", m.name));
            if let Some(sri) = &m.stable_rendition_id {
                validate_quoted_string(sri, "EXT-X-MEDIA STABLE-RENDITION-ID")?;
                s.push_str(&format!(",STABLE-RENDITION-ID=\"{sri}\""));
            }
            s.push_str(&format!(
                ",DEFAULT={}",
                if m.default { "YES" } else { "NO" }
            ));
            if m.autoselect || !m.default {
                s.push_str(&format!(
                    ",AUTOSELECT={}",
                    if m.autoselect { "YES" } else { "NO" }
                ));
            }
            if m.forced {
                s.push_str(",FORCED=YES");
            } else if m.media_type == MediaType::Subtitles {
                // Preserve explicit NO for subtitles to mirror fixtures? Keep NO always for losslessness.
                s.push_str(",FORCED=NO");
            }
            if let Some(ii) = &m.instream_id {
                let v = ii.render();
                validate_quoted_string(&v, "EXT-X-MEDIA INSTREAM-ID")?;
                s.push_str(&format!(",INSTREAM-ID=\"{v}\""));
            }
            if let Some(bd) = m.bit_depth {
                s.push_str(&format!(",BIT-DEPTH={bd}"));
            }
            if let Some(sr) = m.sample_rate {
                s.push_str(&format!(",SAMPLE-RATE={sr}"));
            }
            if !m.characteristics.is_empty() {
                let joined = m.characteristics.join(",");
                validate_quoted_string(&joined, "EXT-X-MEDIA CHARACTERISTICS")?;
                s.push_str(&format!(",CHARACTERISTICS=\"{joined}\""));
            }
            if let Some(ch) = &m.channels {
                validate_quoted_string(ch, "EXT-X-MEDIA CHANNELS")?;
                s.push_str(&format!(",CHANNELS=\"{ch}\""));
            }
            render_attribute_list(&mut s, &m.extra_attrs);
            s.push('\n');
        }

        // §4.4.2 tags (issue #872).
        if self.independent_segments {
            s.push_str("#EXT-X-INDEPENDENT-SEGMENTS\n");
        }
        for def in &self.defines {
            push_define_line(&mut s, def)?;
        }
        if let Some(start) = &self.start {
            push_start_line(&mut s, start);
        }
        // §4.4.6.4/.5/.6 Multivariant Playlist tags (issue #872).
        for sk in &self.session_keys {
            push_session_key_line(&mut s, sk)?;
        }
        for sd in &self.session_data {
            push_session_data_line(&mut s, sd)?;
        }
        if let Some(cs) = &self.content_steering {
            validate_uri(&cs.server_uri, "EXT-X-CONTENT-STEERING SERVER-URI")?;
            s.push_str(&format!(
                "#EXT-X-CONTENT-STEERING:SERVER-URI=\"{}\"",
                cs.server_uri
            ));
            if let Some(pid) = &cs.pathway_id {
                validate_quoted_string(pid, "EXT-X-CONTENT-STEERING PATHWAY-ID")?;
                s.push_str(&format!(",PATHWAY-ID=\"{pid}\""));
            }
            render_attribute_list(&mut s, &cs.extra_attrs);
            s.push('\n');
        }

        for var in &self.variants {
            s.push_str(&format!("#EXT-X-STREAM-INF:BANDWIDTH={}", var.bandwidth));
            // RFC 8216bis §4.4.6.2: AVERAGE-BANDWIDTH renders immediately
            // after BANDWIDTH; an absent value renders nothing.
            if let Some(avg) = var.average_bandwidth {
                s.push_str(&format!(",AVERAGE-BANDWIDTH={avg}"));
            }
            // Audit BH-W6 (issue #1111): CODECS is optional on the tag line,
            // so an absent attribute renders nothing rather than the invalid
            // empty `CODECS=""`.
            if let Some(codecs) = &var.codecs {
                validate_quoted_string(codecs, "EXT-X-STREAM-INF CODECS")?;
                s.push_str(&format!(",CODECS=\"{codecs}\""));
            }
            if let Some((w, h)) = var.resolution {
                s.push_str(&format!(",RESOLUTION={w}x{h}"));
            }
            // Apple HLS authoring specification item 9.15 / RFC 8216bis
            // §4.4.6.2: FRAME-RATE renders after RESOLUTION as an exact
            // 3-decimal millihertz value.
            if let Some(frame_rate) = var.frame_rate {
                s.push_str(&format!(",FRAME-RATE={frame_rate}"));
            }
            if let Some(g) = &var.audio {
                validate_quoted_string(g, "EXT-X-STREAM-INF AUDIO")?;
                s.push_str(&format!(",AUDIO=\"{g}\""));
            }
            if let Some(g) = &var.video {
                validate_quoted_string(g, "EXT-X-STREAM-INF VIDEO")?;
                s.push_str(&format!(",VIDEO=\"{g}\""));
            }
            if let Some(g) = &var.subtitles {
                validate_quoted_string(g, "EXT-X-STREAM-INF SUBTITLES")?;
                s.push_str(&format!(",SUBTITLES=\"{g}\""));
            }
            match &var.closed_captions {
                Some(ClosedCaptionsRef::Group(g)) => {
                    validate_quoted_string(g, "EXT-X-STREAM-INF CLOSED-CAPTIONS")?;
                    s.push_str(&format!(",CLOSED-CAPTIONS=\"{g}\""));
                }
                Some(ClosedCaptionsRef::None) => {
                    s.push_str(",CLOSED-CAPTIONS=NONE");
                }
                None => {}
            }
            render_attribute_list(&mut s, &var.extra_attrs);
            s.push('\n');
            validate_uri(&var.uri, "variant URI")?;
            s.push_str(&var.uri);
            s.push('\n');
        }

        // I-frame-only renditions — RFC 8216 §4.3.4.3.
        // URI is an attribute on the tag line, not a following URI line.
        for iv in &self.iframe_variants {
            s.push_str(&format!(
                "#EXT-X-I-FRAME-STREAM-INF:BANDWIDTH={}",
                iv.bandwidth
            ));
            // RFC 8216bis §4.4.6.2: AVERAGE-BANDWIDTH renders immediately
            // after BANDWIDTH; an absent value renders nothing.
            if let Some(avg) = iv.average_bandwidth {
                s.push_str(&format!(",AVERAGE-BANDWIDTH={avg}"));
            }
            if let Some(c) = &iv.codecs {
                s.push_str(&format!(",CODECS=\"{c}\""));
            }
            if let Some((w, h)) = iv.resolution {
                s.push_str(&format!(",RESOLUTION={w}x{h}"));
            }
            validate_uri(&iv.uri, "I-frame-variant URI")?;
            if let Some(codecs) = &iv.codecs {
                validate_quoted_string(codecs, "EXT-X-I-FRAME-STREAM-INF CODECS")?;
            }
            render_attribute_list(&mut s, &iv.extra_attrs);
            s.push_str(&format!(",URI=\"{}\"\n", iv.uri));
        }

        Ok(s)
    }

    /// Every `AUDIO`/`VIDEO`/`SUBTITLES`/`CLOSED-CAPTIONS` group an
    /// `#EXT-X-STREAM-INF` names that no `#EXT-X-MEDIA` of the same `TYPE`
    /// declares (RFC 8216bis §4.4.6.2), as `(type, GROUP-ID)` in variant order.
    /// Parse and [`Self::to_m3u8`] both keep such a reference unchanged so a
    /// slightly non-conformant third-party playlist still round-trips; a
    /// validator reports it from here.
    #[must_use]
    pub fn dangling_group_references(&self) -> Vec<(MediaType, String)> {
        let group_exists = |gid: &str, mt: MediaType| -> bool {
            self.media
                .iter()
                .any(|m| m.group_id == gid && m.media_type == mt)
        };
        let mut dangling = Vec::new();
        for v in &self.variants {
            let named = [
                (MediaType::Audio, v.audio.as_ref()),
                (MediaType::Video, v.video.as_ref()),
                (MediaType::Subtitles, v.subtitles.as_ref()),
                (
                    MediaType::ClosedCaptions,
                    match &v.closed_captions {
                        Some(ClosedCaptionsRef::Group(g)) => Some(g),
                        _ => None,
                    },
                ),
            ];
            for (mt, group) in named {
                if let Some(g) = group
                    && !group_exists(g, mt)
                {
                    dangling.push((mt, g.clone()));
                }
            }
        }
        dangling
    }

    /// Reject any field that would be rendered inside an RFC 8216 §4.2
    /// quoted-string or as a URI but contains `"`, CR or LF (audit BH-W7,
    /// issue #1111) — a tag/attribute-list injection vector for a playlist
    /// assembled from external data. Covers every field [`Self::to_m3u8`]
    /// emits; the per-tag renderers re-check the same values, so a caller
    /// that bypasses this method still cannot emit a malformed line.
    fn validate_for_render(&self) -> Result<()> {
        validate_tag_body("playlist-level extra tag", &self.extra_tags)?;
        for def in &self.defines {
            push_define_line(&mut String::new(), def)?;
        }
        if let Some(cs) = &self.content_steering {
            validate_uri(&cs.server_uri, "EXT-X-CONTENT-STEERING SERVER-URI")?;
            if let Some(pid) = &cs.pathway_id {
                validate_quoted_string(pid, "EXT-X-CONTENT-STEERING PATHWAY-ID")?;
            }
        }
        for var in &self.variants {
            validate_uri(&var.uri, "variant URI")?;
            if let Some(codecs) = &var.codecs {
                validate_quoted_string(codecs, "EXT-X-STREAM-INF CODECS")?;
            }
        }
        for iv in &self.iframe_variants {
            validate_uri(&iv.uri, "I-frame-variant URI")?;
            if let Some(codecs) = &iv.codecs {
                validate_quoted_string(codecs, "EXT-X-I-FRAME-STREAM-INF CODECS")?;
            }
        }
        check_rendition_groups(&self.media)?;
        // EXT-X-MEDIA rendition validation (RFC 8216bis §4.4.6.1).
        for m in &self.media {
            if m.group_id.is_empty() {
                return Err(Error::HlsParse {
                    line_no: 0,
                    line: String::new(),
                    reason: "EXT-X-MEDIA GROUP-ID must be non-empty".to_string(),
                });
            }
            validate_quoted_string(&m.group_id, "EXT-X-MEDIA GROUP-ID")?;
            if m.name.is_empty() {
                return Err(Error::HlsParse {
                    line_no: 0,
                    line: String::new(),
                    reason: "EXT-X-MEDIA NAME must be non-empty".to_string(),
                });
            }
            validate_quoted_string(&m.name, "EXT-X-MEDIA NAME")?;
            if m.media_type == MediaType::ClosedCaptions {
                if m.uri.is_some() {
                    return Err(Error::HlsParse {
                        line_no: 0,
                        line: String::new(),
                        reason: "EXT-X-MEDIA URI MUST NOT be present when TYPE is CLOSED-CAPTIONS"
                            .to_string(),
                    });
                }
                if m.instream_id.is_none() {
                    return Err(Error::HlsParse {
                        line_no: 0,
                        line: String::new(),
                        reason: "EXT-X-MEDIA INSTREAM-ID REQUIRED when TYPE is CLOSED-CAPTIONS"
                            .to_string(),
                    });
                }
            } else {
                // URI allowed; instream_id optional
            }
            if m.forced && m.media_type != MediaType::Subtitles {
                return Err(Error::HlsParse {
                    line_no: 0,
                    line: String::new(),
                    reason: "EXT-X-MEDIA FORCED MUST NOT be present unless TYPE is SUBTITLES"
                        .to_string(),
                });
            }
            if m.bit_depth.is_some() && m.media_type != MediaType::Audio {
                return Err(Error::HlsParse {
                    line_no: 0,
                    line: String::new(),
                    reason: "EXT-X-MEDIA BIT-DEPTH MUST NOT be present unless TYPE is AUDIO"
                        .to_string(),
                });
            }
            if m.sample_rate.is_some() && m.media_type != MediaType::Audio {
                return Err(Error::HlsParse {
                    line_no: 0,
                    line: String::new(),
                    reason: "EXT-X-MEDIA SAMPLE-RATE MUST NOT be present unless TYPE is AUDIO"
                        .to_string(),
                });
            }
            if m.channels.is_some() && m.media_type != MediaType::Audio {
                return Err(Error::HlsParse {
                    line_no: 0,
                    line: String::new(),
                    reason: "EXT-X-MEDIA CHANNELS MUST NOT be present unless TYPE is AUDIO"
                        .to_string(),
                });
            }
            if let Some(uri) = &m.uri {
                validate_uri(uri, "EXT-X-MEDIA URI")?;
            }
            if let Some(sri) = &m.stable_rendition_id {
                validate_quoted_string(sri, "EXT-X-MEDIA STABLE-RENDITION-ID")?;
            }
            if let Some(ii) = &m.instream_id {
                let v = ii.render();
                validate_quoted_string(&v, "EXT-X-MEDIA INSTREAM-ID")?;
                let closed_captions = m.media_type == MediaType::ClosedCaptions;
                let cc_form = !matches!(ii, InstreamId::Other(_));
                if closed_captions != cc_form {
                    return Err(Error::InstreamIdTypeMismatch {
                        media_type: m.media_type,
                        value: v,
                    });
                }
                if closed_captions {
                    InstreamId::parse_closed_captions(&v)?;
                }
            }
            if let Some(ch) = &m.channels {
                validate_quoted_string(ch, "EXT-X-MEDIA CHANNELS")?;
            }
        }
        // CLOSED-CAPTIONS=NONE consistency.
        let none_used = self
            .variants
            .iter()
            .any(|v| matches!(v.closed_captions, Some(ClosedCaptionsRef::None)));
        if none_used {
            for v in &self.variants {
                if !matches!(v.closed_captions, Some(ClosedCaptionsRef::None)) {
                    return Err(Error::HlsParse {
                        line_no: 0,
                        line: String::new(),
                        reason:
                            "EXT-X-STREAM-INF CLOSED-CAPTIONS=NONE must be used on all variants"
                                .to_string(),
                    });
                }
            }
        }
        for sk in &self.session_keys {
            push_session_key_line(&mut String::new(), sk)?;
        }
        for sd in &self.session_data {
            push_session_data_line(&mut String::new(), sd)?;
        }
        Ok(())
    }

    /// Parse an RFC 8216 `#EXTM3U` Multivariant (Master) Playlist — the
    /// symmetric inverse of [`Self::to_m3u8`].
    ///
    /// Recognizes `#EXT-X-VERSION`, `#EXT-X-STREAM-INF` + its following URI
    /// line, and `#EXT-X-I-FRAME-STREAM-INF`. `#EXT-X-MEDIA` (alternate
    /// audio/subtitle renditions), `#EXT-X-DEFINE`, and any other
    /// unrecognized `#EXT-...` tag are not modeled with typed fields, but
    /// are preserved verbatim into [`Self::extra_tags`] (forward-compat),
    /// mirroring [`MediaPlaylist::parse`]. A malformed
    /// `#EXT-X-STREAM-INF`/`#EXT-X-I-FRAME-STREAM-INF` (missing required
    /// attribute, unparsable value) or a variant URI with no preceding
    /// `#EXT-X-STREAM-INF` returns [`crate::Error::HlsParse`].
    /// Parse a Master Playlist under `limits`.
    ///
    /// # Errors
    /// [`crate::Error::TooLarge`] when the input exceeds
    /// `limits.max_playlist_bytes`; [`crate::Error::HlsParse`] for a malformed
    /// tag.
    pub fn parse(input: &str, limits: &crate::limits::Limits) -> Result<Self> {
        if input.len() > limits.max_playlist_bytes {
            return Err(Error::TooLarge {
                what: "playlist bytes",
                len: input.len(),
                max: limits.max_playlist_bytes,
            });
        }
        // `0` (not `1`): see the identical comment in `MediaPlaylist::parse`.
        let mut version: u8 = 0;
        let mut variants: Vec<Variant> = Vec::new();
        let mut iframe_variants: Vec<IFrameVariant> = Vec::new();
        let mut media: Vec<MediaRendition> = Vec::new();
        let mut extra_tags: Vec<String> = Vec::new();
        let mut saw_extm3u = false;
        let mut pending_stream_inf: Option<PendingStreamInf> = None;
        // §4.4.2/§4.4.6.4/.5/.6 accumulators (issue #872).
        let mut independent_segments = false;
        let mut start: Option<StartPoint> = None;
        let mut defines: Vec<Define> = Vec::new();
        let mut session_data: Vec<SessionData> = Vec::new();
        let mut session_keys: Vec<SessionKey> = Vec::new();
        let mut content_steering: Option<ContentSteering> = None;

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

            if line == "#EXTM3U" {
                saw_extm3u = true;
            } else if let Some(rest) = line.strip_prefix("#EXT-X-VERSION:") {
                version = parse_decimal_int(rest, line_no, line, "EXT-X-VERSION")?;
            } else if let Some(rest) = line.strip_prefix("#EXT-X-STREAM-INF:") {
                let (attrs, quoted) = attributes_strict(rest)?;
                let bandwidth_str =
                    require_attr(&attrs, "BANDWIDTH", line_no, line, "EXT-X-STREAM-INF")?;
                let bandwidth = parse_decimal_int(&bandwidth_str, line_no, line, "BANDWIDTH")?;
                // RFC 8216bis §4.4.6.2: AVERAGE-BANDWIDTH is a
                // decimal-integer, optional on parse (Apple item 9.14 asks
                // the producer to emit it).
                let average_bandwidth = match attrs.get("AVERAGE-BANDWIDTH") {
                    Some(v) => Some(parse_decimal_int(v, line_no, line, "AVERAGE-BANDWIDTH")?),
                    None => None,
                };
                // RFC 8216bis §4.4.6.2: FRAME-RATE is a decimal-floating-point
                // value, rounded to millihertz (3 decimals) on parse.
                let frame_rate = match attrs.get("FRAME-RATE") {
                    Some(v) => Some(parse_frame_rate(v, line_no, line)?),
                    None => None,
                };
                // Audit BH-W6 (issue #1111): `CODECS` is optional on the tag
                // line, so an absent attribute stays `None` (rendering
                // nothing) instead of becoming an empty, invalid `CODECS=""`.
                let codecs = attrs.get("CODECS").cloned();
                let resolution = match attrs.get("RESOLUTION") {
                    Some(v) => Some(parse_resolution(v, line_no, line)?),
                    None => None,
                };
                let extra_attrs = filter_extra_attrs(
                    &attrs,
                    &[
                        "BANDWIDTH",
                        "AVERAGE-BANDWIDTH",
                        "CODECS",
                        "RESOLUTION",
                        "FRAME-RATE",
                    ],
                    &quoted,
                )?;
                // Audit BH-W9 (issue #1111): `#EXT-X-STREAM-INF` MUST be
                // followed by the URI line of the Variant it describes
                // (RFC 8216bis §4.4.6.2). A second STREAM-INF before that
                // line means the first Variant's URI is missing — the
                // playlist is malformed, and silently overwriting *loses*
                // a variant (which no downstream validator can recover,
                // since the information is gone by the time it sees the
                // parsed struct).
                if pending_stream_inf.is_some() {
                    return Err(Error::HlsParse {
                        line_no,
                        line: line.to_string(),
                        reason: "second #EXT-X-STREAM-INF before the first Variant's URI \
                                 line (RFC 8216bis §4.4.6.2)"
                            .to_string(),
                    });
                }
                pending_stream_inf = Some((
                    bandwidth,
                    average_bandwidth,
                    frame_rate,
                    codecs,
                    resolution,
                    extra_attrs,
                ));
            } else if let Some(rest) = line.strip_prefix("#EXT-X-I-FRAME-STREAM-INF:") {
                let (attrs, quoted) = attributes_strict(rest)?;
                let bandwidth_str = require_attr(
                    &attrs,
                    "BANDWIDTH",
                    line_no,
                    line,
                    "EXT-X-I-FRAME-STREAM-INF",
                )?;
                let bandwidth = parse_decimal_int(&bandwidth_str, line_no, line, "BANDWIDTH")?;
                let average_bandwidth = match attrs.get("AVERAGE-BANDWIDTH") {
                    Some(v) => Some(parse_decimal_int(v, line_no, line, "AVERAGE-BANDWIDTH")?),
                    None => None,
                };
                let codecs = attrs.get("CODECS").cloned();
                let resolution = match attrs.get("RESOLUTION") {
                    Some(v) => Some(parse_resolution(v, line_no, line)?),
                    None => None,
                };
                let uri = require_attr(&attrs, "URI", line_no, line, "EXT-X-I-FRAME-STREAM-INF")?;
                let extra_attrs = filter_extra_attrs(
                    &attrs,
                    &[
                        "BANDWIDTH",
                        "AVERAGE-BANDWIDTH",
                        "CODECS",
                        "RESOLUTION",
                        "URI",
                    ],
                    &quoted,
                )?;
                iframe_variants.push(IFrameVariant {
                    bandwidth,
                    average_bandwidth,
                    codecs,
                    resolution,
                    uri,
                    extra_attrs,
                });
            } else if line == "#EXT-X-INDEPENDENT-SEGMENTS" {
                independent_segments = true;
            } else if let Some(rest) = line.strip_prefix("#EXT-X-START:") {
                start = Some(parse_start(rest, line_no, line)?);
            } else if let Some(rest) = line.strip_prefix("#EXT-X-DEFINE:") {
                defines.push(parse_define(rest, line_no, line)?);
            } else if let Some(rest) = line.strip_prefix("#EXT-X-SESSION-DATA:") {
                session_data.push(parse_session_data(rest, line_no, line)?);
            } else if let Some(rest) = line.strip_prefix("#EXT-X-SESSION-KEY:") {
                session_keys.push(parse_session_key(rest, line_no)?);
            } else if let Some(rest) = line.strip_prefix("#EXT-X-CONTENT-STEERING:") {
                let (attrs, quoted) = attributes_strict(rest)?;
                let server_uri = require_attr(
                    &attrs,
                    "SERVER-URI",
                    line_no,
                    line,
                    "EXT-X-CONTENT-STEERING",
                )?;
                let pathway_id = attrs.get("PATHWAY-ID").cloned();
                let extra_attrs =
                    filter_extra_attrs(&attrs, &["SERVER-URI", "PATHWAY-ID"], &quoted)?;
                content_steering = Some(ContentSteering {
                    server_uri,
                    pathway_id,
                    extra_attrs,
                });
            } else if let Some(rest) = line.strip_prefix("#EXT-X-MEDIA:") {
                media.push(parse_media_rendition(rest, line_no, line)?);
            } else if let Some(rest) = line.strip_prefix("#EXT") {
                let _ = rest;
                // A well-formed but still-unmodeled tag (e.g. #EXT-X-MEDIA):
                // preserve verbatim (forward-compat, and the substrate
                // `computed_version` scans for §8 rows 7/12/13), mirroring
                // `MediaPlaylist::parse`. NOTE: this arm must stay LAST of
                // the `#EXT` arms — every typed arm above is a more specific
                // prefix and would otherwise be shadowed by it.
                extra_tags.push(line.to_string());
            } else if line.starts_with('#') {
                // RFC 8216 §4.1: a non-"#EXT" '#' line is a comment — ignore.
            } else {
                let (bandwidth, average_bandwidth, frame_rate, codecs, resolution, extra_attrs) =
                    pending_stream_inf.take().ok_or_else(|| Error::HlsParse {
                        line_no,
                        line: line.to_string(),
                        reason: "variant URI with no preceding #EXT-X-STREAM-INF".to_string(),
                    })?;
                // Pull the typed rendition-group references out of the
                // unmodeled attribute bag (issue #1428).
                let mut audio = None;
                let mut video = None;
                let mut subtitles = None;
                let mut closed_captions = None;
                let mut extra_attrs_filtered = Vec::new();
                for (k, v) in extra_attrs {
                    match k.as_str() {
                        "AUDIO" => audio = Some(v.as_str().to_string()),
                        "VIDEO" => video = Some(v.as_str().to_string()),
                        "SUBTITLES" => subtitles = Some(v.as_str().to_string()),
                        "CLOSED-CAPTIONS" => {
                            if v.as_str() == "NONE" {
                                closed_captions = Some(ClosedCaptionsRef::None);
                            } else {
                                closed_captions =
                                    Some(ClosedCaptionsRef::Group(v.as_str().to_string()));
                            }
                        }
                        _ => extra_attrs_filtered.push((k, v)),
                    }
                }
                variants.push(Variant {
                    bandwidth,
                    average_bandwidth,
                    frame_rate,
                    codecs,
                    resolution,
                    uri: line.to_string(),
                    audio,
                    video,
                    subtitles,
                    closed_captions,
                    extra_attrs: extra_attrs_filtered,
                });
            }
        }

        if !saw_extm3u {
            return Err(Error::HlsParse {
                line_no: 1,
                line: String::new(),
                reason: "missing #EXTM3U header".to_string(),
            });
        }
        // Audit BH-W9 (issue #1111): a trailing `#EXT-X-STREAM-INF` with no
        // URI line is a truncated playlist, not a variant silently dropped.
        if pending_stream_inf.is_some() {
            return Err(Error::HlsParse {
                line_no: 0,
                line: String::new(),
                reason: "#EXT-X-STREAM-INF with no following Variant URI line (RFC 8216bis \
                         §4.4.6.2)"
                    .to_string(),
            });
        }

        check_rendition_groups(&media)?;

        Ok(MasterPlaylist {
            version,
            media,
            variants,
            iframe_variants,
            extra_tags,
            independent_segments,
            start,
            defines,
            session_data,
            session_keys,
            content_steering,
        })
    }

    /// Compute the minimum `#EXT-X-VERSION` this Multivariant Playlist's
    /// actual content requires, per RFC 8216bis §8
    /// (`private/specs-verified/hls/ietf/rfc8216bis-version-compatibility.md`). `None` means fully compatible
    /// with version 1 (no tag required). See
    /// [`MediaPlaylist::computed_version`] for the Media-Playlist-only rows
    /// (2–6, 9–10) that do not apply to a Multivariant Playlist.
    pub fn computed_version(&self) -> Option<u8> {
        // Rows 7/13 (SERVICE INSTREAM-ID, non-CC INSTREAM-ID) — all
        // attributes of `EXT-X-MEDIA` or of tags this crate still does not
        // model, so `extra_tags` remains the substrate. Row 12 on *unmodeled*
        // tags is handled here; row 12 on modeled tags is checked below.
        let mut v = scan_tag_lines_for_version(&self.extra_tags);

        // Typed EXT-X-MEDIA renditions (issue #1428): drive the same §8
        // version floor the verbatim scanner did when these lines sat in
        // `extra_tags`.
        for m in &self.media {
            if let Some(InstreamId::Service(_)) = m.instream_id {
                bump_version(&mut v, VERSION_MEDIA_SERVICE_INSTREAM_ID);
            }
            if m.instream_id.is_some() && m.media_type != MediaType::ClosedCaptions {
                bump_version(&mut v, VERSION_MEDIA_INSTREAM_ID_NON_CC);
            }
        }

        // Row 11: EXT-X-DEFINE with a QUERYPARAM attribute — typed since
        // issue #872 (see `MediaPlaylist::computed_version` for why the
        // string scan can no longer see this tag).
        if self
            .defines
            .iter()
            .any(|d| matches!(d, Define::QueryParam { .. }))
        {
            bump_version(&mut v, VERSION_DEFINE_QUERYPARAM);
        }

        // Row 8: variable substitution across every string this playlist
        // carries — opaque tag lines, variant/I-frame-variant URIs, and the
        // typed #872 fields (EXT-X-DEFINE values, EXT-X-SESSION-DATA
        // VALUE/URI, EXT-X-SESSION-KEY URI, EXT-X-CONTENT-STEERING URIs).
        if self
            .extra_tags
            .iter()
            .any(|t| contains_variable_substitution(t))
            || self.media.iter().any(|m| {
                m.uri
                    .as_ref()
                    .is_some_and(|u| contains_variable_substitution(u))
                    || contains_variable_substitution(&m.group_id)
                    || contains_variable_substitution(&m.name)
                    || m.language
                        .as_ref()
                        .is_some_and(|x| contains_variable_substitution(x))
                    || m.assoc_language
                        .as_ref()
                        .is_some_and(|x| contains_variable_substitution(x))
                    || m.stable_rendition_id
                        .as_ref()
                        .is_some_and(|x| contains_variable_substitution(x))
                    || m.channels
                        .as_ref()
                        .is_some_and(|x| contains_variable_substitution(x))
                    || m.characteristics
                        .iter()
                        .any(|x| contains_variable_substitution(x))
            })
            || self
                .variants
                .iter()
                .any(|var| contains_variable_substitution(&var.uri))
            || self
                .iframe_variants
                .iter()
                .any(|iv| contains_variable_substitution(&iv.uri))
            || self.master_playlist_typed_strings_use_substitution()
        {
            bump_version(&mut v, VERSION_VARIABLE_SUBSTITUTION);
        }

        // Row 12: REQ- attribute on any typed struct — modeled tags that
        // carry extra_attrs fields since issue #884.
        if any_typed_req_attr(
            self.start.as_ref(),
            &self.defines,
            &self.session_data,
            &self.session_keys,
            self.content_steering.as_ref(),
            &self.media,
            &self.variants,
            &self.iframe_variants,
        ) {
            bump_version(&mut v, VERSION_REQ_ATTRIBUTE);
        }

        v
    }

    /// Row 8 helper — the Multivariant-Playlist counterpart of
    /// [`MediaPlaylist::media_playlist_typed_strings_use_substitution`],
    /// covering the string-bearing tags issue #872 gave typed
    /// representations (before which they sat in `extra_tags` and were
    /// covered by the opaque scan).
    fn master_playlist_typed_strings_use_substitution(&self) -> bool {
        let define_values = self.defines.iter().filter_map(|d| match d {
            Define::Name { value, .. } => Some(value),
            _ => None,
        });
        let session_data_strings = self.session_data.iter().map(|sd| match &sd.content {
            SessionDataContent::Value(v) => v,
            SessionDataContent::Uri { uri, .. } => uri,
        });
        let session_key_uris = self.session_keys.iter().filter_map(|k| k.uri.as_ref());
        let steering_uris = self.content_steering.iter().map(|cs| &cs.server_uri);

        define_values
            .chain(session_data_strings)
            .chain(session_key_uris)
            .chain(steering_uris)
            .any(|s| contains_variable_substitution(s))
    }

    /// The `#EXT-X-VERSION` value actually rendered by [`Self::to_m3u8`] —
    /// see [`MediaPlaylist::effective_version`] for the shared rule.
    pub(super) fn effective_version(&self) -> Option<u8> {
        effective_version(self.version, self.computed_version())
    }
}

/// Parse a `FRAME-RATE=<decimal-floating-point>` attribute value into an exact
/// millihertz [`FrameRate`], rounding half-up to three decimal places without
/// any floating-point arithmetic; any number of fraction digits is accepted
/// (RFC 8216bis §4.2 `decimal-floating-point` has no digit limit).
pub(super) fn parse_frame_rate(v: &str, line_no: usize, line: &str) -> Result<FrameRate> {
    let t = v.trim();
    if !is_valid_decimal_token(t, false) {
        return Err(Error::HlsParse {
            line_no,
            line: line.to_string(),
            reason: format!("FRAME-RATE value {v:?} is not a valid decimal number"),
        });
    }
    let (int_part, frac_part) = match t.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (t, None),
    };
    let out_of_range = || Error::HlsParse {
        line_no,
        line: line.to_string(),
        reason: format!("FRAME-RATE value {v:?} is out of range"),
    };
    let int_value: u32 = int_part.parse().map_err(|_| out_of_range())?;
    let mut digits = frac_part.unwrap_or("").bytes().map(|b| u32::from(b - b'0'));
    let mut next = || digits.next().unwrap_or(0);
    let milli = next() * DECIMAL_HUNDREDS + next() * DECIMAL_BASE + next();
    let round_up = u32::from(next() >= ROUND_UP_DIGIT);
    let total = int_value
        .checked_mul(MILLIHERTZ_PER_HZ_DECIMAL)
        .and_then(|i| i.checked_add(milli + round_up))
        .ok_or_else(out_of_range)?;
    Ok(FrameRate::from_millihertz(total))
}

/// Parse a `RESOLUTION=<w>x<h>` attribute value.
pub(super) fn parse_resolution(v: &str, line_no: usize, line: &str) -> Result<(u32, u32)> {
    let mut split = v.splitn(ATTR_VALUE_FIELDS, 'x');
    let w = split.next().unwrap_or("");
    let h = split.next().ok_or_else(|| Error::HlsParse {
        line_no,
        line: line.to_string(),
        reason: format!("RESOLUTION value {v:?} is not of the form <width>x<height>"),
    })?;
    let width = parse_decimal_int(w, line_no, line, "RESOLUTION width")?;
    let height = parse_decimal_int(h, line_no, line, "RESOLUTION height")?;
    Ok((width, height))
}

pub(super) fn parse_yes_no(
    attrs: &BTreeMap<String, String>,
    attribute: &'static str,
) -> Result<Option<bool>> {
    match attrs.get(attribute).map(String::as_str) {
        None => Ok(None),
        Some("YES") => Ok(Some(true)),
        Some("NO") => Ok(Some(false)),
        Some(other) => Err(Error::InvalidYesNo {
            attribute,
            value: other.to_string(),
        }),
    }
}

pub(super) fn check_rendition_groups(media: &[MediaRendition]) -> Result<()> {
    let mut seen: BTreeSet<(&str, &str, &str)> = BTreeSet::new();
    let mut defaults: BTreeSet<(&str, &str)> = BTreeSet::new();
    for m in media {
        let group = (m.media_type.name(), m.group_id.as_str());
        if !seen.insert((m.media_type.name(), m.group_id.as_str(), m.name.as_str())) {
            return Err(Error::DuplicateNameInGroup {
                media_type: m.media_type,
                group_id: m.group_id.clone(),
                name: m.name.clone(),
            });
        }
        if m.default && !defaults.insert(group) {
            return Err(Error::DuplicateDefaultInGroup {
                media_type: m.media_type,
                group_id: m.group_id.clone(),
            });
        }
    }
    Ok(())
}

pub(super) fn parse_media_rendition(
    rest: &str,
    line_no: usize,
    line: &str,
) -> Result<MediaRendition> {
    let (attrs, quoted) = attributes_strict(rest)?;

    // TYPE (REQUIRED)
    let type_str = require_attr(&attrs, "TYPE", line_no, line, "EXT-X-MEDIA")?;
    let media_type = match type_str.as_str() {
        "AUDIO" => MediaType::Audio,
        "VIDEO" => MediaType::Video,
        "SUBTITLES" => MediaType::Subtitles,
        "CLOSED-CAPTIONS" => MediaType::ClosedCaptions,
        _ => {
            return Err(Error::HlsParse {
                line_no,
                line: line.to_string(),
                reason: format!("EXT-X-MEDIA invalid TYPE {type_str:?}"),
            });
        }
    };

    let group_id = require_attr(&attrs, "GROUP-ID", line_no, line, "EXT-X-MEDIA")?;
    if group_id.is_empty() {
        return Err(Error::HlsParse {
            line_no,
            line: line.to_string(),
            reason: "EXT-X-MEDIA GROUP-ID must be non-empty".to_string(),
        });
    }
    validate_quoted_string(&group_id, "EXT-X-MEDIA GROUP-ID")?;

    let name = require_attr(&attrs, "NAME", line_no, line, "EXT-X-MEDIA")?;
    if name.is_empty() {
        return Err(Error::HlsParse {
            line_no,
            line: line.to_string(),
            reason: "EXT-X-MEDIA NAME must be non-empty".to_string(),
        });
    }
    validate_quoted_string(&name, "EXT-X-MEDIA NAME")?;

    // URI
    let uri = attrs.get("URI").cloned();
    if media_type == MediaType::ClosedCaptions && uri.is_some() {
        return Err(Error::HlsParse {
            line_no,
            line: line.to_string(),
            reason: "EXT-X-MEDIA URI MUST NOT be present when TYPE is CLOSED-CAPTIONS".to_string(),
        });
    }
    if let Some(u) = &uri {
        validate_uri(u, "EXT-X-MEDIA URI")?;
    }

    let language = attrs.get("LANGUAGE").cloned();
    let assoc_language = attrs.get("ASSOC-LANGUAGE").cloned();
    if let Some(l) = &language {
        validate_quoted_string(l, "EXT-X-MEDIA LANGUAGE")?;
    }
    if let Some(l) = &assoc_language {
        validate_quoted_string(l, "EXT-X-MEDIA ASSOC-LANGUAGE")?;
    }

    let stable_rendition_id = attrs.get("STABLE-RENDITION-ID").cloned();
    if let Some(s) = &stable_rendition_id {
        validate_quoted_string(s, "EXT-X-MEDIA STABLE-RENDITION-ID")?;
    }

    // DEFAULT / AUTOSELECT
    let default = parse_yes_no(&attrs, "DEFAULT")?.unwrap_or(false);
    let autoselect_attr = parse_yes_no(&attrs, "AUTOSELECT")?;
    let autoselect = autoselect_attr.unwrap_or(false);
    if default && autoselect_attr == Some(false) {
        return Err(Error::HlsParse {
            line_no,
            line: line.to_string(),
            reason: "EXT-X-MEDIA AUTOSELECT MUST be YES when DEFAULT is YES".to_string(),
        });
    }

    // FORCED
    let forced = parse_yes_no(&attrs, "FORCED")?.unwrap_or(false);
    if forced && media_type != MediaType::Subtitles {
        // FORCED MUST NOT be present unless TYPE is SUBTITLES; treat YES as violation
        return Err(Error::HlsParse {
            line_no,
            line: line.to_string(),
            reason: "EXT-X-MEDIA FORCED MUST NOT be present unless TYPE is SUBTITLES".to_string(),
        });
    }
    // Also reject FORCED present for non-subtitles even if NO? Spec: MUST NOT be present.
    if attrs.contains_key("FORCED") && media_type != MediaType::Subtitles {
        return Err(Error::HlsParse {
            line_no,
            line: line.to_string(),
            reason: "EXT-X-MEDIA FORCED MUST NOT be present unless TYPE is SUBTITLES".to_string(),
        });
    }

    // INSTREAM-ID
    let instream_id = if let Some(v) = attrs.get("INSTREAM-ID") {
        validate_quoted_string(v, "EXT-X-MEDIA INSTREAM-ID")?;
        if media_type == MediaType::ClosedCaptions {
            Some(InstreamId::parse_closed_captions(v)?)
        } else {
            Some(InstreamId::Other(v.clone()))
        }
    } else {
        None
    };
    if media_type == MediaType::ClosedCaptions && instream_id.is_none() {
        return Err(Error::HlsParse {
            line_no,
            line: line.to_string(),
            reason: "EXT-X-MEDIA INSTREAM-ID REQUIRED when TYPE is CLOSED-CAPTIONS".to_string(),
        });
    }

    // BIT-DEPTH / SAMPLE-RATE / CHANNELS only for AUDIO
    let bit_depth = if let Some(v) = attrs.get("BIT-DEPTH") {
        if media_type != MediaType::Audio {
            return Err(Error::HlsParse {
                line_no,
                line: line.to_string(),
                reason: "EXT-X-MEDIA BIT-DEPTH MUST NOT be present unless TYPE is AUDIO"
                    .to_string(),
            });
        }
        Some(parse_decimal_int(v, line_no, line, "BIT-DEPTH")?)
    } else {
        None
    };
    let sample_rate = if let Some(v) = attrs.get("SAMPLE-RATE") {
        if media_type != MediaType::Audio {
            return Err(Error::HlsParse {
                line_no,
                line: line.to_string(),
                reason: "EXT-X-MEDIA SAMPLE-RATE MUST NOT be present unless TYPE is AUDIO"
                    .to_string(),
            });
        }
        Some(parse_decimal_int(v, line_no, line, "SAMPLE-RATE")?)
    } else {
        None
    };
    let channels = if let Some(v) = attrs.get("CHANNELS") {
        if media_type != MediaType::Audio {
            return Err(Error::HlsParse {
                line_no,
                line: line.to_string(),
                reason: "EXT-X-MEDIA CHANNELS MUST NOT be present unless TYPE is AUDIO".to_string(),
            });
        }
        validate_quoted_string(v, "EXT-X-MEDIA CHANNELS")?;
        Some(v.clone())
    } else {
        None
    };

    // CHARACTERISTICS
    let characteristics = attrs
        .get("CHARACTERISTICS")
        .map(|v| {
            validate_quoted_string(v, "EXT-X-MEDIA CHARACTERISTICS")?;
            Ok(v.split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>())
        })
        .transpose()?
        .unwrap_or_default();

    // extra_attrs
    const KNOWN: &[&str] = &[
        "TYPE",
        "URI",
        "GROUP-ID",
        "LANGUAGE",
        "ASSOC-LANGUAGE",
        "NAME",
        "STABLE-RENDITION-ID",
        "DEFAULT",
        "AUTOSELECT",
        "FORCED",
        "INSTREAM-ID",
        "BIT-DEPTH",
        "SAMPLE-RATE",
        "CHARACTERISTICS",
        "CHANNELS",
    ];
    let extra_attrs = filter_extra_attrs(&attrs, KNOWN, &quoted)?;

    // INSTREAM-ID version row 13 for non-CC is handled in version derivation.

    Ok(MediaRendition {
        media_type,
        uri,
        group_id,
        language,
        assoc_language,
        name,
        stable_rendition_id,
        default,
        autoselect,
        forced,
        instream_id,
        bit_depth,
        sample_rate,
        characteristics,
        channels,
        extra_attrs,
    })
}

/// Auto-detect init-segment changes across a sequence of segments and mark the
/// first segment that follows an init change as discontinuous (RFC 8216 §4.3.2.3).
///
/// `entries` is an ordered list of `(init_bytes, segment)` pairs — one per
/// media segment in playlist order. For each segment after the first, if its
/// init bytes differ from the preceding segment's, `segment.discontinuous` is
/// set to `true`. The first segment is never marked (no preceding context).
///
/// This is the building block for playlist assemblers that splice content from
/// multiple sources with different `EXT-X-MAP` init segments: detect changes
/// once, then pass the updated `MediaSegment` list to [`MediaPlaylist`].
///
/// # Example
/// ```
/// use broadcast_hls::{mark_init_discontinuities, DecimalSeconds, MediaSegment};
/// let init_a = b"moov_a" as &[u8];
/// let init_b = b"moov_b" as &[u8];
/// let five_secs = DecimalSeconds::new(5.0).unwrap();
/// let mut seg0 = MediaSegment { uri: "s0.m4s".into(), duration: five_secs, discontinuous: false, parts: vec![], ..Default::default() };
/// let mut seg1 = MediaSegment { uri: "s1.m4s".into(), duration: five_secs, discontinuous: false, parts: vec![], ..Default::default() };
/// let mut seg2 = MediaSegment { uri: "s2.m4s".into(), duration: five_secs, discontinuous: false, parts: vec![], ..Default::default() };
/// let mut entries: Vec<(&[u8], &mut MediaSegment)> = vec![
///     (init_a, &mut seg0),
///     (init_b, &mut seg1),
///     (init_b, &mut seg2),
/// ];
/// mark_init_discontinuities(&mut entries);
/// assert!(!entries[0].1.discontinuous);
/// assert!(entries[1].1.discontinuous);   // init changed: a → b
/// assert!(!entries[2].1.discontinuous);  // same init
/// ```
pub fn mark_init_discontinuities(entries: &mut [(&[u8], &mut MediaSegment)]) {
    if entries.len() < PAIR_WINDOW {
        return;
    }
    // Walk the slice as a sliding window: [prev | cur..].
    // `split_at_mut` gives two non-overlapping sub-slices so we can hold an
    // immutable read of `prev.0` while mutating `cur.1.discontinuous`.
    for i in 1..entries.len() {
        let (head, tail) = entries.split_at_mut(i);
        let prev_init: &[u8] = head[i - 1].0;
        let cur = &mut tail[0];
        if cur.0 != prev_init {
            cur.1.discontinuous = true;
        }
    }
}
