// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "camerawindow.h"

#include "audiocapture.h"
#include "controls.h"
#include "mediafiles.h"
#include "recorder.h"
#include "viewfinder.h"

#include "base/event_loop.h"
#include "base/i18n.h"
#include "ui/application.h"
#include "ui/cell_layout.h"
#include "ui/keys.h"
#include "ui/segmented_control.h"
#include "ui/window_header.h"

#include <algorithm>
#include <cerrno>
#include <climits>
#include <cmath>
#include <filesystem>
#include <sys/epoll.h>
#include <sys/inotify.h>
#include <unistd.h>

using namespace danphe;
using namespace danphe::ui;
using namespace std::chrono_literals;
using camera::CameraError;
using danphe::i18n::format;
using danphe::i18n::tr;
using danphe::i18n::trn;

// Thumbnails are made to fit a box this many pixels wide, enough for the button at twice the scale.
static constexpr int kThumbnailBox = 160;
static constexpr int kTimerChoices[] = {0, 3, 10};

// The photo and video switch, centred on the window.
class ModeHeader : public View
{
public:
    ModeHeader()
        : modes(addChild<SegmentedControl>())
    {
        modes->setName("mode");
        modes->setContentHeight(26);
    }

    SegmentedControl* modes;

protected:
    void layout() override
    {
        const double headerWidth = parent() ? parent()->geometry().width : geometry().width;
        const SizeF hint = modes->sizeHint();
        const double width = std::max(168.0, std::ceil(hint.width));
        const double height = std::ceil(hint.height);
        const double centred = std::round((headerWidth - width) / 2) - geometry().x;
        const double x = std::clamp(centred, 8.0, std::max(8.0, geometry().width - width - 8));
        modes->setGeometry({x, rounding::centeredStart(geometry().height, height), width, height});
    }
};

class CameraWindow::Root : public View
{
public:
    explicit Root(CameraWindow& owner)
        : header(addChild<WindowHeader>(kHeaderHeight))
        , viewfinder(addChild<Viewfinder>())
        , thumbnail(addChild<ThumbnailButton>())
        , shutter(addChild<ShutterButton>())
        , timer(addChild<GlyphButton>("timer"))
        , switcher(addChild<GlyphButton>("switch-camera"))
        , microphone(addChild<GlyphButton>("microphone-off"))
        , m_owner(owner)
    {
        header->setButtonsCentered(true);
        modeHeader = header->setContent<ModeHeader>();
        shutter->setName("shutter");
        timer->setName("timerButton");
        switcher->setName("switchCameraButton");
        microphone->setName("microphoneButton");
    }

    bool acceptsFocus() const override { return true; }

    WindowHeader* header;
    ModeHeader* modeHeader = nullptr;
    Viewfinder* viewfinder;
    ThumbnailButton* thumbnail;
    ShutterButton* shutter;
    GlyphButton* timer;
    GlyphButton* switcher;
    GlyphButton* microphone;

protected:
    bool keyPress(const KeyEvent& event) override { return m_owner.keyPress(event); }

    void layout() override
    {
        const double width = geometry().width;
        const double height = geometry().height;
        header->setGeometry({0, 0, width, kHeaderHeight});
        viewfinder->setGeometry({12, kHeaderHeight, std::max(0.0, width - 24),
                                 std::max(0.0, height - kHeaderHeight - kBarHeight)});
        const double bar = height - kBarHeight;
        shutter->setGeometry({rounding::centeredStart(width, 68), bar + rounding::centeredStart(kBarHeight, 68), 68, 68});
        thumbnail->setGeometry({28, bar + rounding::centeredStart(kBarHeight, 52), 52, 52});
        double right = width - 24;
        const SizeF timerSize = timer->sizeHint();
        right -= timerSize.width;
        timer->setGeometry({right, bar + rounding::centeredStart(kBarHeight, 36), timerSize.width, 36});
        // From the timer leftwards: the microphone in video mode, then the camera switch.
        for (GlyphButton* button : {microphone, switcher}) {
            if (!button->isVisible())
                continue;
            right -= 8 + 36;
            button->setGeometry({right, bar + rounding::centeredStart(kBarHeight, 36), 36, 36});
        }
    }

private:
    CameraWindow& m_owner;
};

static bool isTimerChoice(int seconds)
{
    return std::find(std::begin(kTimerChoices), std::end(kTimerChoices), seconds) != std::end(kTimerChoices);
}

// How a camera is remembered: where it is plugged in, which outlasts its device number.
static std::string cameraKey(const camera::CameraInfo& info)
{
    return info.busInfo.empty() ? info.path : info.busInfo;
}

CameraWindow::CameraWindow(CameraServices services)
    : m_services(std::move(services))
{
    look::registerGlyphs();
    if (!m_services.settingsPath.empty())
        m_settings = std::make_unique<base::Settings>(m_services.settingsPath);
    if (m_settings) {
        m_mirrored = m_settings->boolValue("View/Mirror", true);
        const int seconds = int(m_settings->intValue("View/Timer", 0));
        m_timerSeconds = isTimerChoice(seconds) ? seconds : 0;
        m_mode = m_settings->stringValue("View/Mode") == "video" ? Mode::Video : Mode::Photo;
        m_preferredCamera = m_settings->stringValue("Camera/Last");
    }

    m_window.resize({880, 620});
    m_window.setMinimumSize({560, 440});
    m_window.setRestoresSize("Main");
    m_window.setHeaderDarkMode(true);
    m_window.setBackgroundColor(look::kWindow);
    auto root = std::make_unique<Root>(*this);
    m_root = root.get();
    m_window.setContentView(std::move(root));
    m_root->setFocus();

    m_root->shutter->onClicked = [this] { pressShutter(); };
    m_root->thumbnail->onClicked = [this] { openLastCapture(); };
    m_root->timer->onClicked = [this] { openTimerMenu(); };
    m_root->switcher->onClicked = [this] { openCameraMenu(); };
    m_root->microphone->onClicked = [this] { toggleMicrophone(); };
    m_root->modeHeader->modes->onCurrentChanged = [this](int index) {
        setMode(index == 1 ? Mode::Video : Mode::Photo);
        m_root->setFocus();
    };
    m_root->viewfinder->page()->onAction = nullptr;
    m_window.onCloseRequested = [this] { close(); };

    m_countdownTimer.onTimeout = [this] { countdownTick(); };
    m_recordingClock.onTimeout = [this] { updateRecordingClock(); };
    m_refreshDelay.setSingleShot(true);
    m_refreshDelay.onTimeout = [this] { refreshCameras(); };
    m_retry.setSingleShot(true);
    m_retry.onTimeout = [this] {
        if (m_state == State::Busy)
            refreshCameras();
    };
    m_startingDelay.setSingleShot(true);
    m_startingDelay.onTimeout = [this] {
        m_startingHint = true;
        updatePage();
    };

    m_window.addShortcut(ControlModifier, key::letter('q'), [this] { close(); });
    m_window.addShortcut(ControlModifier, key::letter('w'), [this] { close(); });
    m_window.addShortcut(ControlModifier, key::letter('1'), [this] { setMode(Mode::Photo); });
    m_window.addShortcut(ControlModifier, key::letter('2'), [this] { setMode(Mode::Video); });

    if (m_services.privacy)
        m_privacyChanged = m_services.privacy->changed.connect([this] { privacyChanged(); });
    if (Application* application = Application::instance())
        m_languageChanged = application->languageChanged.connect([this] { retranslate(); });
    watchDevices();
    retranslate();
    refreshCameras();
}

CameraWindow::~CameraWindow()
{
    // Nothing the threads post from here on reaches the window.
    m_weakFactory.invalidateWeakPtrs();
    stopCamera();
    for (const std::unique_ptr<camera::Recorder>& recorder : m_finishing)
        recorder->wait();
    m_finishing.clear();
    if (m_inotifyWatch)
        Application::instance()->loop().unwatch(m_inotifyWatch);
    if (m_inotify >= 0)
        ::close(m_inotify);
}

Viewfinder* CameraWindow::viewfinder() const
{
    return m_root->viewfinder;
}

void CameraWindow::setMode(Mode mode)
{
    if (isRecording() || isCountingDown() || mode == m_mode) {
        updateControls();
        return;
    }
    m_mode = mode;
    save("View/Mode", mode == Mode::Video ? "video" : "photo");
    updateControls();
}

void CameraWindow::setTimerSeconds(int seconds)
{
    if (!isTimerChoice(seconds) || isRecording())
        return;
    m_timerSeconds = seconds;
    saveInt("View/Timer", seconds);
    updateControls();
}

void CameraWindow::setMirrored(bool mirrored)
{
    m_mirrored = mirrored;
    if (m_session)
        m_session->setMirrored(mirrored);
    saveBool("View/Mirror", mirrored);
}

void CameraWindow::chooseCamera(size_t index)
{
    if (index >= m_cameras.size() || isRecording() || isCountingDown())
        return;
    m_preferredCamera = cameraKey(m_cameras[index]);
    save("Camera/Last", m_preferredCamera);
    if (m_session && m_currentIndex == index)
        return;
    startCamera(index);
}

size_t CameraWindow::preferredCamera() const
{
    for (size_t i = 0; i < m_cameras.size(); ++i) {
        if (cameraKey(m_cameras[i]) == m_preferredCamera)
            return i;
    }
    return 0;
}

void CameraWindow::refreshCameras()
{
    std::optional<std::string> current;
    if (m_currentIndex && *m_currentIndex < m_cameras.size())
        current = m_cameras[*m_currentIndex].path;
    m_cameras = m_services.findCameras ? m_services.findCameras() : std::vector<camera::CameraInfo>{};
    // The one streaming keeps going; it ends by itself if it went away.
    m_currentIndex.reset();
    for (size_t i = 0; current && i < m_cameras.size(); ++i) {
        if (m_cameras[i].path == *current)
            m_currentIndex = i;
    }
    if (m_session && m_currentIndex) {
        updateControls();
        return;
    }
    if (m_cameras.empty()) {
        stopCamera();
        const bool off = m_services.privacy && !m_services.privacy->cameraEnabled();
        setState(off ? State::CameraOff : State::NoCamera);
        return;
    }
    startCamera(preferredCamera());
}

void CameraWindow::startCamera(size_t index)
{
    stopCamera();
    if (index >= m_cameras.size() || !m_services.openCamera)
        return;
    m_currentIndex = index;
    std::unique_ptr<camera::FrameSource> source = m_services.openCamera(m_cameras[index]);
    if (!source) {
        setState(State::Failed);
        return;
    }
    const base::LoopHandle loop = Application::instance()->loop().handle();
    const base::WeakPtr<CameraWindow> weak = m_weakFactory.getWeakPtr();
    const uint64_t generation = ++m_sessionGeneration;
    // Each runs on the capture thread, and hands over to this one.
    const auto current = [weak, generation] { return weak && weak->m_sessionGeneration == generation; };
    camera::CaptureSession::Events events;
    events.started = [loop, weak, current](const camera::StreamFormat& format) {
        loop.post([weak, current, format] {
            if (current())
                weak->sessionStarted(format);
        });
    };
    events.frameReady = [loop, weak, current] {
        loop.post([weak, current] {
            if (current())
                weak->frameArrived();
        });
    };
    events.failed = [loop, weak, current](CameraError error, const std::string& detail) {
        loop.post([weak, current, error, detail] {
            if (current())
                weak->sessionFailed(error, detail);
        });
    };
    events.photoTaken = [loop, weak](camera::PhotoResult photo) {
        // A photo asked for is reported even after the camera changed.
        loop.post([weak, photo = std::move(photo)]() mutable {
            if (weak)
                weak->photoArrived(std::move(photo));
        });
    };
    m_session = std::make_unique<camera::CaptureSession>(std::move(source), std::move(events));
    m_session->setMirrored(m_mirrored);
    m_startingHint = false;
    m_startingDelay.start(800ms);
    setState(State::Starting);
    m_session->start();
}

void CameraWindow::stopCamera()
{
    if (isRecording())
        stopRecording();
    cancelCountdown();
    m_startingDelay.stop();
    if (m_session) {
        m_session->stop();
        m_session.reset();
    }
    ++m_sessionGeneration;
    m_format.reset();
    m_root->viewfinder->clearPicture();
}

void CameraWindow::sessionStarted(const camera::StreamFormat& format)
{
    m_format = format;
    m_retry.stop();
    updateControls();
}

void CameraWindow::frameArrived()
{
    if (!m_session || !m_session->takePreview(m_root->viewfinder->picture()))
        return;
    m_root->viewfinder->pictureChanged();
    if (m_state != State::Live) {
        m_startingDelay.stop();
        setState(State::Live);
    }
}

void CameraWindow::sessionFailed(CameraError error, const std::string& detail)
{
    (void)detail;
    const bool recording = isRecording();
    stopCamera();
    if (recording && error == CameraError::Disconnected)
        notice(tr("The camera went away, so the recording stopped. What was recorded is saved."));
    switch (error) {
    case CameraError::Busy:
        setState(State::Busy);
        m_retry.start(3s);
        break;
    case CameraError::PermissionDenied:
        setState(State::NotAllowed);
        break;
    case CameraError::Unsupported:
        setState(State::Unsupported);
        break;
    case CameraError::Disconnected: {
        const bool off = m_services.privacy && !m_services.privacy->cameraEnabled();
        setState(off ? State::CameraOff : State::NoCamera);
        // Another camera may be there, or this one back in a moment.
        m_refreshDelay.start(600ms);
        break;
    }
    case CameraError::None:
    case CameraError::Failed:
        setState(State::Failed);
        break;
    }
}

void CameraWindow::photoArrived(camera::PhotoResult photo)
{
    m_pendingPaths.erase(photo.path);
    if (photo.path.empty()) {
        // The first picture of a recording, for its thumbnail.
        m_videoThumbnail = std::move(photo.thumbnail);
        return;
    }
    if (!photo.saved) {
        notice(format(tr("The photo could not be saved: {error}"), {{"error", photo.error}}));
        return;
    }
    m_lastCapture = photo.path;
    m_lastIsVideo = false;
    m_root->thumbnail->setPicture(std::move(photo.thumbnail), false);
    updateControls();
}

void CameraWindow::privacyChanged()
{
    const bool enabled = !m_services.privacy || m_services.privacy->cameraEnabled();
    if (m_state == State::NoCamera && !enabled) {
        setState(State::CameraOff);
    } else if (m_state == State::CameraOff && enabled) {
        setState(State::NoCamera);
        m_refreshDelay.start(600ms);
    }
    // The microphone's switch, and what the page offers to turn on.
    updatePage();
    updateControls();
}

bool CameraWindow::microphoneOff() const
{
    return m_services.sound && m_services.privacy && !m_services.privacy->microphoneEnabled();
}

void CameraWindow::turnOnCamera()
{
    if (!m_services.privacy)
        return;
    // Both at one password: a camera without sound is half of one. The system remembers the
    // password for a few minutes once given, so the microphone asks for nothing more.
    const bool alsoMicrophone = microphoneOff();
    const base::WeakPtr<CameraWindow> weak = m_weakFactory.getWeakPtr();
    m_services.privacy->turnOnCamera([weak, alsoMicrophone](bool on) {
        if (!weak || !on)
            return;
        weak->m_refreshDelay.start(800ms);
        if (alsoMicrophone && weak->microphoneOff())
            weak->m_services.privacy->setMicrophoneEnabled(true, {});
    });
}

void CameraWindow::toggleMicrophone()
{
    if (!m_services.privacy || isRecording())
        return;
    m_services.privacy->setMicrophoneEnabled(!m_services.privacy->microphoneEnabled(), {});
}

void CameraWindow::pressShutter()
{
    if (isCountingDown()) {
        cancelCountdown();
        return;
    }
    if (isRecording()) {
        stopRecording();
        return;
    }
    if (m_state != State::Live || !m_session || !m_format)
        return;
    if (m_timerSeconds > 0) {
        startCountdown();
        return;
    }
    act();
}

void CameraWindow::act()
{
    if (m_state != State::Live || !m_session || !m_format)
        return;
    if (m_mode == Mode::Photo)
        takePhoto();
    else
        startRecording();
}

void CameraWindow::takePhoto()
{
    std::string error;
    if (!camera::makeFolder(m_services.photoFolder, error)) {
        notice(format(tr("Photos cannot be saved in {folder}: {error}"),
                      {{"folder", m_services.photoFolder}, {"error", error}}));
        return;
    }
    const std::string path =
            camera::newFilePath(m_services.photoFolder, tr("Photo"), camera::localTimeNow(), "jpg", m_pendingPaths);
    m_pendingPaths.insert(path);
    m_session->takePhoto(path, kThumbnailBox);
    m_root->viewfinder->flash();
}

void CameraWindow::startRecording()
{
    std::string error;
    if (!camera::makeFolder(m_services.videoFolder, error)) {
        notice(format(tr("Videos cannot be saved in {folder}: {error}"),
                      {{"folder", m_services.videoFolder}, {"error", error}}));
        return;
    }
    const std::string path =
            camera::newFilePath(m_services.videoFolder, tr("Video"), camera::localTimeNow(), "mp4", m_pendingPaths);
    const bool microphone = m_services.sound && (!m_services.privacy || m_services.privacy->microphoneEnabled());
    camera::RecordingSettings settings;
    settings.path = path;
    settings.width = m_format->width;
    settings.height = m_format->height;
    settings.framesPerSecond = m_format->framesPerSecond();
    settings.audio = microphone;
    auto recorder = std::make_unique<camera::Recorder>(settings);
    if (!recorder->open(error)) {
        notice(format(tr("The video could not be started: {error}"), {{"error", error}}));
        return;
    }
    if (recorder->hasAudio()) {
        camera::Recorder* target = recorder.get();
        m_audio = std::make_unique<camera::AudioCapture>(
                [target](const float* samples, size_t count, int64_t timeUs) { target->addAudio(samples, count, timeUs); });
        if (!m_audio->start())
            m_audio.reset();
    }
    m_recorder = std::move(recorder);
    m_recordingPath = path;
    m_pendingPaths.insert(path);
    m_videoThumbnail = Image();
    m_session->setRecorder(m_recorder.get());
    m_session->takePhoto({}, kThumbnailBox);
    m_recordingStart = std::chrono::steady_clock::now();
    m_root->viewfinder->badge()->setSeconds(0);
    m_root->viewfinder->badge()->setVisible(true);
    m_root->viewfinder->requestLayout();
    m_recordingClock.start(250ms);
    if (m_services.sound && !microphone)
        notice(tr("The microphone is turned off, so this video has no sound."));
    updateControls();
}

void CameraWindow::stopRecording()
{
    if (!m_recorder)
        return;
    if (m_session)
        m_session->setRecorder(nullptr);
    // No more sound arrives once the capture has stopped.
    m_audio.reset();
    m_recordingClock.stop();
    m_root->viewfinder->badge()->setVisible(false);
    m_root->viewfinder->requestLayout();

    camera::Recorder* recorder = m_recorder.get();
    m_finishing.push_back(std::move(m_recorder));
    const base::LoopHandle loop = Application::instance()->loop().handle();
    const base::WeakPtr<CameraWindow> weak = m_weakFactory.getWeakPtr();
    const std::string path = m_recordingPath;
    const Image thumbnail = m_videoThumbnail;
    recorder->finish([loop, weak, recorder, path, thumbnail](bool saved, const std::string& error) {
        loop.post([weak, recorder, path, thumbnail, saved, error] {
            if (weak)
                weak->recordingFinished(recorder, path, thumbnail, saved, error);
        });
    });
    updateControls();
}

void CameraWindow::recordingFinished(camera::Recorder* recorder, const std::string& path, const Image& thumbnail,
                                     bool saved, const std::string& error)
{
    std::erase_if(m_finishing, [recorder](const std::unique_ptr<camera::Recorder>& finishing) {
        return finishing.get() == recorder;
    });
    m_pendingPaths.erase(path);
    if (!saved) {
        notice(format(tr("The video could not be saved: {error}"), {{"error", error}}));
        return;
    }
    m_lastCapture = path;
    m_lastIsVideo = true;
    m_root->thumbnail->setPicture(thumbnail, true);
    updateControls();
}

void CameraWindow::updateRecordingClock()
{
    if (!m_recorder)
        return;
    const auto elapsed = std::chrono::steady_clock::now() - m_recordingStart;
    m_root->viewfinder->badge()->setSeconds(int(std::chrono::duration_cast<std::chrono::seconds>(elapsed).count()));
    if (m_recorder->failed())
        stopRecording();
}

void CameraWindow::startCountdown()
{
    m_countdownLeft = m_timerSeconds;
    CountdownView* countdown = m_root->viewfinder->countdown();
    countdown->setSeconds(m_countdownLeft);
    countdown->setVisible(true);
    m_countdownTimer.start(1s);
    updateControls();
}

void CameraWindow::countdownTick()
{
    --m_countdownLeft;
    if (m_countdownLeft > 0) {
        m_root->viewfinder->countdown()->setSeconds(m_countdownLeft);
        return;
    }
    m_countdownTimer.stop();
    m_root->viewfinder->countdown()->setVisible(false);
    updateControls();
    act();
}

void CameraWindow::cancelCountdown()
{
    if (!isCountingDown())
        return;
    m_countdownLeft = 0;
    m_countdownTimer.stop();
    m_root->viewfinder->countdown()->setVisible(false);
    updateControls();
}

void CameraWindow::setState(State state)
{
    if (m_state == state) {
        updatePage();
        updateControls();
        return;
    }
    m_state = state;
    if (state != State::Live && state != State::Starting)
        m_currentIndex.reset();
    updatePage();
    updateControls();
}

void CameraWindow::updatePage()
{
    StatePage* page = m_root->viewfinder->page();
    page->onAction = nullptr;
    switch (m_state) {
    case State::Live:
        page->setVisible(false);
        break;
    case State::Starting:
        if (m_startingHint)
            page->show("camera", tr("Starting the Camera…"), {});
        else
            page->setVisible(false);
        break;
    case State::NoCamera:
        page->show("camera", tr("No Camera Found"), tr("Connect a camera to take photos and videos."));
        break;
    case State::CameraOff:
        if (microphoneOff())
            page->show("camera-off", tr("The Camera Is Turned Off"),
                       tr("The camera and the microphone were turned off in Control Center. Turning them on asks "
                          "for your password once."),
                       tr("Turn On Camera and Microphone…"));
        else
            page->show("camera-off", tr("The Camera Is Turned Off"),
                       tr("It was turned off in Control Center. Turning it on asks for your password."),
                       tr("Turn On Camera…"));
        page->onAction = [this] { turnOnCamera(); };
        break;
    case State::Busy:
        page->show("camera", tr("The Camera Is in Use"),
                   tr("Another app is using the camera. The picture comes back here when it lets go."),
                   tr("Try Again"));
        page->onAction = [this] { refreshCameras(); };
        break;
    case State::NotAllowed:
        page->show("camera-off", tr("This Camera Is Not Allowed"), tr("Your account may not use this camera."));
        break;
    case State::Unsupported:
        page->show("camera", tr("This Camera Is Not Supported"),
                   tr("It sends its pictures in a form Camera cannot read."));
        break;
    case State::Failed:
        page->show("camera", tr("The Camera Stopped Working"),
                   tr("Try unplugging it and plugging it in again."), tr("Try Again"));
        page->onAction = [this] { refreshCameras(); };
        break;
    }
}

void CameraWindow::updateControls()
{
    const bool live = m_state == State::Live && m_session && m_format;
    const bool recording = isRecording();
    const bool counting = isCountingDown();
    ShutterButton* shutter = m_root->shutter;
    shutter->setEnabled(live || recording || counting);
    shutter->setLook(recording ? ShutterButton::Look::Recording
                     : m_mode == Mode::Video ? ShutterButton::Look::Video
                                             : ShutterButton::Look::Photo);
    SegmentedControl* modes = m_root->modeHeader->modes;
    modes->setEnabled(!recording && !counting);
    if (modes->currentIndex() != (m_mode == Mode::Video ? 1 : 0))
        modes->setCurrentIndex(m_mode == Mode::Video ? 1 : 0, true);
    m_root->timer->setEnabled(!recording && !counting);
    m_root->timer->setOn(m_timerSeconds > 0);
    m_root->timer->setBadge(m_timerSeconds > 0 ? timerText(m_timerSeconds) : std::string());
    m_root->switcher->setVisible(m_cameras.size() > 1);
    m_root->switcher->setEnabled(!recording && !counting);
    // Videos only: whether they get sound, and a click to change that.
    GlyphButton* microphone = m_root->microphone;
    const bool microphoneOn = !microphoneOff();
    microphone->setVisible(m_mode == Mode::Video && m_services.sound && m_services.privacy);
    microphone->setEnabled(!recording);
    microphone->setGlyph(microphoneOn ? "microphone" : "microphone-off");
    microphone->setTip(microphoneOn ? tr("Microphone On: videos have sound")
                                    : tr("Microphone Off: click to turn it on for sound"));
    m_root->thumbnail->setEnabled(!m_lastCapture.empty());
    m_root->requestLayout();
}

void CameraWindow::notice(const std::string& text)
{
    m_root->viewfinder->notice()->show(text);
}

bool CameraWindow::keyPress(const KeyEvent& event)
{
    if (event.modifiers & (ControlModifier | AltModifier | SuperModifier))
        return false;
    switch (event.key) {
    case key::Space:
    case key::Return:
    case key::KeypadEnter:
        if (!event.repeat)
            pressShutter();
        return true;
    case key::Escape:
        if (isCountingDown()) {
            cancelCountdown();
            return true;
        }
        return false;
    default:
        return false;
    }
}

void CameraWindow::openLastCapture()
{
    if (m_lastCapture.empty() || !m_services.openFile)
        return;
    std::error_code error;
    if (!std::filesystem::exists(m_lastCapture, error)) {
        notice(tr("That file was moved or deleted."));
        return;
    }
    const std::string path = m_lastCapture;
    const std::string type = m_lastIsVideo ? "video/mp4" : "image/jpeg";
    const std::function<void(const std::string&, const std::string&, const std::string&)> open = m_services.openFile;
    if (Application::instance()->platform() != Application::Platform::Wayland) {
        open(path, type, {});
        return;
    }
    m_window.requestActivationToken([open, path, type](const std::string& token) { open(path, type, token); });
}

void CameraWindow::showLastCaptureInFiles()
{
    if (!m_lastCapture.empty() && m_services.showInFiles)
        m_services.showInFiles(m_lastCapture);
}

void CameraWindow::close()
{
    if (isRecording())
        stopRecording();
    // A recording is complete before the app goes.
    for (const std::unique_ptr<camera::Recorder>& recorder : m_finishing)
        recorder->wait();
    if (Application* application = Application::instance())
        application->quit();
}

void CameraWindow::watchDevices()
{
    if (m_services.deviceFolder.empty())
        return;
    m_inotify = inotify_init1(IN_NONBLOCK | IN_CLOEXEC);
    if (m_inotify < 0)
        return;
    // A device appears, then gets the permissions that let the user open it.
    if (inotify_add_watch(m_inotify, m_services.deviceFolder.c_str(), IN_CREATE | IN_DELETE | IN_ATTRIB) < 0) {
        ::close(m_inotify);
        m_inotify = -1;
        return;
    }
    m_inotifyWatch = Application::instance()->loop().watch(m_inotify, EPOLLIN, [this](uint32_t) {
        alignas(inotify_event) char buffer[4096];
        bool video = false;
        for (;;) {
            const ssize_t length = ::read(m_inotify, buffer, sizeof(buffer));
            if (length <= 0)
                break;
            for (ssize_t offset = 0; offset < length;) {
                const auto* event = reinterpret_cast<const inotify_event*>(buffer + offset);
                if (event->len > 0 && camera::isVideoDeviceName(event->name))
                    video = true;
                offset += ssize_t(sizeof(inotify_event) + event->len);
            }
        }
        if (video)
            m_refreshDelay.start(600ms);
    });
}

void CameraWindow::save(const std::string& key, const std::string& value)
{
    if (!m_settings)
        return;
    m_settings->setValue(key, value);
    m_settings->sync();
}

void CameraWindow::saveBool(const std::string& key, bool value)
{
    if (!m_settings)
        return;
    m_settings->setValue(key, value);
    m_settings->sync();
}

void CameraWindow::saveInt(const std::string& key, int value)
{
    if (!m_settings)
        return;
    m_settings->setValue(key, value);
    m_settings->sync();
}

std::string CameraWindow::timerText(int seconds) const
{
    // TRANSLATORS: the self-timer's delay on its button, short.
    return format(tr("{seconds}s"), {{"seconds", std::to_string(seconds)}});
}

void CameraWindow::fillTimerMenu(Menu& menu)
{
    menu.clear();
    for (const int seconds : kTimerChoices) {
        const std::string text = seconds == 0 ? tr("Off")
                                              : format(trn("{n} Second", "{n} Seconds", uint64_t(seconds)),
                                                       {{"n", std::to_string(seconds)}});
        const size_t item = menu.addItem(text, [this, seconds] { setTimerSeconds(seconds); });
        menu.setItemChecked(item, m_timerSeconds == seconds);
        menu.setItemEnabled(item, !isRecording());
    }
}

void CameraWindow::fillCameraMenu(Menu& menu)
{
    menu.clear();
    for (size_t i = 0; i < m_cameras.size(); ++i) {
        const std::string name = m_cameras[i].name.empty() ? tr("Camera") : m_cameras[i].name;
        const size_t item = menu.addItem(name, [this, i] { chooseCamera(i); });
        menu.setItemChecked(item, m_currentIndex == i);
        menu.setItemEnabled(item, !isRecording() && !isCountingDown());
    }
}

void CameraWindow::openTimerMenu()
{
    fillTimerMenu(m_timerMenu);
    m_timerMenu.popupFor(m_root->timer);
}

void CameraWindow::openCameraMenu()
{
    fillCameraMenu(m_cameraMenu);
    m_cameraMenu.popupFor(m_root->switcher);
}

void CameraWindow::buildMainMenu()
{
    m_window.setMainMenu(nullptr);
    m_mainMenu = std::make_unique<Menu>();
    const uint32_t control = ControlModifier;

    Menu* application = m_mainMenu->addSubmenu(tr("Camera"));
    application->setRole(MenuRole::Application);
    application->addItem(tr("About Camera"), [this] { openAbout(); });
    application->addSeparator();
    application->addItem(tr("Hide Camera"), [this] { m_window.hideApplication(); });
    application->addSeparator();
    const size_t quit = application->addItem(tr("Quit Camera"), [this] { close(); });
    application->setItemKeyEquivalent(quit, "q", control);

    Menu* file = m_mainMenu->addSubmenu(tr("File"));
    const size_t shutter = file->addItem(tr("Take Photo"), [this] { pressShutter(); });
    file->setItemShortcut(shutter, tr("Space"));
    file->addSeparator();
    const size_t open = file->addItem(tr("Open Last Capture"), [this] { openLastCapture(); });
    const size_t show = file->addItem(tr("Show in Files"), [this] { showLastCaptureInFiles(); });
    file->addSeparator();
    const size_t closeWindow = file->addItem(tr("Close Window"), [this] { close(); });
    file->setItemKeyEquivalent(closeWindow, "w", control);
    file->onAboutToShow = [this, file, shutter, open, show] {
        std::string text = m_mode == Mode::Photo ? tr("Take Photo") : tr("Start Recording");
        if (isRecording())
            text = tr("Stop Recording");
        else if (isCountingDown())
            text = tr("Cancel Timer");
        file->setItemText(shutter, text);
        file->setItemEnabled(shutter, (m_state == State::Live && m_session) || isRecording() || isCountingDown());
        file->setItemEnabled(open, !m_lastCapture.empty());
        file->setItemEnabled(show, !m_lastCapture.empty());
    };

    Menu* view = m_mainMenu->addSubmenu(tr("View"));
    const size_t photo = view->addItem(tr("Photo"), [this] { setMode(Mode::Photo); });
    view->setItemKeyEquivalent(photo, "1", control);
    const size_t video = view->addItem(tr("Video"), [this] { setMode(Mode::Video); });
    view->setItemKeyEquivalent(video, "2", control);
    view->addSeparator();
    const size_t mirror = view->addItem(tr("Mirror the Picture"), [this] { setMirrored(!m_mirrored); });
    Menu* timer = view->addSubmenu(tr("Timer"));
    timer->onAboutToShow = [this, timer] { fillTimerMenu(*timer); };
    const size_t cameraRow = mirror + 2;
    Menu* cameras = view->addSubmenu(tr("Camera"));
    cameras->onAboutToShow = [this, cameras] { fillCameraMenu(*cameras); };
    view->onAboutToShow = [this, view, photo, video, mirror, cameraRow] {
        const bool free = !isRecording() && !isCountingDown();
        view->setItemChecked(photo, m_mode == Mode::Photo);
        view->setItemChecked(video, m_mode == Mode::Video);
        view->setItemEnabled(photo, free);
        view->setItemEnabled(video, free);
        view->setItemChecked(mirror, m_mirrored);
        view->setItemEnabled(cameraRow, m_cameras.size() > 1);
    };

    Menu* windowMenu = m_mainMenu->addSubmenu(tr("Window"));
    windowMenu->setRole(MenuRole::Windows);
    windowMenu->addItem(tr("Minimize"), [this] { m_window.minimize(); });
    windowMenu->addItem(tr("Zoom"), [this] { m_window.setMaximized(!m_window.states().maximized); });

    m_window.setMainMenu(m_mainMenu.get());
}

void CameraWindow::openAbout()
{
    if (!m_about) {
        m_about = std::make_unique<AboutDialog>(&m_window);
        m_about->setName(tr("Camera"));
        m_about->setDescription(tr("Take photos and videos"));
        m_about->setIconSource("accessories-camera");
    }
    m_about->show();
}

void CameraWindow::retranslate()
{
    m_window.setTitle(tr("Camera"));
    m_root->modeHeader->modes->setItems({tr("Photo"), tr("Video")});
    m_root->modeHeader->modes->setCurrentIndex(m_mode == Mode::Video ? 1 : 0);
    m_root->timer->setTip(tr("Timer"));
    m_root->switcher->setTip(tr("Switch Camera"));
    buildMainMenu();
    const bool about = m_about && m_about->isShown();
    m_about.reset();
    if (about)
        openAbout();
    updatePage();
    updateControls();
}
