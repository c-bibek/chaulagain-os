// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Picture files into pixels, on any thread: PNG, JPEG, BMP, ICO and WBMP
//! through Skia; WebP, TIFF, HEIF, AVIF and JPEG XL through their
//! libraries; GIF (its first frame), Netpbm, XBM, TGA and ICNS through the
//! kit's own readers; and SVG. Colours come out in sRGB, premultiplied in
//! the native 32-bit layout, scaled into a box as asked and turned as the
//! file's EXIF orientation says when asked.

use std::borrow::Cow;
use std::ffi::{c_int, c_void};

use skia_safe::{
    AlphaType, BlendMode, ColorSpace, ColorType, Data, EncodedOrigin, FilterMode, FontMgr, Image, ImageInfo,
    MipmapMode, Paint, Pixmap, Rect as SkRect, SamplingOptions, codec, images, surfaces, svg,
};

pub use crate::bitmap::Scaling as ImageScaling;
use crate::codecs::{heif, jxl, tiff, webp};
use crate::color_profile::SourceProfile;
use danphe_base::geometry::Size;
use crate::icon::IconLoader;
use crate::image_formats::{self, RawImage};

/// The allocation limit, 256 MiB.
const ALLOCATION_LIMIT: i64 = 256 * 1024 * 1024;

/// What to decode and how.
#[derive(Clone, Debug, Default)]
pub struct ImageRequest {
    pub path: String,
    /// The file's bytes instead of the path, which may still name the type
    /// by its extension.
    pub data: Vec<u8>,
    /// The box in device pixels; 0 × 0 keeps the picture's own size.
    pub width: i32,
    pub height: i32,
    pub scaling: ImageScaling,
    /// Small pictures grow to the box as well, as thumbnails do.
    pub enlarge: bool,
    /// Turns the pixels as the file's EXIF orientation says; HEIF and JPEG
    /// XL are always turned, as their decoders do.
    pub auto_transform: bool,
}

/// The decoded picture, none when the file cannot be read or holds more
/// than 256 MiB of pixels.
#[derive(Clone, Debug, Default)]
pub struct DecodedImage {
    pub image: Option<Image>,
    /// As the file has it, after turning.
    pub original_width: i32,
    pub original_height: i32,
}

/// Pixels as a decoder left them, before scaling and turning.
struct Source {
    image: Image,
    /// The file's full size, before turning; the image may be smaller.
    width: i32,
    height: i32,
    origin: EncodedOrigin,
}

impl Source {
    fn new(image: Image, width: i32, height: i32) -> Source {
        Source { image, width, height, origin: EncodedOrigin::TopLeft }
    }
}

/// The size scaled into the box: Fit keeps the aspect inside it, Cover
/// keeps the aspect covering it, truncated to whole pixels.
pub fn scaled_size(width: i32, height: i32, box_width: i32, box_height: i32, scaling: ImageScaling) -> (i32, i32) {
    let size = crate::bitmap::scaled_size(Size::new(width, height), Size::new(box_width, box_height), scaling);
    (size.width, size.height)
}

fn within_limit(width: i64, height: i64) -> bool {
    width > 0 && height > 0 && width * height * 4 <= ALLOCATION_LIMIT
}

fn swaps_width_height(origin: EncodedOrigin) -> bool {
    matches!(
        origin,
        EncodedOrigin::LeftTop | EncodedOrigin::RightTop | EncodedOrigin::RightBottom | EncodedOrigin::LeftBottom
    )
}

/// Pixels converted into a new image of `target`'s colour and alpha types,
/// as a bitmap's writePixels converts them.
fn converted(source: &ImageInfo, pixels: &mut [u8], stride: usize, target: &ImageInfo) -> Option<Image> {
    let pixmap = Pixmap::new(source, pixels, stride)?;
    let row_bytes = target.min_row_bytes();
    let mut out = vec![0u8; row_bytes * target.height() as usize];
    if !pixmap.read_pixels(target, &mut out, row_bytes, (0, 0)) {
        return None;
    }
    images::raster_from_data(target, Data::new_copy(&out), row_bytes)
}

fn n32(width: i32, height: i32, alpha: AlphaType) -> ImageInfo {
    ImageInfo::new_n32((width, height), alpha, None)
}

/// Straight RGBA bytes into premultiplied native pixels, which draw
/// fastest.
fn image_from_rgba(pixels: &mut [u8], width: i32, height: i32, stride: usize, alpha: bool) -> Option<Image> {
    let source = ImageInfo::new(
        (width, height),
        ColorType::RGBA8888,
        if alpha { AlphaType::Unpremul } else { AlphaType::Opaque },
        None,
    );
    converted(&source, pixels, stride, &n32(width, height, if alpha { AlphaType::Premul } else { AlphaType::Opaque }))
}

fn decode_with_skia(data: Data, box_width: i32, box_height: i32) -> Option<Source> {
    // The decoders Skia has: PNG, JPEG, BMP, ICO and WBMP.
    let mut codec = codec::Codec::from_data(data)?;
    let dimensions = codec.dimensions();
    let (width, height) = (dimensions.width, dimensions.height);
    let origin = codec.origin();
    if !within_limit(i64::from(width), i64::from(height)) {
        return None;
    }

    // JPEG decodes at an eighth to the whole cheaply; take the smallest
    // that still covers the box.
    let mut size = dimensions;
    if box_width > 0 && box_height > 0 {
        let swaps = swaps_width_height(origin);
        let need_width = if swaps { box_height } else { box_width };
        let need_height = if swaps { box_width } else { box_height };
        let scale = (need_width as f32 / width as f32).max(need_height as f32 / height as f32);
        if scale < 1.0 {
            let scaled = codec.get_scaled_dimensions(scale);
            if scaled.width >= need_width && scaled.height >= need_height {
                size = scaled;
            }
        }
    }
    let encoded = codec.info();
    let alpha = if encoded.is_opaque() { AlphaType::Opaque } else { AlphaType::Premul };
    let info = n32(size.width, size.height, alpha);
    let row_bytes = info.min_row_bytes();
    let mut pixels = vec![0u8; row_bytes * size.height as usize];
    // An sRGB destination makes the codec convert from the file's profile
    // unless that is sRGB or missing; the pixels stay untagged, as
    // everything drawn is.
    let result = codec.get_pixels_with_options(
        &info.with_color_space(ColorSpace::new_srgb()),
        &mut pixels,
        row_bytes,
        None,
    );
    if !matches!(result, codec::Result::Success | codec::Result::IncompleteInput | codec::Result::ErrorInInput) {
        return None;
    }
    let image = images::raster_from_data(&info, Data::new_copy(&pixels), row_bytes)?;
    Some(Source { image, width, height, origin })
}

fn decode_webp(data: &[u8]) -> Option<Source> {
    let library = webp::WebP::get()?;
    let (mut width, mut height): (c_int, c_int) = (0, 0);
    let mut features = webp::WebPBitstreamFeatures::default();
    // SAFETY: the functions read `data` and write the outputs given.
    unsafe {
        if (library.WebPGetInfo)(data.as_ptr(), data.len(), &mut width, &mut height) == 0
            || !within_limit(i64::from(width), i64::from(height))
        {
            return None;
        }
        if (library.WebPGetFeaturesInternal)(data.as_ptr(), data.len(), &mut features, webp::WEBP_DECODER_ABI_VERSION)
            != webp::VP8_STATUS_OK
        {
            return None;
        }
    }
    let stride = width as usize * 4;
    let mut pixels = vec![0u8; stride * height as usize];
    // SAFETY: the buffer holds `height` rows of `stride` bytes.
    let decoded = unsafe {
        (library.WebPDecodeRGBAInto)(data.as_ptr(), data.len(), pixels.as_mut_ptr(), pixels.len(), stride as c_int)
    };
    if decoded.is_null() {
        return None;
    }
    if let Some(profile) = SourceProfile::from_webp(data) {
        profile.to_srgb(&mut pixels, width, height, stride, false, false);
    }
    let image = image_from_rgba(&mut pixels, width, height, stride, features.has_alpha != 0)?;
    Some(Source::new(image, width, height))
}

/// The file's bytes as libtiff reads a file.
struct TiffMemory<'a> {
    data: &'a [u8],
    offset: u64,
}

unsafe extern "C" fn tiff_read(handle: tiff::thandle_t, buffer: *mut c_void, size: tiff::tmsize_t) -> tiff::tmsize_t {
    // SAFETY: the handle is the TiffMemory decode_tiff passed, alive while
    // libtiff reads; the buffer holds `size` bytes.
    let memory = unsafe { &mut *handle.cast::<TiffMemory>() };
    if size < 0 || memory.offset >= memory.data.len() as u64 {
        return 0;
    }
    let count = (size as usize).min(memory.data.len() - memory.offset as usize);
    // SAFETY: as above.
    unsafe {
        std::ptr::copy_nonoverlapping(memory.data.as_ptr().add(memory.offset as usize), buffer.cast::<u8>(), count);
    }
    memory.offset += count as u64;
    count as tiff::tmsize_t
}

unsafe extern "C" fn tiff_write(_: tiff::thandle_t, _: *mut c_void, _: tiff::tmsize_t) -> tiff::tmsize_t {
    0
}

unsafe extern "C" fn tiff_seek(handle: tiff::thandle_t, offset: tiff::toff_t, whence: c_int) -> tiff::toff_t {
    // SAFETY: as in tiff_read.
    let memory = unsafe { &mut *handle.cast::<TiffMemory>() };
    let base = match whence {
        libc::SEEK_CUR => memory.offset,
        libc::SEEK_END => memory.data.len() as u64,
        _ => 0,
    };
    memory.offset = base.wrapping_add(offset);
    memory.offset
}

unsafe extern "C" fn tiff_close(_: tiff::thandle_t) -> c_int {
    0
}

unsafe extern "C" fn tiff_size(handle: tiff::thandle_t) -> tiff::toff_t {
    // SAFETY: as in tiff_read.
    unsafe { (*handle.cast::<TiffMemory>()).data.len() as u64 }
}

fn decode_tiff(data: &[u8]) -> Option<Source> {
    let library = tiff::Tiff::get()?;
    // Unknown tags and the like are not worth a line on stderr.
    library.silence();
    let mut memory = TiffMemory { data, offset: 0 };
    // SAFETY: the callbacks read `memory`, which outlives the handle.
    let opened = unsafe {
        (library.TIFFClientOpen)(
            c"image".as_ptr(),
            c"rm".as_ptr(),
            (&mut memory as *mut TiffMemory).cast(),
            Some(tiff_read),
            Some(tiff_write),
            Some(tiff_seek),
            Some(tiff_close),
            Some(tiff_size),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if opened.is_null() {
        return None;
    }
    let handle = tiff::Handle { library, tiff: opened };
    let width = handle.u32_field(tiff::TIFFTAG_IMAGEWIDTH);
    let height = handle.u32_field(tiff::TIFFTAG_IMAGELENGTH);
    if !within_limit(i64::from(width), i64::from(height)) {
        return None;
    }
    let mut samples: u16 = 0;
    let mut extra: u16 = 0;
    let mut extra_types: *const u16 = std::ptr::null();
    let mut raster = vec![0u32; width as usize * height as usize];
    // SAFETY: the fields' types are as libtiff documents them; the raster
    // holds width × height words.
    unsafe {
        (library.TIFFGetFieldDefaulted)(opened, tiff::TIFFTAG_SAMPLESPERPIXEL, &mut samples as *mut u16);
        (library.TIFFGetFieldDefaulted)(
            opened,
            tiff::TIFFTAG_EXTRASAMPLES,
            &mut extra as *mut u16,
            &mut extra_types as *mut *const u16,
        );
        if (library.TIFFReadRGBAImageOriented)(opened, width, height, raster.as_mut_ptr(), tiff::ORIENTATION_TOPLEFT, 0)
            == 0
        {
            return None;
        }
    }
    // ABGR words with red in the low byte: RGBA bytes on a little-endian
    // machine, premultiplied when the file's extra sample is associated
    // alpha.
    let alpha = extra > 0;
    // SAFETY: libtiff gives `extra` types when it gives any.
    let associated = alpha && !extra_types.is_null() && unsafe { *extra_types } == tiff::EXTRASAMPLE_ASSOCALPHA;
    // SAFETY: plain words reinterpreted as their bytes.
    let bytes = unsafe { std::slice::from_raw_parts_mut(raster.as_mut_ptr().cast::<u8>(), raster.len() * 4) };
    let mut icc_size: u32 = 0;
    let mut icc: *const u8 = std::ptr::null();
    // SAFETY: the ICC profile field is a count and a pointer, valid while
    // the handle is open.
    if unsafe { (library.TIFFGetField)(opened, tiff::TIFFTAG_ICCPROFILE, &mut icc_size as *mut u32, &mut icc as *mut *const u8) }
        != 0
        && !icc.is_null()
    {
        // SAFETY: as above.
        let profile = SourceProfile::from_icc(unsafe { std::slice::from_raw_parts(icc, icc_size as usize) });
        if let Some(profile) = profile {
            profile.to_srgb(bytes, width as i32, height as i32, width as usize * 4, false, associated);
        }
    }
    let source = ImageInfo::new(
        (width as i32, height as i32),
        ColorType::RGBA8888,
        if !alpha {
            AlphaType::Opaque
        } else if associated {
            AlphaType::Premul
        } else {
            AlphaType::Unpremul
        },
        None,
    );
    let target = n32(width as i32, height as i32, if alpha { AlphaType::Premul } else { AlphaType::Opaque });
    let image = converted(&source, bytes, width as usize * 4, &target)?;
    drop(handle);
    Some(Source::new(image, width as i32, height as i32))
}

fn heif_profile(library: &heif::Heif, handle: *const c_void) -> Option<SourceProfile> {
    // SAFETY: the handle is valid; the buffers are sized as libheif says.
    unsafe {
        let kind = (library.heif_image_handle_get_color_profile_type)(handle);
        if kind == heif::HEIF_COLOR_PROFILE_TYPE_PROF || kind == heif::HEIF_COLOR_PROFILE_TYPE_RICC {
            let mut icc = vec![0u8; (library.heif_image_handle_get_raw_color_profile_size)(handle)];
            if icc.is_empty() || !(library.heif_image_handle_get_raw_color_profile)(handle, icc.as_mut_ptr().cast()).ok() {
                return None;
            }
            return SourceProfile::from_icc(&icc);
        }
        let mut nclx: *mut heif::heif_color_profile_nclx = std::ptr::null_mut();
        if !(library.heif_image_handle_get_nclx_color_profile)(handle, &mut nclx).ok() || nclx.is_null() {
            return None;
        }
        let profile = *nclx;
        (library.heif_nclx_color_profile_free)(nclx);
        if profile.color_primaries == heif::HEIF_COLOR_PRIMARIES_ITU_R_BT_709_5
            || profile.color_primaries == heif::HEIF_COLOR_PRIMARIES_UNSPECIFIED
        {
            return None;
        }
        let primaries = [
            profile.color_primary_red_x,
            profile.color_primary_red_y,
            profile.color_primary_green_x,
            profile.color_primary_green_y,
            profile.color_primary_blue_x,
            profile.color_primary_blue_y,
            profile.color_primary_white_x,
            profile.color_primary_white_y,
        ];
        SourceProfile::from_cicp(profile.transfer_characteristics, &primaries)
    }
}

/// Whether libheif reads the bytes: ISO base media files only, which
/// carry their file type box first.
fn is_heif(data: &[u8]) -> bool {
    if data.len() < 8 || &data[4..8] != b"ftyp" {
        return false;
    }
    let Some(library) = heif::Heif::get() else { return false };
    // SAFETY: the function reads up to `len` bytes of `data`.
    unsafe { (library.heif_check_filetype)(data.as_ptr(), data.len().min(64) as c_int) == heif::HEIF_FILETYPE_YES_SUPPORTED }
}

fn decode_heif(data: &[u8]) -> Option<Source> {
    let library = heif::Heif::get()?;
    let context = heif::Context::new(library)?;
    // SAFETY: `data` outlives the context, which reads it without a copy.
    let read = unsafe {
        (library.heif_context_read_from_memory_without_copy)(context.context, data.as_ptr().cast(), data.len(), std::ptr::null())
    };
    if !read.ok() {
        return None;
    }
    let handle = context.primary_image()?;
    // SAFETY: the handle and the image are valid until dropped; the plane
    // holds height rows of `stride` bytes.
    unsafe {
        if !within_limit(
            i64::from((library.heif_image_handle_get_width)(handle.handle)),
            i64::from((library.heif_image_handle_get_height)(handle.handle)),
        ) {
            return None;
        }
        // The decoder turns and mirrors the pixels as the file says.
        let alpha = (library.heif_image_handle_has_alpha_channel)(handle.handle) != 0;
        let mut raw: *mut c_void = std::ptr::null_mut();
        let decoded = (library.heif_decode_image)(
            handle.handle,
            &mut raw,
            heif::HEIF_COLORSPACE_RGB,
            if alpha { heif::HEIF_CHROMA_INTERLEAVED_RGBA } else { heif::HEIF_CHROMA_INTERLEAVED_RGB },
            std::ptr::null(),
        );
        let image = (!raw.is_null()).then_some(heif::Image { library, image: raw });
        let image = if decoded.ok() { image? } else { return None };
        let width = (library.heif_image_get_width)(image.image, heif::HEIF_CHANNEL_INTERLEAVED);
        let height = (library.heif_image_get_height)(image.image, heif::HEIF_CHANNEL_INTERLEAVED);
        let mut stride: c_int = 0;
        let pixels = (library.heif_image_get_plane)(image.image, heif::HEIF_CHANNEL_INTERLEAVED, &mut stride);
        if pixels.is_null() || width <= 0 || height <= 0 {
            return None;
        }
        let profile = heif_profile(library, handle.handle);
        let stride = stride as usize;
        let plane = std::slice::from_raw_parts_mut(pixels, stride * (height as usize - 1) + width as usize * if alpha { 4 } else { 3 });
        let converted = if alpha {
            if let Some(profile) = &profile {
                profile.to_srgb(plane, width, height, stride, false, false);
            }
            image_from_rgba(plane, width, height, stride, true)
        } else {
            let mut rgba = vec![0u8; width as usize * height as usize * 4];
            for y in 0..height as usize {
                let row = &plane[y * stride..];
                for x in 0..width as usize {
                    rgba[(y * width as usize + x) * 4..][..3].copy_from_slice(&row[x * 3..x * 3 + 3]);
                    rgba[(y * width as usize + x) * 4 + 3] = 255;
                }
            }
            if let Some(profile) = &profile {
                profile.to_srgb(&mut rgba, width, height, width as usize * 4, false, false);
            }
            image_from_rgba(&mut rgba, width, height, width as usize * 4, false)
        };
        Some(Source::new(converted?, width, height))
    }
}

fn decode_jxl(data: &[u8]) -> Option<Source> {
    let library = jxl::Jxl::get()?;
    let threads = jxl::JxlThreads::get()?;
    let decoder = jxl::Decoder::new(library)?;
    let runner = jxl::Runner::new(threads)?;
    let d = decoder.decoder;
    // SAFETY: the decoder reads `data`, alive throughout, and writes the
    // outputs given; the out buffer stays alive and unmoved until the
    // decoder is done with it.
    unsafe {
        if (library.JxlDecoderSubscribeEvents)(d, jxl::JXL_DEC_BASIC_INFO | jxl::JXL_DEC_COLOR_ENCODING | jxl::JXL_DEC_FULL_IMAGE)
            != jxl::JXL_DEC_SUCCESS
            || (library.JxlDecoderSetParallelRunner)(d, Some(threads.JxlResizableParallelRunner), runner.runner)
                != jxl::JXL_DEC_SUCCESS
            || (library.JxlDecoderSetUnpremultiplyAlpha)(d, 1) != jxl::JXL_DEC_SUCCESS
        {
            return None;
        }
        (library.JxlDecoderSetInput)(d, data.as_ptr(), data.len());
        (library.JxlDecoderCloseInput)(d);
        let format = jxl::JxlPixelFormat {
            num_channels: 4,
            data_type: jxl::JXL_TYPE_UINT8,
            endianness: jxl::JXL_NATIVE_ENDIAN,
            align: 0,
        };
        let mut pixels: Vec<u8> = Vec::new();
        let (mut width, mut height) = (0i32, 0i32);
        let mut alpha = false;
        let mut profile = None;
        loop {
            let status = (library.JxlDecoderProcessInput)(d);
            if status == jxl::JXL_DEC_BASIC_INFO {
                let mut info = jxl::JxlBasicInfo::default();
                if (library.JxlDecoderGetBasicInfo)(d, &mut info) != jxl::JXL_DEC_SUCCESS {
                    return None;
                }
                // The decoder turns the pixels; orientations 5 to 8 swap the
                // sides.
                let swaps = info.orientation >= jxl::JXL_ORIENT_TRANSPOSE;
                width = (if swaps { info.ysize } else { info.xsize }) as i32;
                height = (if swaps { info.xsize } else { info.ysize }) as i32;
                alpha = info.alpha_bits > 0;
                if !within_limit(i64::from(width), i64::from(height)) {
                    return None;
                }
                (threads.JxlResizableParallelRunnerSetThreads)(
                    runner.runner,
                    (threads.JxlResizableParallelRunnerSuggestThreads)(u64::from(info.xsize), u64::from(info.ysize))
                        as usize,
                );
            } else if status == jxl::JXL_DEC_COLOR_ENCODING {
                // Taken only by images in the codec's own colour space;
                // others come in their file's colours, which the target
                // profile then names.
                let srgb = jxl::JxlColorEncoding {
                    color_space: jxl::JXL_COLOR_SPACE_RGB,
                    white_point: jxl::JXL_WHITE_POINT_D65,
                    primaries: jxl::JXL_PRIMARIES_SRGB,
                    transfer_function: jxl::JXL_TRANSFER_FUNCTION_SRGB,
                    rendering_intent: jxl::JXL_RENDERING_INTENT_PERCEPTUAL,
                    ..Default::default()
                };
                (library.JxlDecoderSetPreferredColorProfile)(d, &srgb);
                let mut icc_size = 0usize;
                if (library.JxlDecoderGetICCProfileSize)(d, jxl::JXL_COLOR_PROFILE_TARGET_DATA, &mut icc_size)
                    == jxl::JXL_DEC_SUCCESS
                {
                    let mut icc = vec![0u8; icc_size];
                    if (library.JxlDecoderGetColorAsICCProfile)(
                        d,
                        jxl::JXL_COLOR_PROFILE_TARGET_DATA,
                        icc.as_mut_ptr(),
                        icc.len(),
                    ) == jxl::JXL_DEC_SUCCESS
                    {
                        profile = SourceProfile::from_icc(&icc);
                    }
                }
            } else if status == jxl::JXL_DEC_NEED_IMAGE_OUT_BUFFER {
                let mut needed = 0usize;
                if (library.JxlDecoderImageOutBufferSize)(d, &format, &mut needed) != jxl::JXL_DEC_SUCCESS
                    || needed != width as usize * height as usize * 4
                {
                    return None;
                }
                pixels.resize(needed, 0);
                if (library.JxlDecoderSetImageOutBuffer)(d, &format, pixels.as_mut_ptr().cast(), needed)
                    != jxl::JXL_DEC_SUCCESS
                {
                    return None;
                }
            } else if status == jxl::JXL_DEC_FULL_IMAGE || status == jxl::JXL_DEC_SUCCESS {
                // Only the first frame of an animation.
                break;
            } else {
                return None;
            }
        }
        drop(runner);
        drop(decoder);
        if pixels.is_empty() {
            return None;
        }
        if let Some(profile) = &profile {
            profile.to_srgb(&mut pixels, width, height, width as usize * 4, false, false);
        }
        let image = image_from_rgba(&mut pixels, width, height, width as usize * 4, alpha)?;
        Some(Source::new(image, width, height))
    }
}

/// An SVG file's size, and its drawing at the size it is shown at, as a
/// scalable picture is drawn.
fn decode_svg(data: &[u8], box_width: i32, box_height: i32, scaling: ImageScaling) -> Option<Source> {
    // Read for its size only; the drawing is the icon loader's, which knows
    // the style sheets and data URIs themes use.
    let dom = svg::Dom::from_bytes(data, FontMgr::empty()).ok()?;
    let root = dom.root();
    let mut intrinsic = root.intrinsic_size();
    if intrinsic.width <= 0.0 || intrinsic.height <= 0.0 {
        if let Some(view_box) = root.view_box() {
            intrinsic = skia_safe::Size::new(view_box.width(), view_box.height());
        }
    }
    let mut width = 1.max(intrinsic.width as i32);
    let mut height = 1.max(intrinsic.height as i32);
    let (source_width, source_height) = (width, height);
    if box_width > 0 && box_height > 0 {
        (width, height) = scaled_size(width, height, box_width, box_height, scaling);
    }
    if !within_limit(i64::from(width), i64::from(height)) {
        return None;
    }
    let image = IconLoader::render_svg_data(data, width, height)?;
    Some(Source::new(image, source_width, source_height))
}

fn from_raw(raw: RawImage) -> Option<Source> {
    if raw.is_null() || !within_limit(i64::from(raw.width), i64::from(raw.height)) {
        return None;
    }
    let info = n32(raw.width, raw.height, AlphaType::Premul);
    let bytes: Vec<u8> = raw.pixels.iter().flat_map(|word| word.to_ne_bytes()).collect();
    let image = images::raster_from_data(&info, Data::new_copy(&bytes), raw.width as usize * 4)?;
    Some(Source::new(image, raw.width, raw.height))
}

fn looks_like_svg(data: &[u8], path: &str) -> bool {
    if path.ends_with(".svg") || path.ends_with(".svgz") {
        return true;
    }
    data[..data.len().min(512)].windows(4).any(|window| window == b"<svg")
}

fn is_jxl(data: &[u8]) -> bool {
    data.starts_with(b"\xff\x0a") || data.starts_with(b"\0\0\0\x0cJXL \x0d\x0a\x87\x0a")
}

/// Decodes the request's file or bytes; on any thread.
pub fn decode_image(request: &ImageRequest) -> DecodedImage {
    let data: Cow<[u8]> = if request.data.is_empty() {
        match std::fs::read(&request.path) {
            Ok(data) => Cow::Owned(data),
            Err(_) => return DecodedImage::default(),
        }
    } else {
        Cow::Borrowed(&request.data)
    };
    if data.is_empty() {
        return DecodedImage::default();
    }

    let source = if data.starts_with(b"RIFF") && data.len() >= 12 && &data[8..12] == b"WEBP" {
        decode_webp(&data)
    } else if data.starts_with(b"II*\0") || data.starts_with(b"MM\0*") {
        decode_tiff(&data)
    } else if is_heif(&data) {
        decode_heif(&data)
    } else if is_jxl(&data) {
        decode_jxl(&data)
    } else if image_formats::is_gif(&data) {
        from_raw(image_formats::decode_gif(&data))
    } else if image_formats::is_pnm(&data) {
        from_raw(image_formats::decode_pnm(&data))
    } else if image_formats::is_icns(&data) {
        let png = image_formats::icns_png(&data, request.width.max(request.height));
        if png.is_empty() { None } else { decode_with_skia(Data::new_copy(png), request.width, request.height) }
    } else if image_formats::is_xbm(&data) {
        from_raw(image_formats::decode_xbm(&data))
    } else if image_formats::is_tga(&data, &request.path) {
        from_raw(image_formats::decode_tga(&data))
    } else if looks_like_svg(&data, &request.path) {
        decode_svg(&data, request.width, request.height, request.scaling)
    } else {
        decode_with_skia(Data::new_copy(&data), request.width, request.height)
    };
    let Some(source) = source else { return DecodedImage::default() };
    place(source, request)
}

/// Scales and turns the decoded pixels as the request asks.
fn place(source: Source, request: &ImageRequest) -> DecodedImage {
    let origin = if request.auto_transform { source.origin } else { EncodedOrigin::TopLeft };
    let swaps = swaps_width_height(origin);
    let mut result = DecodedImage {
        image: None,
        original_width: if swaps { source.height } else { source.width },
        original_height: if swaps { source.width } else { source.height },
    };
    let (mut width, mut height) = (result.original_width, result.original_height);
    if request.width > 0 && request.height > 0 {
        (width, height) = scaled_size(width, height, request.width, request.height, request.scaling);
        if !request.enlarge && (width > result.original_width || height > result.original_height) {
            width = width.min(result.original_width);
            height = height.min(result.original_height);
        }
    }
    let width = width.max(1);
    let height = height.max(1);
    let image = source.image;
    if origin == EncodedOrigin::TopLeft && width == image.width() && height == image.height() {
        result.image = Some(image);
        return result;
    }

    let alpha = if image.is_opaque() { AlphaType::Opaque } else { AlphaType::Premul };
    let Some(mut surface) = surfaces::raster(&n32(width, height, alpha), None, None) else {
        return DecodedImage::default();
    };
    let canvas = surface.canvas();
    canvas.clear(skia_safe::Color::TRANSPARENT);
    canvas.concat(&origin.to_matrix((width, height)));
    let draw_width = if swaps { height } else { width };
    let draw_height = if swaps { width } else { height };
    // Mipmaps average what a shrink drops, for smooth scaling.
    let shrinks = draw_width < image.width() || draw_height < image.height();
    let sampling = if shrinks {
        SamplingOptions::new(FilterMode::Linear, MipmapMode::Linear)
    } else {
        SamplingOptions::new(FilterMode::Linear, MipmapMode::None)
    };
    let mut paint = Paint::default();
    paint.set_blend_mode(BlendMode::Src);
    canvas.draw_image_rect_with_sampling_options(
        &image,
        None,
        SkRect::from_wh(draw_width as f32, draw_height as f32),
        sampling,
        &paint,
    );
    result.image = Some(surface.image_snapshot());
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bitmap::Bitmap;
    use crate::color_profile::tests::{COLOR, COLOR_IN_SRGB, is_color};

    fn data(name: &str) -> String {
        format!("{}/tests/data/images/{name}", env!("CARGO_MANIFEST_DIR"))
    }

    fn describe(argb: u32) -> String {
        format!("{} {} {}", (argb >> 16) & 0xFF, (argb >> 8) & 0xFF, argb & 0xFF)
    }

    /// Whether the library a file needs is there; the tests skip it
    /// otherwise.
    fn available(name: &str) -> bool {
        let present = match name.rsplit('.').next() {
            Some("webp") => webp::WebP::get().is_some(),
            Some("tif") => tiff::Tiff::get().is_some(),
            Some("jxl") => jxl::Jxl::get().is_some() && jxl::JxlThreads::get().is_some(),
            Some("heif") => heif::Heif::get().is_some(),
            _ => true,
        };
        if !present {
            eprintln!("skipped {name}: its library is missing");
        }
        present
    }

    // The files are the C++ toolkit's test pictures: kSize 16 squares of
    // COLOR, written by libpng, libjpeg, libwebp, libtiff and libjxl with a
    // Display P3 profile, and AV1 HEIF files from its test data.
    #[test]
    fn converts_tagged_images_to_srgb() {
        let cases = [
            ("p3.png", 1),
            ("p3.jpg", 3),
            ("p3.webp", 1),
            ("p3.tif", 1),
            ("p3.jxl", 1),
            ("p3-lossy.jxl", 3),
        ];
        for (name, tolerance) in cases {
            if !available(name) {
                continue;
            }
            let bitmap = Bitmap::decode_file(&data(name));
            assert!(!bitmap.is_null(), "{name}");
            assert!(is_color(bitmap.pixel(8, 8), COLOR_IN_SRGB, tolerance), "{name}: {}", describe(bitmap.pixel(8, 8)));
            let from_bytes = Bitmap::decode(&std::fs::read(data(name)).unwrap());
            assert!(!from_bytes.is_null(), "{name}");
            assert_eq!(from_bytes, bitmap, "{name}");
        }
        // Scaled while decoding, as thumbnails are.
        let thumbnail = Bitmap::decode_file_scaled(&data("p3.jpg"), Size::new(4, 4), ImageScaling::Fit, false);
        assert_eq!(thumbnail.width(), 4);
        assert!(is_color(thumbnail.pixel(2, 2), COLOR_IN_SRGB, 3), "{}", describe(thumbnail.pixel(2, 2)));
    }

    #[test]
    fn converts_heif_by_icc_and_by_code_points() {
        if !available("a.heif") {
            return;
        }
        for name in ["p3-icc.heif", "p3-nclx.heif"] {
            let bitmap = Bitmap::decode_file(&data(name));
            assert!(!bitmap.is_null(), "{name}");
            assert!(is_color(bitmap.pixel(8, 8), COLOR_IN_SRGB, 4), "{name}: {}", describe(bitmap.pixel(8, 8)));
        }
        let bitmap = Bitmap::decode_file(&data("srgb-nclx.heif"));
        assert!(is_color(bitmap.pixel(8, 8), COLOR, 4), "{}", describe(bitmap.pixel(8, 8)));
    }

    #[test]
    fn leaves_untagged_and_srgb_images_alone() {
        for name in ["untagged.png", "srgb.png"] {
            let bitmap = Bitmap::decode_file(&data(name));
            assert!(!bitmap.is_null(), "{name}");
            assert!(is_color(bitmap.pixel(8, 8), COLOR, 0), "{name}: {}", describe(bitmap.pixel(8, 8)));
        }
    }

    #[test]
    fn broken_and_empty_files_decode_to_nothing() {
        for name in ["p3.png", "p3.jpg", "p3.webp", "p3.tif", "p3.jxl"] {
            if !available(name) {
                continue;
            }
            let bytes = std::fs::read(data(name)).unwrap();
            // A few bytes of any of them is no picture.
            let request = ImageRequest { data: bytes[..8].to_vec(), ..ImageRequest::default() };
            assert!(decode_image(&request).image.is_none(), "{name}");
        }
        assert!(decode_image(&ImageRequest { path: "/nonexistent".into(), ..ImageRequest::default() }).image.is_none());
        assert!(decode_image(&ImageRequest { data: vec![0; 64], ..ImageRequest::default() }).image.is_none());
    }

    #[test]
    fn requests_scale_turn_and_keep_the_original_size() {
        let png = data("p3.png");
        let fit = decode_image(&ImageRequest { path: png.clone(), width: 8, height: 4, ..ImageRequest::default() });
        assert_eq!((fit.original_width, fit.original_height), (16, 16));
        assert_eq!(fit.image.as_ref().map(|image| (image.width(), image.height())), Some((4, 4)));
        // Small pictures grow only when asked.
        let kept = decode_image(&ImageRequest { path: png.clone(), width: 32, height: 32, ..ImageRequest::default() });
        assert_eq!(kept.image.as_ref().map(Image::width), Some(16));
        let grown =
            decode_image(&ImageRequest { path: png.clone(), width: 32, height: 32, enlarge: true, ..ImageRequest::default() });
        assert_eq!(grown.image.as_ref().map(Image::width), Some(32));
        let stretched = decode_image(&ImageRequest {
            path: png,
            width: 32,
            height: 8,
            enlarge: true,
            scaling: ImageScaling::Stretch,
            ..ImageRequest::default()
        });
        assert_eq!(stretched.image.as_ref().map(|image| (image.width(), image.height())), Some((32, 8)));
        assert_eq!(scaled_size(400, 300, 100, 100, ImageScaling::Fit), (100, 75));
        assert_eq!(scaled_size(400, 300, 100, 100, ImageScaling::Cover), (133, 100));
    }
}
