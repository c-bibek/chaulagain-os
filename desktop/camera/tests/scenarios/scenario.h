// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include "../common/pictures.h"
#include "../common/scratchfolder.h"
#include "camerawindow.h"
#include "stillsource.h"

#include "ui/test_driver.h"

#include <gtest/gtest.h>

#include <chrono>
#include <functional>
#include <memory>
#include <string>
#include <utility>
#include <vector>

// The system's switches, as a test sets them.
class FakeSwitches : public camera::PrivacySwitches
{
public:
    bool cameraEnabled() const override { return camera; }
    bool microphoneEnabled() const override { return microphone; }
    void turnOnCamera(std::function<void(bool on)> done) override
    {
        ++turnOnRequests;
        // The system asks for the password, then remembers it for a few minutes.
        if (!passwordRemembered)
            ++passwordPrompts;
        passwordRemembered = allowTurningOn;
        if (allowTurningOn && !camera) {
            camera = true;
            if (onTurnedOn)
                onTurnedOn();
            changed.emit();
        }
        if (done)
            done(allowTurningOn);
    }
    void setMicrophoneEnabled(bool on, std::function<void(bool done)> done) override
    {
        ++microphoneRequests;
        if (on && !passwordRemembered)
            ++passwordPrompts;
        if (on)
            passwordRemembered = allowTurningOn;
        const bool allowed = !on || allowTurningOn;
        if (allowed && microphone != on) {
            microphone = on;
            changed.emit();
        }
        if (done)
            done(allowed);
    }

    bool camera = true;
    bool microphone = true;
    bool allowTurningOn = true;
    int turnOnRequests = 0;
    int microphoneRequests = 0;
    int passwordPrompts = 0;
    bool passwordRemembered = false;
    std::function<void()> onTurnedOn;
};

// A camera of a test: a still picture, which fails as asked on its first opening.
struct FakeCamera
{
    std::string name = "Desk Camera";
    camera::CameraError startError = camera::CameraError::None;
    int failAfterFrames = -1;
    camera::CameraError failure = camera::CameraError::Disconnected;
    int opened = 0;
};

// A shown headless window with stand-ins for the computer, worked through the driver.
class Scenario
{
public:
    explicit Scenario(std::vector<FakeCamera> cameras = {FakeCamera{}},
                      const std::function<void(CameraServices&)>& adjust = {})
        : cameras(std::move(cameras))
        , switches(std::make_shared<FakeSwitches>())
    {
        open(adjust);
    }

    CameraServices services()
    {
        CameraServices services;
        services.findCameras = [this] {
            std::vector<camera::CameraInfo> list;
            for (size_t i = 0; i < cameras.size(); ++i)
                list.push_back({"/dev/video" + std::to_string(i * 2), cameras[i].name, "usb-1." + std::to_string(i), {}});
            return list;
        };
        services.openCamera = [this](const camera::CameraInfo& info) -> std::unique_ptr<camera::FrameSource> {
            auto source = std::make_unique<camera::StillSource>(testCard(160, 120));
            const size_t index = size_t(std::stoul(info.path.substr(10))) / 2;
            if (index < cameras.size()) {
                FakeCamera& fake = cameras[index];
                if (fake.startError != camera::CameraError::None)
                    source->setStartError(fake.startError);
                if (fake.opened == 0 && fake.failAfterFrames >= 0)
                    source->failAfter(fake.failAfterFrames, fake.failure);
                ++fake.opened;
            }
            return source;
        };
        services.privacy = switches;
        services.sound = false;
        services.photoFolder = folder.file("Pictures/Camera");
        services.videoFolder = folder.file("Videos/Camera");
        services.settingsPath = folder.file("camera.conf");
        services.openFile = [this](const std::string& path, const std::string& type, const std::string&) {
            opened.emplace_back(path, type);
        };
        services.showInFiles = [this](const std::string& path) { shownInFiles.push_back(path); };
        return services;
    }

    // A new window, as when the app starts again.
    void open(const std::function<void(CameraServices&)>& adjust = {})
    {
        driver.reset();
        window.reset();
        CameraServices made = services();
        if (adjust)
            adjust(made);
        window = std::make_unique<CameraWindow>(std::move(made));
        window->window().resize({880, 620});
        window->window().show();
        driver = std::make_unique<danphe::ui::TestDriver>(
                window->window(), [](const std::string& message) { ADD_FAILURE() << message; });
        driver->layout();
    }

    bool waitFor(const std::function<bool()>& condition, std::chrono::milliseconds timeout = std::chrono::seconds(5))
    {
        const bool met = danphe::ui::TestDriver::waitFor(condition, timeout);
        driver->layout();
        return met;
    }

    bool waitForLive() { return waitFor([this] { return window->state() == CameraWindow::State::Live; }); }

    // Lets the loop run for a while.
    void pause(std::chrono::milliseconds time)
    {
        const auto until = std::chrono::steady_clock::now() + time;
        danphe::ui::TestDriver::waitFor([until] { return std::chrono::steady_clock::now() >= until; }, time * 2);
        driver->layout();
    }

    std::vector<FakeCamera> cameras;
    std::shared_ptr<FakeSwitches> switches;
    ScratchFolder folder;
    std::vector<std::pair<std::string, std::string>> opened;
    std::vector<std::string> shownInFiles;
    std::unique_ptr<CameraWindow> window;
    std::unique_ptr<danphe::ui::TestDriver> driver;
};
