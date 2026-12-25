use super::*;

impl Reader {
    /// The next step.
    ///
    /// Named `step`, not `next`: each step borrows the reader (the
    /// [`Step::Tracks`] arm hands out its own track table), which
    /// [`Iterator::next`]'s signature cannot express.
    pub fn step(&mut self) -> Result<Step<'_>> {
        if let Some(damage) = self.next_damage()? {
            return Ok(Step::Damage(damage));
        }
        if let Some(pending) = self.pending {
            return need_step(pending.range());
        }
        if self.done {
            return Ok(Step::Done);
        }
        if self.seek_phase_scanning() {
            return self.walk_step();
        }
        // A queued fragment whose `mdat` has arrived resolves one at a time,
        // in file order, before the walk reads the next header: a forward-only
        // source has not yet passed a payload it can still address.
        if self.ready.is_none()
            && let Some(fragment) = self.fragments.front_mut()
            && fragment.moof.is_some()
            && (fragment.has_new_mdat() || fragment.try_preceding())
        {
            self.finish_fragment(Unresolved::Keep)?;
        }
        if self.ready.is_some()
            && let Some(step) = self.next_fragment_step()
        {
            return Ok(match step {
                FragmentStep::Fragment(info) => Step::Fragment(info),
                FragmentStep::Sample(sample) => Step::Sample(sample),
            });
        }
        if self.movie.is_some() {
            if !self.emitted_tracks {
                self.emitted_tracks = true;
                return Ok(Step::Tracks(&self.tracks));
            }
            if !self.emitted_metadata {
                self.emitted_metadata = true;
                if self.metadata.is_some() {
                    return self.metadata_step();
                }
            }
            if let Some(sample) = self.next_sample()? {
                return Ok(Step::Sample(sample));
            }
            if !self.fragmented && self.config.source == Source::ForwardOnly {
                // A forward-only caller has already streamed past the sample
                // data, so the boxes after it cannot be re-read; finish here
                // rather than demand a range behind the source's position.
                return self.finish_step();
            }
        }
        self.walk_step()
    }

    pub(super) fn metadata_step(&self) -> Result<Step<'_>> {
        match self.metadata.as_ref() {
            Some(metadata) => Ok(Step::Metadata(metadata)),
            None => Err(Error::InvalidInput("metadata step without metadata")),
        }
    }

    /// Read the next top-level box header, or finish at the end of the input.
    pub(super) fn walk_step(&mut self) -> Result<Step<'_>> {
        if let Some(scan) = self.scan {
            let total = self.config.total_len.unwrap_or(u64::MAX);
            if scan.cursor >= scan.limit.min(total) {
                // Nothing ahead can be validated: the rest of the input is
                // unreadable, and the walk says so once.
                self.scan = None;
                self.warn(Warning::Resynchronised {
                    offset: scan.damaged,
                });
                self.done = true;
                return self.finish_step();
            }
            let end = total.min(scan.limit);
            let len = (end - scan.cursor).min(SCAN_WINDOW);
            let range = self.request(scan.cursor, len)?;
            self.pending = Some(Pending::Scan(range));
            return need_step(range);
        }
        match self.next_header_range()? {
            Some(range) => {
                self.pending = Some(Pending::Header(range));
                need_step(range)
            }
            None => {
                if let Some(request) = self
                    .seek
                    .filter(|request| matches!(request.phase, SeekPhase::Scanning))
                {
                    if self.seek_via_mfra(request)? {
                        return self.step();
                    }
                    if let Some(pending) = self.pending {
                        return need_step(pending.range());
                    }
                }
                while !self.fragments.is_empty() {
                    self.finish_fragment(Unresolved::Fail)?;
                    if let Some(step) = self.next_fragment_step() {
                        return Ok(match step {
                            FragmentStep::Fragment(info) => Step::Fragment(info),
                            FragmentStep::Sample(sample) => Step::Sample(sample),
                        });
                    }
                }
                self.finish_step()
            }
        }
    }
}

impl Reader {
    pub(super) fn next_header_range(&mut self) -> Result<Option<ByteRange>> {
        let len = match self.config.total_len {
            Some(total) if self.pos >= total => return Ok(None),
            Some(total) => (total - self.pos).min(MIN_BOX_HEADER_BYTES),
            None => MIN_BOX_HEADER_BYTES,
        };
        self.request(self.pos, len).map(Some)
    }

    pub(super) fn request(&mut self, offset: u64, len: u64) -> Result<ByteRange> {
        if self.config.source == Source::ForwardOnly && offset < self.highest_requested {
            return Err(Error::MoovAfterMdatForwardOnly);
        }
        let range = ByteRange::new(offset, len);
        self.highest_requested = self.highest_requested.max(offset);
        Ok(range)
    }

    fn queue_whole_box(
        &mut self,
        offset: u64,
        size: u64,
        end: u64,
        label: &'static str,
        limit: u64,
        pending: fn(ByteRange) -> Pending,
    ) -> Result<()> {
        if size > limit {
            return Err(Error::limit_exceeded(label, limit, size));
        }
        let range = ByteRange::new(offset, size);
        self.request(offset, size)?;
        self.pending = Some(pending(range));
        self.pos = end;
        Ok(())
    }

    fn dispatch_box(
        &mut self,
        header: crate::box_types::BoxHeader,
        offset: u64,
        size: u64,
        end: u64,
    ) -> Result<()> {
        if header.box_type.is(b"ftyp") {
            return self.queue_whole_box(
                offset,
                size,
                end,
                "ftyp size",
                self.config.limits.max_moov_bytes,
                Pending::Ftyp,
            );
        }
        if header.box_type.is(b"moov") {
            if self.config.source == Source::ForwardOnly && self.saw_mdat {
                return Err(Error::MoovAfterMdatForwardOnly);
            }
            return self.queue_whole_box(
                offset,
                size,
                end,
                "moov size",
                self.config.limits.max_moov_bytes,
                Pending::Moov,
            );
        }
        if header.box_type.is(b"ssix") {
            return self.queue_whole_box(
                offset,
                size,
                end,
                "subsegment index size",
                self.config.limits.max_moov_bytes,
                Pending::Subsegment,
            );
        }
        if header.box_type.is(b"sidx") {
            return self.queue_whole_box(
                offset,
                size,
                end,
                "index size",
                self.config.limits.max_moov_bytes,
                Pending::Index,
            );
        }
        if header.box_type.is(b"moof") {
            if let Some(request) = self
                .seek
                .filter(|request| matches!(request.phase, SeekPhase::Scanning))
            {
                if let Some(resume) = request.resume.filter(|resume| *resume > offset) {
                    self.pos = resume;
                    return Ok(());
                }
                // No `sidx` precedes the fragments: nothing is consumed here,
                // so the walk reads this header again once it has a position.
                self.pos = offset;
                return self.seek_via_mfra(request).map(|_| ());
            }
            // A `moof` ends only a queued fragment whose `mdat` has already
            // arrived; a run of `moof`s ahead of their shared `mdat` (the CMF2
            // shape, one `moof` per track, §8.8.4) stays queued.
            if self
                .fragments
                .front()
                .is_some_and(FragmentState::has_following_mdat)
            {
                self.finish_fragment(Unresolved::Fail)?;
                self.pos = offset;
                return Ok(());
            }
            let limit = self.config.limits.max_fragment_bytes;
            let held: u64 = self.fragments.iter().fold(0u64, |total, fragment| {
                total.saturating_add(fragment.range.len())
            });
            if held.saturating_add(size) > limit {
                return Err(Error::limit_exceeded(
                    "fragment size",
                    limit,
                    held.saturating_add(size),
                ));
            }
            let fragment = ByteRange::new(offset, size);
            self.request(offset, size)?;
            self.pending = Some(Pending::Moof(fragment));
            self.saw_moof = true;
            self.identified_media.clear();
            self.fragment_truncation_reported = false;
            let mdats: Vec<MdatRange> = self
                .last_mdat
                .take()
                .filter(|_| self.config.source == Source::Seekable)
                .into_iter()
                .collect();
            self.pre_moov_between = 0;
            let mdats_preceding = !mdats.is_empty();
            self.fragments.push_back(FragmentState {
                offset,
                range: fragment,
                moof: None,
                preceding: mdats.len(),
                tried_preceding: false,
                tried_mdats: 0,
                mdats,
                before_split: if mdats_preceding {
                    self.between_at_mdat.min(self.between.len())
                } else {
                    self.between.len()
                },
                before: core::mem::take(&mut self.between),
                layout: None,
            });
            self.pos = end;
            return Ok(());
        }
        if header.box_type.is(b"meta") {
            self.saw_file_meta = true;
        }
        if header.box_type.is(b"mfra") && size <= self.config.limits.max_metadata_item_bytes {
            return self.queue_whole_box(
                offset,
                size,
                end,
                "mfra size",
                self.config.limits.max_metadata_item_bytes,
                Pending::MfraForm,
            );
        }
        if header.box_type.is(b"mdat") {
            self.saw_mdat = true;
            let payload = offset.saturating_add(header.header_size() as u64);
            self.between_at_mdat = self.between.len();
            let mut range = MdatRange::new(payload, end).with_box_start(offset);
            if header.size == 0 {
                range = range.with_to_end();
            }
            self.last_mdat = Some(range);
            self.remember_mdat(range);
            self.remember_mdat_span(range, offset, size, header);
            self.note_media_lead(range);
            self.note_leading_mdats();
            self.push_mdat_range(range)?;
        } else if header.box_type.is(&crate::segments::IMDA) {
            self.saw_mdat = true;
            let payload = offset.saturating_add(
                (header.header_size() + crate::segments::IMDA_IDENTIFIER_LEN) as u64,
            );
            self.last_mdat = Some(MdatRange::new(payload, end));
            self.remember_mdat(MdatRange::new(payload, end));
            self.push_mdat_range(MdatRange::new(payload, end))?;
            let head = ByteRange::new(
                offset,
                ((header.header_size() + crate::segments::IMDA_IDENTIFIER_LEN) as u64).min(size),
            );
            self.request(offset, head.len())?;
            self.pos = end;
            self.pending = Some(Pending::Imda {
                head,
                payload_end: end,
            });
            return Ok(());
        } else if self
            .fragments
            .front()
            .is_some_and(FragmentState::has_following_mdat)
            && !header.box_type.is(b"free")
        {
            // A box other than `mdat`/`free` after a fragment's media ends that
            // fragment; nothing is consumed here, so the walk reads this header
            // again as the next step's first box.
            self.finish_fragment(Unresolved::Fail)?;
            self.pos = offset;
            return Ok(());
        }
        self.pos = end;
        if !header.box_type.is(b"mdat")
            && size <= self.config.limits.max_metadata_item_bytes
            && (carried_top_level(&header.box_type.get()) || header.box_type.is(b"styp"))
            && (self.config.limits.max_carried_box_bytes > 0
                || typed_top_level(&header.box_type.get()))
        {
            let range = ByteRange::new(offset, size);
            self.pending = Some(Pending::TopLevel(range));
        }
        Ok(())
    }

    pub(super) fn accept_header(&mut self, range: ByteRange, bytes: &[u8]) -> Result<()> {
        let offset = range.offset();
        if bytes.len() < BOX_HEADER_MIN_SIZE {
            // The input ends inside a box header: the bytes cannot describe a
            // box, so the walk stops and reports the tail.
            let end = offset.saturating_add(crate::reader::helpers::len_u64(bytes));
            if self.at_end(end) {
                if !bytes.is_empty() {
                    self.warn(Warning::TrailingBytes {
                        box_type: [0u8; BOX_TYPE_SIZE],
                        offset,
                        carried: crate::reader::helpers::len_u64(bytes),
                    });
                }
                self.done = true;
                return Ok(());
            }
            return Err(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(
                    BOX_HEADER_MIN_SIZE,
                    bytes.len(),
                    "top-level box header",
                ),
            ));
        }
        let raw_size = broadcast_core::wire::Reader::at(bytes, 0).u32("top-level box size")?;
        let uuid = &bytes[4..8] == b"uuid";
        let largesize = raw_size == crate::box_types::SIZE_INDICATES_LARGESIZE;
        let required = MIN_BOX_HEADER_BYTES
            .saturating_add(if largesize {
                crate::box_types::LARGESIZE_SIZE as u64
            } else {
                0
            })
            .saturating_add(if uuid {
                crate::box_types::UUID_TYPE_SIZE as u64
            } else {
                0
            })
            .min(MAX_BOX_HEADER_BYTES);
        let supplied = crate::reader::helpers::len_u64(bytes);
        if supplied < required && range.len() < required {
            let len = match self.config.total_len {
                Some(total) => total.saturating_sub(offset).min(required),
                None => required,
            };
            if len > range.len() {
                self.pending = Some(Pending::Header(ByteRange::new(offset, len)));
                return Ok(());
            }
        }
        let header = match BoxHeader::parse(bytes) {
            Ok(header) => header,
            Err(err) => {
                if self.tolerated() {
                    return self.begin_scan(offset);
                }
                return Err(err);
            }
        };
        let mut size = if header.size == 0 {
            let total = self.config.total_len.ok_or(Error::InvalidInput(
                "a size-0 box needs the total input length",
            ))?;
            total.checked_sub(offset).ok_or(Error::InvalidInput(
                "a size-0 box starts past the input end",
            ))?
        } else {
            header.size
        };
        // A size that cannot hold its own header (a `uuid` box needs its
        // extended type too, §4.2) frames nothing.
        if size < header.header_size() as u64 {
            if self.tolerated() {
                return self.begin_scan(offset);
            }
            return Err(Error::BoxSizeUnderflow {
                size,
                header_size: header.header_size(),
            });
        }
        // A size past the end of the address space overruns any known input
        // length, and is handled as the overrun below.
        let mut end = offset
            .checked_add(size)
            .or(self.config.total_len.map(|_| u64::MAX))
            .ok_or(Error::InvalidInput("top-level box end overflow"))?;
        if let Some(total) = self.config.total_len
            && end > total
        {
            // A media box or a structural container that overruns the input is
            // clamped to what the input holds: its bytes are the ones the
            // samples live in or the tables are read from, so they are worth
            // keeping. Any other box is skipped and the walk looks for the
            // next header it can validate.
            let clampable = header.box_type.is(b"mdat")
                || header.box_type.is(b"moof")
                || header.box_type.is(b"moov")
                || header.box_type.is(b"mfra");
            if self.tolerated() && clampable {
                end = total;
                size = end.saturating_sub(offset);
                if header.box_type.is(b"mdat") {
                    if !self.fragments.is_empty() {
                        self.warn_truncated_fragment(offset);
                    } else {
                        self.warn_truncated_mdat(offset);
                    }
                } else if header.box_type.is(b"moof") {
                    self.warn_truncated_fragment(offset);
                    self.done = true;
                } else {
                    self.warn(Warning::ClampedBox {
                        box_type: header.box_type.get(),
                        offset,
                    });
                }
            } else if self.tolerated() {
                return self.begin_scan(offset);
            } else {
                return Err(Error::BufferTooShort(
                    broadcast_core::error::BufferTooShort::new(
                        usize::try_from(size).unwrap_or(usize::MAX),
                        usize::try_from(total.saturating_sub(offset)).unwrap_or(usize::MAX),
                        "top-level box body",
                    ),
                ));
            }
        }
        self.open_box = Some(ByteRange::new(offset, size));
        self.dispatch_box(header, offset, size, end)
    }
    /// Record an `mdat` for a rewrite, bounded by the caller's mdat-range
    /// budget. Beyond it the reader still parses the samples; the writer keeps
    /// only the spans it was given.
    pub(super) fn remember_mdat_span(
        &mut self,
        payload: MdatRange,
        offset: u64,
        size: u64,
        header: crate::box_types::BoxHeader,
    ) {
        let cap = self.config.limits.max_mdat_ranges_per_fragment;
        if u64::try_from(self.mdats.len()).is_ok_and(|len| len >= u64::from(cap)) {
            if !self.mdat_layout_warned {
                self.mdat_layout_warned = true;
                self.warn(Warning::CarryBudgetExceeded {
                    box_type: *b"mdat",
                    offset,
                    size,
                });
            }
            return;
        }
        self.mdats.push(crate::plan::MdatSpan {
            box_start: offset,
            box_size: size,
            payload_start: payload.start(),
            header: if payload.to_end() {
                crate::plan::MdatHeaderForm::ToEnd
            } else if header.header_size() as u64 > crate::box_types::BOX_HEADER_MIN_SIZE as u64 {
                crate::plan::MdatHeaderForm::Largesize
            } else {
                crate::plan::MdatHeaderForm::Compact
            },
        });
    }

    /// Hand one `mdat`/`imda` payload range to every queued fragment. A
    /// fragment already holding the caller's maximum is ended first with what
    /// it has, so a run of empty `mdat`s cannot grow it without bound.
    /// Note the bytes of an `mdat` that precede the first chunk any track
    /// addresses, once both are known.
    pub(super) fn note_media_lead(&mut self, range: MdatRange) {
        if let Some(first) = self.first_chunk
            && range.start() <= first
            && first < range.end()
        {
            self.mdat_header = if range.to_end() {
                crate::plan::MdatHeaderForm::ToEnd
            } else if range.start() - range.box_start()
                > crate::box_types::BOX_HEADER_MIN_SIZE as u64
            {
                crate::plan::MdatHeaderForm::Largesize
            } else {
                crate::plan::MdatHeaderForm::Compact
            };
        }
        if self.media_lead.is_some() {
            return;
        }
        let Some(first) = self.first_chunk else {
            return;
        };
        if range.start() < first && first < range.end() {
            self.media_lead = Some(ByteRange::new(range.start(), first - range.start()));
        }
    }

    /// Note the whole `mdat` boxes that sit directly before the `mdat` holding
    /// the first chunk of a movie that is not fragmented: no chunk can address
    /// them, so a rewrite carries them as a source range. Bounded by the
    /// `mdat` ranges the reader keeps (`max_mdat_ranges_per_fragment`).
    pub(super) fn note_leading_mdats(&mut self) {
        if self.leading_mdats.is_some() {
            return;
        }
        let Some(first) = self.first_chunk else {
            return;
        };
        if self.movie.as_ref().is_none_or(|movie| movie.mvex.is_some()) {
            return;
        }
        let Some(mut at) = self
            .earlier_mdats
            .iter()
            .find(|range| range.start() <= first && first < range.end())
            .map(MdatRange::box_start)
        else {
            return;
        };
        let main = at;
        while let Some(previous) = self.earlier_mdats.iter().find(|range| range.end() == at) {
            at = previous.box_start();
        }
        if at < main {
            self.leading_mdats = Some(ByteRange::new(at, main - at));
        }
    }

    /// Record an `mdat` payload for fragments that address data further back
    /// than the `mdat` just before them, within the caller's
    /// `max_mdat_ranges_per_fragment`; the oldest is forgotten first.
    pub(super) fn remember_mdat(&mut self, range: MdatRange) {
        let cap =
            usize::try_from(self.config.limits.max_mdat_ranges_per_fragment).unwrap_or(usize::MAX);
        if cap == 0 {
            return;
        }
        while self.earlier_mdats.len() >= cap {
            self.earlier_mdats.pop_front();
        }
        self.earlier_mdats.push_back(range);
    }

    /// The payloads a fragment's runs may address once the `mdat`s recorded
    /// before it are added to those it holds, in file order. `None` when no
    /// recorded payload is new to it.
    pub(super) fn with_earlier_mdats(&self, state: &FragmentState) -> Option<Vec<MdatRange>> {
        let first = state.mdats.first().map(MdatRange::start);
        let earlier: Vec<MdatRange> = self
            .earlier_mdats
            .iter()
            .copied()
            .filter(|range| {
                range.end() <= state.offset && first.is_none_or(|at| range.start() < at)
            })
            .collect();
        if earlier.is_empty() {
            return None;
        }
        let mut all = earlier;
        all.extend_from_slice(&state.mdats);
        Some(all)
    }

    pub(super) fn push_mdat_range(&mut self, range: MdatRange) -> Result<()> {
        let cap =
            usize::try_from(self.config.limits.max_mdat_ranges_per_fragment).unwrap_or(usize::MAX);
        while self
            .fragments
            .front()
            .is_some_and(|fragment| fragment.mdats.len() >= cap)
        {
            self.finish_fragment(Unresolved::Fail)?;
        }
        for fragment in &mut self.fragments {
            if fragment.mdats.len() < cap {
                fragment.mdats.push(range);
            }
        }
        Ok(())
    }

    /// Where a top-level box the writer does not model sits, relative to the
    /// boxes the writer emits.
    pub(super) fn top_level_position(&self) -> BoxPosition {
        if self.saw_mdat {
            BoxPosition::AfterMdat
        } else if self.movie.is_some() {
            BoxPosition::AfterMoov
        } else {
            BoxPosition::AfterFtyp
        }
    }

    /// Keep one top-level box outside `ftyp`/`moov`/`mdat` so a rewrite can
    /// reproduce it in place.
    pub(super) fn tag_imda(
        &mut self,
        head_offset: u64,
        (identifier, payload_offset): (u32, usize),
    ) {
        let start = head_offset.saturating_add(payload_offset as u64);
        let tag = |range: &mut MdatRange| {
            if range.start() == start {
                *range = range.with_identifier(identifier);
            }
        };
        for fragment in &mut self.fragments {
            fragment.mdats.iter_mut().for_each(tag);
        }
        self.last_mdat.iter_mut().for_each(tag);
        self.earlier_mdats.iter_mut().for_each(tag);
    }

    pub(super) fn accept_imda(
        &mut self,
        head_offset: u64,
        payload_end: u64,
        (identifier, payload_offset): (u32, usize),
    ) {
        if self.saw_moof {
            return;
        }
        let start = head_offset.saturating_add(payload_offset as u64);
        self.identified_media.push(IdentifiedMediaData {
            identifier,
            payload: ByteRange::new(start, payload_end.saturating_sub(start)),
        });
    }

    /// Start looking forward for the next top-level box header, bounded by the
    /// caller's scan limit.
    pub(super) fn begin_scan(&mut self, damaged: u64) -> Result<()> {
        let total = self.config.total_len.unwrap_or(u64::MAX);
        let limit = damaged
            .saturating_add(self.config.limits.max_resync_scan_bytes)
            .min(total);
        self.scan = Some(Scan {
            damaged,
            cursor: damaged.saturating_add(MIN_BOX_HEADER_BYTES),
            limit,
        });
        self.pos = damaged;
        Ok(())
    }

    /// Look for the next top-level box header in one scan window.
    ///
    /// A candidate is a header whose four-CC is one the walk understands and
    /// whose declared size is consistent with the input, so a run of random
    /// bytes cannot be mistaken for one.
    pub(super) fn accept_scan(&mut self, range: ByteRange, bytes: &[u8]) -> Result<()> {
        let Some(scan) = self.scan else {
            return Err(Error::InvalidInput("scan window with no scan"));
        };
        let total = self.config.total_len.unwrap_or(u64::MAX);
        for (position, window) in bytes.windows(BOX_HEADER_MIN_SIZE).enumerate() {
            if window.len() < BOX_HEADER_MIN_SIZE {
                break;
            }
            let candidate = u64::try_from(position).unwrap_or(u64::MAX) + range.offset();
            let fourcc: [u8; BOX_TYPE_SIZE] = window[BOX_TYPE_OFFSET..BOX_HEADER_MIN_SIZE]
                .try_into()
                .unwrap_or([0u8; BOX_TYPE_SIZE]);
            if !resync_type(&fourcc) {
                continue;
            }
            let Ok(raw) = broadcast_core::wire::Reader::at(window, 0).u32("candidate box size")
            else {
                continue;
            };
            let size = match raw {
                0 => total.saturating_sub(candidate),
                1 => {
                    let large = bytes.get(
                        position + BOX_HEADER_MIN_SIZE
                            ..position + BOX_HEADER_MIN_SIZE + LARGESIZE_WIDTH,
                    );
                    match large.and_then(|bytes| bytes.try_into().ok()) {
                        Some(bytes) => u64::from_be_bytes(bytes),
                        None => continue,
                    }
                }
                size => u64::from(size),
            };
            if size < MIN_BOX_HEADER_BYTES {
                continue;
            }
            if total != u64::MAX && candidate.saturating_add(size) > total {
                continue;
            }
            self.warn(Warning::Resynchronised {
                offset: scan.damaged,
            });
            self.scan = None;
            self.pos = candidate;
            return Ok(());
        }
        let next =
            end_of(range)?.saturating_sub(u64::try_from(BOX_HEADER_MIN_SIZE - 1).unwrap_or(0));
        self.scan = Some(Scan {
            cursor: next.max(range.offset().saturating_add(1)),
            ..scan
        });
        Ok(())
    }

    pub(super) fn accept_top_level(&mut self, range: ByteRange, bytes: &[u8]) -> Result<()> {
        let (item, _) = parse_box(bytes)?;
        // The file-type declarations only describe the file; one that cannot
        // be parsed is still carried below.
        match &item.four_cc() {
            b"etyp" => match crate::segments::ExtendedTypeBox::parse(bytes) {
                Ok(typed) => self.extended_type = Some(typed),
                Err(err) => self.skip_faulty(*b"etyp", range, err)?,
            },
            b"otyp" => match crate::segments::OriginalFileTypeBox::parse(bytes) {
                Ok(typed) => self.original_type = Some(typed),
                Err(err) => self.skip_faulty(*b"otyp", range, err)?,
            },
            &crate::adobe::ABST => match crate::adobe::BootstrapInfoBox::parse(bytes) {
                Ok(typed) => self.bootstrap_info = Some(typed),
                Err(err) => self.skip_faulty(crate::adobe::ABST, range, err)?,
            },
            &crate::adobe::AFRA => match crate::adobe::FragmentRandomAccessBox::parse(bytes) {
                Ok(typed) => self.fragment_random_access = Some(typed),
                Err(err) => self.skip_faulty(crate::adobe::AFRA, range, err)?,
            },
            &crate::atsc_event::EVTI => {
                match crate::atsc_event::EventInformationBox::parse(bytes) {
                    Ok(typed) => self.push_prelude(FragmentPrelude::EventInformation(typed), range),
                    Err(err) => self.skip_faulty(crate::atsc_event::EVTI, range, err)?,
                }
            }
            &crate::watermark::WMPI => match crate::watermark::WMPaceInfoBox::parse(bytes) {
                Ok(typed) => self.push_prelude(FragmentPrelude::WatermarkPaceInfo(typed), range),
                Err(err) => self.skip_faulty(crate::watermark::WMPI, range, err)?,
            },
            _ => {}
        }
        let budget = self.config.limits.max_carried_box_bytes;
        if budget == 0 {
            return Ok(());
        }
        let size = bytes.len() as u64;
        if self.carried_bytes.saturating_add(size) > budget {
            if !self.tolerated() {
                return Err(Error::limit_exceeded(
                    "carried top-level bytes",
                    budget,
                    self.carried_bytes.saturating_add(size),
                ));
            }
            self.warn(Warning::CarryBudgetExceeded {
                box_type: item.four_cc(),
                offset: range.offset(),
                size,
            });
            return Ok(());
        }
        self.carried_bytes = self.carried_bytes.saturating_add(size);
        let carried = OpaqueBox {
            box_type: item.four_cc(),
            data: item.payload().to_vec(),
            to_end: item.to_end(),
            largesize: item.has_largesize(),
        };
        if !self.saw_moof && carried.box_type == *b"styp" {
            self.index.index_prefix.push(carried);
            return Ok(());
        }
        if !self.saw_moof && carried.box_type == *b"prft" && !self.index.index_prefix.is_empty() {
            self.index.index_suffix.push(carried);
            return Ok(());
        }
        if self.saw_mdat {
            if self.movie.is_none() {
                self.pre_moov_between = self.pre_moov_between.saturating_add(1);
            }
            self.between.push(carried);
        } else {
            let position = self.top_level_position();
            self.top_level.push(TopLevelBox {
                position,
                data: carried,
            });
        }
        Ok(())
    }

    pub(super) fn accept_ftyp(&mut self, range: ByteRange, bytes: &[u8]) -> Result<()> {
        match FileTypeBox::parse_box(bytes) {
            Ok(brand) => self.brand = Some(brand),
            Err(err) => {
                self.skip_faulty(*b"ftyp", range, err)?;
            }
        }
        Ok(())
    }

    pub(super) fn accept_moof(&mut self, bytes: &[u8]) -> Result<()> {
        let tolerate = self.tolerated();
        let mut notes = Vec::new();
        let offset = match self.fragments.back() {
            Some(fragment) => fragment.range.offset(),
            None => {
                return Err(Error::InvalidInput(
                    "moof supplied with no fragment pending",
                ));
            }
        };
        let samples_limit = self.config.limits.max_fragment_samples;
        let held = self
            .fragments
            .iter()
            .filter_map(|fragment| fragment.moof.as_ref())
            .fold(0u64, |total, moof| {
                total.saturating_add(decoded_samples(moof))
            });
        let mut budget = crate::movie_fragment::SampleBudget {
            zero_width: self.config.limits.max_zero_width_trun_samples,
            zero_width_limit: self.config.limits.max_zero_width_trun_samples,
            fragment: Some(crate::movie_fragment::FragmentSamples {
                remaining: usize::try_from(samples_limit.saturating_sub(held))
                    .unwrap_or(usize::MAX),
                limit: samples_limit,
            }),
            structure_boxes: Some((
                self.config.limits.max_structure_boxes,
                self.config.limits.max_depth,
            )),
        };
        let parsed = {
            let mut sink = crate::box_support::Notes::new(bytes, offset, tolerate, &mut notes);
            parse_box(bytes).and_then(|(header, _)| {
                MovieFragmentBox::parse_body_within_notes(header.body, &mut budget, Some(&mut sink))
            })
        };
        self.report_notes(core::mem::take(&mut notes));
        match parsed {
            Ok(mut moof) => {
                let Some(fragment) = self.fragments.back_mut() else {
                    return Err(Error::InvalidInput(
                        "moof supplied with no fragment pending",
                    ));
                };
                // The layout is the moof's *wire* state: the `trex` defaults
                // below are filled into the `tfhd` so the samples resolve, and
                // are not fields the source wrote.
                let layout = match crate::frag_layout::FragmentLayout::from_moof(&moof, offset) {
                    Ok(layout) => layout,
                    // A fragment whose own fields cannot be recorded is
                    // dropped whole and reported; the walk carries on with the
                    // next box.
                    Err(_) if tolerate => {
                        self.fragments.pop_back();
                        self.warn(Warning::MalformedFragment { offset });
                        return Ok(());
                    }
                    Err(err) => return Err(err),
                };
                let mut layout = layout;
                layout.before = core::mem::take(&mut fragment.before);
                fragment.layout = Some(alloc::sync::Arc::new(layout));
                apply_trex_defaults(&mut moof, &self.trex);
                fragment.moof = Some(moof);
                Ok(())
            }
            Err(err) if tolerate && tolerable_fragment_error(&err) => {
                self.fragments.pop_back();
                let truncated = self.config.total_len.is_some_and(|total| self.pos >= total);
                if !self.done {
                    if truncated {
                        self.warn_truncated_fragment(offset);
                    } else {
                        self.warn(Warning::MalformedFragment { offset });
                    }
                }
                if truncated {
                    self.done = true;
                }
                Ok(())
            }
            Err(err) => Err(err),
        }
    }
}
