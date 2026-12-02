// Copyright 2026 Chaulagain OS
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.

#ifndef DANPHE_SHELL_CLIPBOARD_CLIPBOARD_SERVICE_H_
#define DANPHE_SHELL_CLIPBOARD_CLIPBOARD_SERVICE_H_

#include <cstddef>
#include <memory>
#include <string>

#include <sys/types.h>
#include <unistd.h>

#include "base/dbus.h"
#include "shell/common/pending_calls.h"

namespace danphe::clipboard {
class SelectionController;
} // namespace danphe::clipboard

namespace danphe::shell {

// org.danphe.Clipboard1 on the session bus: SetText(s) puts a text on the
// clipboard, such as one Danphe Share received from a phone. Only programs of
// the session's user may call it, and nothing reads the clipboard through it.
class ClipboardService
{
public:
    static constexpr const char *kService = "org.danphe.Clipboard";
    static constexpr const char *kPath = "/org/danphe/Clipboard";
    static constexpr const char *kInterface = "org.danphe.Clipboard1";
    static constexpr size_t kMaxTextSize = 1024 * 1024;

    // Callers must run as `user`.
    ClipboardService(base::dbus::Connection *bus, clipboard::SelectionController &selection,
                     uid_t user = getuid());
    ~ClipboardService();

    ClipboardService(const ClipboardService &) = delete;
    ClipboardService &operator=(const ClipboardService &) = delete;

    bool registerService();

    // Offers the text in the text types programs ask for, as the history
    // does; the history then keeps it as a copy of its own.
    bool setText(const std::string &text);

private:
    void handleSetText(base::dbus::MethodCall &call);

    base::dbus::Connection *m_bus;
    clipboard::SelectionController &m_selection;
    uid_t m_user;
    std::unique_ptr<base::dbus::Object> m_object;
    PendingCalls m_calls;
};

} // namespace danphe::shell

#endif // DANPHE_SHELL_CLIPBOARD_CLIPBOARD_SERVICE_H_
