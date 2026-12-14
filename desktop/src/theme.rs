//! Couch Cue desktop design tokens matching the warm-paper & forest-green palette.

use std::sync::LazyLock;

use rune::{Color, Family, TextStyle, hex};

pub struct Colors {
    pub bg: Color,
    pub surface: Color,
    pub surface_hover: Color,
    pub white: Color,
    pub input_disabled: Color,
    pub green: Color,
    pub green_hover: Color,
    pub secondary_hover: Color,
    pub muted: Color,
    pub border: Color,
    pub border_card: Color,
    pub border_input: Color,
    pub dot_online: Color,
    pub dot_starting: Color,
    pub error_text: Color,
    pub error_bg: Color,
    pub error_border: Color,
    pub focus_ring: Color,
    pub selection: Color,
}

fn c(s: &str) -> Color {
    hex(s).expect("valid hex color")
}

static COLORS: LazyLock<Colors> = LazyLock::new(|| Colors {
    bg: c("#f6f5ef"),
    surface: c("#eeefe6"),
    surface_hover: c("#e1e5d8"),
    white: c("#ffffff"),
    input_disabled: c("#f2f1ea"),
    green: c("#203b2d"),
    green_hover: c("#36533c"),
    secondary_hover: c("#e5e8db"),
    muted: c("#737b6f"),
    border: c("#dedfd5"),
    border_card: c("#daded1"),
    border_input: c("#cbd1c0"),
    dot_online: c("#69875c"),
    dot_starting: c("#b49b65"),
    error_text: c("#a34229"),
    error_bg: c("#f8e9e1"),
    error_border: c("#dfb4a3"),
    focus_ring: c("#da653c"),
    selection: c("#203b2d"),
});

pub fn colors() -> &'static Colors {
    &COLORS
}

pub const SANS: Family = Family::Named("Segoe UI");
pub const SERIF: Family = Family::Named("Georgia");

pub const BRAND_BOLD: TextStyle = TextStyle::new(22.0, 650.0)
    .family(SANS)
    .tracking(-0.7)
    .lh(26.0);
pub const BRAND_REGULAR: TextStyle = TextStyle::new(22.0, 400.0)
    .family(SANS)
    .tracking(-0.7)
    .lh(26.0);
pub const BRAND_SUP: TextStyle = TextStyle::new(9.5, 400.0).family(SANS).lh(12.0);

pub const STATUS: TextStyle = TextStyle::new(11.5, 400.0).family(SANS).lh(16.0);
pub const NAV_TAB: TextStyle = TextStyle::new(13.0, 400.0).family(SANS).lh(18.0);
pub const NAV_TAB_ACTIVE: TextStyle = TextStyle::new(13.0, 600.0).family(SANS).lh(18.0);

pub const CONNECT_H1: TextStyle = TextStyle::new(30.0, 400.0)
    .family(SERIF)
    .tracking(-0.7)
    .lh(34.5);
pub const CONNECT_H1_COMPACT: TextStyle = TextStyle::new(23.0, 400.0)
    .family(SERIF)
    .tracking(-0.5)
    .lh(26.0);

pub const SETTINGS_H2: TextStyle = TextStyle::new(30.0, 400.0)
    .family(SERIF)
    .tracking(-0.4)
    .lh(36.0);
pub const SETTINGS_H3: TextStyle = TextStyle::new(15.0, 600.0).family(SANS).lh(21.0);

pub const BODY: TextStyle = TextStyle::new(12.5, 400.0).family(SANS).lh(20.0);
pub const BODY_STRONG: TextStyle = TextStyle::new(12.5, 600.0).family(SANS).lh(20.0);
pub const SMALL: TextStyle = TextStyle::new(11.5, 400.0).family(SANS).lh(18.0);
pub const LABEL: TextStyle = TextStyle::new(12.0, 600.0).family(SANS).lh(17.0);
pub const INPUT: TextStyle = TextStyle::new(13.0, 400.0).family(SANS).lh(18.0);
pub const BUTTON: TextStyle = TextStyle::new(12.5, 500.0).family(SANS).lh(16.0);
pub const BUTTON_PRIMARY: TextStyle = TextStyle::new(12.5, 600.0).family(SANS).lh(16.0);

pub const EYEBROW: TextStyle = TextStyle::new(9.5, 650.0)
    .family(SANS)
    .tracking(1.3)
    .lh(13.0);
pub const CODE: TextStyle = TextStyle::new(28.0, 600.0)
    .family(SANS)
    .tracking(3.0)
    .lh(34.0);
pub const CODE_COMPACT: TextStyle = TextStyle::new(24.0, 600.0)
    .family(SANS)
    .tracking(2.5)
    .lh(29.0);

pub const LINK: TextStyle = TextStyle::new(11.5, 400.0).family(SANS).lh(16.0);
pub const FOOTER: TextStyle = TextStyle::new(10.5, 400.0).family(SANS).lh(16.0);

pub const DROPDOWN_ITEM: TextStyle = TextStyle::new(12.5, 400.0).family(SANS).lh(18.0);
pub const DROPDOWN_ITEM_ACTIVE: TextStyle = TextStyle::new(12.5, 600.0).family(SANS).lh(18.0);
