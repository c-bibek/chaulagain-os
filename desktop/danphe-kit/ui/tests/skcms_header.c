// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

// Prints the offsets, sizes and constants src/codecs/skcms.rs declares,
// from Skia's skcms.h, in the order the test there prints its own:
//   cc -o skcms_header skcms_header.c -I<skia>/modules/skcms

#include <stddef.h>
#include <stdio.h>

#include "skcms.h"

#define O(name, type, field) printf("%s.%s %zu\n", name, #field, offsetof(type, field))
#define S(name, type) printf("sizeof.%s %zu\n", name, sizeof(type))
#define C(name, value) printf("const.%s %lld\n", name, (long long)(value))

int main(void)
{
    S("skcms_TransferFunction", skcms_TransferFunction);
    S("skcms_Matrix3x3", skcms_Matrix3x3);
    S("skcms_Curve", skcms_Curve);
    O("skcms_Curve", skcms_Curve, table_entries);
    O("skcms_Curve", skcms_Curve, parametric);
    S("skcms_A2B", skcms_A2B);
    S("skcms_B2A", skcms_B2A);
    S("skcms_ICCProfile", skcms_ICCProfile);
    O("skcms_ICCProfile", skcms_ICCProfile, buffer);
    O("skcms_ICCProfile", skcms_ICCProfile, size);
    O("skcms_ICCProfile", skcms_ICCProfile, data_color_space);
    O("skcms_ICCProfile", skcms_ICCProfile, pcs);
    O("skcms_ICCProfile", skcms_ICCProfile, tag_count);
    O("skcms_ICCProfile", skcms_ICCProfile, trc);
    O("skcms_ICCProfile", skcms_ICCProfile, toXYZD50);
    O("skcms_ICCProfile", skcms_ICCProfile, A2B);
    O("skcms_ICCProfile", skcms_ICCProfile, B2A);
    O("skcms_ICCProfile", skcms_ICCProfile, CICP);
    O("skcms_ICCProfile", skcms_ICCProfile, has_trc);
    O("skcms_ICCProfile", skcms_ICCProfile, has_toXYZD50);
    O("skcms_ICCProfile", skcms_ICCProfile, has_A2B);
    O("skcms_ICCProfile", skcms_ICCProfile, has_B2A);
    O("skcms_ICCProfile", skcms_ICCProfile, has_CICP);
    C("skcms_Signature_RGB", skcms_Signature_RGB);
    C("skcms_Signature_XYZ", skcms_Signature_XYZ);
    C("skcms_PixelFormat_RGBA_8888", skcms_PixelFormat_RGBA_8888);
    C("skcms_PixelFormat_BGRA_8888", skcms_PixelFormat_BGRA_8888);
    C("skcms_AlphaFormat_Unpremul", skcms_AlphaFormat_Unpremul);
    C("skcms_AlphaFormat_PremulAsEncoded", skcms_AlphaFormat_PremulAsEncoded);
    return 0;
}
