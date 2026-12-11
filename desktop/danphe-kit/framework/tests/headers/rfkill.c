// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

// Prints what src/bluez/rfkill.rs declares of <linux/rfkill.h>, from the
// header itself, for the test that compares both.

#include <linux/rfkill.h>
#include <stddef.h>
#include <stdio.h>

int main(void)
{
    printf("sizeof.rfkill_event %zu\n", sizeof(struct rfkill_event));
    printf("rfkill_event.idx %zu\n", offsetof(struct rfkill_event, idx));
    printf("rfkill_event.type %zu\n", offsetof(struct rfkill_event, type));
    printf("rfkill_event.op %zu\n", offsetof(struct rfkill_event, op));
    printf("rfkill_event.soft %zu\n", offsetof(struct rfkill_event, soft));
    printf("rfkill_event.hard %zu\n", offsetof(struct rfkill_event, hard));
    printf("const.RFKILL_TYPE_BLUETOOTH %d\n", RFKILL_TYPE_BLUETOOTH);
    printf("const.RFKILL_OP_DEL %d\n", RFKILL_OP_DEL);
    printf("const.RFKILL_OP_CHANGE_ALL %d\n", RFKILL_OP_CHANGE_ALL);
    return 0;
}
