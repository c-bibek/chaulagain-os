// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The C libraries the image decoders call, bound by hand for what they use
//! of them: libwebp and its demuxer, libtiff, libheif and libjxl, opened
//! with dlopen the first time a file needs them, so that a program that
//! shows no such picture never loads them (and builds need none of their
//! development packages); and Skia's colour management, skcms, which the
//! kit links already.
//!
//! Every offset, size and constant here is checked against the headers:
//! tests/codec_headers.c and tests/skcms_header.c print them from the C
//! side, the .expected files beside them are what they printed with Debian
//! 13's headers and Skia's, and the tests below compare both with these
//! declarations.

pub(crate) mod heif;
pub(crate) mod jxl;
pub(crate) mod skcms;
pub(crate) mod tiff;
pub(crate) mod webp;
pub(crate) mod zlib;

/// A shared library's functions, looked up once by the library's SONAME:
/// `Name::get()` is none when the library or one of the functions is
/// missing.
macro_rules! library {
    (
        $(#[$meta:meta])*
        $vis:vis struct $name:ident($soname:literal) {
            $(fn $function:ident($($argument:ty),* $(; $variadic:tt)?) $(-> $result:ty)?;)*
        }
    ) => {
        $(#[$meta])*
        #[allow(non_snake_case)]
        $vis struct $name {
            $(pub $function: unsafe extern "C" fn($($argument),* $(, $variadic)?) $(-> $result)?,)*
        }

        impl $name {
            #[allow(dead_code)]
            pub const SONAME: &'static str = $soname;

            $vis fn get() -> Option<&'static $name> {
                static LIBRARY: std::sync::OnceLock<Option<$name>> = std::sync::OnceLock::new();
                LIBRARY
                    .get_or_init(|| {
                        let soname = std::ffi::CString::new($soname).ok()?;
                        // SAFETY: dlopen and dlsym take NUL-terminated names;
                        // each symbol is the C function of the type
                        // declared, checked against the headers in the
                        // tests.
                        unsafe {
                            let handle = libc::dlopen(soname.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL);
                            if handle.is_null() {
                                return None;
                            }
                            Some($name {
                                $($function: {
                                    let symbol = libc::dlsym(handle, concat!(stringify!($function), "\0").as_ptr().cast());
                                    if symbol.is_null() {
                                        return None;
                                    }
                                    std::mem::transmute::<
                                        *mut libc::c_void,
                                        unsafe extern "C" fn($($argument),* $(, $variadic)?) $(-> $result)?,
                                    >(symbol)
                                },)*
                            })
                        }
                    })
                    .as_ref()
            }
        }
    };
}

pub(crate) use library;

#[cfg(test)]
mod tests {
    use std::fmt::Write;
    use std::mem::{offset_of, size_of};
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use super::*;

    /// The lines tests/codec_headers.c prints, from the declarations here.
    fn declared_codecs() -> String {
        let mut text = String::new();
        macro_rules! o {
            ($name:literal, $kind:ty, $($field:ident),+) => {
                $(writeln!(text, "{}.{} {}", $name, stringify!($field), offset_of!($kind, $field)).unwrap();)+
            };
        }
        macro_rules! s {
            ($name:literal, $kind:ty) => {
                writeln!(text, "sizeof.{} {}", $name, size_of::<$kind>()).unwrap();
            };
        }
        macro_rules! c {
            ($name:literal, $value:expr) => {
                writeln!(text, "const.{} {}", $name, $value as i64).unwrap();
            };
        }

        s!("WebPBitstreamFeatures", webp::WebPBitstreamFeatures);
        o!("WebPBitstreamFeatures", webp::WebPBitstreamFeatures, width, height, has_alpha, has_animation, format);
        s!("WebPData", webp::WebPData);
        s!("WebPChunkIterator", webp::WebPChunkIterator);
        o!("WebPChunkIterator", webp::WebPChunkIterator, chunk_num, num_chunks, chunk, private_);
        s!("WebPAnimDecoderOptions", webp::WebPAnimDecoderOptions);
        o!("WebPAnimDecoderOptions", webp::WebPAnimDecoderOptions, color_mode, use_threads);
        s!("WebPAnimInfo", webp::WebPAnimInfo);
        o!("WebPAnimInfo", webp::WebPAnimInfo, canvas_width, canvas_height, loop_count, bgcolor, frame_count);
        c!("WEBP_DECODER_ABI_VERSION", webp::WEBP_DECODER_ABI_VERSION);
        c!("WEBP_DEMUX_ABI_VERSION", webp::WEBP_DEMUX_ABI_VERSION);
        c!("VP8_STATUS_OK", webp::VP8_STATUS_OK);
        c!("MODE_bgrA", webp::MODE_BGRA_PREMULTIPLIED);
        c!("WEBP_FF_FORMAT_FLAGS", webp::WEBP_FF_FORMAT_FLAGS);
        c!("ICCP_FLAG", webp::ICCP_FLAG);

        c!("TIFFTAG_IMAGEWIDTH", tiff::TIFFTAG_IMAGEWIDTH);
        c!("TIFFTAG_IMAGELENGTH", tiff::TIFFTAG_IMAGELENGTH);
        c!("TIFFTAG_SAMPLESPERPIXEL", tiff::TIFFTAG_SAMPLESPERPIXEL);
        c!("TIFFTAG_EXTRASAMPLES", tiff::TIFFTAG_EXTRASAMPLES);
        c!("TIFFTAG_ICCPROFILE", tiff::TIFFTAG_ICCPROFILE);
        c!("EXTRASAMPLE_ASSOCALPHA", tiff::EXTRASAMPLE_ASSOCALPHA);
        c!("ORIENTATION_TOPLEFT", tiff::ORIENTATION_TOPLEFT);
        s!("tmsize_t", tiff::tmsize_t);
        s!("toff_t", tiff::toff_t);

        s!("heif_error", heif::heif_error);
        o!("heif_error", heif::heif_error, code, subcode, message);
        s!("heif_color_profile_nclx", heif::heif_color_profile_nclx);
        o!(
            "heif_color_profile_nclx",
            heif::heif_color_profile_nclx,
            version,
            color_primaries,
            transfer_characteristics,
            matrix_coefficients,
            full_range_flag,
            color_primary_red_x,
            color_primary_red_y,
            color_primary_green_x,
            color_primary_green_y,
            color_primary_blue_x,
            color_primary_blue_y,
            color_primary_white_x,
            color_primary_white_y
        );
        c!("heif_error_Ok", heif::HEIF_ERROR_OK);
        c!("heif_filetype_yes_supported", heif::HEIF_FILETYPE_YES_SUPPORTED);
        c!("heif_colorspace_RGB", heif::HEIF_COLORSPACE_RGB);
        c!("heif_chroma_interleaved_RGB", heif::HEIF_CHROMA_INTERLEAVED_RGB);
        c!("heif_chroma_interleaved_RGBA", heif::HEIF_CHROMA_INTERLEAVED_RGBA);
        c!("heif_channel_interleaved", heif::HEIF_CHANNEL_INTERLEAVED);
        c!("heif_color_primaries_ITU_R_BT_709_5", heif::HEIF_COLOR_PRIMARIES_ITU_R_BT_709_5);
        c!("heif_color_primaries_unspecified", heif::HEIF_COLOR_PRIMARIES_UNSPECIFIED);
        c!("heif_color_profile_type_nclx", heif::HEIF_COLOR_PROFILE_TYPE_NCLX);
        c!("heif_color_profile_type_rICC", heif::HEIF_COLOR_PROFILE_TYPE_RICC);
        c!("heif_color_profile_type_prof", heif::HEIF_COLOR_PROFILE_TYPE_PROF);

        s!("JxlBasicInfo", jxl::JxlBasicInfo);
        o!("JxlBasicInfo", jxl::JxlBasicInfo, xsize, ysize, orientation, alpha_bits, intrinsic_ysize, padding);
        s!("JxlPixelFormat", jxl::JxlPixelFormat);
        o!("JxlPixelFormat", jxl::JxlPixelFormat, num_channels, data_type, endianness, align);
        s!("JxlColorEncoding", jxl::JxlColorEncoding);
        o!(
            "JxlColorEncoding",
            jxl::JxlColorEncoding,
            color_space,
            white_point,
            white_point_xy,
            primaries,
            primaries_red_xy,
            primaries_green_xy,
            primaries_blue_xy,
            transfer_function,
            gamma,
            rendering_intent
        );
        c!("JXL_DEC_SUCCESS", jxl::JXL_DEC_SUCCESS);
        c!("JXL_DEC_ERROR", jxl::JXL_DEC_ERROR);
        c!("JXL_DEC_NEED_IMAGE_OUT_BUFFER", jxl::JXL_DEC_NEED_IMAGE_OUT_BUFFER);
        c!("JXL_DEC_BASIC_INFO", jxl::JXL_DEC_BASIC_INFO);
        c!("JXL_DEC_COLOR_ENCODING", jxl::JXL_DEC_COLOR_ENCODING);
        c!("JXL_DEC_FULL_IMAGE", jxl::JXL_DEC_FULL_IMAGE);
        c!("JXL_ORIENT_TRANSPOSE", jxl::JXL_ORIENT_TRANSPOSE);
        c!("JXL_TYPE_UINT8", jxl::JXL_TYPE_UINT8);
        c!("JXL_NATIVE_ENDIAN", jxl::JXL_NATIVE_ENDIAN);
        c!("JXL_COLOR_PROFILE_TARGET_DATA", jxl::JXL_COLOR_PROFILE_TARGET_DATA);
        c!("JXL_COLOR_SPACE_RGB", jxl::JXL_COLOR_SPACE_RGB);
        c!("JXL_WHITE_POINT_D65", jxl::JXL_WHITE_POINT_D65);
        c!("JXL_PRIMARIES_SRGB", jxl::JXL_PRIMARIES_SRGB);
        c!("JXL_TRANSFER_FUNCTION_SRGB", jxl::JXL_TRANSFER_FUNCTION_SRGB);
        c!("JXL_RENDERING_INTENT_PERCEPTUAL", jxl::JXL_RENDERING_INTENT_PERCEPTUAL);

        s!("z_stream", zlib::z_stream);
        o!("z_stream", zlib::z_stream, next_in, avail_in, total_in, next_out, avail_out, total_out, msg, state, opaque, data_type, adler);
        c!("Z_OK", zlib::Z_OK);
        c!("Z_STREAM_END", zlib::Z_STREAM_END);
        c!("Z_SYNC_FLUSH", zlib::Z_SYNC_FLUSH);
        c!("Z_FINISH", zlib::Z_FINISH);
        c!("MAX_WBITS", zlib::MAX_WBITS);
        text
    }

    /// The lines tests/skcms_header.c prints.
    fn declared_skcms() -> String {
        let mut text = String::new();
        macro_rules! o {
            ($name:literal, $kind:ty, $($field:ident),+) => {
                $(writeln!(text, "{}.{} {}", $name, stringify!($field), offset_of!($kind, $field)).unwrap();)+
            };
        }
        macro_rules! s {
            ($name:literal, $kind:ty) => {
                writeln!(text, "sizeof.{} {}", $name, size_of::<$kind>()).unwrap();
            };
        }
        macro_rules! c {
            ($name:literal, $value:expr) => {
                writeln!(text, "const.{} {}", $name, $value as i64).unwrap();
            };
        }
        s!("skcms_TransferFunction", skcms::skcms_TransferFunction);
        s!("skcms_Matrix3x3", skcms::skcms_Matrix3x3);
        s!("skcms_Curve", skcms::skcms_Curve);
        o!("skcms_Curve", skcms::skcms_Curve, table_entries, parametric);
        s!("skcms_A2B", skcms::skcms_A2B);
        s!("skcms_B2A", skcms::skcms_B2A);
        s!("skcms_ICCProfile", skcms::skcms_ICCProfile);
        o!(
            "skcms_ICCProfile",
            skcms::skcms_ICCProfile,
            buffer,
            size,
            data_color_space,
            pcs,
            tag_count,
            trc,
            toXYZD50,
            A2B,
            B2A,
            CICP,
            has_trc,
            has_toXYZD50,
            has_A2B,
            has_B2A,
            has_CICP
        );
        c!("skcms_Signature_RGB", skcms::SIGNATURE_RGB);
        c!("skcms_Signature_XYZ", skcms::SIGNATURE_XYZ);
        c!("skcms_PixelFormat_RGBA_8888", skcms::PIXEL_FORMAT_RGBA_8888);
        c!("skcms_PixelFormat_BGRA_8888", skcms::PIXEL_FORMAT_BGRA_8888);
        c!("skcms_AlphaFormat_Unpremul", skcms::ALPHA_FORMAT_UNPREMUL);
        c!("skcms_AlphaFormat_PremulAsEncoded", skcms::ALPHA_FORMAT_PREMUL_AS_ENCODED);
        text
    }

    fn compare(declared: &str, theirs: &str) {
        for (line, (ours, theirs)) in declared.lines().zip(theirs.lines()).enumerate() {
            assert_eq!(ours, theirs, "line {}", line + 1);
        }
        assert_eq!(declared.lines().count(), theirs.lines().count());
    }

    #[test]
    fn declarations_match_debian_13s_headers() {
        compare(&declared_codecs(), include_str!("../../tests/codec_headers.expected"));
        compare(&declared_skcms(), include_str!("../../tests/skcms_header.expected"));
    }

    /// Builds and runs a header check program; none when the compiler or the
    /// headers are missing.
    fn run_check(source: &Path, flags: &[String]) -> Option<String> {
        // Each check program in a directory of its own: the tests run at once.
        let name = source.file_stem().unwrap().to_string_lossy().into_owned();
        let directory = std::env::temp_dir().join(format!("danphe-ui-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let program = directory.join(&name);
        let compiled = Command::new("cc").arg("-o").arg(&program).arg(source).args(flags).status();
        let status = match compiled {
            Err(_) => {
                eprintln!("skipped: no C compiler for the headers");
                return None;
            }
            Ok(status) => status,
        };
        // With a compiler and the headers at hand, the program must build.
        assert!(status.success(), "{} does not build", source.display());
        let output = Command::new(&program).output().unwrap();
        let _ = std::fs::remove_dir_all(&directory);
        Some(String::from_utf8(output.stdout).unwrap())
    }

    // The headers of the system at hand, where a C compiler and the
    // development packages are: on a later libwebp, libtiff, libheif or
    // libjxl this says which declaration no longer fits.
    #[test]
    fn codec_declarations_match_the_headers_installed() {
        let flags = Command::new("pkg-config")
            .args(["--cflags", "libwebp", "libwebpdemux", "libtiff-4", "libheif", "libjxl", "libjxl_threads", "zlib"])
            .output();
        let Some(flags) = flags.ok().filter(|output| output.status.success()) else {
            eprintln!("skipped: no pkg-config or development packages");
            return;
        };
        let flags: Vec<String> = String::from_utf8(flags.stdout).unwrap().split_whitespace().map(str::to_owned).collect();
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/codec_headers.c");
        if let Some(printed) = run_check(&source, &flags) {
            compare(&declared_codecs(), &printed);
        }
    }

    /// Skia's sources: the kit's own fetched copy, or DANPHE_SKIA_SOURCES.
    fn skia_sources() -> Option<PathBuf> {
        let fetched = Path::new(env!("CARGO_MANIFEST_DIR")).join("../third_party/skia");
        let named = std::env::var_os("DANPHE_SKIA_SOURCES").map(PathBuf::from);
        [Some(fetched), named].into_iter().flatten().find(|path| path.join("modules/skcms/skcms.h").is_file())
    }

    #[test]
    fn skcms_declarations_match_skias_header() {
        let Some(skia) = skia_sources() else {
            eprintln!("skipped: no Skia sources for skcms.h");
            return;
        };
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/skcms_header.c");
        let include = format!("-I{}", skia.join("modules/skcms").display());
        if let Some(printed) = run_check(&source, &[include]) {
            compare(&declared_skcms(), &printed);
        }
    }

    /// The SONAMEs opened are those the development packages link: a
    /// library that moved to a new one would need its declarations checked
    /// again.
    #[test]
    fn library_names_are_the_installed_ones() {
        let directory = Path::new("/usr/lib/x86_64-linux-gnu");
        for (link, soname) in [
            ("libwebp.so", webp::WebP::SONAME),
            ("libwebpdemux.so", webp::WebPDemux::SONAME),
            ("libtiff.so", tiff::Tiff::SONAME),
            ("libheif.so", heif::Heif::SONAME),
            ("libjxl.so", jxl::Jxl::SONAME),
            ("libjxl_threads.so", jxl::JxlThreads::SONAME),
            ("libz.so", zlib::Zlib::SONAME),
        ] {
            let Ok(target) = std::fs::canonicalize(directory.join(link)) else {
                eprintln!("skipped {link}: no development package");
                continue;
            };
            let file = target.file_name().unwrap().to_string_lossy().into_owned();
            assert!(file.starts_with(&format!("{soname}.")) || file == soname, "{link} is {file}, not {soname}");
        }
    }
}
