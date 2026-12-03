// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include "shareservice.h"
#include "widgets.h"

#include "base/timer.h"
#include "ui/view.h"

#include <chrono>
#include <map>
#include <memory>
#include <string>
#include <vector>

namespace danphe::ui {
class ComboBox;
class FileChooser;
class FileDropArea;
class ProgressBar;
class ScrollView;
class Switch;
class TextField;
class Window;
} // namespace danphe::ui

// What the pages share: the service, and being shown or not.
class Page : public danphe::ui::View
{
public:
    explicit Page(share::ShareService& service);

    // The service's state changed.
    virtual void stateChanged() {}
    virtual void shown() {}
    virtual void hidden() {}

protected:
    share::ShareService& m_service;
};

// A device nearby: its avatar, name and how a send to it is going. Files dropped on it are sent.
class DeviceBubble : public Pressable
{
public:
    explicit DeviceBubble(share::Device device);

    const share::Device& device() const { return m_device; }
    void setDevice(share::Device device);
    // The latest send to it, if any.
    void setTransfer(const share::Transfer* transfer, uint64_t now);

    std::function<void(const std::vector<std::string>& paths)> onFilesDropped;

    danphe::ui::SizeF sizeHint() const override { return {120, 112}; }

protected:
    void layout() override;
    void pointerEnter() override;
    void pointerLeave() override;

private:
    share::Device m_device;
    Avatar* m_avatar;
    danphe::ui::Label* m_name;
    danphe::ui::Label* m_status;
    danphe::ui::FileDropArea* m_drop;
};

// The devices nearby on rings round this computer.
class NearbyPage : public Page
{
public:
    NearbyPage(share::ShareService& service, danphe::ui::Window* window);
    ~NearbyPage() override;

    // Files waiting for a device to be picked (danphe-share --send).
    void setPendingFiles(std::vector<std::string> paths);

    // "Show QR Code" in the footer.
    std::function<void()> onShowQrCode;

    void stateChanged() override;
    void shown() override;
    void hidden() override;

protected:
    void layout() override;
    void paint(danphe::ui::Painter& painter) override;

private:
    void chooseFiles(std::function<void(const std::vector<std::string>&)> done);
    void picked(const share::Device& device);
    void updateBanner();

    danphe::ui::Window* m_window;
    danphe::ui::Label* m_title;
    danphe::ui::ComboBox* m_mode;
    PushButton* m_sendFiles;
    danphe::ui::Label* m_hint;
    danphe::ui::Label* m_empty;
    danphe::ui::Label* m_banner;
    PushButton* m_bannerAction;
    danphe::ui::Label* m_footer;
    LinkButton* m_showQr;
    Avatar* m_own;
    danphe::ui::Label* m_ownName;
    std::vector<DeviceBubble*> m_bubbles;
    std::vector<std::string> m_pending;
    std::unique_ptr<danphe::ui::FileChooser> m_chooser;
    danphe::base::Timer m_rediscover;
};

// One transfer in a history list, with what can be done with it.
class TransferRow : public danphe::ui::View
{
public:
    TransferRow(share::ShareService& service, const share::Transfer& transfer);

    double heightForWidth(double width) const override;

protected:
    void layout() override;
    void paint(danphe::ui::Painter& painter) override;

private:
    PushButton* addButton(std::string text, bool prominent, std::function<void()> action);

    danphe::ui::View* m_tile;
    danphe::ui::Icon* m_glyph;
    danphe::ui::Label* m_title;
    danphe::ui::Label* m_meta;
    danphe::ui::ProgressBar* m_progress = nullptr;
    std::vector<PushButton*> m_buttons;
    bool m_asking = false;
};

// Received or Sent: what's moving now, then the history by day.
class HistoryPage : public Page
{
public:
    HistoryPage(share::ShareService& service, std::string direction);

    void stateChanged() override;

protected:
    void layout() override;
    void paint(danphe::ui::Painter& painter) override;

private:
    void rebuild();

    std::string m_direction;
    danphe::ui::Label* m_title;
    PushButton* m_clear;
    danphe::ui::ScrollView* m_scroll;
    danphe::ui::View* m_list;
    danphe::ui::Label* m_empty;
    std::string m_shown;
};

// The name phones see, who can see this computer, and what happens to what arrives.
class SettingsPage : public Page
{
public:
    SettingsPage(share::ShareService& service, danphe::ui::Window* window);
    ~SettingsPage() override;

    void stateChanged() override;

protected:
    void layout() override;
    void paint(danphe::ui::Painter& painter) override;

private:
    void applyName();

    danphe::ui::Window* m_window;
    danphe::ui::Label* m_title;
    danphe::ui::ScrollView* m_scroll;
    danphe::ui::View* m_content;
    danphe::ui::TextField* m_name;
    danphe::ui::ComboBox* m_mode;
    PushButton* m_folder;
    danphe::ui::Switch* m_openLinks;
    danphe::ui::Switch* m_copyText;
    danphe::ui::Label* m_restartNote;
    std::unique_ptr<danphe::ui::FileChooser> m_chooser;
};

// The three choices of who can see this computer, as the service names them and as people read them.
const std::vector<std::string>& modeIds();
std::vector<std::string> modeNames();
