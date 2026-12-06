// Copyright 2026 Reion Wong <reionwong@gmail.com>
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.

#ifndef DANPHE_SHELL_NOTIFICATION_NOTIFICATION_POPUPS_H_
#define DANPHE_SHELL_NOTIFICATION_NOTIFICATION_POPUPS_H_

#include <chrono>
#include <cstdint>
#include <functional>
#include <memory>
#include <vector>

#include "base/geometry.h"
#include "base/signal.h"
#include "base/timer.h"
#include "shell/notification/notification.h"

namespace danphe::shell {

class NotificationBanners;
class NotificationCard;
class Shell;
class ShellWindow;
class Tween;

class NotificationPopups
{
public:
    static constexpr int kWidth = 380;
    static constexpr int kEdgeDistance = 6;
    static constexpr int kSpacing = 9;
    static constexpr double kMaximumScreenFill = 0.6;
    static constexpr double kRadius = 18;
    // A few seconds, then the banner slides away to the right; the centre
    // keeps it.
    static constexpr std::chrono::milliseconds kDefaultTimeout {5000};
    static constexpr std::chrono::milliseconds kMinimumTimeout {3000};

    class Banner
    {
    public:
        Banner(NotificationPopups *popups, const Notification &notification);
        ~Banner();

        uint32_t id() const { return m_notification.id; }
        const Notification &notification() const { return m_notification; }
        void setNotification(const Notification &notification);

        ShellWindow *window() const { return m_window.get(); }
        NotificationCard *card() const { return m_card; }
        bool isShown() const { return m_shown; }
        // Zero for a banner that stays until it is dismissed.
        std::chrono::milliseconds timeout() const;
        bool isTimerRunning() const;
        int height() const;
        base::Point stackPosition() const { return m_stack; }

        void place(const base::Point &position);
        void setShown(bool shown);
        void updateGlass();
        // Slides off to the right of the screen, then calls done; a banner
        // that is not on screen is done at once.
        void leave(std::function<void()> done);
        bool isLeaving() const { return m_leaving; }

    private:
        class Content;

        void updateTimer();
        void applyPosition();

        NotificationPopups *m_popups;
        Notification m_notification;
        std::unique_ptr<ShellWindow> m_window;
        NotificationCard *m_card = nullptr;
        std::unique_ptr<Tween> m_stackY;
        std::unique_ptr<Tween> m_slideX;
        base::Point m_stack;
        bool m_placed = false;
        bool m_shown = false;
        bool m_timerRunning = false;
        bool m_leaving = false;
        base::Timer m_timer;
        int m_height = 0;
    };

    NotificationPopups(Shell *shell, NotificationBanners &model);
    ~NotificationPopups();

    NotificationPopups(const NotificationPopups &) = delete;
    NotificationPopups &operator=(const NotificationPopups &) = delete;

    const std::vector<std::unique_ptr<Banner>> &banners() const { return m_banners; }
    // Banners whose notification is gone, sliding off the screen.
    const std::vector<std::unique_ptr<Banner>> &leaving() const { return m_leaving; }

    void positionPopups();

private:
    void insert(int first, int count);
    void remove(int first, int count);
    void update(int first, int last);
    void reset();
    void schedulePositioning();
    friend class Banner;

    Shell *m_shell;
    NotificationBanners &m_model;
    std::vector<std::unique_ptr<Banner>> m_banners;
    std::vector<std::unique_ptr<Banner>> m_leaving;
    bool m_positionScheduled = false;
    std::shared_ptr<bool> m_alive = std::make_shared<bool>(true);
    std::vector<base::Subscription> m_subscriptions;
};

} // namespace danphe::shell

#endif // DANPHE_SHELL_NOTIFICATION_NOTIFICATION_POPUPS_H_
