// SPDX-FileCopyrightText: 2026 Reion Wong <reionwong@gmail.com>
// SPDX-License-Identifier: BSD-3-Clause

#include "privacyservice.h"

#include "base/dbus.h"
#include "base/event_loop.h"
#include "base/file.h"
#include "base/timer.h"

#include <csignal>
#include <filesystem>
#include <functional>
#include <map>
#include <tuple>
#include <utility>
#include <vector>

#include <sys/wait.h>
#include <unistd.h>

#include <gtest/gtest.h>

namespace dbus = danphe::base::dbus;
using namespace std::chrono_literals;

// polkit, answering every check after @p delay, as when the user types a
// password: "authorized", except for @p refused. Runs in a child process of
// its own.
[[noreturn]] static void runSlowPolkit(int readyFd, std::chrono::milliseconds delay,
                                       const std::string &refused = std::string())
{
    danphe::base::EventLoop loop;
    dbus::Connection *bus = dbus::Connection::session(&loop);
    if (!bus)
        _exit(1);

    dbus::Object authority(bus, "/org/freedesktop/PolicyKit1/Authority", "org.freedesktop.PolicyKit1.Authority");
    std::vector<std::unique_ptr<danphe::base::Timer>> answers;
    authority.addMethod("CheckAuthorization", "(sa{sv})sa{ss}us", "(bba{ss})", [&](dbus::MethodCall &call) {
        const bool authorized = call.message().argument<std::string>(1).value_or(std::string()) != refused;
        auto timer = std::make_unique<danphe::base::Timer>();
        timer->setSingleShot(true);
        timer->onTimeout = [call, authorized]() mutable {
            call.reply(std::tuple<bool, bool, std::map<std::string, std::string>>(authorized, false, {}));
        };
        timer->start(delay);
        answers.push_back(std::move(timer));
    });
    if (!authority.publish() || !bus->requestName("org.freedesktop.PolicyKit1"))
        _exit(1);

    const char ready = 'R';
    if (::write(readyFd, &ready, 1) != 1)
        _exit(1);
    ::close(readyFd);
    _exit(loop.run());
}

TEST(PrivacyServiceTest, StaysUpUntilAPendingAuthorizationIsAnswered)
{
    int ready[2];
    ASSERT_EQ(::pipe(ready), 0);
    const pid_t polkit = ::fork();
    ASSERT_GE(polkit, 0);
    if (polkit == 0) {
        ::close(ready[0]);
        runSlowPolkit(ready[1], 1000ms);
    }
    ::close(ready[1]);
    char marker = 0;
    ASSERT_EQ(::read(ready[0], &marker, 1), 1);
    ::close(ready[0]);

    danphe::base::file::TemporaryDirectory state(std::filesystem::temp_directory_path().string(), "privacy-test-");
    ASSERT_TRUE(state.isValid());

    danphe::base::EventLoop loop;
    dbus::Connection *bus = dbus::Connection::session(&loop);
    ASSERT_NE(bus, nullptr);

    // Turning the camera on while it is on changes no device.
    PrivacyService service(state.path(), 200ms);
    ASSERT_TRUE(service.exportTo(bus));
    ASSERT_TRUE(bus->requestName("org.danphe.Privacy"));

    bool replied = false;
    bool idleBeforeReply = false;
    std::string error;
    service.onIdle = [&] {
        idleBeforeReply = !replied;
        loop.quit(0);
    };

    danphe::base::Timer deadline;
    deadline.setSingleShot(true);
    deadline.onTimeout = [&] {
        loop.quit(1);
    };
    deadline.start(10s);

    const dbus::Proxy privacy(bus, "org.danphe.Privacy", "/org/danphe/Privacy", "org.danphe.Privacy");
    const dbus::PendingCall call = privacy.callAsync(
            "setCameraEnabled",
            [&](const dbus::Reply &reply) {
                replied = true;
                if (reply.isError())
                    error = reply.error().name;
            },
            true);

    const int result = loop.run();
    ::kill(polkit, SIGTERM);
    ::waitpid(polkit, nullptr, 0);

    ASSERT_EQ(result, 0) << "the service never went idle";
    EXPECT_FALSE(idleBeforeReply);
    EXPECT_TRUE(replied);
    EXPECT_EQ(error, "");
    EXPECT_TRUE(service.cameraEnabled());
}

// The answers a service gives to @p calls, in turn, with a polkit that
// refuses @p refused. The camera starts on, and nothing here turns a device
// off, so no test touches the computer's own camera or microphone.
static std::vector<std::string> answersWithPolkitRefusing(const std::string &refused,
                                                          const std::vector<std::pair<const char *, bool>> &calls)
{
    std::vector<std::string> answers;
    int ready[2];
    if (::pipe(ready) != 0)
        return answers;
    const pid_t polkit = ::fork();
    if (polkit < 0)
        return answers;
    if (polkit == 0) {
        ::close(ready[0]);
        runSlowPolkit(ready[1], 10ms, refused);
    }
    ::close(ready[1]);
    char marker = 0;
    const bool started = ::read(ready[0], &marker, 1) == 1;
    ::close(ready[0]);

    danphe::base::file::TemporaryDirectory state(std::filesystem::temp_directory_path().string(), "privacy-test-");
    danphe::base::EventLoop loop;
    dbus::Connection *bus = started && state.isValid() ? dbus::Connection::session(&loop) : nullptr;
    PrivacyService service(state.path(), 10s);
    if (bus && service.exportTo(bus) && bus->requestName("org.danphe.Privacy")) {
        danphe::base::Timer deadline;
        deadline.setSingleShot(true);
        deadline.onTimeout = [&] {
            loop.quit(1);
        };
        deadline.start(10s);

        const dbus::Proxy privacy(bus, "org.danphe.Privacy", "/org/danphe/Privacy", "org.danphe.Privacy");
        std::vector<dbus::PendingCall> pending;
        std::function<void()> next = [&] {
            if (answers.size() == calls.size()) {
                loop.quit(0);
                return;
            }
            const auto &[method, enabled] = calls[answers.size()];
            pending.push_back(privacy.callAsync(
                    method,
                    [&](const dbus::Reply &reply) {
                        answers.push_back(reply.isError() ? reply.error().name : std::string("ok"));
                        next();
                    },
                    enabled));
        };
        next();
        loop.run();
    }
    ::kill(polkit, SIGTERM);
    ::waitpid(polkit, nullptr, 0);
    return answers;
}

// Turning a device on is an action of its own, which polkit asks the user's
// password for; turning it off stays the action the session may take freely.
TEST(PrivacyServiceTest, TurningADeviceOnIsItsOwnAction)
{
    const std::string denied = "org.freedesktop.DBus.Error.AccessDenied";

    EXPECT_EQ(answersWithPolkitRefusing("org.danphe.privacy.turn-on-devices",
                                        {{"setCameraEnabled", true}, {"setMicrophoneEnabled", true}}),
              (std::vector<std::string> {denied, denied}));

    EXPECT_EQ(answersWithPolkitRefusing("org.danphe.privacy.switch-devices",
                                        {{"setCameraEnabled", true}, {"setMicrophoneEnabled", true},
                                         {"setCameraEnabled", false}, {"setMicrophoneEnabled", false}}),
              (std::vector<std::string> {"ok", "ok", denied, denied}));
}
