// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include "capturesession.h"
#include "services.h"
#include "streamformat.h"

#include "base/settings.h"
#include "base/signal.h"
#include "base/timer.h"
#include "base/weak_ptr.h"
#include "ui/about_dialog.h"
#include "ui/image.h"
#include "ui/menu.h"
#include "ui/window.h"

#include <chrono>
#include <cstdint>
#include <memory>
#include <optional>
#include <set>
#include <string>
#include <vector>

namespace camera {
class AudioCapture;
class Recorder;
}
class Viewfinder;

// Camera's window: the picture, the shutter, and what it does.
class CameraWindow
{
public:
    enum class Mode {
        Photo,
        Video,
    };
    enum class State {
        // A camera is opening.
        Starting,
        Live,
        NoCamera,
        // The system's camera switch is off.
        CameraOff,
        Busy,
        NotAllowed,
        Unsupported,
        Failed,
    };

    static constexpr double kHeaderHeight = 44;
    static constexpr double kBarHeight = 96;

    explicit CameraWindow(CameraServices services);
    ~CameraWindow();

    CameraWindow(const CameraWindow&) = delete;
    CameraWindow& operator=(const CameraWindow&) = delete;

    danphe::ui::Window& window() { return m_window; }

    State state() const { return m_state; }
    Mode mode() const { return m_mode; }
    bool isRecording() const { return m_recorder != nullptr; }
    bool isCountingDown() const { return m_countdownLeft > 0; }
    int timerSeconds() const { return m_timerSeconds; }
    bool isMirrored() const { return m_mirrored; }
    // The last photo or video taken in this window.
    const std::string& lastCapture() const { return m_lastCapture; }
    const std::vector<camera::CameraInfo>& cameras() const { return m_cameras; }
    std::optional<size_t> currentCamera() const { return m_currentIndex; }
    // Recordings still being completed.
    size_t finishingRecordings() const { return m_finishing.size(); }
    Viewfinder* viewfinder() const;

    void setMode(Mode mode);
    void setTimerSeconds(int seconds);
    void setMirrored(bool mirrored);
    void chooseCamera(size_t index);
    // A photo, or a recording started or stopped; with the timer set, after it.
    void pressShutter();
    void cancelCountdown();
    // Looks at the cameras again, as when a device comes or goes.
    void refreshCameras();
    void openLastCapture();
    void showLastCaptureInFiles();
    // Completes a recording, then quits.
    void close();

private:
    class Root;

    void startCamera(size_t index);
    void stopCamera();
    size_t preferredCamera() const;
    void sessionStarted(const camera::StreamFormat& format);
    void frameArrived();
    void sessionFailed(camera::CameraError error, const std::string& detail);
    void photoArrived(camera::PhotoResult photo);
    void privacyChanged();
    // The system's microphone switch is off, while videos would have sound.
    bool microphoneOff() const;
    // Turns the camera on, and the microphone with it at the same password.
    void turnOnCamera();
    void toggleMicrophone();

    void act();
    void takePhoto();
    void startRecording();
    void stopRecording();
    void recordingFinished(camera::Recorder* recorder, const std::string& path, const danphe::ui::Image& thumbnail,
                           bool saved, const std::string& error);
    void startCountdown();
    void countdownTick();
    void updateRecordingClock();

    void setState(State state);
    void updatePage();
    void updateControls();
    void notice(const std::string& text);
    bool keyPress(const danphe::ui::KeyEvent& event);
    void watchDevices();
    void save(const std::string& key, const std::string& value);
    void saveBool(const std::string& key, bool value);
    void saveInt(const std::string& key, int value);

    void buildMainMenu();
    void openTimerMenu();
    void openCameraMenu();
    void fillTimerMenu(danphe::ui::Menu& menu);
    void fillCameraMenu(danphe::ui::Menu& menu);
    void openAbout();
    void retranslate();
    std::string timerText(int seconds) const;

    CameraServices m_services;
    std::unique_ptr<danphe::base::Settings> m_settings;
    danphe::ui::Window m_window;
    Root* m_root = nullptr;
    std::unique_ptr<danphe::ui::Menu> m_mainMenu;
    danphe::ui::Menu m_timerMenu;
    danphe::ui::Menu m_cameraMenu;
    std::unique_ptr<danphe::ui::AboutDialog> m_about;

    State m_state = State::Starting;
    Mode m_mode = Mode::Photo;
    int m_timerSeconds = 0;
    bool m_mirrored = true;
    std::string m_preferredCamera;

    std::vector<camera::CameraInfo> m_cameras;
    std::optional<size_t> m_currentIndex;
    std::unique_ptr<camera::CaptureSession> m_session;
    uint64_t m_sessionGeneration = 0;
    std::optional<camera::StreamFormat> m_format;
    bool m_startingHint = false;

    int m_countdownLeft = 0;
    std::set<std::string> m_pendingPaths;
    std::string m_lastCapture;
    bool m_lastIsVideo = false;

    std::unique_ptr<camera::Recorder> m_recorder;
    std::unique_ptr<camera::AudioCapture> m_audio;
    std::vector<std::unique_ptr<camera::Recorder>> m_finishing;
    std::string m_recordingPath;
    danphe::ui::Image m_videoThumbnail;
    std::chrono::steady_clock::time_point m_recordingStart;

    danphe::base::Timer m_countdownTimer;
    danphe::base::Timer m_recordingClock;
    danphe::base::Timer m_refreshDelay;
    danphe::base::Timer m_retry;
    danphe::base::Timer m_startingDelay;
    int m_inotify = -1;
    int m_inotifyWatch = 0;

    danphe::base::Subscription m_privacyChanged;
    danphe::base::Subscription m_languageChanged;
    danphe::base::WeakPtrFactory<CameraWindow> m_weakFactory{this};
};
