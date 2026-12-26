use super::*;

/// How [`MasterPlaylist::parse_with_options`] reads attribute-list rules on
/// `#EXT-X-MEDIA`, `#EXT-X-STREAM-INF` and `#EXT-X-I-FRAME-STREAM-INF` tags.
///
/// Strict mode is [`MasterPlaylist::parse`]'s behaviour: a missing or invalid
/// required attribute, an invalid enumerated value or a rule violation is
/// [`crate::Error::HlsParse`], except `EXT-X-MEDIA` attribute rules, which
/// return [`crate::Error::MasterAttributeViolation`] with a typed
/// [`crate::MasterAttributeViolationKind`]. Tolerant mode keeps every readable value in
/// the typed fields (using safe defaults where the wire value cannot be
/// represented) and records the raw wire tokens in
/// [`TolerantMasterPlaylist::media_source`],
/// [`TolerantMasterPlaylist::variant_source`] and
/// [`TolerantMasterPlaylist::iframe_variant_source`], so a separate validator
/// can report one specific finding per rule instead of losing the model at
/// parse time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct MasterPlaylistParseOptions {
    tolerant: bool,
}

impl MasterPlaylistParseOptions {
    /// Reject attribute-list and rule violations as [`crate::Error::HlsParse`],
    /// or as [`crate::Error::MasterAttributeViolation`] for `EXT-X-MEDIA`
    /// attribute rules.
    #[must_use]
    pub const fn strict() -> Self {
        Self { tolerant: false }
    }

    /// Keep the model readable and preserve raw attributes for a validator.
    #[must_use]
    pub const fn tolerant() -> Self {
        Self { tolerant: true }
    }

    /// Whether this read tolerates attribute-list and rule violations.
    #[must_use]
    pub const fn is_tolerant(&self) -> bool {
        self.tolerant
    }
}

impl Default for MasterPlaylistParseOptions {
    fn default() -> Self {
        Self::strict()
    }
}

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
        for media_rendition in &self.media {
            validate_media_rendition(media_rendition, (0, ""))?;
        }
        // CLOSED-CAPTIONS=NONE consistency.
        let none_used = self
            .variants
            .iter()
            .any(|v| matches!(v.closed_captions, Some(ClosedCaptionsRef::None)));
        if none_used {
            for v in &self.variants {
                if !matches!(v.closed_captions, Some(ClosedCaptionsRef::None)) {
                    return Err(Error::hls_parse(
                        0,
                        "",
                        "EXT-X-STREAM-INF CLOSED-CAPTIONS=NONE must be used on all variants"
                            .to_string(),
                    ));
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
        Self::parse_with_options(input, limits, &MasterPlaylistParseOptions::strict())
    }

    /// Parse a master playlist with explicit options. See
    /// [`MasterPlaylistParseOptions::tolerant`] for a read that keeps every
    /// readable attribute (including the raw wire form) instead of
    /// rejecting attribute-rule violations with [`crate::Error::HlsParse`] or,
    /// for `EXT-X-MEDIA`, [`crate::Error::MasterAttributeViolation`].
    ///
    /// # Errors
    ///
    /// [`crate::Error::TooLarge`] when the input exceeds
    /// `limits.max_playlist_bytes`; in strict mode [`crate::Error::HlsParse`]
    /// for a malformed tag or attribute, or
    /// [`crate::Error::MasterAttributeViolation`] for an `EXT-X-MEDIA`
    /// attribute rule.
    pub fn parse_with_options(
        input: &str,
        limits: &crate::limits::Limits,
        options: &MasterPlaylistParseOptions,
    ) -> Result<Self> {
        Self::parse_detailed(input, limits, options).map(TolerantMasterPlaylist::into_playlist)
    }

    /// Parse a Multivariant Playlist and return what [`Self::parse`] tolerated
    /// as [`ParseDiagnostic`]s (a second `#EXT-X-VERSION`, RFC 8216bis
    /// §4.4.1.2, reported as [`ParseDiagnosticKind::DuplicateVersion`]).
    ///
    /// # Errors
    /// As [`Self::parse`].
    pub fn parse_with_diagnostics(
        input: &str,
        limits: &crate::limits::Limits,
    ) -> Result<(Self, Vec<ParseDiagnostic>)> {
        let parsed = Self::parse_detailed(input, limits, &MasterPlaylistParseOptions::strict())?;
        let diagnostics = parsed.diagnostics().to_vec();
        Ok((parsed.into_playlist(), diagnostics))
    }

    /// Parse a Multivariant Playlist tolerantly, keeping each source tag's
    /// line and raw attributes available through
    /// [`TolerantMasterPlaylist::media_source`],
    /// [`TolerantMasterPlaylist::variant_source`] and
    /// [`TolerantMasterPlaylist::iframe_variant_source`].
    ///
    /// # Errors
    ///
    /// [`crate::Error::TooLarge`] when the input exceeds
    /// `limits.max_playlist_bytes`; [`crate::Error::HlsParse`] when the text
    /// cannot be read even tolerantly.
    pub fn parse_tolerant(
        input: &str,
        limits: &crate::limits::Limits,
    ) -> Result<TolerantMasterPlaylist> {
        Self::parse_detailed(input, limits, &MasterPlaylistParseOptions::tolerant())
    }

    fn parse_detailed(
        input: &str,
        limits: &crate::limits::Limits,
        options: &MasterPlaylistParseOptions,
    ) -> Result<TolerantMasterPlaylist> {
        if input.len() > limits.max_playlist_bytes {
            return Err(Error::TooLarge {
                what: "playlist bytes",
                len: input.len(),
                max: limits.max_playlist_bytes,
            });
        }
        // `0` (not `1`): see the identical comment in `MediaPlaylist::parse`.
        let mut version: u8 = 0;
        let mut saw_version = false;
        let mut diagnostics: Vec<ParseDiagnostic> = Vec::new();
        let mut variants: Vec<Variant> = Vec::new();
        let mut variant_sources: Vec<SourceMeta> = Vec::new();
        let mut iframe_variants: Vec<IFrameVariant> = Vec::new();
        let mut iframe_sources: Vec<SourceMeta> = Vec::new();
        let mut media: Vec<MediaRendition> = Vec::new();
        let mut media_sources: Vec<SourceMeta> = Vec::new();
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
                if saw_version {
                    diagnostics.push(ParseDiagnostic {
                        kind: ParseDiagnosticKind::DuplicateVersion,
                        line_no,
                        line: line.to_string(),
                    });
                }
                saw_version = true;
                version = parse_decimal_int(rest, line_no, line, "EXT-X-VERSION")?;
            } else if let Some(rest) = line.strip_prefix("#EXT-X-STREAM-INF:") {
                let (attrs, quoted) = parse_master_attrs(rest, options)?;
                let bandwidth_str = tolerant_string(
                    require_attr(&attrs, "BANDWIDTH", line_no, line, "EXT-X-STREAM-INF"),
                    options,
                )?;
                let bandwidth = tolerant_value(
                    parse_decimal_int(&bandwidth_str, line_no, line, "BANDWIDTH"),
                    options,
                    || 0,
                )?;
                // RFC 8216bis §4.4.6.2: AVERAGE-BANDWIDTH is a
                // decimal-integer, optional on parse (Apple item 9.14 asks
                // the producer to emit it).
                let average_bandwidth = match attrs.get("AVERAGE-BANDWIDTH") {
                    Some(v) => Some(tolerant_value(
                        parse_decimal_int(v, line_no, line, "AVERAGE-BANDWIDTH"),
                        options,
                        || 0,
                    )?),
                    None => None,
                };
                // RFC 8216bis §4.4.6.2: FRAME-RATE is a decimal-floating-point
                // value, rounded to millihertz (3 decimals) on parse.
                let frame_rate = match attrs.get("FRAME-RATE") {
                    Some(v) => Some(tolerant_value(
                        parse_frame_rate(v, line_no, line),
                        options,
                        || FrameRate::from_millihertz(0),
                    )?),
                    None => None,
                };
                // Audit BH-W6 (issue #1111): `CODECS` is optional on the tag
                // line, so an absent attribute stays `None` (rendering
                // nothing) instead of becoming an empty, invalid `CODECS=""`.
                let codecs = attrs.get("CODECS").cloned();
                let resolution = match attrs.get("RESOLUTION") {
                    Some(v) => Some(tolerant_value(
                        parse_resolution(v, line_no, line),
                        options,
                        || (0, 0),
                    )?),
                    None => None,
                };
                let extra_attrs = if options.is_tolerant() {
                    filter_extra_attrs_tolerant(
                        &attrs,
                        &[
                            "BANDWIDTH",
                            "AVERAGE-BANDWIDTH",
                            "CODECS",
                            "RESOLUTION",
                            "FRAME-RATE",
                        ],
                        &quoted,
                    )
                } else {
                    filter_extra_attrs(
                        &attrs,
                        &[
                            "BANDWIDTH",
                            "AVERAGE-BANDWIDTH",
                            "CODECS",
                            "RESOLUTION",
                            "FRAME-RATE",
                        ],
                        &quoted,
                    )?
                };
                // Audit BH-W9 (issue #1111): `#EXT-X-STREAM-INF` MUST be
                // followed by the URI line of the Variant it describes
                // (RFC 8216bis §4.4.6.2). A second STREAM-INF before that
                // line means the first Variant's URI is missing — the
                // playlist is malformed, and silently overwriting *loses*
                // a variant (which no downstream validator can recover,
                // since the information is gone by the time it sees the
                // parsed struct).
                if pending_stream_inf.is_some() {
                    return Err(Error::hls_parse(
                        line_no,
                        line,
                        "second #EXT-X-STREAM-INF before the first Variant's URI \
                                 line (RFC 8216bis §4.4.6.2)"
                            .to_string(),
                    ));
                }
                pending_stream_inf = Some((
                    bandwidth,
                    average_bandwidth,
                    frame_rate,
                    codecs,
                    resolution,
                    extra_attrs,
                    line_no,
                    source_attrs(&attrs, &quoted),
                ));
            } else if let Some(rest) = line.strip_prefix("#EXT-X-I-FRAME-STREAM-INF:") {
                let (attrs, quoted) = parse_master_attrs(rest, options)?;
                let bandwidth_str = tolerant_string(
                    require_attr(
                        &attrs,
                        "BANDWIDTH",
                        line_no,
                        line,
                        "EXT-X-I-FRAME-STREAM-INF",
                    ),
                    options,
                )?;
                let bandwidth = tolerant_value(
                    parse_decimal_int(&bandwidth_str, line_no, line, "BANDWIDTH"),
                    options,
                    || 0,
                )?;
                let average_bandwidth = match attrs.get("AVERAGE-BANDWIDTH") {
                    Some(v) => Some(tolerant_value(
                        parse_decimal_int(v, line_no, line, "AVERAGE-BANDWIDTH"),
                        options,
                        || 0,
                    )?),
                    None => None,
                };
                let codecs = attrs.get("CODECS").cloned();
                let resolution = match attrs.get("RESOLUTION") {
                    Some(v) => Some(tolerant_value(
                        parse_resolution(v, line_no, line),
                        options,
                        || (0, 0),
                    )?),
                    None => None,
                };
                let uri = tolerant_string(
                    require_attr(&attrs, "URI", line_no, line, "EXT-X-I-FRAME-STREAM-INF"),
                    options,
                )?;
                let extra_attrs = if options.is_tolerant() {
                    filter_extra_attrs_tolerant(
                        &attrs,
                        &[
                            "BANDWIDTH",
                            "AVERAGE-BANDWIDTH",
                            "CODECS",
                            "RESOLUTION",
                            "URI",
                        ],
                        &quoted,
                    )
                } else {
                    filter_extra_attrs(
                        &attrs,
                        &[
                            "BANDWIDTH",
                            "AVERAGE-BANDWIDTH",
                            "CODECS",
                            "RESOLUTION",
                            "URI",
                        ],
                        &quoted,
                    )?
                };
                iframe_variants.push(IFrameVariant {
                    bandwidth,
                    average_bandwidth,
                    codecs,
                    resolution,
                    uri,
                    extra_attrs,
                });
                iframe_sources.push(source_meta(options, line_no, &attrs, &quoted));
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
                let (rendition, source) = parse_media_rendition_with_options(
                    rest, line_no, line, options,
                )
                .map_err(|err| {
                    if options.is_tolerant() {
                        err
                    } else {
                        classify_media_attribute_error(err, line_no, line)
                    }
                })?;
                media.push(rendition);
                media_sources.push(source);
            } else if line.strip_prefix("#EXT").is_some() {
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
                let (
                    bandwidth,
                    average_bandwidth,
                    frame_rate,
                    codecs,
                    resolution,
                    extra_attrs,
                    stream_inf_line,
                    all_attrs,
                ) = pending_stream_inf.take().ok_or_else(|| {
                    Error::hls_parse(
                        line_no,
                        line,
                        "variant URI with no preceding #EXT-X-STREAM-INF".to_string(),
                    )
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
                            let quoted_cc = all_attrs
                                .iter()
                                .find(|(k, _)| k == "CLOSED-CAPTIONS")
                                .is_some_and(|(_, value)| value.is_quoted());
                            if !quoted_cc && v.as_str() == "NONE" {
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
                variant_sources.push(
                    SourceMetaParts {
                        line: if options.is_tolerant() {
                            stream_inf_line
                        } else {
                            0
                        },
                        attrs: if options.is_tolerant() {
                            all_attrs
                        } else {
                            Vec::new()
                        },
                    }
                    .into(),
                );
            }
        }

        if !saw_extm3u {
            return Err(Error::hls_parse(
                1,
                "",
                "missing #EXTM3U header".to_string(),
            ));
        }
        // Audit BH-W9 (issue #1111): a trailing `#EXT-X-STREAM-INF` with no
        // URI line is a truncated playlist, not a variant silently dropped.
        if pending_stream_inf.is_some() {
            return Err(Error::hls_parse(
                0,
                "",
                "#EXT-X-STREAM-INF with no following Variant URI line (RFC 8216bis \
                         §4.4.6.2)"
                    .to_string(),
            ));
        }

        if !options.is_tolerant() {
            check_rendition_groups(&media)?;
        }

        Ok(TolerantMasterPlaylist::new(
            MasterPlaylist {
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
            },
            media_sources,
            variant_sources,
            iframe_sources,
            diagnostics,
        ))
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
        let mut v = scan_tag_lines_for_version(self.extra_tags.iter().map(String::as_str));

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
        if defines_use_queryparam(&self.defines) {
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

/// Read an attribute list, tolerating a malformed pair in tolerant mode.
/// The strict path is byte-for-byte the existing strict scanner.
fn parse_master_attrs(
    rest: &str,
    options: &MasterPlaylistParseOptions,
) -> Result<(BTreeMap<String, String>, AttributeNames)> {
    if options.is_tolerant() {
        Ok(scan_attribute_list(rest, false)?)
    } else {
        attributes_strict(rest)
    }
}

/// The raw wire token remains in the preserved source attributes for a
/// validator to report.
fn tolerant_result(value: Result<()>, options: &MasterPlaylistParseOptions) -> Result<()> {
    match value {
        Ok(()) => Ok(()),
        Err(_) if options.is_tolerant() => Ok(()),
        Err(err) => Err(err),
    }
}

/// `YES`/`NO` with an invalid value defaulting to absence in tolerant mode.
fn tolerant_yes_no(
    attrs: &BTreeMap<String, String>,
    attribute: &'static str,
    options: &MasterPlaylistParseOptions,
) -> Result<Option<bool>> {
    match parse_yes_no(attrs, attribute) {
        Ok(value) => Ok(value),
        Err(_) if options.is_tolerant() => Ok(None),
        Err(err) => Err(err),
    }
}

/// Like [`filter_extra_attrs`], but never rejects an attribute value whose
/// wire form needs canonicalisation: tolerant mode keeps the raw token in
/// preserved source attributes and does not fail the whole read.
fn filter_extra_attrs_tolerant(
    attrs: &BTreeMap<String, String>,
    known: &[&str],
    names: &AttributeNames,
) -> Vec<(String, AttrValue)> {
    attrs
        .iter()
        .filter(|(name, _)| !known.contains(&name.as_str()))
        .map(|(name, value)| {
            let value = if names.is_quoted(name) {
                AttrValue::quoted_unchecked(value.clone())
            } else {
                AttrValue::bare_unchecked(value.clone())
            };
            (name.clone(), value)
        })
        .collect()
}

/// A required attribute that is absent in tolerant mode becomes an empty
/// string in the typed field; the raw source attributes still record absence.
fn tolerant_string(value: Result<String>, options: &MasterPlaylistParseOptions) -> Result<String> {
    match value {
        Ok(value) => Ok(value),
        Err(_) if options.is_tolerant() => Ok(String::new()),
        Err(err) => Err(err),
    }
}

/// An unparsable numeric/enumerated attribute gets `default` in tolerant
/// mode; strict mode returns the parse error unchanged.
fn tolerant_value<T>(
    value: Result<T>,
    options: &MasterPlaylistParseOptions,
    default: impl FnOnce() -> T,
) -> Result<T> {
    match value {
        Ok(value) => Ok(value),
        Err(_) if options.is_tolerant() => Ok(default()),
        Err(err) => Err(err),
    }
}

/// Source metadata collected while parsing, later moved into
/// [`TolerantMasterPlaylist`].
struct SourceMetaParts {
    line: usize,
    attrs: Vec<(String, AttrValue)>,
}

impl From<SourceMetaParts> for SourceMeta {
    fn from(parts: SourceMetaParts) -> Self {
        Self::new(parts.line, parts.attrs)
    }
}

fn source_meta(
    options: &MasterPlaylistParseOptions,
    line: usize,
    attrs: &BTreeMap<String, String>,
    names: &AttributeNames,
) -> SourceMeta {
    SourceMetaParts {
        line: if options.is_tolerant() { line } else { 0 },
        attrs: if options.is_tolerant() {
            source_attrs(attrs, names)
        } else {
            Vec::new()
        },
    }
    .into()
}

/// All attributes in sorted name order with their wire quoting preserved.
fn source_attrs(
    attrs: &BTreeMap<String, String>,
    names: &AttributeNames,
) -> Vec<(String, AttrValue)> {
    attrs
        .iter()
        .map(|(name, value)| {
            let value = if names.is_quoted(name) {
                AttrValue::quoted_unchecked(value.clone())
            } else {
                AttrValue::bare_unchecked(value.clone())
            };
            (name.clone(), value)
        })
        .collect()
}

/// Parse a `FRAME-RATE=<decimal-floating-point>` attribute value into an exact
/// millihertz [`FrameRate`], rounding half-up to three decimal places without
/// any floating-point arithmetic; any number of fraction digits is accepted
/// (RFC 8216bis §4.2 `decimal-floating-point` has no digit limit).
pub(super) fn parse_frame_rate(v: &str, line_no: usize, line: &str) -> Result<FrameRate> {
    let t = v.trim();
    if !is_valid_decimal_token(t, false) {
        return Err(Error::hls_parse(
            line_no,
            line,
            format!("FRAME-RATE value {v:?} is not a valid decimal number"),
        ));
    }
    let (int_part, frac_part) = match t.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (t, None),
    };
    let out_of_range = || {
        Error::hls_parse(
            line_no,
            line,
            format!("FRAME-RATE value {v:?} is out of range"),
        )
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
    let h = split.next().ok_or_else(|| {
        Error::hls_parse(
            line_no,
            line,
            format!("RESOLUTION value {v:?} is not of the form <width>x<height>"),
        )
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

/// Attach a typed `EXT-X-MEDIA` rule kind to a strict parse failure.
///
/// The input errors come from this crate's own attribute helpers, each of
/// which names the attribute in its reason or typed field; anything that is
/// not one of the known `EXT-X-MEDIA` rules stays untouched so it remains
/// visible to a validator (e.g. a variant URI failure).
fn classify_media_attribute_error(err: Error, line_no: usize, line: &str) -> Error {
    use crate::error::MasterAttributeViolationKind as K;
    if matches!(err, Error::MasterAttributeViolation { .. }) {
        return err;
    }
    let reason = alloc::format!("{err}");
    let kind = match &err {
        Error::InvalidQuotedString { what, .. } | Error::InvalidUri { what, .. } => {
            if what.contains("STABLE-RENDITION-ID") {
                K::StableRenditionId
            } else if what.contains("LANGUAGE") {
                K::Language
            } else if what.contains("INSTREAM-ID") {
                K::InstreamId
            } else if what.contains("CHARACTERISTICS") {
                K::Characteristics
            } else if what.contains("URI") {
                K::Uri
            } else if what.contains("GROUP-ID") {
                K::MissingGroupId
            } else if what.contains("NAME") {
                K::MissingName
            } else {
                return err;
            }
        }
        Error::HlsParse { reason, .. } => {
            if reason.contains("TYPE is CLOSED-CAPTIONS") && reason.contains("URI") {
                K::ClosedCaptionsUri
            } else if reason.contains("missing required TYPE") {
                K::MissingType
            } else if reason.contains("invalid TYPE") {
                K::InvalidType
            } else if reason.contains("GROUP-ID") {
                K::MissingGroupId
            } else if reason.contains("NAME") && !reason.contains("DEFAULT") {
                K::MissingName
            } else if reason.contains("INSTREAM-ID") {
                K::InstreamId
            } else if reason.contains("STABLE-RENDITION-ID") {
                K::StableRenditionId
            } else if reason.contains("BIT-DEPTH") {
                K::BitDepth
            } else if reason.contains("SAMPLE-RATE") {
                K::SampleRate
            } else if reason.contains("CHANNELS") {
                K::Channels
            } else if reason.contains("CHARACTERISTICS") {
                K::Characteristics
            } else if reason.contains("FORCED") {
                K::Forced
            } else if reason.contains("DEFAULT") || reason.contains("AUTOSELECT") {
                K::DefaultAutoselect
            } else if reason.contains("LANGUAGE") || reason.contains("ASSOC-LANGUAGE") {
                K::Language
            } else if reason.contains("EXT-X-MEDIA URI") {
                K::Uri
            } else {
                return err;
            }
        }
        _ => return err,
    };
    Error::master_attribute_violation(line_no, line, kind, reason)
}

fn parse_media_rendition_with_options(
    rest: &str,
    line_no: usize,
    line: &str,
    options: &MasterPlaylistParseOptions,
) -> Result<(MediaRendition, SourceMeta)> {
    let tolerant = options.is_tolerant();
    let (attrs, quoted) = parse_master_attrs(rest, options)?;

    // TYPE (REQUIRED)
    let type_str = tolerant_string(
        require_attr(&attrs, "TYPE", line_no, line, "EXT-X-MEDIA"),
        options,
    )?;
    let media_type = match type_str.as_str() {
        "AUDIO" => MediaType::Audio,
        "VIDEO" => MediaType::Video,
        "SUBTITLES" => MediaType::Subtitles,
        "CLOSED-CAPTIONS" => MediaType::ClosedCaptions,
        _ if tolerant => MediaType::default(),
        _ => {
            return Err(Error::hls_parse(
                line_no,
                line,
                format!("EXT-X-MEDIA invalid TYPE {type_str:?}"),
            ));
        }
    };

    let group_id = tolerant_string(
        require_attr(&attrs, "GROUP-ID", line_no, line, "EXT-X-MEDIA"),
        options,
    )?;

    let name = tolerant_string(
        require_attr(&attrs, "NAME", line_no, line, "EXT-X-MEDIA"),
        options,
    )?;

    // URI
    let uri = attrs.get("URI").cloned();
    let uri = if media_type == MediaType::ClosedCaptions && tolerant {
        None
    } else {
        uri
    };
    if media_type == MediaType::ClosedCaptions && uri.is_some() {
        return Err(Error::hls_parse(
            line_no,
            line,
            "EXT-X-MEDIA URI MUST NOT be present when TYPE is CLOSED-CAPTIONS".to_string(),
        ));
    }

    let language = attrs.get("LANGUAGE").cloned();
    let assoc_language = attrs.get("ASSOC-LANGUAGE").cloned();
    if let Some(l) = &language {
        tolerant_result(validate_quoted_string(l, "EXT-X-MEDIA LANGUAGE"), options)?;
    }
    if let Some(l) = &assoc_language {
        tolerant_result(
            validate_quoted_string(l, "EXT-X-MEDIA ASSOC-LANGUAGE"),
            options,
        )?;
    }

    let stable_rendition_id = attrs.get("STABLE-RENDITION-ID").cloned();
    if let Some(sri) = &stable_rendition_id {
        tolerant_result(
            validate_quoted_string(sri, "EXT-X-MEDIA STABLE-RENDITION-ID"),
            options,
        )?;
    }

    // DEFAULT / AUTOSELECT
    let default = tolerant_yes_no(&attrs, "DEFAULT", options)?.unwrap_or(false);
    let autoselect_attr = tolerant_yes_no(&attrs, "AUTOSELECT", options)?;
    let autoselect = autoselect_attr.unwrap_or(false);
    if default && autoselect_attr == Some(false) && !tolerant {
        return Err(Error::hls_parse(
            line_no,
            line,
            "EXT-X-MEDIA AUTOSELECT MUST be YES when DEFAULT is YES".to_string(),
        ));
    }

    // FORCED
    let forced = tolerant_yes_no(&attrs, "FORCED", options)?.unwrap_or(false);
    if attrs.contains_key("FORCED") && media_type != MediaType::Subtitles && !tolerant {
        return Err(Error::hls_parse(
            line_no,
            line,
            "EXT-X-MEDIA FORCED MUST NOT be present unless TYPE is SUBTITLES".to_string(),
        ));
    }
    let forced = if tolerant {
        forced && media_type == MediaType::Subtitles
    } else {
        forced
    };

    // INSTREAM-ID
    let instream_id = if let Some(v) = attrs.get("INSTREAM-ID") {
        tolerant_result(
            validate_quoted_string(v, "EXT-X-MEDIA INSTREAM-ID"),
            options,
        )?;
        if media_type == MediaType::ClosedCaptions {
            match InstreamId::parse_closed_captions(v) {
                Ok(id) => Some(id),
                // Keep a readable typed value for a validator that reads
                // the preserved source attributes to report the token.
                Err(_) if tolerant => None,
                Err(err) => return Err(err),
            }
        } else {
            Some(InstreamId::Other(v.clone()))
        }
    } else {
        None
    };

    // BIT-DEPTH / SAMPLE-RATE / CHANNELS only for AUDIO
    let bit_depth = attrs
        .get("BIT-DEPTH")
        .map(|v| {
            tolerant_value(
                parse_decimal_int(v, line_no, line, "BIT-DEPTH"),
                options,
                || 0,
            )
        })
        .transpose()?;
    let sample_rate = attrs
        .get("SAMPLE-RATE")
        .map(|v| {
            tolerant_value(
                parse_decimal_int(v, line_no, line, "SAMPLE-RATE"),
                options,
                || 0,
            )
        })
        .transpose()?;
    let channels = attrs.get("CHANNELS").cloned();
    let (bit_depth, sample_rate, channels) = if media_type != MediaType::Audio && tolerant {
        (None, None, None)
    } else {
        (bit_depth, sample_rate, channels)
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
    let extra_attrs = if tolerant {
        filter_extra_attrs_tolerant(&attrs, KNOWN, &quoted)
    } else {
        filter_extra_attrs(&attrs, KNOWN, &quoted)?
    };

    // INSTREAM-ID version row 13 for non-CC is handled in version derivation.

    let rendition = MediaRendition {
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
    };
    let source = source_meta(options, line_no, &attrs, &quoted);
    if !tolerant {
        validate_media_rendition(&rendition, (line_no, line))?;
    }
    Ok((rendition, source))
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

fn validate_media_rendition(rendition: &MediaRendition, at: (usize, &str)) -> Result<()> {
    let fail = |reason: &'static str| Error::hls_parse(at.0, at.1, reason);
    if rendition.group_id.is_empty() {
        return Err(fail("EXT-X-MEDIA GROUP-ID must be non-empty"));
    }
    validate_quoted_string(&rendition.group_id, "EXT-X-MEDIA GROUP-ID")?;
    if rendition.name.is_empty() {
        return Err(fail("EXT-X-MEDIA NAME must be non-empty"));
    }
    validate_quoted_string(&rendition.name, "EXT-X-MEDIA NAME")?;
    if rendition.media_type == MediaType::ClosedCaptions {
        if rendition.uri.is_some() {
            return Err(fail(
                "EXT-X-MEDIA URI MUST NOT be present when TYPE is CLOSED-CAPTIONS",
            ));
        }
        if rendition.instream_id.is_none() {
            return Err(fail(
                "EXT-X-MEDIA INSTREAM-ID REQUIRED when TYPE is CLOSED-CAPTIONS",
            ));
        }
    }
    if rendition.forced && rendition.media_type != MediaType::Subtitles {
        return Err(fail(
            "EXT-X-MEDIA FORCED MUST NOT be present unless TYPE is SUBTITLES",
        ));
    }
    if rendition.bit_depth.is_some() && rendition.media_type != MediaType::Audio {
        return Err(fail(
            "EXT-X-MEDIA BIT-DEPTH MUST NOT be present unless TYPE is AUDIO",
        ));
    }
    if rendition.sample_rate.is_some() && rendition.media_type != MediaType::Audio {
        return Err(fail(
            "EXT-X-MEDIA SAMPLE-RATE MUST NOT be present unless TYPE is AUDIO",
        ));
    }
    if rendition.channels.is_some() && rendition.media_type != MediaType::Audio {
        return Err(fail(
            "EXT-X-MEDIA CHANNELS MUST NOT be present unless TYPE is AUDIO",
        ));
    }
    if let Some(uri) = &rendition.uri {
        validate_uri(uri, "EXT-X-MEDIA URI")?;
    }
    if let Some(sri) = &rendition.stable_rendition_id {
        validate_quoted_string(sri, "EXT-X-MEDIA STABLE-RENDITION-ID")?;
    }
    if let Some(instream_id) = &rendition.instream_id {
        let value = instream_id.render();
        validate_quoted_string(&value, "EXT-X-MEDIA INSTREAM-ID")?;
        let closed_captions = rendition.media_type == MediaType::ClosedCaptions;
        let cc_form = !matches!(instream_id, InstreamId::Other(_));
        if closed_captions != cc_form {
            return Err(Error::InstreamIdTypeMismatch {
                media_type: rendition.media_type,
                value,
            });
        }
        if closed_captions {
            InstreamId::parse_closed_captions(&value)?;
        }
    }
    if let Some(channels) = &rendition.channels {
        validate_quoted_string(channels, "EXT-X-MEDIA CHANNELS")?;
    }
    Ok(())
}
