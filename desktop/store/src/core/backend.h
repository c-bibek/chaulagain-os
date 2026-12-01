// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include <chrono>
#include <functional>
#include <memory>
#include <optional>
#include <string>
#include <utility>
#include <vector>

#include "app.h"

namespace store {

// One change to the system the store asked for, as it goes: an app
// installed, updated or removed, or the package lists fetched. Made idle;
// start() sets it going once the callbacks are in place.
class Task
{
public:
    enum class Phase {
        // Looking the package up, or waiting for the password or a turn.
        Waiting,
        Downloading,
        Installing,
        Removing,
    };

    enum class Outcome {
        Done,
        // By cancel(), or the user turned the authorization down.
        Cancelled,
        Failed,
    };

    enum class Problem {
        None,
        // No package source of this system has the package, or no newer
        // version of it.
        Unavailable,
        // Removing the app would take other packages with it.
        NeededByOthers,
        // The network or the update server could not be reached.
        Offline,
        Other,
    };

    struct Result
    {
        Outcome outcome = Outcome::Done;
        Problem problem = Problem::None;
        // The package system's own text, which may be empty.
        std::string message;
        // For NeededByOthers: what needs the app, as people know it.
        std::vector<std::string> dependents;
    };

    virtual ~Task() = default;

    virtual void start() = 0;
    // Whether cancel() can still stop the task.
    virtual bool canCancel() const = 0;
    // Asks the task to stop; it finishes as cancelled unless it was done
    // already.
    virtual void cancel() = 0;

    Phase phase() const { return m_phase; }
    // From 0 to 100, never going back; -1 while unknown.
    int progress() const { return m_progress; }

    // The phase, the progress or whether it can be cancelled changed.
    std::function<void()> onChanged;
    // The last call.
    std::function<void(const Result&)> onFinished;

protected:
    // Tells the owner, as whether the task can be cancelled may have changed
    // with them.
    void setProgress(Phase phase, int progress)
    {
        m_phase = phase;
        m_progress = progress;
        changed();
    }

    void changed()
    {
        if (onChanged)
            onChanged();
    }

    void finish(Result result)
    {
        if (m_finished)
            return;
        m_finished = true;
        // Held here, so the owner may let the task go while it runs.
        const std::function<void(const Result&)> done = std::move(onFinished);
        if (done)
            done(result);
    }

private:
    Phase m_phase = Phase::Waiting;
    int m_progress = -1;
    bool m_finished = false;
};

// What the store does to the system: package changes through PackageKit,
// and starting apps the way the dock does. Tests give it a fake.
class Backend
{
public:
    virtual ~Backend() = default;

    // Installs the app's package by its name, with what it depends on.
    virtual std::unique_ptr<Task> install(const App& app) = 0;
    // Installs the newest version the package sources have, past the one
    // installed.
    virtual std::unique_ptr<Task> update(const App& app, const std::string& installedVersion) = 0;
    // Removes the package alone; fails with NeededByOthers instead of taking
    // what depends on it along.
    virtual std::unique_ptr<Task> remove(const App& app) = 0;
    // Fetches the package lists, and with them the catalogs. An interactive
    // refresh may ask for authorization; another fails instead.
    virtual std::unique_ptr<Task> refresh(bool interactive) = 0;

    // How long ago the package lists were last fetched, when the package
    // system knows.
    virtual void timeSinceRefresh(std::function<void(std::optional<std::chrono::seconds>)> done) = 0;
    // The catalog files the package lists came with, and where they came
    // from, as APT lists them.
    virtual void findCatalogs(std::function<void(std::vector<CatalogSource> catalogs)> done) = 0;

    // Starts the app of the desktop entry (such as "danphe-calculator.desktop")
    // with the activation token; done(false) when nothing started.
    virtual void launch(const std::string& desktopId, const std::string& activationToken,
                        std::function<void(bool started)> done) = 0;
    // Opens an http or https address in the user's browser.
    virtual void openWebsite(const std::string& address, const std::string& activationToken) = 0;
};

} // namespace store
