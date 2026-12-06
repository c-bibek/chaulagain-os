// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "pages/keyboard/inputsources.h"

#include <algorithm>
#include <chrono>
#include <cstdio>
#include <filesystem>
#include <set>
#include <string_view>
#include <tuple>

#include "base/file.h"

namespace fs = std::filesystem;
using namespace danphe::base;

namespace settings {

// The input method framework the compositor runs, its controller on the
// session bus and its catalog of input methods.
static constexpr char kFrameworkService[] = "org.fcitx.Fcitx5";
static constexpr char kControllerPath[] = "/controller";
static constexpr char kControllerInterface[] = "org.fcitx.Fcitx.Controller1";
static constexpr char kPreferredProvider[] = "org.fcitx.Fcitx5.desktop";
static constexpr char kInputMethodDirectory[] = "/usr/share/fcitx5/inputmethod";
static constexpr std::string_view kKeyboardPrefix = "keyboard-";
static constexpr char kKeyboardIcon[] = "input-keyboard";
// Tries at giving a framework that is still starting its sources.
static constexpr int kApplyTries = 10;

using GroupItems = std::vector<std::tuple<std::string, std::string>>;

std::string layoutOfSource(const std::string& id)
{
    if (!id.starts_with(kKeyboardPrefix) || id.size() == kKeyboardPrefix.size())
        return {};
    return id.substr(kKeyboardPrefix.size());
}

std::string sourceForLayout(const std::string& layout)
{
    return std::string(kKeyboardPrefix) + layout;
}

std::vector<std::string> orderedSources(const std::vector<std::string>& ids, const std::string& layout)
{
    std::vector<std::string> result;
    for (const std::string& id : ids) {
        if (!id.empty() && std::find(result.begin(), result.end(), id) == result.end())
            result.push_back(id);
    }
    const auto keyboard = std::find_if(result.begin(), result.end(),
                                       [](const std::string& id) { return !layoutOfSource(id).empty(); });
    if (keyboard == result.end())
        result.insert(result.begin(), sourceForLayout(layout.empty() ? "us" : layout));
    else
        std::rotate(result.begin(), keyboard, keyboard + 1);
    return result;
}

std::optional<InputSource> readInputMethodEntry(const std::string& id, const std::string& contents)
{
    InputSource source{id, {}, kKeyboardIcon};
    bool inEntry = false;
    size_t start = 0;
    while (start <= contents.size()) {
        size_t end = contents.find('\n', start);
        if (end == std::string::npos)
            end = contents.size();
        std::string_view line(contents.data() + start, end - start);
        start = end + 1;
        if (!line.empty() && line.back() == '\r')
            line.remove_suffix(1);
        if (line.starts_with('[')) {
            inEntry = line == "[InputMethod]";
            continue;
        }
        const size_t equals = line.find('=');
        if (!inEntry || line.starts_with('#') || equals == std::string_view::npos)
            continue;
        const std::string_view key = line.substr(0, equals);
        const std::string_view value = line.substr(equals + 1);
        if (key == "Name")
            source.name = value;
        else if (key == "Icon" && !value.empty())
            source.icon = value;
    }
    if (source.name.empty())
        return std::nullopt;
    return source;
}

InputSources& InputSources::shared()
{
    // Never destroyed: it would go after the event loop and the bus it uses.
    static InputSources* sources = new InputSources();
    return *sources;
}

InputSources::InputSources()
    : m_controller(dbus::Connection::session(), kFrameworkService, kControllerPath, kControllerInterface)
{
    m_retry.setSingleShot(true);
    m_retry.setInterval(std::chrono::milliseconds(300));
    m_retry.onTimeout = [this] {
        if (m_pending && !m_owner.empty() && usesFramework())
            apply(*m_pending);
    };

    m_subscriptions.push_back(m_inputMethod.changed().connect([this] { refresh(); }));
    m_subscriptions.push_back(m_keyboard.changed().connect([this] { refresh(); }));
    if (dbus::Connection* bus = m_controller.connection()) {
        m_groupsChanged = m_controller.onSignal("InputMethodGroupsChanged", [this](const dbus::Message&) { refresh(); });
        m_watch = bus->watchName(kFrameworkService, [this](const std::string& owner) {
            m_owner = owner;
            if (!m_owner.empty() && m_pending && usesFramework()) {
                m_tries = 0;
                apply(*m_pending);
                return;
            }
            refresh();
        });
    }
    refresh();
}

InputSources::~InputSources() = default;

dbus::Proxy InputSources::controller() const
{
    dbus::Proxy proxy(m_controller.connection(), m_owner, kControllerPath, kControllerInterface);
    // A framework that does not answer must not hold the page up for long.
    proxy.setTimeout(std::chrono::seconds(2));
    return proxy;
}

bool InputSources::isStalled() const
{
    return usesFramework() && !m_inputMethod.isRunning();
}

std::string InputSources::provider() const
{
    const std::vector<InputMethod::Method>& methods = m_inputMethod.methods();
    for (const InputMethod::Method& method : methods) {
        if (method.id == kPreferredProvider)
            return method.id;
    }
    // Another launcher of the same framework, whose controller is the same.
    for (const InputMethod::Method& method : methods) {
        if (method.id.find("fcitx") != std::string::npos)
            return method.id;
    }
    return {};
}

InputSource InputSources::describe(const std::string& id) const
{
    if (const std::string layout = layoutOfSource(id); !layout.empty()) {
        for (const KeyboardLayout& keyboard : keyboardLayouts()) {
            if (keyboard.id == layout)
                return {id, keyboard.name, kKeyboardIcon};
        }
        return {id, layout, kKeyboardIcon};
    }
    if (const std::optional<std::string> contents = file::read(std::string(kInputMethodDirectory) + "/" + id + ".conf")) {
        if (std::optional<InputSource> source = readInputMethodEntry(id, *contents))
            return *source;
    }
    return {id, id, kKeyboardIcon};
}

bool InputSources::canRemove(const std::string& id) const
{
    if (m_sources.size() < 2)
        return false;
    if (layoutOfSource(id).empty())
        return true;
    const auto keyboards = std::count_if(m_sources.begin(), m_sources.end(),
                                         [](const InputSource& source) { return !layoutOfSource(source.id).empty(); });
    return keyboards > 1;
}

std::vector<InputSource> InputSources::catalog() const
{
    std::set<std::string> added;
    for (const InputSource& source : m_sources)
        added.insert(source.id);

    std::vector<InputSource> result;
    if (canHaveSeveral()) {
        std::error_code error;
        for (const fs::directory_entry& entry : fs::directory_iterator(kInputMethodDirectory, error)) {
            const std::string id = entry.path().stem().string();
            if (entry.path().extension() != ".conf" || added.contains(id) || id.starts_with(kKeyboardPrefix))
                continue;
            if (const std::optional<std::string> contents = file::read(entry.path().string())) {
                if (std::optional<InputSource> source = readInputMethodEntry(id, *contents))
                    result.push_back(std::move(*source));
            }
        }
        std::sort(result.begin(), result.end(),
                  [](const InputSource& a, const InputSource& b) { return a.name < b.name; });
    }
    for (const KeyboardLayout& keyboard : keyboardLayouts()) {
        const std::string id = sourceForLayout(keyboard.id);
        if (!added.contains(id))
            result.push_back({id, keyboard.name, kKeyboardIcon});
    }
    return result;
}

void InputSources::add(const std::string& id)
{
    if (!canHaveSeveral()) {
        if (!layoutOfSource(id).empty())
            setSources({id});
        return;
    }
    std::vector<std::string> ids;
    for (const InputSource& source : m_sources)
        ids.push_back(source.id);
    ids.push_back(id);
    setSources(ids);
}

void InputSources::remove(const std::string& id)
{
    if (!canRemove(id))
        return;
    std::vector<std::string> ids;
    for (const InputSource& source : m_sources) {
        if (source.id != id)
            ids.push_back(source.id);
    }
    setSources(ids);
}

void InputSources::setSources(const std::vector<std::string>& wanted)
{
    const std::vector<std::string> ids = orderedSources(wanted, m_keyboard.layout());
    // The first keyboard layout is the compositor's too, so typing before the
    // framework is up, and after it stops, uses it.
    if (const std::string layout = layoutOfSource(ids.front()); layout != m_keyboard.layout())
        m_keyboard.selectLayout(layout);

    if (ids.size() == 1 || !canHaveSeveral()) {
        m_pending.reset();
        m_retry.stop();
        show({ids.front()});
        if (usesFramework())
            m_inputMethod.select({});
        return;
    }

    show(ids);
    if (usesFramework() && !m_owner.empty()) {
        m_tries = 0;
        apply(ids);
        return;
    }
    m_pending = ids;
    if (!usesFramework())
        m_inputMethod.select(provider());
}

void InputSources::apply(const std::vector<std::string>& ids)
{
    m_pending = ids;
    GroupItems items;
    for (const std::string& id : ids)
        items.emplace_back(id, std::string());
    const dbus::Proxy proxy = controller();
    if (const std::optional<std::string> group = proxy.call("CurrentInputMethodGroup").value<std::string>();
        group && !group->empty())
        m_group = *group;
    m_write = proxy.callAsync(
            "SetInputMethodGroupInfo",
            [this, ids](const dbus::Reply& reply) {
                if (reply.isError()) {
                    // A framework that has just taken its name may not have
                    // its controller yet.
                    if (++m_tries < kApplyTries) {
                        m_retry.start();
                    } else {
                        fprintf(stderr, "Cannot set the input sources: %s\n", reply.error().message.c_str());
                        m_pending.reset();
                        refresh();
                    }
                    return;
                }
                if (m_pending == ids)
                    m_pending.reset();
                refresh();
            },
            m_group, layoutOfSource(ids.front()), items);
}

void InputSources::refresh()
{
    if (m_pending) {
        show(*m_pending);
        return;
    }
    if (usesFramework() && !m_owner.empty()) {
        const dbus::Proxy proxy = controller();
        if (const std::optional<std::string> group = proxy.call("CurrentInputMethodGroup").value<std::string>();
            group && !group->empty())
            m_group = *group;
        std::string layout;
        GroupItems items;
        if (proxy.call("InputMethodGroupInfo", m_group).read(layout, items) && !items.empty()) {
            std::vector<std::string> ids;
            for (const auto& [name, itemLayout] : items)
                ids.push_back(name);
            show(ids);
            return;
        }
    }
    const std::string layout = m_keyboard.layout();
    show(layout.empty() ? std::vector<std::string>() : std::vector<std::string>{sourceForLayout(layout)});
}

void InputSources::show(const std::vector<std::string>& ids)
{
    std::vector<InputSource> sources;
    for (const std::string& id : ids)
        sources.push_back(describe(id));
    m_sources = std::move(sources);
    // Whether the framework runs may have changed with them.
    changed.emit();
}

} // namespace settings
