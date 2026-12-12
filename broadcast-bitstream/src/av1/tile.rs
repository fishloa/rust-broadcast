use super::*;

/// Tile geometry from `tile_info()` (§5.9.15).
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TileInfo {
    /// `uniform_tile_spacing_flag`, `f(1)`.
    uniform_tile_spacing: bool,
    /// `TileCols`, the number of tile columns.
    columns: u32,
    /// `TileRows`, the number of tile rows.
    rows: u32,
    /// `TileColsLog2`.
    cols_log2: u32,
    /// `TileRowsLog2`.
    rows_log2: u32,
    /// `context_update_tile_id`, `f(TileRowsLog2 + TileColsLog2)`.
    pub(super) context_update_tile_id: u32,
    /// `TileSizeBytes`, one plus `tile_size_bytes_minus_1`, `f(2)`, when coded.
    tile_size_bytes: Option<u32>,
}

impl TileInfo {
    /// `NumTiles = TileCols * TileRows` (§5.11.1).
    #[must_use]
    pub fn num_tiles(&self) -> u32 {
        self.columns.saturating_mul(self.rows)
    }
    /// `uniform_tile_spacing_flag`.
    #[must_use]
    pub const fn uniform_tile_spacing(&self) -> bool {
        self.uniform_tile_spacing
    }
    /// `TileCols`.
    #[must_use]
    pub const fn columns(&self) -> u32 {
        self.columns
    }
    /// `TileRows`.
    #[must_use]
    pub const fn rows(&self) -> u32 {
        self.rows
    }
    /// `TileColsLog2`.
    #[must_use]
    pub const fn cols_log2(&self) -> u32 {
        self.cols_log2
    }
    /// `TileRowsLog2`.
    #[must_use]
    pub const fn rows_log2(&self) -> u32 {
        self.rows_log2
    }
    /// `context_update_tile_id`.
    #[must_use]
    pub const fn context_update_tile_id(&self) -> u32 {
        self.context_update_tile_id
    }
    /// `TileSizeBytes`, present when the frame has more than one tile.
    #[must_use]
    pub const fn tile_size_bytes(&self) -> Option<u32> {
        self.tile_size_bytes
    }
}

/// `tile_log2` (§5.9.16): smallest `k` with `blkSize << k >= target`.
fn tile_log2(block_size: u32, target: u32) -> u32 {
    let mut shift = 0u32;
    while shift < u32::BITS && u64::from(block_size) << shift < u64::from(target) {
        shift += 1;
    }
    shift
}

pub(super) fn parse_tile_info(
    reader: &mut BitReader<'_>,
    seq: &SequenceHeader,
    size: &FrameSize,
    limits: &Av1Limits,
) -> Result<TileInfo> {
    let sb_shift = if seq.use_128x128_superblock {
        SB128_MI_SHIFT
    } else {
        SB64_MI_SHIFT
    };
    let sb_round = (1u32 << sb_shift) - 1;
    let sb_cols = size.mi_cols().saturating_add(sb_round) >> sb_shift;
    let sb_rows = size.mi_rows().saturating_add(sb_round) >> sb_shift;
    let sb_size = sb_shift + MI_SIZE_LOG2;
    let max_tile_width_sb = MAX_TILE_WIDTH >> sb_size;
    let max_tile_area_sb = MAX_TILE_AREA >> (sb_size << 1);
    let min_log2_tile_cols = tile_log2(max_tile_width_sb, sb_cols);
    let max_log2_tile_cols = tile_log2(1, sb_cols.min(MAX_TILE_COLS));
    let max_log2_tile_rows = tile_log2(1, sb_rows.min(MAX_TILE_ROWS));
    let sb_count = sb_rows.saturating_mul(sb_cols);
    let min_log2_tiles = min_log2_tile_cols.max(tile_log2(max_tile_area_sb, sb_count));
    let uniform = read_flag(reader, "uniform_tile_spacing_flag")?;
    let (cols_log2, rows_log2, columns, rows) = if uniform {
        let mut cols_log2 = min_log2_tile_cols;
        while cols_log2 < max_log2_tile_cols && read_flag(reader, "increment_tile_cols_log2")? {
            cols_log2 += 1;
        }
        let tile_width_sb = sb_cols.saturating_add((1 << cols_log2) - 1) >> cols_log2;
        let columns = sb_cols.div_ceil(tile_width_sb.max(1));
        let mut rows_log2 = min_log2_tiles.saturating_sub(cols_log2);
        while rows_log2 < max_log2_tile_rows && read_flag(reader, "increment_tile_rows_log2")? {
            rows_log2 += 1;
        }
        let tile_height_sb = sb_rows.saturating_add((1 << rows_log2) - 1) >> rows_log2;
        let rows = sb_rows.div_ceil(tile_height_sb.max(1));
        (cols_log2, rows_log2, columns, rows)
    } else {
        let mut widest = 0u32;
        let mut start = 0u32;
        let mut columns = 0u32;
        while start < sb_cols {
            let max_width = (sb_cols - start).min(max_tile_width_sb);
            let width = read_ns(reader, max_width)?.saturating_add(1);
            widest = widest.max(width);
            start = start.saturating_add(width);
            columns += 1;
            if columns as usize > limits.max_tiles {
                return Err(Error::InvalidInput("tile columns exceed caller limit"));
            }
        }
        let area = if min_log2_tiles > 0 {
            sb_count >> (min_log2_tiles + 1)
        } else {
            sb_count
        };
        let max_tile_height_sb = (area / widest.max(1)).max(1);
        let mut start = 0u32;
        let mut rows = 0u32;
        while start < sb_rows {
            let max_height = (sb_rows - start).min(max_tile_height_sb);
            let height = read_ns(reader, max_height)?.saturating_add(1);
            start = start.saturating_add(height);
            rows += 1;
            if rows as usize > limits.max_tiles {
                return Err(Error::InvalidInput("tile rows exceed caller limit"));
            }
        }
        (tile_log2(1, columns), tile_log2(1, rows), columns, rows)
    };
    if columns.saturating_mul(rows) as usize > limits.max_tiles {
        return Err(Error::InvalidInput("tile count exceeds caller limit"));
    }
    let (context_update_tile_id, tile_size_bytes) = if cols_log2 > 0 || rows_log2 > 0 {
        let id = read_field(reader, rows_log2 + cols_log2, "context_update_tile_id")?;
        let bytes = read_field(reader, TILE_SIZE_BYTES_BITS, "tile_size_bytes_minus_1")? + 1;
        (id, Some(bytes))
    } else {
        (0, None)
    };
    Ok(TileInfo {
        uniform_tile_spacing: uniform,
        columns,
        rows,
        cols_log2,
        rows_log2,
        context_update_tile_id,
        tile_size_bytes,
    })
}

/// One `decode_tile()` of a tile group (§5.11.1), as byte offsets into the
/// payload the layout was parsed from.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TileSpan {
    /// Offset of `tile_size_minus_1`, `le(TileSizeBytes)`; `None` for the
    /// last tile of the group, whose size is the rest of the payload.
    size_field_offset: Option<usize>,
    /// Offset of the tile data.
    offset: usize,
    /// Tile data bytes.
    len: usize,
}

impl TileSpan {
    /// Offset of the `tile_size_minus_1` field, absent for the group's last tile.
    #[must_use]
    pub const fn size_field_offset(&self) -> Option<usize> {
        self.size_field_offset
    }
    /// Offset of the tile data.
    #[must_use]
    pub const fn offset(&self) -> usize {
        self.offset
    }
    /// Tile data bytes.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.len
    }
    /// Whether the tile carries no data bytes.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// The byte layout of one `tile_group_obu()` (§5.11.1): its header fields and
/// where every tile's size field and data lie. Tile data is never read.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TileGroupLayout {
    /// `tile_start_and_end_present_flag`, `f(1)` when `NumTiles > 1`.
    pub(super) tile_start_and_end_present: bool,
    /// `tg_start`.
    pub(super) tg_start: u32,
    /// `tg_end`.
    pub(super) tg_end: u32,
    /// `NumTiles` of the frame.
    num_tiles: u32,
    /// Offset of the first byte after the tile-group header and its
    /// `byte_alignment()`.
    header_end: usize,
    /// One span per `decode_tile()`, in tile order.
    tiles: Vec<TileSpan>,
}

impl TileGroupLayout {
    /// Lay out an `OBU_TILE_GROUP` payload under its frame's `tile_info()`.
    pub fn parse(payload: &[u8], tile_info: &TileInfo, limits: &Av1Limits) -> Result<Self> {
        Self::parse_from(payload, 0, tile_info, limits)
    }

    /// Lay out the tile group inside an `OBU_FRAME` payload (§5.10): it starts
    /// after the frame header's `byte_alignment()`. Offsets are relative to
    /// the whole `OBU_FRAME` payload. A header whose length or tile geometry
    /// is unknown is an error.
    pub fn parse_frame(payload: &[u8], header: &FrameHeader, limits: &Av1Limits) -> Result<Self> {
        let start = header
            .header_bytes()
            .ok_or(Error::InvalidInput("frame header length unknown"))?;
        let tile_info = header
            .tile_info()
            .ok_or(Error::InvalidInput("frame tile_info unknown"))?;
        Self::parse_from(payload, start, &tile_info, limits)
    }

    fn parse_from(
        payload: &[u8],
        start: usize,
        tile_info: &TileInfo,
        limits: &Av1Limits,
    ) -> Result<Self> {
        let num_tiles = tile_info.num_tiles();
        if num_tiles == 0 || num_tiles as usize > limits.max_tiles {
            return Err(Error::InvalidInput("tile count exceeds caller limit"));
        }
        let mut reader = BitReader::starting_at(payload, start.saturating_mul(AV1_BITS_PER_BYTE))
            .map_err(BitError::into_error::<Error>)?;
        let present = num_tiles > 1 && read_flag(&mut reader, "tile_start_and_end_present_flag")?;
        let (tg_start, tg_end) = if present {
            let bits = tile_info.cols_log2 + tile_info.rows_log2;
            let first = read_field(&mut reader, bits, "tg_start")?;
            let last = read_field(&mut reader, bits, "tg_end")?;
            if last >= num_tiles || first > last {
                return Err(Error::from(InvalidValue::new(
                    "tg_end",
                    u64::from(last),
                    "tg_start <= tg_end < NumTiles",
                )));
            }
            (first, last)
        } else {
            (0, num_tiles - 1)
        };
        reader.align_to_byte();
        let header_end = reader.bits_read() / AV1_BITS_PER_BYTE;
        let mut cursor = header_end;
        let mut tiles = Vec::new();
        for tile in tg_start..=tg_end {
            let (size_field_offset, len) = if tile == tg_end {
                (None, payload.len().saturating_sub(cursor))
            } else {
                let width = tile_info
                    .tile_size_bytes
                    .ok_or(Error::InvalidInput("missing TileSizeBytes"))?
                    as usize;
                let field = payload
                    .get(cursor..cursor.saturating_add(width))
                    .ok_or_else(|| {
                        BufferTooShort::new(
                            width,
                            payload.len().saturating_sub(cursor),
                            "tile_size_minus_1",
                        )
                    })?;
                let size = field.iter().rev().fold(0usize, |value, byte| {
                    (value << AV1_BITS_PER_BYTE) | usize::from(*byte)
                });
                let offset = cursor;
                cursor += width;
                (Some(offset), size.saturating_add(1))
            };
            if cursor.saturating_add(len) > payload.len() {
                return Err(Error::from(BufferTooShort::new(
                    len,
                    payload.len().saturating_sub(cursor),
                    "decode_tile",
                )));
            }
            tiles.push(TileSpan {
                size_field_offset,
                offset: cursor,
                len,
            });
            cursor += len;
        }
        Ok(Self {
            tile_start_and_end_present: present,
            tg_start,
            tg_end,
            num_tiles,
            header_end,
            tiles,
        })
    }

    /// `tile_start_and_end_present_flag`.
    #[must_use]
    pub const fn tile_start_and_end_present(&self) -> bool {
        self.tile_start_and_end_present
    }
    /// `tg_start`.
    #[must_use]
    pub const fn tg_start(&self) -> u32 {
        self.tg_start
    }
    /// `tg_end`.
    #[must_use]
    pub const fn tg_end(&self) -> u32 {
        self.tg_end
    }
    /// Whether this group holds the frame's last tile (`tg_end == NumTiles - 1`),
    /// which ends the frame (§5.11.1).
    #[must_use]
    pub const fn ends_frame(&self) -> bool {
        self.tg_end + 1 == self.num_tiles
    }
    /// Offset of the first byte after the tile-group header and its alignment.
    #[must_use]
    pub const fn header_end(&self) -> usize {
        self.header_end
    }
    /// Bytes before the first tile's data: the frame header (in an
    /// `OBU_FRAME`), the tile-group header and the first tile's size field.
    #[must_use]
    pub fn clear_prefix(&self) -> usize {
        self.tiles
            .first()
            .map_or(self.header_end, |tile| tile.offset)
    }
    /// One span per `decode_tile()`, in tile order.
    #[must_use]
    pub fn tiles(&self) -> &[TileSpan] {
        &self.tiles
    }
}
