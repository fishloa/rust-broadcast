use super::*;

/// Single Stream property (`sstr`) — ISO/IEC 23008-12:2025 6.5.38.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SingleStreamProperty;

impl SingleStreamProperty {
    /// The property (its body is empty).
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

impl<'a> Parse<'a> for SingleStreamProperty {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = full_body(bytes, &SSTR, 0, "sstr")?;
        if !body.is_empty() {
            return Err(Error::InvalidInput("sstr body"));
        }
        Ok(Self)
    }
}

impl Serialize for SingleStreamProperty {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "SingleStreamProperty")?;
        write_box_header(buf, &SSTR, need)
    }
}

/// The camera orientation of a [`CameraExtrinsicMatrixProperty`] (6.5.39).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum CameraOrientation {
    /// A version-0 quaternion, one signed fixed-point component per axis.
    Quaternion {
        /// `quat_x`.
        x: i32,
        /// `quat_y`.
        y: i32,
        /// `quat_z`.
        z: i32,
    },
    /// A version-1 `ViewpointGlobalCoordinateSysRotationStruct` (ISO/IEC
    /// 23090-7, not held) and everything after it, kept opaque.
    Opaque(Vec<u8>),
}

/// Camera Extrinsic Matrix property (`cmex`) — ISO/IEC 23008-12:2025 6.5.39.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct CameraExtrinsicMatrixProperty {
    version: u8,
    flags: u32,
    pos_x: Option<i32>,
    pos_y: Option<i32>,
    pos_z: Option<i32>,
    orientation: Option<CameraOrientation>,
    id: Option<u32>,
    opaque_tail: Vec<u8>,
}

impl CameraExtrinsicMatrixProperty {
    /// A version-0 property with the given position and quaternion.
    #[must_use]
    pub const fn new(
        pos_x: Option<i32>,
        pos_y: Option<i32>,
        pos_z: Option<i32>,
        orientation: Option<CameraOrientation>,
        id: Option<u32>,
    ) -> Self {
        let mut flags = 0u32;
        if pos_x.is_some() {
            flags |= CMEX_POS_X;
        }
        if pos_y.is_some() {
            flags |= CMEX_POS_Y;
        }
        if pos_z.is_some() {
            flags |= CMEX_POS_Z;
        }
        if orientation.is_some() {
            flags |= CMEX_ORIENTATION;
        }
        if id.is_some() {
            flags |= CMEX_ID;
        }
        Self {
            version: 0,
            flags,
            pos_x,
            pos_y,
            pos_z,
            orientation,
            id,
            opaque_tail: Vec::new(),
        }
    }

    /// The FullBox version.
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// The FullBox flags.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// `pos_x` in micrometres, when present.
    #[must_use]
    pub const fn pos_x(&self) -> Option<i32> {
        self.pos_x
    }

    /// `pos_y` in micrometres, when present.
    #[must_use]
    pub const fn pos_y(&self) -> Option<i32> {
        self.pos_y
    }

    /// `pos_z` in micrometres, when present.
    #[must_use]
    pub const fn pos_z(&self) -> Option<i32> {
        self.pos_z
    }

    /// The orientation, when present.
    #[must_use]
    pub const fn orientation(&self) -> Option<&CameraOrientation> {
        self.orientation.as_ref()
    }

    /// The world coordinate system `id`, when present.
    #[must_use]
    pub const fn id(&self) -> Option<u32> {
        self.id
    }

    /// The bytes of a version this crate does not interpret (the version-1
    /// rotation struct and the fields after it).
    #[must_use]
    pub fn opaque_tail(&self) -> &[u8] {
        &self.opaque_tail
    }
}

impl<'a> Parse<'a> for CameraExtrinsicMatrixProperty {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = full_body(bytes, &CMEX, FULLBOX_EXTRA_SIZE, "cmex")?;
        let version = body[0];
        let flags = full_flags(body)?;
        let mut cursor = FULLBOX_EXTRA_SIZE;
        let mut read_pos = |flag: u32, what: &'static str| -> Result<Option<i32>> {
            if flags & flag == 0 {
                return Ok(None);
            }
            need_in(body, cursor + U32_LEN, what)?;
            let value = Reader::at(body, cursor).i32("i32 field")?;
            cursor += U32_LEN;
            Ok(Some(value))
        };
        let pos_x = read_pos(CMEX_POS_X, "cmex pos_x")?;
        let pos_y = read_pos(CMEX_POS_Y, "cmex pos_y")?;
        let pos_z = read_pos(CMEX_POS_Z, "cmex pos_z")?;
        if version != 0 {
            let tail = body
                .get(cursor..)
                .ok_or(Error::InvalidInput("cmex opaque tail"))?
                .to_vec();
            return Ok(Self {
                version,
                flags,
                pos_x,
                pos_y,
                pos_z,
                orientation: None,
                id: None,
                opaque_tail: tail,
            });
        }
        let large = flags & CMEX_ROT_LARGE_FIELD != 0;
        let orientation = if flags & CMEX_ORIENTATION != 0 {
            let width = if large { U32_LEN } else { U16_LEN };
            let x = read_signed(body, cursor, width, "cmex quat_x")?;
            cursor += width;
            let y = read_signed(body, cursor, width, "cmex quat_y")?;
            cursor += width;
            let z = read_signed(body, cursor, width, "cmex quat_z")?;
            cursor += width;
            Some(CameraOrientation::Quaternion { x, y, z })
        } else {
            None
        };
        let id = if flags & CMEX_ID != 0 {
            let value = Reader::at(body, cursor).u32("cmex id")?;
            cursor += U32_LEN;
            Some(value)
        } else {
            None
        };
        if cursor != body.len() {
            return Err(Error::InvalidInput("cmex trailing bytes"));
        }
        Ok(Self {
            version,
            flags,
            pos_x,
            pos_y,
            pos_z,
            orientation,
            id,
            opaque_tail: Vec::new(),
        })
    }
}

impl Serialize for CameraExtrinsicMatrixProperty {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let mut body = 0usize;
        for present in [self.pos_x, self.pos_y, self.pos_z] {
            if present.is_some() {
                body += U32_LEN;
            }
        }
        if self.version == 0 {
            if let Some(CameraOrientation::Quaternion { .. }) = self.orientation {
                let width = if self.flags & CMEX_ROT_LARGE_FIELD != 0 {
                    U32_LEN
                } else {
                    U16_LEN
                };
                body += QUATERNION_COMPONENTS * width;
            }
            if self.id.is_some() {
                body += U32_LEN;
            }
        } else {
            body += self.opaque_tail.len();
        }
        box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + body)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let mut body = 0usize;
        for present in [self.pos_x, self.pos_y, self.pos_z] {
            if present.is_some() {
                body += U32_LEN;
            }
        }
        if self.version == 0 {
            if let Some(CameraOrientation::Quaternion { .. }) = self.orientation {
                let width = if self.flags & CMEX_ROT_LARGE_FIELD != 0 {
                    U32_LEN
                } else {
                    U16_LEN
                };
                body += QUATERNION_COMPONENTS * width;
            }
            if self.id.is_some() {
                body += U32_LEN;
            }
        } else {
            body += self.opaque_tail.len();
        }
        let mut cursor = begin_fullbox(buf, &CMEX, self.version, self.flags, body)?;
        for value in [self.pos_x, self.pos_y, self.pos_z].into_iter().flatten() {
            buf[cursor..cursor + U32_LEN].copy_from_slice(&value.to_be_bytes());
            cursor += U32_LEN;
        }
        if self.version == 0 {
            if let Some(CameraOrientation::Quaternion { x, y, z }) = self.orientation {
                let width = if self.flags & CMEX_ROT_LARGE_FIELD != 0 {
                    U32_LEN
                } else {
                    U16_LEN
                };
                for value in [x, y, z] {
                    write_signed(buf, cursor, value, width)?;
                    cursor += width;
                }
            }
            if let Some(id) = self.id {
                buf[cursor..cursor + U32_LEN].copy_from_slice(&id.to_be_bytes());
                cursor += U32_LEN;
            }
        } else {
            need_out(
                buf,
                cursor + self.opaque_tail.len(),
                "CameraExtrinsicMatrixProperty",
            )?;
            let end = cursor + self.opaque_tail.len();
            buf[cursor..end].copy_from_slice(&self.opaque_tail);
            cursor = end;
        }
        Ok(cursor)
    }
}

/// Read a 16- or 32-bit signed field.
pub(super) fn read_signed(
    body: &[u8],
    offset: usize,
    width: usize,
    what: &'static str,
) -> Result<i32> {
    need_in(body, offset + width, what)?;
    if width == U32_LEN {
        Ok(Reader::at(body, offset).i32("i32 field")?)
    } else {
        Ok(i32::from(Reader::at(body, offset).i16("i16 field")?))
    }
}

/// Write a 16- or 32-bit signed field.
pub(super) fn write_signed(buf: &mut [u8], offset: usize, value: i32, width: usize) -> Result<()> {
    need_out(buf, offset + width, "write_signed")?;
    if width == U32_LEN {
        buf[offset..offset + U32_LEN].copy_from_slice(&value.to_be_bytes());
    } else {
        let narrowed = i16::try_from(value).map_err(|_| Error::InvalidInput("cmex quaternion"))?;
        buf[offset..offset + U16_LEN].copy_from_slice(&narrowed.to_be_bytes());
    }
    Ok(())
}

/// Camera Intrinsic Matrix property (`cmin`) — ISO/IEC 23008-12:2025 6.5.40.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct CameraIntrinsicMatrixProperty {
    flags: u32,
    focal_length_x: i32,
    principal_point_x: i32,
    principal_point_y: i32,
    focal_length_y: Option<i32>,
    skew_factor: Option<i32>,
}

impl CameraIntrinsicMatrixProperty {
    /// Simplified intrinsics (square pixels, no skew).
    #[must_use]
    pub const fn simplified(
        focal_length_x: i32,
        principal_point_x: i32,
        principal_point_y: i32,
    ) -> Self {
        Self {
            flags: 0,
            focal_length_x,
            principal_point_x,
            principal_point_y,
            focal_length_y: None,
            skew_factor: None,
        }
    }

    /// Full intrinsics with an explicit vertical focal length and skew.
    #[must_use]
    pub const fn full(
        focal_length_x: i32,
        principal_point_x: i32,
        principal_point_y: i32,
        focal_length_y: i32,
        skew_factor: i32,
    ) -> Self {
        Self {
            flags: CMIN_FULL_INTRINSICS,
            focal_length_x,
            principal_point_x,
            principal_point_y,
            focal_length_y: Some(focal_length_y),
            skew_factor: Some(skew_factor),
        }
    }

    /// Set the denominator shift operand (6.5.40.1).
    #[must_use]
    pub const fn with_denominator_shift(mut self, shift: u32) -> Self {
        self.flags = (self.flags & !CMIN_DENOMINATOR_MASK) | (shift << CMIN_DENOMINATOR_SHIFT);
        self
    }

    /// Set the skew denominator shift operand (6.5.40.1).
    #[must_use]
    pub const fn with_skew_denominator_shift(mut self, shift: u32) -> Self {
        self.flags =
            (self.flags & !CMIN_SKEW_DENOMINATOR_MASK) | (shift << CMIN_SKEW_DENOMINATOR_SHIFT);
        self
    }

    /// The FullBox flags.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// `focal_length_x`.
    #[must_use]
    pub const fn focal_length_x(&self) -> i32 {
        self.focal_length_x
    }

    /// `principal_point_x`.
    #[must_use]
    pub const fn principal_point_x(&self) -> i32 {
        self.principal_point_x
    }

    /// `principal_point_y`.
    #[must_use]
    pub const fn principal_point_y(&self) -> i32 {
        self.principal_point_y
    }

    /// `focal_length_y`, when the full intrinsics are signalled.
    #[must_use]
    pub const fn focal_length_y(&self) -> Option<i32> {
        self.focal_length_y
    }

    /// `skew_factor`, when the full intrinsics are signalled.
    #[must_use]
    pub const fn skew_factor(&self) -> Option<i32> {
        self.skew_factor
    }

    /// The `denominator` shift operand.
    #[must_use]
    pub const fn denominator_shift(&self) -> u32 {
        (self.flags & CMIN_DENOMINATOR_MASK) >> CMIN_DENOMINATOR_SHIFT
    }

    /// The `skewDenominator` shift operand.
    #[must_use]
    pub const fn skew_denominator_shift(&self) -> u32 {
        (self.flags & CMIN_SKEW_DENOMINATOR_MASK) >> CMIN_SKEW_DENOMINATOR_SHIFT
    }
}

impl<'a> Parse<'a> for CameraIntrinsicMatrixProperty {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = full_body(
            bytes,
            &CMIN,
            FULLBOX_EXTRA_SIZE + CMIN_SIMPLIFIED_FIELDS * U32_LEN,
            "cmin",
        )?;
        expect_version_zero(body, "cmin version")?;
        let flags = full_flags(body)?;
        let mut cursor = FULLBOX_EXTRA_SIZE;
        let focal_length_x = read_signed(body, cursor, U32_LEN, "cmin focal_length_x")?;
        cursor += U32_LEN;
        let principal_point_x = read_signed(body, cursor, U32_LEN, "cmin principal_point_x")?;
        cursor += U32_LEN;
        let principal_point_y = read_signed(body, cursor, U32_LEN, "cmin principal_point_y")?;
        cursor += U32_LEN;
        let (focal_length_y, skew_factor) = if flags & CMIN_FULL_INTRINSICS != 0 {
            let fy = read_signed(body, cursor, U32_LEN, "cmin focal_length_y")?;
            cursor += U32_LEN;
            let skew = read_signed(body, cursor, U32_LEN, "cmin skew_factor")?;
            cursor += U32_LEN;
            (Some(fy), Some(skew))
        } else {
            (None, None)
        };
        if cursor != body.len() {
            return Err(Error::InvalidInput("cmin trailing bytes"));
        }
        Ok(Self {
            flags,
            focal_length_x,
            principal_point_x,
            principal_point_y,
            focal_length_y,
            skew_factor,
        })
    }
}

impl Serialize for CameraIntrinsicMatrixProperty {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let fields = if self.flags & CMIN_FULL_INTRINSICS != 0 {
            FULLBOX_EXTRA_SIZE + CMIN_FULL_FIELDS * U32_LEN
        } else {
            FULLBOX_EXTRA_SIZE + CMIN_SIMPLIFIED_FIELDS * U32_LEN
        };
        box_len(BOX_HEADER_MIN_SIZE + fields)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let fields = if self.flags & CMIN_FULL_INTRINSICS != 0 {
            CMIN_FULL_FIELDS * U32_LEN
        } else {
            CMIN_SIMPLIFIED_FIELDS * U32_LEN
        };
        let mut cursor = begin_fullbox(buf, &CMIN, 0, self.flags, fields)?;
        for value in [
            self.focal_length_x,
            self.principal_point_x,
            self.principal_point_y,
        ] {
            write_signed(buf, cursor, value, U32_LEN)?;
            cursor += U32_LEN;
        }
        if let (true, Some(fy), Some(skew)) = (
            self.flags & CMIN_FULL_INTRINSICS != 0,
            self.focal_length_y,
            self.skew_factor,
        ) {
            write_signed(buf, cursor, fy, U32_LEN)?;
            cursor += U32_LEN;
            write_signed(buf, cursor, skew, U32_LEN)?;
            cursor += U32_LEN;
        }
        Ok(cursor)
    }
}

/// Four-CC of the Constrained Extents Grid property (Amd 1 6.5.41).
pub const CEXG: [u8; BOX_TYPE_SIZE] = *b"cexg";
/// Four-CC of the Disparity Adjustment property (Amd 1 6.5.42).
pub const DADJ: [u8; BOX_TYPE_SIZE] = *b"dadj";
/// Four-CC of the Stereo Aggressors property (Amd 1 6.5.43).
pub const STAG: [u8; BOX_TYPE_SIZE] = *b"stag";
/// Four-CC of the Reference Viewing Environment property (Amd 1 6.5.44).
pub const REVE: [u8; BOX_TYPE_SIZE] = *b"reve";
/// Four-CC of the Nominal Diffuse White property (Amd 1 6.5.45).
pub const NDWT: [u8; BOX_TYPE_SIZE] = *b"ndwt";
/// Four-CC of the Mask Configuration property (11.2.2.2).
pub const MSKC: [u8; BOX_TYPE_SIZE] = *b"mskC";
