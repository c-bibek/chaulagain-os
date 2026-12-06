// SPDX-FileCopyrightText: 2026 Reion Wong <reionwong@gmail.com>
// SPDX-License-Identifier: BSD-3-Clause

#include <cmath>
#include <cstdlib>
#include <functional>
#include <memory>
#include <string>
#include <vector>

#include "base/i18n.h"
#include "pages/input/checkrow.h"
#include "pages/keyboard/inputsources.h"
#include "pages/keyboard/keyboard.h"
#include "ui/label.h"
#include "ui/menu.h"
#include "ui/theme.h"
#include "widgets/card.h"
#include "widgets/listrow.h"
#include "widgets/sections.h"
#include "widgets/sliderrow.h"
#include "window/page.h"
#include "window/pagelist.h"
#include "window/settingswindow.h"

using namespace danphe;
using namespace danphe::ui;
using danphe::i18n::tr;
using danphe::i18n::trc;

namespace settings {

// Slider stops, slowest first, in milliseconds.
static const std::vector<int> kRepeatDelays{1500, 1000, 750, 500, 400, 300, 250, 200, 150};
static const std::vector<int> kRepeatIntervals{500, 250, 100, 67, 50, 40, 33, 25, 20};

static int nearestStop(const std::vector<int>& stops, int value)
{
    size_t best = 0;
    for (size_t i = 1; i < stops.size(); ++i) {
        if (std::abs(stops[i] - value) < std::abs(stops[best] - value))
            best = i;
    }
    return int(best);
}

namespace {

// A wrapped secondary text in a padded card.
class NoteCard : public Card
{
public:
    explicit NoteCard(std::string text)
    {
        m_label = addChild<Label>(std::move(text));
        m_label->setWrap(true);
        m_label->setLayoutHints({.fillWidth = true});
    }

protected:
    void layout() override
    {
        m_label->setColor(Theme::current().disabledText);
        Card::layout();
    }

private:
    Label* m_label;
};

// An input source in the list, by its icon and name; a right-click offers
// to remove it.
class InputSourceRow : public CheckRow
{
public:
    explicit InputSourceRow(const InputSource& source)
        : CheckRow(source.name)
    {
        setIcon(source.icon);
        setName("inputsource:" + source.id);
    }

    std::function<void(PointF windowPosition)> onContextMenu;

protected:
    void pointerPress(const PointerEvent& event) override
    {
        if (event.button == MouseButton::Right && onContextMenu) {
            onContextMenu(mapToWindow(event.position));
            return;
        }
        CheckRow::pointerPress(event);
    }
};

class KeyboardPage : public Page
{
public:
    explicit KeyboardPage(SettingsWindow& window)
        : Page(window, tr("Keyboard"))
    {
        Section* inputSources = content()->addChild<Section>(tr("Input Sources"));
        m_noInputSources = inputSources->addChild<NoteCard>(
                tr("Input sources can only be changed in a Danphe Wayland session."));
        m_sourceCard = inputSources->addChild<Card>(Card::Style::List);
        m_sourceCard->setName("keyboard:inputSources");
        m_switchNote = inputSources->addChild<Footnote>(
                tr("Press Ctrl+Space to switch input sources, or choose one in the menu bar. Right-click an input "
                   "source to remove it."));
        m_notRunning = inputSources->addChild<Footnote>(
                tr("Only the first input source can be used now: the input method is not running."));
        m_restartNote = inputSources->addChild<Footnote>(
                tr("Applications started before an input source was added may need to be restarted."));
        m_restartNote->setOpacity(0.8);

        m_shortcutKey = content()->addChild<Section>(tr("Shortcut key"));
        Card* conventions = m_shortcutKey->addChild<Card>(Card::Style::List);
        m_pc = conventions->addChild<CheckRow>(trc("key", "Ctrl"));
        m_pc->onClicked = [this] { m_keyboard.setShortcutConvention("pc"); };
        m_command = conventions->addChild<CheckRow>(trc("key", "Command"));
        m_command->onClicked = [this] { m_keyboard.setShortcutConvention("command"); };
        m_conventionNote = m_shortcutKey->addChild<Footnote>();

        Card* navigation = content()->addChild<Card>(Card::Style::List);
        NavigationItem* shortcuts = navigation->addChild<NavigationItem>(tr("Keyboard Shortcuts"));
        shortcuts->onClicked = [&window] { window.pushPage("shortcuts"); };

        m_repeatCard = content()->addChild<Card>(Card::Style::List);
        m_repeatCard->setName("keyboard:repeat");
        m_repeat = m_repeatCard->addChild<SwitchRow>(tr("Key repeat"));
        m_repeat->onToggled = [this](bool checked) { m_keyboard.setRepeatEnabled(checked); };
        m_delay = m_repeatCard->addChild<SliderRow>(tr("Delay until repeat"));
        m_delay->setRange(0, double(kRepeatDelays.size() - 1));
        m_delay->setStepSize(1);
        m_delay->onMoved = [this](double value) { m_keyboard.setRepeatDelay(kRepeatDelays[size_t(std::round(value))]); };
        m_rate = m_repeatCard->addChild<SliderRow>(tr("Repeat rate"));
        m_rate->setRange(0, double(kRepeatIntervals.size() - 1));
        m_rate->setStepSize(1);
        m_rate->onMoved = [this](double value) {
            m_keyboard.setRepeatInterval(kRepeatIntervals[size_t(std::round(value))]);
        };

        m_sourcesChanged = m_sources.changed.connect([this] { updateInputSources(); });
        m_keyboardChanged = m_keyboard.changed().connect([this] { updateKeyboard(); });
        updateInputSources();
        updateKeyboard();
    }

private:
    void updateInputSources()
    {
        const bool available = m_sources.isAvailable();
        const std::vector<InputSource>& sources = m_sources.sources();
        const bool several = sources.size() > 1;
        m_noInputSources->setVisible(!available);
        m_sourceCard->setVisible(available);
        m_switchNote->setVisible(available && several);
        m_notRunning->setVisible(available && several && m_sources.isStalled());
        m_restartNote->setVisible(available && several);

        std::vector<std::string> ids;
        for (const InputSource& source : sources)
            ids.push_back(source.id + '\n' + source.name);
        if (ids == m_sourceIds && !m_sourceCard->children().empty())
            return;
        m_sourceIds = ids;
        while (!m_sourceCard->children().empty())
            m_sourceCard->takeChild(m_sourceCard->children().back().get());
        for (const InputSource& source : sources) {
            InputSourceRow* row = m_sourceCard->addChild<InputSourceRow>(source);
            row->onContextMenu = [this, id = source.id](PointF position) { showActions(id, position); };
        }
        ListRow* add = m_sourceCard->addChild<ListRow>(tr("Add input source…"));
        add->setName("keyboard:addInputSource");
        add->onClicked = [this] { settingsWindow().pushPage("addinputsource"); };
    }

    void showActions(const std::string& id, PointF windowPosition)
    {
        m_actions = std::make_unique<Menu>();
        const size_t remove = m_actions->addItem(tr("Remove input source"), [this, id] { m_sources.remove(id); });
        m_actions->setItemEnabled(remove, m_sources.canRemove(id));
        m_actions->popup(window(), windowPosition);
    }

    void updateKeyboard()
    {
        const bool available = m_keyboard.isAvailable();
        const std::string convention = m_keyboard.shortcutConvention();
        m_shortcutKey->setVisible(available);
        m_pc->setChecked(convention == "pc");
        m_command->setChecked(convention == "command");
        m_conventionNote->setText(
                convention == "command"
                        ? tr("The key next to the space bar works as Command and the one beside it as Option, on "
                             "any keyboard: Command+C copies, Command+Tab switches windows, Command+Q quits. The "
                             "shortcuts can be changed in Keyboard Shortcuts.")
                        : tr("Ctrl is the shortcut key and Alt switches windows. The shortcuts can be changed in "
                             "Keyboard Shortcuts."));
        m_repeatCard->setVisible(available);
        const bool repeat = m_keyboard.repeatEnabled();
        m_repeat->setChecked(repeat);
        m_delay->setEnabled(repeat);
        m_delay->setValue(nearestStop(kRepeatDelays, m_keyboard.repeatDelay()));
        m_rate->setEnabled(repeat);
        m_rate->setValue(nearestStop(kRepeatIntervals, m_keyboard.repeatInterval()));
    }

    InputSources& m_sources = InputSources::shared();
    Keyboard m_keyboard;
    base::Subscription m_sourcesChanged;
    base::Subscription m_keyboardChanged;
    NoteCard* m_noInputSources;
    Card* m_sourceCard;
    Footnote* m_switchNote;
    Footnote* m_notRunning;
    Footnote* m_restartNote;
    std::vector<std::string> m_sourceIds;
    std::unique_ptr<Menu> m_actions;
    Section* m_shortcutKey;
    CheckRow* m_pc;
    CheckRow* m_command;
    Footnote* m_conventionNote;
    Card* m_repeatCard;
    SwitchRow* m_repeat;
    SliderRow* m_delay;
    SliderRow* m_rate;
};

} // namespace

static const PageRegistration registration("keyboard", [](SettingsWindow& window) -> std::unique_ptr<Page> {
    return std::make_unique<KeyboardPage>(window);
});

} // namespace settings
