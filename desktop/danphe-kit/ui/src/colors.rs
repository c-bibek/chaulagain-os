// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Named colours. Views ask for a [`ColorId`] rather than a colour, so a
//! change of theme (dark mode, the accent) restyles everything. A colour is
//! a [`ColorRecipe`]: fixed, or another id's colour, maybe with another
//! alpha, lighter or darker. Mixers fill in the recipes for a theme: the
//! toolkit's first, then those programs add for their own ids.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use crate::geometry::Color;
use crate::theme::Theme;

/// A colour's name. The toolkit's are below; a program's own start at
/// [`ColorId::APPLICATION_FIRST`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct ColorId(pub u16);

impl ColorId {
    pub const BACKGROUND: ColorId = ColorId(0);
    pub const SECOND_BACKGROUND: ColorId = ColorId(1);
    pub const ALTERNATE_BACKGROUND: ColorId = ColorId(2);
    pub const TEXT: ColorId = ColorId(3);
    pub const DISABLED_TEXT: ColorId = ColorId(4);
    pub const HIGHLIGHT: ColorId = ColorId(5);
    pub const HIGHLIGHTED_TEXT: ColorId = ColorId(6);
    pub const DESTRUCTIVE_ACTION: ColorId = ColorId(7);
    pub const SEPARATOR: ColorId = ColorId(8);
    pub const HEADER_SEPARATOR: ColorId = ColorId(9);
    pub const ITEM_PRESSED: ColorId = ColorId(10);
    pub const TRANSLUCENT_WINDOW_BACKGROUND: ColorId = ColorId(11);
    pub const TRANSLUCENT_WINDOW_BACKGROUND_INACTIVE: ColorId = ColorId(12);
    pub const BUTTON_BACKGROUND: ColorId = ColorId(13);
    pub const BUTTON_BACKGROUND_HOVERED: ColorId = ColorId(14);
    pub const BUTTON_BACKGROUND_PRESSED: ColorId = ColorId(15);
    pub const BUTTON_FOCUS_RING: ColorId = ColorId(16);
    pub const COMBO_BOX_BACKGROUND: ColorId = ColorId(17);
    pub const COMBO_BOX_BACKGROUND_PRESSED: ColorId = ColorId(18);
    pub const COMBO_BOX_FOCUS_BORDER: ColorId = ColorId(19);
    pub const ROW_COMBO_BOX_HOVERED: ColorId = ColorId(20);
    pub const ROW_COMBO_BOX_OPEN: ColorId = ColorId(21);
    pub const TOGGLE_BACKGROUND: ColorId = ColorId(22);
    pub const TOGGLE_BACKGROUND_CHECKED: ColorId = ColorId(23);
    pub const TOGGLE_BORDER: ColorId = ColorId(24);
    pub const TOGGLE_BORDER_CHECKED: ColorId = ColorId(25);
    pub const TOGGLE_FOCUS_RING: ColorId = ColorId(26);
    pub const CHECK_BOX_INNER_EDGE: ColorId = ColorId(27);
    pub const CHECK_BOX_INNER_EDGE_CHECKED: ColorId = ColorId(28);
    pub const TOGGLE_MARK: ColorId = ColorId(29);
    pub const SWITCH_TRACK: ColorId = ColorId(30);
    pub const SWITCH_TRACK_ON: ColorId = ColorId(31);
    pub const SWITCH_HANDLE: ColorId = ColorId(32);
    pub const SLIDER_TRACK: ColorId = ColorId(33);
    pub const SLIDER_TRACK_FILLED: ColorId = ColorId(34);
    pub const SLIDER_TICK_MARK: ColorId = ColorId(35);
    pub const SLIDER_HANDLE: ColorId = ColorId(36);
    pub const SLIDER_HANDLE_PRESSED: ColorId = ColorId(37);
    pub const SLIDER_HANDLE_BORDER: ColorId = ColorId(38);
    pub const SLIDER_HANDLE_SHADOW: ColorId = ColorId(39);
    pub const SLIDER_HANDLE_SHADOW_PRESSED: ColorId = ColorId(40);
    pub const SEGMENTED_CONTROL_TRACK: ColorId = ColorId(41);
    pub const SEGMENTED_CONTROL_PLATE: ColorId = ColorId(42);
    pub const SEGMENTED_CONTROL_PLATE_SHADOW: ColorId = ColorId(43);
    pub const SEGMENTED_CONTROL_TEXT_PRESSED: ColorId = ColorId(44);
    pub const SEGMENTED_TAB_BACKGROUND: ColorId = ColorId(45);
    pub const SEGMENTED_TAB_PLATE_SHADOW: ColorId = ColorId(46);
    pub const SCROLL_BAR_THUMB: ColorId = ColorId(47);
    pub const SCROLL_BAR_THUMB_DRAGGING: ColorId = ColorId(48);
    pub const TEXT_FIELD_PLACEHOLDER: ColorId = ColorId(49);
    pub const TEXT_FIELD_FOCUS_RING: ColorId = ColorId(50);
    pub const ROUND_BUTTON_HOVERED: ColorId = ColorId(51);
    pub const ROUND_BUTTON_PRESSED: ColorId = ColorId(52);
    pub const HEADER_BUTTON_TINT: ColorId = ColorId(53);
    pub const ALERT_BACKGROUND: ColorId = ColorId(54);
    pub const ALERT_TEXT: ColorId = ColorId(55);
    pub const DIALOG_BUTTON_BACKGROUND: ColorId = ColorId(56);
    pub const DIALOG_BUTTON_BACKGROUND_PRESSED: ColorId = ColorId(57);
    pub const DIALOG_BUTTON_PROMINENT_TEXT: ColorId = ColorId(58);
    pub const DIALOG_BUTTON_DESTRUCTIVE_TEXT: ColorId = ColorId(59);
    pub const DIALOG_BUTTON_DESTRUCTIVE_BACKGROUND: ColorId = ColorId(60);
    pub const DIALOG_BUTTON_FOCUS_RING: ColorId = ColorId(61);
    pub const MENU_HIGHLIGHT: ColorId = ColorId(62);
    pub const MENU_SEPARATOR: ColorId = ColorId(63);
    pub const MENU_DISABLED_TEXT: ColorId = ColorId(64);
    pub const MENU_SHORTCUT_TEXT: ColorId = ColorId(65);
    pub const MENU_ARROW: ColorId = ColorId(66);
    pub const MENU_ARROW_DISABLED: ColorId = ColorId(67);
    pub const MENU_SCROLL_INDICATOR: ColorId = ColorId(68);
    pub const WINDOW_TAB_BAR_TRACK: ColorId = ColorId(69);
    pub const WINDOW_TAB_BAR_SELECTED: ColorId = ColorId(70);
    pub const WINDOW_TAB_BAR_SELECTED_EDGE: ColorId = ColorId(71);
    pub const TOOL_TIP_BACKGROUND: ColorId = ColorId(72);
    pub const TOOL_TIP_SHADOW: ColorId = ColorId(73);
    pub const TOAST_SHADOW: ColorId = ColorId(74);
    /// Past the toolkit's own.
    pub const TOOLKIT_END: ColorId = ColorId(75);
    pub const APPLICATION_FIRST: ColorId = ColorId(1024);

    /// A program's own colour, `n` past [`ColorId::APPLICATION_FIRST`].
    pub const fn application(n: u16) -> ColorId {
        ColorId(1024 + n)
    }
}

/// How a colour is made.
#[derive(Copy, Clone, Debug)]
pub enum ColorRecipe {
    Fixed(Color),
    Same(ColorId),
    WithAlpha(ColorId, f64),
    Lighter(ColorId, f64),
    Darker(ColorId, f64),
    /// Made by a function from the theme's colours, as a program's colour
    /// that follows a style of its own.
    Function(fn(&ColorProvider) -> Color),
}

impl PartialEq for ColorRecipe {
    fn eq(&self, other: &Self) -> bool {
        use ColorRecipe::*;
        match (*self, *other) {
            (Fixed(a), Fixed(b)) => a == b,
            (Same(a), Same(b)) => a == b,
            (WithAlpha(a, x), WithAlpha(b, y)) | (Lighter(a, x), Lighter(b, y)) | (Darker(a, x), Darker(b, y)) => {
                a == b && x == y
            }
            (Function(a), Function(b)) => a as usize == b as usize,
            _ => false,
        }
    }
}

impl ColorRecipe {
    /// The colour the recipe makes in the current theme.
    pub fn resolve(self) -> Color {
        match self {
            ColorRecipe::Fixed(color) => color,
            recipe => ColorProvider::current().make(recipe),
        }
    }

    /// Set for a recipe made from a colour, which no theme changes.
    pub fn fixed_color(self) -> Option<Color> {
        match self {
            ColorRecipe::Fixed(color) => Some(color),
            _ => None,
        }
    }
}

/// Whether two optional recipes surely give the same colour in every theme:
/// both unset, or both the same fixed colour.
pub fn same_color(a: Option<ColorRecipe>, b: Option<ColorRecipe>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => a.fixed_color().is_some() && a.fixed_color() == b.fixed_color(),
        _ => false,
    }
}

impl From<Color> for ColorRecipe {
    fn from(color: Color) -> Self {
        ColorRecipe::Fixed(color)
    }
}

impl From<ColorId> for ColorRecipe {
    fn from(id: ColorId) -> Self {
        ColorRecipe::Same(id)
    }
}

/// `id`'s colour with `alpha` (0 to 1) instead of its own.
pub fn with_alpha(id: ColorId, alpha: f64) -> ColorRecipe {
    ColorRecipe::WithAlpha(id, alpha)
}

/// `id`'s colour, its HSV value multiplied by `factor`.
pub fn lighter(id: ColorId, factor: f64) -> ColorRecipe {
    ColorRecipe::Lighter(id, factor)
}

/// `id`'s colour, its HSV value divided by `factor`.
pub fn darker(id: ColorId, factor: f64) -> ColorRecipe {
    ColorRecipe::Darker(id, factor)
}

/// The recipes for one theme, as the mixers write them.
#[derive(Default)]
pub struct ColorMixer {
    recipes: HashMap<ColorId, ColorRecipe>,
}

impl ColorMixer {
    pub fn set(&mut self, id: ColorId, recipe: impl Into<ColorRecipe>) {
        self.recipes.insert(id, recipe.into());
    }
}

/// A program's mixer: adds or overrides recipes for a theme.
pub type Mixer = fn(&mut ColorMixer, &Theme);

thread_local! {
    static MIXERS: RefCell<Vec<Mixer>> = RefCell::new(vec![add_toolkit_colors]);
    // Resolved providers, light and dark, for the theme generation made in.
    static PROVIDERS: RefCell<[Option<(u64, Rc<ColorProvider>)>; 2]> = const { RefCell::new([None, None]) };
}

/// Shows a colour no mixer made, or one made from itself.
pub const PLACEHOLDER: Color = Color::rgb(0xFF00FF);

/// The resolved colours of one mode.
pub struct ColorProvider {
    theme: Theme,
    recipes: HashMap<ColorId, ColorRecipe>,
    cache: RefCell<HashMap<ColorId, Color>>,
}

impl ColorProvider {
    /// Adds a program's mixer, run after the toolkit's for every theme.
    pub fn add_mixer(mixer: Mixer) {
        MIXERS.with(|mixers| mixers.borrow_mut().push(mixer));
        PROVIDERS.with(|providers| *providers.borrow_mut() = [None, None]);
    }

    /// The colours of the current theme, in its mode.
    pub fn current() -> Rc<ColorProvider> {
        ColorProvider::for_mode(Theme::current().dark_mode)
    }

    /// The current theme's colours as they'd be in light or dark mode.
    pub fn for_mode(dark: bool) -> Rc<ColorProvider> {
        let generation = Theme::generation();
        PROVIDERS.with(|providers| {
            let mut providers = providers.borrow_mut();
            let slot = &mut providers[dark as usize];
            if let Some((made, provider)) = slot {
                if *made == generation {
                    return provider.clone();
                }
            }
            let mut theme = Theme::current();
            if theme.dark_mode != dark {
                // The other mode's colours with the rest of the appearance,
                // its accent too.
                let colors = if dark { Theme::dark() } else { Theme::light() };
                theme.dark_mode = dark;
                theme.background = colors.background;
                theme.second_background = colors.second_background;
                theme.alternate_background = colors.alternate_background;
                theme.text = colors.text;
                theme.disabled_text = colors.disabled_text;
            }
            let mut mixer = ColorMixer::default();
            MIXERS.with(|mixers| {
                for mix in mixers.borrow().iter() {
                    mix(&mut mixer, &theme);
                }
            });
            let provider =
                Rc::new(ColorProvider { theme, recipes: mixer.recipes, cache: RefCell::new(HashMap::new()) });
            *slot = Some((generation, provider.clone()));
            provider
        })
    }

    /// The colour `id` names; magenta for one no mixer made.
    pub fn get(&self, id: ColorId) -> Color {
        self.resolve(id, 0)
    }

    /// The theme the colours were made for.
    pub fn theme(&self) -> &Theme {
        &self.theme
    }

    pub fn dark_mode(&self) -> bool {
        self.theme.dark_mode
    }

    /// The colour a recipe makes with these colours.
    pub fn make(&self, recipe: ColorRecipe) -> Color {
        self.apply(recipe, 0)
    }

    fn resolve(&self, id: ColorId, depth: u32) -> Color {
        if let Some(color) = self.cache.borrow().get(&id) {
            return *color;
        }
        // A cycle of recipes, or none, shows as the placeholder.
        let color = match self.recipes.get(&id) {
            Some(recipe) if depth < 32 => self.apply(*recipe, depth + 1),
            Some(_) => {
                eprintln!("danphe-toolkit: colour {} is made from itself", id.0);
                PLACEHOLDER
            }
            None => {
                eprintln!("danphe-toolkit: no recipe for colour {}", id.0);
                PLACEHOLDER
            }
        };
        self.cache.borrow_mut().insert(id, color);
        color
    }

    fn apply(&self, recipe: ColorRecipe, depth: u32) -> Color {
        match recipe {
            ColorRecipe::Fixed(color) => color,
            ColorRecipe::Same(id) => self.resolve(id, depth),
            ColorRecipe::WithAlpha(id, alpha) => self.resolve(id, depth).with_alpha(alpha),
            ColorRecipe::Lighter(id, factor) => self.resolve(id, depth).lighter(factor),
            ColorRecipe::Darker(id, factor) => self.resolve(id, depth).darker(factor),
            ColorRecipe::Function(make) => make(self),
        }
    }
}

/// The colour `id` names in the current theme.
pub fn color(id: ColorId) -> Color {
    ColorProvider::current().get(id)
}

fn add_toolkit_colors(mixer: &mut ColorMixer, theme: &Theme) {
    let dark = theme.dark_mode;
    mixer.set(ColorId::BACKGROUND, theme.background);
    mixer.set(ColorId::SECOND_BACKGROUND, theme.second_background);
    mixer.set(ColorId::ALTERNATE_BACKGROUND, theme.alternate_background);
    mixer.set(ColorId::TEXT, theme.text);
    mixer.set(ColorId::DISABLED_TEXT, theme.disabled_text);
    mixer.set(ColorId::HIGHLIGHT, theme.highlight);
    mixer.set(ColorId::HIGHLIGHTED_TEXT, theme.highlighted_text);
    mixer.set(ColorId::DESTRUCTIVE_ACTION, if dark { ColorRecipe::from(Color::rgb(0xFF453A)) } else { ColorRecipe::from(Color::rgb(0xD92D20)) });
    mixer.set(ColorId::SEPARATOR, with_alpha(ColorId::DISABLED_TEXT, if dark { 0.3 } else { 0.1 }));
    mixer.set(ColorId::HEADER_SEPARATOR, with_alpha(ColorId::TEXT, if dark { 0.12 } else { 0.08 }));
    mixer.set(ColorId::ITEM_PRESSED, with_alpha(ColorId::TEXT, if dark { 0.05 } else { 0.1 }));
    mixer.set(ColorId::TRANSLUCENT_WINDOW_BACKGROUND, with_alpha(ColorId::BACKGROUND, if dark { 0.85 } else { 0.8 }));
    mixer.set(ColorId::TRANSLUCENT_WINDOW_BACKGROUND_INACTIVE, with_alpha(ColorId::BACKGROUND, if dark { 0.92 } else { 0.9 }));
    mixer.set(ColorId::BUTTON_BACKGROUND, ColorId::ALTERNATE_BACKGROUND);
    mixer.set(ColorId::BUTTON_BACKGROUND_HOVERED, if dark { ColorRecipe::from(lighter(ColorId::BUTTON_BACKGROUND, 1.2)) } else { ColorRecipe::from(darker(ColorId::BUTTON_BACKGROUND, 1.1)) });
    mixer.set(ColorId::BUTTON_BACKGROUND_PRESSED, if dark { ColorRecipe::from(lighter(ColorId::BUTTON_BACKGROUND, 1.1)) } else { ColorRecipe::from(darker(ColorId::BUTTON_BACKGROUND, 1.2)) });
    mixer.set(ColorId::BUTTON_FOCUS_RING, with_alpha(ColorId::HIGHLIGHT, 0.5));
    mixer.set(ColorId::COMBO_BOX_BACKGROUND, ColorId::ALTERNATE_BACKGROUND);
    mixer.set(ColorId::COMBO_BOX_BACKGROUND_PRESSED, if dark { ColorRecipe::from(lighter(ColorId::COMBO_BOX_BACKGROUND, 1.1)) } else { ColorRecipe::from(darker(ColorId::COMBO_BOX_BACKGROUND, 1.2)) });
    mixer.set(ColorId::COMBO_BOX_FOCUS_BORDER, ColorId::HIGHLIGHT);
    mixer.set(ColorId::ROW_COMBO_BOX_HOVERED, with_alpha(ColorId::TEXT, if dark { 0.08 } else { 0.06 }));
    mixer.set(ColorId::ROW_COMBO_BOX_OPEN, with_alpha(ColorId::TEXT, if dark { 0.12 } else { 0.1 }));
    mixer.set(ColorId::TOGGLE_BACKGROUND, ColorId::SECOND_BACKGROUND);
    mixer.set(ColorId::TOGGLE_BACKGROUND_CHECKED, ColorId::HIGHLIGHT);
    mixer.set(ColorId::TOGGLE_BORDER, with_alpha(ColorId::TEXT, if dark { 0.28 } else { 0.2 }));
    mixer.set(ColorId::TOGGLE_BORDER_CHECKED, darker(ColorId::HIGHLIGHT, 1.12));
    mixer.set(ColorId::TOGGLE_FOCUS_RING, with_alpha(ColorId::HIGHLIGHT, 0.35));
    mixer.set(ColorId::CHECK_BOX_INNER_EDGE, Color::WHITE.with_alpha(0.06));
    mixer.set(ColorId::CHECK_BOX_INNER_EDGE_CHECKED, Color::WHITE.with_alpha(0.18));
    mixer.set(ColorId::TOGGLE_MARK, ColorId::HIGHLIGHTED_TEXT);
    mixer.set(ColorId::SWITCH_TRACK, with_alpha(ColorId::TEXT, 0.2));
    mixer.set(ColorId::SWITCH_TRACK_ON, ColorId::HIGHLIGHT);
    mixer.set(ColorId::SWITCH_HANDLE, Color::WHITE);
    mixer.set(ColorId::SLIDER_TRACK, if dark { ColorRecipe::from(Color::WHITE.with_alpha(0.3)) } else { ColorRecipe::from(Color::BLACK.with_alpha(0.1)) });
    mixer.set(ColorId::SLIDER_TRACK_FILLED, ColorId::HIGHLIGHT);
    mixer.set(ColorId::SLIDER_TICK_MARK, if dark { ColorRecipe::from(Color::WHITE.with_alpha(0.55)) } else { ColorRecipe::from(Color::BLACK.with_alpha(0.35)) });
    mixer.set(ColorId::SLIDER_HANDLE, Color::WHITE);
    mixer.set(ColorId::SLIDER_HANDLE_PRESSED, Color::rgb(0xFAFAFA));
    mixer.set(ColorId::SLIDER_HANDLE_BORDER, Color::BLACK.with_alpha(0.04));
    mixer.set(ColorId::SLIDER_HANDLE_SHADOW, Color::BLACK.with_alpha(0.1));
    mixer.set(ColorId::SLIDER_HANDLE_SHADOW_PRESSED, Color::BLACK.with_alpha(0.15));
    mixer.set(ColorId::SEGMENTED_CONTROL_TRACK, if dark { ColorRecipe::from(Color::WHITE.with_alpha(0.06)) } else { ColorRecipe::from(Color::BLACK.with_alpha(0.04)) });
    mixer.set(ColorId::SEGMENTED_CONTROL_PLATE, if dark { ColorRecipe::from(lighter(ColorId::SECOND_BACKGROUND, 2.0)) } else { ColorRecipe::from(ColorRecipe::from(ColorId::SECOND_BACKGROUND)) });
    mixer.set(ColorId::SEGMENTED_CONTROL_PLATE_SHADOW, Color::BLACK.with_alpha(if dark { 0.18 } else { 0.12 }));
    mixer.set(ColorId::SEGMENTED_CONTROL_TEXT_PRESSED, with_alpha(ColorId::TEXT, 0.5));
    mixer.set(ColorId::SEGMENTED_TAB_BACKGROUND, ColorId::ALTERNATE_BACKGROUND);
    mixer.set(ColorId::SEGMENTED_TAB_PLATE_SHADOW, if dark { ColorRecipe::from(Color::BLACK.with_alpha(0.11)) } else { ColorRecipe::from(Color::TRANSPARENT) });
    mixer.set(ColorId::SCROLL_BAR_THUMB, if dark { ColorRecipe::from(Color::WHITE.with_alpha(0.5)) } else { ColorRecipe::from(Color::BLACK.with_alpha(0.4)) });
    mixer.set(ColorId::SCROLL_BAR_THUMB_DRAGGING, if dark { ColorRecipe::from(Color::WHITE.with_alpha(0.4)) } else { ColorRecipe::from(Color::BLACK.with_alpha(0.5)) });
    mixer.set(ColorId::TEXT_FIELD_PLACEHOLDER, with_alpha(ColorId::TEXT, 0.4));
    mixer.set(ColorId::TEXT_FIELD_FOCUS_RING, with_alpha(ColorId::HIGHLIGHT, 0.25));
    mixer.set(ColorId::ROUND_BUTTON_HOVERED, with_alpha(ColorId::TEXT, if dark { 0.12 } else { 0.11 }));
    mixer.set(ColorId::ROUND_BUTTON_PRESSED, with_alpha(ColorId::TEXT, if dark { 0.06 } else { 0.21 }));
    mixer.set(ColorId::HEADER_BUTTON_TINT, if dark { ColorRecipe::from(Color::WHITE) } else { ColorRecipe::from(Color::rgb(0x323238)) });
    mixer.set(ColorId::ALERT_BACKGROUND, if dark { ColorRecipe::from(ColorRecipe::from(Color::rgb(0x343434))) } else { ColorRecipe::from(ColorRecipe::from(ColorId::SECOND_BACKGROUND)) });
    mixer.set(ColorId::ALERT_TEXT, (if dark { Color::WHITE } else { Color::BLACK }).with_alpha(0.847));
    mixer.set(ColorId::DIALOG_BUTTON_BACKGROUND, (if dark { Color::WHITE } else { Color::BLACK }).with_alpha(0.0756));
    mixer.set(ColorId::DIALOG_BUTTON_BACKGROUND_PRESSED, (if dark { Color::WHITE } else { Color::BLACK }).with_alpha(0.165));
    mixer.set(ColorId::DIALOG_BUTTON_PROMINENT_TEXT, Color::WHITE);
    mixer.set(ColorId::DIALOG_BUTTON_DESTRUCTIVE_TEXT, Color::WHITE);
    mixer.set(ColorId::DIALOG_BUTTON_DESTRUCTIVE_BACKGROUND, if dark { ColorRecipe::from(Color::rgb(0xEC544C)) } else { ColorRecipe::from(Color::rgb(0xEB4C46)) });
    mixer.set(ColorId::DIALOG_BUTTON_FOCUS_RING, with_alpha(ColorId::HIGHLIGHT, 0.3));
    mixer.set(ColorId::MENU_HIGHLIGHT, with_alpha(ColorId::HIGHLIGHT, if dark { 0.82 } else { 0.9 }));
    mixer.set(ColorId::MENU_SEPARATOR, if dark { ColorRecipe::from(Color::WHITE.with_alpha(0.14)) } else { ColorRecipe::from(Color::BLACK.with_alpha(0.1)) });
    mixer.set(ColorId::MENU_DISABLED_TEXT, with_alpha(ColorId::TEXT, 0.4));
    mixer.set(ColorId::MENU_SHORTCUT_TEXT, with_alpha(ColorId::TEXT, 0.5));
    mixer.set(ColorId::MENU_ARROW, if dark { ColorRecipe::from(ColorId::TEXT) } else { ColorRecipe::from(ColorId::DISABLED_TEXT) });
    mixer.set(ColorId::MENU_ARROW_DISABLED, if dark { ColorRecipe::from(ColorId::MENU_DISABLED_TEXT) } else { ColorRecipe::from(ColorId::DISABLED_TEXT) });
    mixer.set(ColorId::MENU_SCROLL_INDICATOR, if dark { ColorRecipe::from(Color::WHITE.with_alpha(0.35)) } else { ColorRecipe::from(Color::BLACK.with_alpha(0.25)) });
    mixer.set(ColorId::WINDOW_TAB_BAR_TRACK, if dark { ColorRecipe::from(Color::WHITE.with_alpha(0.06)) } else { ColorRecipe::from(Color::BLACK.with_alpha(0.045)) });
    mixer.set(ColorId::WINDOW_TAB_BAR_SELECTED, Color::WHITE.with_alpha(if dark { 0.13 } else { 0.8 }));
    mixer.set(ColorId::WINDOW_TAB_BAR_SELECTED_EDGE, if dark { ColorRecipe::from(Color::TRANSPARENT) } else { ColorRecipe::from(Color::from_argb(0x0F000000)) });
    mixer.set(ColorId::TOOL_TIP_BACKGROUND, with_alpha(ColorId::SECOND_BACKGROUND, 0.95));
    mixer.set(ColorId::TOOL_TIP_SHADOW, Color::BLACK.with_alpha(0.15));
    mixer.set(ColorId::TOAST_SHADOW, Color::BLACK.with_alpha(0.14));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recipes_follow_the_theme() {
        let light = ColorProvider::for_mode(false);
        assert_eq!(light.get(ColorId::BACKGROUND), Color::rgb(0xF5F6FA));
        assert_eq!(light.get(ColorId::SEPARATOR), Color::rgb(0x64646E).with_alpha(0.1));
        assert_eq!(light.get(ColorId::BUTTON_BACKGROUND_HOVERED), Color::rgb(0xF2F4F5).darker(1.1));
        let dark = ColorProvider::for_mode(true);
        assert_eq!(dark.get(ColorId::HEADER_BUTTON_TINT), Color::WHITE);
        assert_eq!(dark.get(ColorId::APPLICATION_FIRST), PLACEHOLDER);
    }

    // As the C++ provider: the other mode keeps the appearance's accent and
    // everything but the five mode colours.
    #[test]
    fn the_other_mode_keeps_the_accent() {
        let mut theme = Theme::light();
        theme.highlight = Color::rgb(0xE5484D);
        theme.highlighted_text = Color::rgb(0x101010);
        Theme::set_current(theme);
        let dark = ColorProvider::for_mode(true);
        assert!(dark.dark_mode());
        assert_eq!(dark.get(ColorId::HIGHLIGHT), Color::rgb(0xE5484D));
        assert_eq!(dark.get(ColorId::TOGGLE_MARK), Color::rgb(0x101010));
        assert_eq!(dark.get(ColorId::BACKGROUND), Theme::dark().background);
        assert!(!ColorProvider::current().dark_mode());
        Theme::set_current(Theme::light());
    }

    fn half_the_text(colors: &ColorProvider) -> Color {
        colors.get(ColorId::TEXT).with_alpha(0.5)
    }

    #[test]
    fn functions_and_fixed_colours() {
        let provider = ColorProvider::for_mode(false);
        assert_eq!(provider.make(ColorRecipe::Function(half_the_text)), Color::rgb(0x323238).with_alpha(0.5));
        assert!(same_color(None, None));
        assert!(same_color(Some(Color::WHITE.into()), Some(Color::WHITE.into())));
        assert!(!same_color(Some(ColorId::TEXT.into()), Some(ColorId::TEXT.into())));
        assert!(!same_color(Some(Color::WHITE.into()), None));
        assert_eq!(ColorRecipe::from(ColorId::HIGHLIGHT).resolve(), Theme::current().highlight);
    }
}
