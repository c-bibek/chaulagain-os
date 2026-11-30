// Copyright 2026 Reion Wong <reionwong@gmail.com>
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.

#ifndef DANPHE_WAYLAND_PROTOCOLS_DANPHE_SHELL_H_
#define DANPHE_WAYLAND_PROTOCOLS_DANPHE_SHELL_H_

#include <wayland-server-core.h>

#include <cstdint>

namespace danphe::wm {
class WindowManager;
}

namespace danphe::wayland {

class PrivilegedClients;

constexpr uint32_t kDanpheShellVersion = 1;

class WaylandDanpheShell
{
public:
    WaylandDanpheShell(wm::WindowManager* windowManager, PrivilegedClients* privileged);
    WaylandDanpheShell(const WaylandDanpheShell&) = delete;
    WaylandDanpheShell& operator=(const WaylandDanpheShell&) = delete;

    wm::WindowManager* windowManager() const { return m_windowManager; }
    PrivilegedClients* privileged() const { return m_privileged; }

private:
    wm::WindowManager* m_windowManager = nullptr;
    PrivilegedClients* m_privileged = nullptr;
};

// `shell` must outlive the global; registering it with the privileged registry hides it from ordinary clients.
wl_global* createDanpheShellGlobal(wl_display* display, WaylandDanpheShell* shell);

} // namespace danphe::wayland

#endif // DANPHE_WAYLAND_PROTOCOLS_DANPHE_SHELL_H_
