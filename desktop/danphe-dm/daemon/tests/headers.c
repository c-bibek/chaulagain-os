// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

/* What the kernel's headers say about the VT values and structure the
 * daemon's hand-written declarations use (src/terminal.rs). Its output with
 * Debian 13's headers is headers.expected; the tests compare both with the
 * declarations. */
#include <stddef.h>
#include <stdio.h>
#include <linux/kd.h>
#include <linux/vt.h>

#define C(name) printf("const.%s %lld\n", #name, (long long)(name))
#define O(f) printf("vt_mode.%s %zu\n", #f, offsetof(struct vt_mode, f))

int main(void)
{
    C(KDSETMODE);
    C(KDGETMODE);
    C(KD_TEXT);
    C(KD_GRAPHICS);
    C(VT_GETMODE);
    C(VT_AUTO);
    C(VT_PROCESS);
    O(mode);
    O(waitv);
    O(relsig);
    O(acqsig);
    O(frsig);
    printf("sizeof.vt_mode %zu\n", sizeof(struct vt_mode));
    return 0;
}
