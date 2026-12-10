// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The colours a decoder's RGB pixels are in, for turning them into the
//! sRGB everything is drawn in.

use crate::codecs::skcms::{self, skcms_ICCProfile, skcms_Matrix3x3, skcms_TransferFunction};

/// A source colour profile other than sRGB.
pub struct SourceProfile {
    // What the profile's tables point into; a Vec's buffer stays put when
    // the profile moves.
    _bytes: Vec<u8>,
    profile: skcms_ICCProfile,
}

impl SourceProfile {
    /// None when the bytes are no RGB profile the transform can read, or
    /// one that is sRGB already.
    pub fn from_icc(data: &[u8]) -> Option<SourceProfile> {
        if data.is_empty() {
            return None;
        }
        let bytes = data.to_vec();
        let profile = skcms_ICCProfile::parse(&bytes)?;
        if profile.data_color_space != skcms::SIGNATURE_RGB || profile.approximately_equal(skcms_ICCProfile::srgb()) {
            return None;
        }
        Some(SourceProfile { _bytes: bytes, profile })
    }

    /// From the ITU-T H.273 code points with the primaries' and white
    /// point's chromaticities (red, green, blue and white, x then y); none
    /// for the sRGB primaries, unspecified ones, and the high dynamic range
    /// transfers, which need tone mapping.
    pub fn from_cicp(transfer: i32, primaries: &[f32; 8]) -> Option<SourceProfile> {
        let curve = match transfer {
            8 => skcms_TransferFunction { g: 1.0, a: 1.0, ..Default::default() },
            // BT.709, unspecified, BT.601, sRGB and the BT.2020 SDR curves:
            // shown with the sRGB curve, as displays show such pictures.
            1 | 2 | 6 | 13 | 14 | 15 => {
                // SAFETY: skcms keeps the curve for the life of the program.
                unsafe { *skcms::skcms_sRGB_TransferFunction() }
            }
            _ => return None,
        };
        let mut to_xyzd50 = skcms_Matrix3x3::default();
        let [rx, ry, gx, gy, bx, by, wx, wy] = *primaries;
        // SAFETY: the matrix is written.
        if !unsafe { skcms::skcms_PrimariesToXYZD50(rx, ry, gx, gy, bx, by, wx, wy, &mut to_xyzd50) } {
            return None;
        }
        let mut profile = skcms_ICCProfile::new();
        profile.set_transfer_function(&curve);
        profile.set_xyzd50(&to_xyzd50);
        if profile.approximately_equal(skcms_ICCProfile::srgb()) {
            return None;
        }
        Some(SourceProfile { _bytes: Vec::new(), profile })
    }

    /// The ICC profile of a WebP file's ICCP chunk.
    pub fn from_webp(data: &[u8]) -> Option<SourceProfile> {
        Self::from_icc(&crate::codecs::webp::icc_chunk(data)?)
    }

    /// Turns 8-bit RGBA or BGRA pixels, `stride` bytes a row, into sRGB in
    /// place, premultiplied or straight as they are.
    pub fn to_srgb(&self, pixels: &mut [u8], width: i32, height: i32, stride: usize, bgra: bool, premultiplied: bool) {
        if width <= 0 || height <= 0 {
            return;
        }
        let (width, height) = (width as usize, height as usize);
        assert!(pixels.len() >= stride * (height - 1) + width * 4);
        let format = if bgra { skcms::PIXEL_FORMAT_BGRA_8888 } else { skcms::PIXEL_FORMAT_RGBA_8888 };
        let alpha = if premultiplied { skcms::ALPHA_FORMAT_PREMUL_AS_ENCODED } else { skcms::ALPHA_FORMAT_UNPREMUL };
        let transform = |row: *mut u8, count: usize| {
            // SAFETY: `count` pixels lie at `row`, checked above; skcms may
            // write in place when the formats match.
            unsafe {
                skcms::skcms_Transform(
                    row.cast(),
                    format,
                    alpha,
                    &self.profile,
                    row.cast(),
                    format,
                    alpha,
                    skcms_ICCProfile::srgb(),
                    count,
                );
            }
        };
        if stride == width * 4 {
            transform(pixels.as_mut_ptr(), width * height);
            return;
        }
        for y in 0..height {
            transform(pixels[y * stride..].as_mut_ptr(), width);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A colour inside both gamuts, and what it is in sRGB when the file's
    /// numbers are Display P3 ones.
    pub(crate) const COLOR: [u8; 3] = [200, 100, 50];
    pub(crate) const COLOR_IN_SRGB: [u8; 3] = [215, 93, 31];

    /// The columns of each RGB space's matrix to XYZ, adapted to D50.
    pub(crate) const DISPLAY_P3: [[f64; 3]; 3] =
        [[0.515102, 0.241182, -0.00104941], [0.291965, 0.692236, 0.0418818], [0.157153, 0.0665819, 0.784378]];
    pub(crate) const SRGB: [[f64; 3]; 3] =
        [[0.4360747, 0.2225045, 0.0139322], [0.3850649, 0.7168786, 0.0971045], [0.1430804, 0.0606169, 0.7141733]];

    fn put_u32(out: &mut Vec<u8>, value: u32) {
        out.extend_from_slice(&value.to_be_bytes());
    }

    fn put_fixed(out: &mut Vec<u8>, value: f64) {
        put_u32(out, (value * 65536.0).round() as i32 as u32);
    }

    fn put_xyz(out: &mut Vec<u8>, x: f64, y: f64, z: f64) {
        out.extend_from_slice(b"XYZ ");
        put_u32(out, 0);
        put_fixed(out, x);
        put_fixed(out, y);
        put_fixed(out, z);
    }

    /// A version 2 display profile: three primaries, the D50 white and the
    /// sRGB curve shared by the three channels.
    pub(crate) fn icc_profile(columns: &[[f64; 3]; 3]) -> Vec<u8> {
        let mut tags: [Vec<u8>; 5] = Default::default();
        for i in 0..3 {
            put_xyz(&mut tags[i], columns[i][0], columns[i][1], columns[i][2]);
        }
        put_xyz(&mut tags[3], 0.9642, 1.0, 0.8249);
        tags[4].extend_from_slice(b"para");
        put_u32(&mut tags[4], 0);
        put_u32(&mut tags[4], 3 << 16);
        for value in [2.4, 1.0 / 1.055, 0.055 / 1.055, 1.0 / 12.92, 0.04045] {
            put_fixed(&mut tags[4], value);
        }
        let signatures = [b"rXYZ", b"gXYZ", b"bXYZ", b"wtpt", b"rTRC", b"gTRC", b"bTRC"];
        let contents = [0, 1, 2, 3, 4, 4, 4];
        let table_end = 128 + 4 + 7 * 12;
        let mut offsets = [0u32; 5];
        let mut offset = table_end;
        for (i, tag) in tags.iter().enumerate() {
            offsets[i] = offset;
            offset += tag.len() as u32;
        }
        let mut out = Vec::new();
        put_u32(&mut out, offset);
        put_u32(&mut out, 0);
        put_u32(&mut out, 0x02100000);
        out.extend_from_slice(b"mntrRGB XYZ ");
        out.extend_from_slice(&[0; 12]);
        out.extend_from_slice(b"acsp");
        out.extend_from_slice(&[0; 28]);
        put_fixed(&mut out, 0.9642);
        put_fixed(&mut out, 1.0);
        put_fixed(&mut out, 0.8249);
        out.resize(128, 0);
        put_u32(&mut out, 7);
        for i in 0..7 {
            out.extend_from_slice(signatures[i]);
            put_u32(&mut out, offsets[contents[i]]);
            put_u32(&mut out, tags[contents[i]].len() as u32);
        }
        for tag in &tags {
            out.extend_from_slice(tag);
        }
        out
    }

    pub(crate) fn is_color(argb: u32, expected: [u8; 3], tolerance: i32) -> bool {
        let channels = [(argb >> 16) & 0xFF, (argb >> 8) & 0xFF, argb & 0xFF];
        (0..3).all(|c| (channels[c] as i32 - i32::from(expected[c])).abs() <= tolerance)
    }

    #[test]
    fn untagged_srgb_and_broken_profiles_need_no_transform() {
        assert!(SourceProfile::from_icc(&[]).is_none());
        assert!(SourceProfile::from_icc(b"not a profile").is_none());
        assert!(SourceProfile::from_icc(&icc_profile(&SRGB)).is_none());
        assert!(SourceProfile::from_icc(&icc_profile(&DISPLAY_P3)).is_some());
    }

    #[test]
    fn display_p3_numbers_turn_into_srgb_in_place() {
        let profile = SourceProfile::from_icc(&icc_profile(&DISPLAY_P3)).unwrap();
        // Rows 12 bytes apart, two pixels each, the padding untouched.
        let [r, g, b] = COLOR;
        let mut pixels = [r, g, b, 255, r, g, b, 255, 9, 9, 9, 9, r, g, b, 255, r, g, b, 255, 9, 9, 9, 9];
        profile.to_srgb(&mut pixels, 2, 2, 12, false, false);
        for at in [0, 4, 12, 16] {
            let argb = 0xFF000000 | u32::from(pixels[at]) << 16 | u32::from(pixels[at + 1]) << 8 | u32::from(pixels[at + 2]);
            assert!(is_color(argb, COLOR_IN_SRGB, 1), "{:?}", &pixels[at..at + 4]);
        }
        assert_eq!(&pixels[8..12], &[9, 9, 9, 9]);
        // BGRA the other way round, premultiplied by full alpha alike.
        let mut bgra = [b, g, r, 255];
        profile.to_srgb(&mut bgra, 1, 1, 4, true, true);
        assert!(is_color(0xFF000000 | u32::from(bgra[2]) << 16 | u32::from(bgra[1]) << 8 | u32::from(bgra[0]), COLOR_IN_SRGB, 1));
    }

    #[test]
    fn code_points_take_sdr_transfers_and_drop_srgb() {
        let bt709 = [0.64, 0.33, 0.30, 0.60, 0.15, 0.06, 0.3127, 0.3290];
        let p3 = [0.680, 0.320, 0.265, 0.690, 0.150, 0.060, 0.3127, 0.3290];
        assert!(SourceProfile::from_cicp(13, &bt709).is_none());
        let profile = SourceProfile::from_cicp(13, &p3).unwrap();
        let [r, g, b] = COLOR;
        let mut pixels = [r, g, b, 255];
        profile.to_srgb(&mut pixels, 1, 1, 4, false, false);
        assert!(is_color(0xFF000000 | u32::from(pixels[0]) << 16 | u32::from(pixels[1]) << 8 | u32::from(pixels[2]), COLOR_IN_SRGB, 1));
        assert!(SourceProfile::from_cicp(8, &p3).is_some());
        // PQ and HLG need tone mapping.
        assert!(SourceProfile::from_cicp(16, &p3).is_none());
        assert!(SourceProfile::from_cicp(18, &p3).is_none());
    }
}
