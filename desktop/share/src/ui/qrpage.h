// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include "pages.h"

#include <chrono>
#include <functional>
#include <memory>
#include <string>
#include <vector>

// A QR code drawn from its rows of modules, on white with a quiet zone, whatever the appearance.
class QrCodeView : public danphe::ui::View
{
public:
    void setRows(std::vector<std::string> rows);

    danphe::ui::SizeF sizeHint() const override { return {200, 200}; }

protected:
    void paint(danphe::ui::Painter& painter) override;

private:
    std::vector<std::string> m_rows;
};

// Files in a rounded card under a title: offered to the phone, or received from it.
class FileListCard : public danphe::ui::View
{
public:
    FileListCard(std::string title, std::string empty);

    struct Item
    {
        std::string id;
        std::string name;
        uint64_t size = 0;
    };
    // Items with a Remove button when `removable`.
    void setItems(std::vector<Item> items, bool removable);
    // Next to the title, such as "Add Files…".
    void setAction(View* action);

    std::function<void(const std::string& id)> onRemove;

    double heightForWidth(double width) const override;

protected:
    void layout() override;
    void paint(danphe::ui::Painter& painter) override;

private:
    struct Row
    {
        danphe::ui::Icon* icon;
        danphe::ui::Label* name;
        danphe::ui::Label* size;
        LinkButton* remove = nullptr;
    };

    danphe::ui::Label* m_title;
    danphe::ui::Label* m_empty;
    View* m_action = nullptr;
    std::vector<Row> m_rows;
};

// The QR page: a code any phone's camera opens, files offered to the phone and files it sent.
class QrPage : public Page
{
public:
    QrPage(share::ShareService& service, danphe::ui::Window* window);
    ~QrPage() override;

    void stateChanged() override;
    void shown() override;

protected:
    void layout() override;
    void paint(danphe::ui::Painter& painter) override;

private:
    void updateCountdown();

    danphe::ui::Window* m_window;
    danphe::ui::Label* m_title;
    danphe::ui::Label* m_status;
    PushButton* m_stop;
    QrCodeView* m_code;
    danphe::ui::Label* m_heading;
    danphe::ui::Label* m_steps;
    danphe::ui::Label* m_url;
    FileListCard* m_offered;
    FileListCard* m_received;
    PushButton* m_addFiles;
    danphe::ui::FileDropArea* m_drop;
    danphe::ui::Label* m_off;
    PushButton* m_start;
    std::unique_ptr<danphe::ui::FileChooser> m_chooser;
    danphe::base::Timer m_timer;
    std::chrono::steady_clock::time_point m_end{};
    std::string m_shownLists;
};
