// Copyright 2026 Reion Wong <reionwong@gmail.com>
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.

#ifndef DANPHE_WAYLAND_STATUS_ITEM_H
#define DANPHE_WAYLAND_STATUS_ITEM_H

#include <wayland-server-core.h>

namespace danphe::wm {
class StatusItems;
}

namespace danphe::wayland {

wl_global *createStatusItemGlobal(wl_display *display, wm::StatusItems *items);

} // namespace danphe::wayland

#endif
