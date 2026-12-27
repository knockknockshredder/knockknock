//! The one theme: colors, sizes and fonts of the approved design.

use gpui_kit::base::input::CursorBlink;
use gpui_kit::component::scroll::ScrollbarMode;
use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{px, App, Pixels, Rgba};

const fn hex(rgb: u32) -> Rgba {
    Rgba {
        r: ((rgb >> 16) & 0xff) as f32 / 255.,
        g: ((rgb >> 8) & 0xff) as f32 / 255.,
        b: (rgb & 0xff) as f32 / 255.,
        a: 1.,
    }
}

const fn alpha(color: Rgba, a: f32) -> Rgba {
    Rgba { a, ..color }
}

pub const BLACK: Rgba = hex(0x000000);
pub const CHROME: Rgba = hex(0x0A0A0A);
pub const TERMINAL: Rgba = hex(0x070707);
pub const PANEL: Rgba = hex(0x050505);
pub const HAIRLINE: Rgba = hex(0x1C1C1C);
pub const ROW_LINE: Rgba = hex(0x151515);
pub const ROW_HOVER: Rgba = hex(0x161616);
pub const SECTION: Rgba = hex(0x141414);
pub const SELECTED: Rgba = hex(0x1C1C1C);
pub const DIM: Rgba = hex(0x171717);
pub const DIM_HOVER: Rgba = hex(0x343434);
pub const STEP_OFF: Rgba = hex(0x2A2A2A);
pub const FIELD_LINE: Rgba = hex(0x333333);
pub const FRAME_LINE: Rgba = hex(0x4A4A4A);
pub const BUTTON_LINE: Rgba = hex(0x5A5A5A);
pub const CHECK_LINE: Rgba = hex(0x7A7A7A);
pub const LOG_NUMBER: Rgba = hex(0x7E7E7E);
pub const STEP_DONE: Rgba = hex(0x8A8A8A);
pub const LOG_TEXT: Rgba = hex(0x8E8E8E);
pub const MUTED: Rgba = hex(0x9C9C9C);
pub const GONE_TEXT: Rgba = hex(0x858585);
pub const SOFT: Rgba = hex(0xDADADA);
pub const TEXT: Rgba = hex(0xF4F4F4);
pub const WHITE: Rgba = hex(0xFFFFFF);
/// Red is only for errors and for confirming a deletion.
pub const ERROR: Rgba = hex(0xFF6B85);
pub const MAP_NOT_DELETED: Rgba = hex(0xFF3355);
pub const MAP_MAY_REMAIN: Rgba = hex(0x7A1E34);
/// Files overwritten/checked but not yet reported with a final result.
pub const MAP_AWAITING: Rgba = hex(0x5E5E5E);
pub const MAY_REMAIN_TEXT: Rgba = hex(0xFF93A6);
pub const BUTTON_TOP: Rgba = hex(0x2A2A2A);
pub const BUTTON_BOTTOM: Rgba = hex(0x191919);
pub const CHECK_TOP: Rgba = hex(0x242424);
pub const CHECK_BOTTOM: Rgba = hex(0x161616);
/// Over the window while a dialog is open.
pub const SHADE: Rgba = alpha(BLACK, 0.76);
/// The box that asks to confirm a reset, and its red button.
pub const RESET_PANEL: Rgba = hex(0x111111);
pub const RED_TOP: Rgba = hex(0xC4122F);
pub const RED_BOTTOM: Rgba = hex(0x84091D);
pub const RED_LINE: Rgba = hex(0xFF8A7A);

/// Colors of the steps of the running file.
pub const STEP_CYAN: Rgba = hex(0x8AF3FF);
pub const BLUE: Rgba = hex(0x9AA8FF);
pub const STEP_PINK: Rgba = hex(0xFF9BE8);
pub const PEACH: Rgba = hex(0xFFC98A);

/// The steel blue and warm gray of the shimmer's band edges, as the check mark
/// draws them.
pub const CYAN: Rgba = hex(0x9FB4CC);
pub const PINK: Rgba = hex(0xCBBBAA);

/// The two halves of the main button's glow.
pub const GLOW_CYAN: Rgba = alpha(MUTED, 0.2);
pub const GLOW_PINK: Rgba = alpha(MUTED, 0.2);

pub const FONT: &str = "Geist";
pub const MONO: &str = "Geist Mono";

pub const TEXT_SIZE: Pixels = px(15.);
pub const TITLE_HEIGHT: Pixels = px(40.);
pub const SIDEBAR_WIDTH: Pixels = px(232.);
pub const ROW_HEIGHT: Pixels = px(46.);
pub const LOG_ROW_HEIGHT: Pixels = px(24.);
pub const FOOTER_HEIGHT: Pixels = px(88.);
/// Below this window height the heading and map shrink so rows stay visible.
pub const SHORT_WINDOW: Pixels = px(740.);

/// Makes the kit's components (inputs, menus, tabs, scrollbars) use the design.
pub fn apply(cx: &mut App) {
    Theme::change(ThemeMode::Dark, None, cx);
    Theme::update(cx, |theme| {
        theme.font_family = FONT.into();
        theme.mono_font_family = MONO.into();
        theme.font_size = TEXT_SIZE;
        theme.radius = px(6.);
        theme.radius_lg = px(8.);
        // A blinking caret would repaint the window while the pointer rests.
        theme.cursor_blink = CursorBlink::steady();
        // The default mode fades the bar out two seconds after a scroll, which
        // draws frames while the pointer rests.
        theme.scrollbar_mode = ScrollbarMode::Hover;
        let colors = &mut theme.colors;
        colors.background = BLACK.into();
        colors.foreground = TEXT.into();
        colors.border = HAIRLINE.into();
        colors.input = FIELD_LINE.into();
        colors.ring = WHITE.into();
        colors.caret = TEXT.into();
        colors.muted_foreground = MUTED.into();
        colors.popover = SECTION.into();
        colors.popover_foreground = TEXT.into();
        colors.accent = SELECTED.into();
        colors.accent_foreground = TEXT.into();
        colors.title_bar = CHROME.into();
        colors.title_bar_border = HAIRLINE.into();
        colors.tab_foreground = MUTED.into();
        colors.tab_active_foreground = TEXT.into();
        colors.primary = SOFT.into();
        colors.scrollbar = alpha(BLACK, 0.).into();
        colors.scrollbar_thumb = FIELD_LINE.into();
        colors.scrollbar_thumb_hover = BUTTON_LINE.into();
    });
}
