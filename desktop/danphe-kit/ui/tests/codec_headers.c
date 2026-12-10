// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

// Prints the offsets, sizes and constants src/codecs declares, from the
// libraries' own headers, in the order the test there prints its own:
//   cc -o codec_headers codec_headers.c $(pkg-config --cflags libwebp
//      libwebpdemux libtiff-4 libheif libjxl libjxl_threads zlib)

#include <stddef.h>
#include <stdio.h>

#include <jxl/decode.h>
#include <libheif/heif.h>
#include <tiffio.h>
#include <webp/decode.h>
#include <webp/demux.h>
#include <zlib.h>

#define O(name, type, field) printf("%s.%s %zu\n", name, #field, offsetof(type, field))
#define S(name, type) printf("sizeof.%s %zu\n", name, sizeof(type))
#define C(name, value) printf("const.%s %lld\n", name, (long long)(value))

int main(void)
{
    S("WebPBitstreamFeatures", WebPBitstreamFeatures);
    O("WebPBitstreamFeatures", WebPBitstreamFeatures, width);
    O("WebPBitstreamFeatures", WebPBitstreamFeatures, height);
    O("WebPBitstreamFeatures", WebPBitstreamFeatures, has_alpha);
    O("WebPBitstreamFeatures", WebPBitstreamFeatures, has_animation);
    O("WebPBitstreamFeatures", WebPBitstreamFeatures, format);
    S("WebPData", WebPData);
    S("WebPChunkIterator", WebPChunkIterator);
    O("WebPChunkIterator", WebPChunkIterator, chunk_num);
    O("WebPChunkIterator", WebPChunkIterator, num_chunks);
    O("WebPChunkIterator", WebPChunkIterator, chunk);
    O("WebPChunkIterator", WebPChunkIterator, private_);
    S("WebPAnimDecoderOptions", WebPAnimDecoderOptions);
    O("WebPAnimDecoderOptions", WebPAnimDecoderOptions, color_mode);
    O("WebPAnimDecoderOptions", WebPAnimDecoderOptions, use_threads);
    S("WebPAnimInfo", WebPAnimInfo);
    O("WebPAnimInfo", WebPAnimInfo, canvas_width);
    O("WebPAnimInfo", WebPAnimInfo, canvas_height);
    O("WebPAnimInfo", WebPAnimInfo, loop_count);
    O("WebPAnimInfo", WebPAnimInfo, bgcolor);
    O("WebPAnimInfo", WebPAnimInfo, frame_count);
    C("WEBP_DECODER_ABI_VERSION", WEBP_DECODER_ABI_VERSION);
    C("WEBP_DEMUX_ABI_VERSION", WEBP_DEMUX_ABI_VERSION);
    C("VP8_STATUS_OK", VP8_STATUS_OK);
    C("MODE_bgrA", MODE_bgrA);
    C("WEBP_FF_FORMAT_FLAGS", WEBP_FF_FORMAT_FLAGS);
    C("ICCP_FLAG", ICCP_FLAG);

    C("TIFFTAG_IMAGEWIDTH", TIFFTAG_IMAGEWIDTH);
    C("TIFFTAG_IMAGELENGTH", TIFFTAG_IMAGELENGTH);
    C("TIFFTAG_SAMPLESPERPIXEL", TIFFTAG_SAMPLESPERPIXEL);
    C("TIFFTAG_EXTRASAMPLES", TIFFTAG_EXTRASAMPLES);
    C("TIFFTAG_ICCPROFILE", TIFFTAG_ICCPROFILE);
    C("EXTRASAMPLE_ASSOCALPHA", EXTRASAMPLE_ASSOCALPHA);
    C("ORIENTATION_TOPLEFT", ORIENTATION_TOPLEFT);
    S("tmsize_t", tmsize_t);
    S("toff_t", toff_t);

    S("heif_error", struct heif_error);
    O("heif_error", struct heif_error, code);
    O("heif_error", struct heif_error, subcode);
    O("heif_error", struct heif_error, message);
    S("heif_color_profile_nclx", struct heif_color_profile_nclx);
    O("heif_color_profile_nclx", struct heif_color_profile_nclx, version);
    O("heif_color_profile_nclx", struct heif_color_profile_nclx, color_primaries);
    O("heif_color_profile_nclx", struct heif_color_profile_nclx, transfer_characteristics);
    O("heif_color_profile_nclx", struct heif_color_profile_nclx, matrix_coefficients);
    O("heif_color_profile_nclx", struct heif_color_profile_nclx, full_range_flag);
    O("heif_color_profile_nclx", struct heif_color_profile_nclx, color_primary_red_x);
    O("heif_color_profile_nclx", struct heif_color_profile_nclx, color_primary_red_y);
    O("heif_color_profile_nclx", struct heif_color_profile_nclx, color_primary_green_x);
    O("heif_color_profile_nclx", struct heif_color_profile_nclx, color_primary_green_y);
    O("heif_color_profile_nclx", struct heif_color_profile_nclx, color_primary_blue_x);
    O("heif_color_profile_nclx", struct heif_color_profile_nclx, color_primary_blue_y);
    O("heif_color_profile_nclx", struct heif_color_profile_nclx, color_primary_white_x);
    O("heif_color_profile_nclx", struct heif_color_profile_nclx, color_primary_white_y);
    C("heif_error_Ok", heif_error_Ok);
    C("heif_filetype_yes_supported", heif_filetype_yes_supported);
    C("heif_colorspace_RGB", heif_colorspace_RGB);
    C("heif_chroma_interleaved_RGB", heif_chroma_interleaved_RGB);
    C("heif_chroma_interleaved_RGBA", heif_chroma_interleaved_RGBA);
    C("heif_channel_interleaved", heif_channel_interleaved);
    C("heif_color_primaries_ITU_R_BT_709_5", heif_color_primaries_ITU_R_BT_709_5);
    C("heif_color_primaries_unspecified", heif_color_primaries_unspecified);
    C("heif_color_profile_type_nclx", heif_color_profile_type_nclx);
    C("heif_color_profile_type_rICC", heif_color_profile_type_rICC);
    C("heif_color_profile_type_prof", heif_color_profile_type_prof);

    S("JxlBasicInfo", JxlBasicInfo);
    O("JxlBasicInfo", JxlBasicInfo, xsize);
    O("JxlBasicInfo", JxlBasicInfo, ysize);
    O("JxlBasicInfo", JxlBasicInfo, orientation);
    O("JxlBasicInfo", JxlBasicInfo, alpha_bits);
    O("JxlBasicInfo", JxlBasicInfo, intrinsic_ysize);
    O("JxlBasicInfo", JxlBasicInfo, padding);
    S("JxlPixelFormat", JxlPixelFormat);
    O("JxlPixelFormat", JxlPixelFormat, num_channels);
    O("JxlPixelFormat", JxlPixelFormat, data_type);
    O("JxlPixelFormat", JxlPixelFormat, endianness);
    O("JxlPixelFormat", JxlPixelFormat, align);
    S("JxlColorEncoding", JxlColorEncoding);
    O("JxlColorEncoding", JxlColorEncoding, color_space);
    O("JxlColorEncoding", JxlColorEncoding, white_point);
    O("JxlColorEncoding", JxlColorEncoding, white_point_xy);
    O("JxlColorEncoding", JxlColorEncoding, primaries);
    O("JxlColorEncoding", JxlColorEncoding, primaries_red_xy);
    O("JxlColorEncoding", JxlColorEncoding, primaries_green_xy);
    O("JxlColorEncoding", JxlColorEncoding, primaries_blue_xy);
    O("JxlColorEncoding", JxlColorEncoding, transfer_function);
    O("JxlColorEncoding", JxlColorEncoding, gamma);
    O("JxlColorEncoding", JxlColorEncoding, rendering_intent);
    C("JXL_DEC_SUCCESS", JXL_DEC_SUCCESS);
    C("JXL_DEC_ERROR", JXL_DEC_ERROR);
    C("JXL_DEC_NEED_IMAGE_OUT_BUFFER", JXL_DEC_NEED_IMAGE_OUT_BUFFER);
    C("JXL_DEC_BASIC_INFO", JXL_DEC_BASIC_INFO);
    C("JXL_DEC_COLOR_ENCODING", JXL_DEC_COLOR_ENCODING);
    C("JXL_DEC_FULL_IMAGE", JXL_DEC_FULL_IMAGE);
    C("JXL_ORIENT_TRANSPOSE", JXL_ORIENT_TRANSPOSE);
    C("JXL_TYPE_UINT8", JXL_TYPE_UINT8);
    C("JXL_NATIVE_ENDIAN", JXL_NATIVE_ENDIAN);
    C("JXL_COLOR_PROFILE_TARGET_DATA", JXL_COLOR_PROFILE_TARGET_DATA);
    C("JXL_COLOR_SPACE_RGB", JXL_COLOR_SPACE_RGB);
    C("JXL_WHITE_POINT_D65", JXL_WHITE_POINT_D65);
    C("JXL_PRIMARIES_SRGB", JXL_PRIMARIES_SRGB);
    C("JXL_TRANSFER_FUNCTION_SRGB", JXL_TRANSFER_FUNCTION_SRGB);
    C("JXL_RENDERING_INTENT_PERCEPTUAL", JXL_RENDERING_INTENT_PERCEPTUAL);

    S("z_stream", z_stream);
    O("z_stream", z_stream, next_in);
    O("z_stream", z_stream, avail_in);
    O("z_stream", z_stream, total_in);
    O("z_stream", z_stream, next_out);
    O("z_stream", z_stream, avail_out);
    O("z_stream", z_stream, total_out);
    O("z_stream", z_stream, msg);
    O("z_stream", z_stream, state);
    O("z_stream", z_stream, opaque);
    O("z_stream", z_stream, data_type);
    O("z_stream", z_stream, adler);
    C("Z_OK", Z_OK);
    C("Z_STREAM_END", Z_STREAM_END);
    C("Z_SYNC_FLUSH", Z_SYNC_FLUSH);
    C("Z_FINISH", Z_FINISH);
    C("MAX_WBITS", MAX_WBITS);
    return 0;
}
