// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include <optional>
#include <string>
#include <vector>

#include "base/dbus.h"
#include "base/signal.h"
#include "base/timer.h"
#include "pages/keyboard/inputmethod.h"
#include "pages/keyboard/keyboard.h"

namespace settings {

// Something to type with: a keyboard layout, "keyboard-<layout id>", or an
// input method of the input method framework, by the framework's name for it.
struct InputSource
{
    std::string id;
    std::string name;
    // A theme icon name.
    std::string icon;
};

// The layout of a keyboard layout source, "us" for "keyboard-us" and
// "us-intl" for "keyboard-us-intl"; empty for an input method.
std::string layoutOfSource(const std::string& id);
std::string sourceForLayout(const std::string& layout);

// The sources in the order the framework needs them, a keyboard layout
// first: the first one in the list is moved to the front, or the given
// layout put there when the list has none. Repeats are dropped.
std::vector<std::string> orderedSources(const std::vector<std::string>& ids, const std::string& layout);

// An input method as the framework's catalog describes it in
// <id>.conf; nothing when the file names none.
std::optional<InputSource> readInputMethodEntry(const std::string& id, const std::string& contents);

// The input sources Keyboard lists, as on the Mac. One keyboard layout is the
// compositor's own layout. Adding a second source, or an input method, runs
// the input method framework with the sources as its group, switched with
// Ctrl+Space; going back to one keyboard layout stops it again.
class InputSources
{
public:
    // The one the pages share, kept for the whole run: sources added on a
    // page that goes still reach a framework that comes up later.
    static InputSources& shared();

    InputSources();
    ~InputSources();

    InputSources(const InputSources&) = delete;
    InputSources& operator=(const InputSources&) = delete;

    // Whether the compositor's keyboard service runs; without it nothing can
    // be read or changed.
    bool isAvailable() const { return m_keyboard.isAvailable(); }
    // Whether more than one source can be used: an input method framework is
    // installed and the compositor can run it.
    bool canHaveSeveral() const { return !provider().empty(); }
    // Selected but not running: only the first source types.
    bool isStalled() const;

    const std::vector<InputSource>& sources() const { return m_sources; }
    // Whether the source can go: one keyboard layout always stays.
    bool canRemove(const std::string& id) const;
    // Every source that can be added, keyboard layouts by name after the
    // input methods.
    std::vector<InputSource> catalog() const;

    // Without the framework, a keyboard layout added takes the place of the
    // one there is.
    void add(const std::string& id);
    void remove(const std::string& id);

    danphe::base::Signal<> changed;

private:
    std::string provider() const;
    bool usesFramework() const { return !m_inputMethod.current().empty(); }
    InputSource describe(const std::string& id) const;
    void refresh();
    void show(const std::vector<std::string>& ids);
    void setSources(const std::vector<std::string>& ids);
    void apply(const std::vector<std::string>& ids);
    // The running framework's controller, by the framework's own connection:
    // a call by the well-known name would start the framework again, through
    // D-Bus activation, while it is stopping.
    danphe::base::dbus::Proxy controller() const;

    InputMethod m_inputMethod;
    Keyboard m_keyboard;
    // By the well-known name, for its signals only.
    danphe::base::dbus::Proxy m_controller;
    danphe::base::dbus::NameWatch m_watch;
    danphe::base::dbus::Match m_groupsChanged;
    danphe::base::dbus::PendingCall m_write;
    danphe::base::Timer m_retry;
    int m_tries = 0;
    std::vector<danphe::base::Subscription> m_subscriptions;
    // The framework's connection while it runs.
    std::string m_owner;
    std::string m_group = "Default";
    // Sources to give the framework once it is up.
    std::optional<std::vector<std::string>> m_pending;
    std::vector<InputSource> m_sources;
};

} // namespace settings
