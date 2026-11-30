// SPDX-FileCopyrightText: 2026 Reion Wong <reionwong@gmail.com>
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include "base/signal.h"
#include "ui/scroll_view.h"

#include <vector>

class ChartCard;
class InfoRow;
class ListCard;
class Monitor;
class SectionLabel;
struct Gpu;

namespace danphe::ui {
class Column;
class ColumnLayout;
class GridLayout;
class Label;
class ProgressBar;
} // namespace danphe::ui

// A resource's chart and details: CPU (1), memory (2), network (3), disks (4)
// or one GPU (5 and on, in the order of Metrics::gpus).
class ResourcePage : public danphe::ui::ScrollView
{
public:
    ResourcePage(Monitor& monitor, int page);

    void setPage(int page);
    int page() const { return m_page; }

protected:
    void layout() override;

private:
    struct Section
    {
        danphe::ui::ColumnLayout* column = nullptr;
        SectionLabel* title = nullptr;
        ListCard* card = nullptr;
        danphe::ui::ProgressBar* usage = nullptr;
        std::vector<InfoRow*> rows;
    };
    struct Tile;

    void rebuild();
    // The page's GPU, while it is listed.
    const Gpu* gpu() const;
    void update();
    void updateChart();
    Section addSection(danphe::ui::View* parent, size_t rows);
    danphe::ui::Label* addHeading(const char* text);

    Monitor& m_monitor;
    int m_page;
    danphe::ui::Column* m_content;
    // As the Qt version's ColumnLayout, inside the scrolled margins.
    danphe::ui::ColumnLayout* m_layout;
    ChartCard* m_chart = nullptr;
    danphe::ui::GridLayout* m_cores = nullptr;
    std::vector<Tile*> m_tiles;
    ListCard* m_card = nullptr;
    std::vector<Section> m_sections;
    std::vector<Section> m_volumes;
    size_t m_built[3] = {0, 0, 0};
    danphe::base::Subscription m_updated;
};
