//! Couch Cue desktop design tokens: warm-paper & forest-green light palette
//! plus a matching warm forest-charcoal dark palette for system dark mode / Mica.

use std::sync::LazyLock;

use rune::{Color, Family, TextStyle, hex};

pub struct Colors {
    pub bg: Color,
    pub surface: Color,
    pub surface_hover: Color,
    pub card: Color,
    pub qr_card: Color,
    pub input_disabled: Color,
    pub green: Color,
    pub primary_fill: Color,
    pub primary_hover: Color,
    pub on_primary: Color,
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
    pub danger_hover: Color,
    pub progress_track: Color,
    pub progress_fill: Color,
    pub badge_bg: Color,
    pub badge_text: Color,
    pub badge_muted_bg: Color,
    pub badge_muted_text: Color,
    pub poster_bg: Color,
    pub sleeve_movie: Color,
    pub sleeve_tv: Color,
    pub sleeve_error: Color,
    pub sleeve_fg: Color,
    pub sleeve_strip_bg: Color,
    pub sleeve_strip_error_bg: Color,
    pub sleeve_strip_fg: Color,
    pub focus_ring: Color,
    pub selection: Color,
}

fn c(s: &str) -> Color {
    hex(s).expect("valid hex color")
}

static LIGHT: LazyLock<Colors> = LazyLock::new(|| Colors {
    bg: c("#f6f5ef"),
    surface: c("#eeefe6"),
    surface_hover: c("#e1e5d8"),
    card: c("#ffffff"),
    qr_card: c("#ffffff"),
    input_disabled: c("#f2f1ea"),
    green: c("#203b2d"),
    primary_fill: c("#203b2d"),
    primary_hover: c("#36533c"),
    on_primary: c("#ffffff"),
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
    danger_hover: c("#f2dad0"),
    progress_track: c("#e5e8dd"),
    progress_fill: c("#678054"),
    badge_bg: c("#e7ecde"),
    badge_text: c("#203b2d"),
    badge_muted_bg: c("#e8e9e1"),
    badge_muted_text: c("#4e564b"),
    poster_bg: c("#e5e7dc"),
    sleeve_movie: c("#203b2d"),
    sleeve_tv: c("#3d4f3b"),
    sleeve_error: c("#683223"),
    sleeve_fg: c("#f4f6f1"),
    sleeve_strip_bg: c("#203b2d"),
    sleeve_strip_error_bg: c("#743929"),
    sleeve_strip_fg: c("#f4f6f1"),
    focus_ring: c("#da653c"),
    selection: c("#203b2d"),
});

static DARK: LazyLock<Colors> = LazyLock::new(|| Colors {
    bg: c("#181d1a"),
    surface: c("#232a25"),
    surface_hover: c("#2d3630"),
    card: c("#1f2621"),
    qr_card: c("#ffffff"),
    input_disabled: c("#1b211d"),
    green: c("#e8efe6"),
    primary_fill: c("#3c684e"),
    primary_hover: c("#4a7d5f"),
    on_primary: c("#f6f8f4"),
    secondary_hover: c("#2a332d"),
    muted: c("#a1aba0"),
    border: c("#2e3731"),
    border_card: c("#343f38"),
    border_input: c("#3f4c43"),
    dot_online: c("#7ca66c"),
    dot_starting: c("#cdb06f"),
    error_text: c("#f29c85"),
    error_bg: c("#341f1a"),
    error_border: c("#6e392c"),
    danger_hover: c("#472922"),
    progress_track: c("#2d3630"),
    progress_fill: c("#7ca66c"),
    badge_bg: c("#29372c"),
    badge_text: c("#d8e8d6"),
    badge_muted_bg: c("#2b322d"),
    badge_muted_text: c("#b5beb3"),
    poster_bg: c("#232a25"),
    sleeve_movie: c("#294535"),
    sleeve_tv: c("#344636"),
    sleeve_error: c("#55281d"),
    sleeve_fg: c("#f2f6ef"),
    sleeve_strip_bg: c("#28362c"),
    sleeve_strip_error_bg: c("#5e2c20"),
    sleeve_strip_fg: c("#e5efe3"),
    focus_ring: c("#e87a52"),
    selection: c("#7ca66c"),
});

pub fn palette(dark: bool) -> &'static Colors {
    if dark { &DARK } else { &LIGHT }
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
pub const BRAND_BOLD_COMPACT: TextStyle = TextStyle::new(17.0, 650.0)
    .family(SANS)
    .tracking(-0.5)
    .lh(21.0);
pub const BRAND_REGULAR_COMPACT: TextStyle = TextStyle::new(17.0, 400.0)
    .family(SANS)
    .tracking(-0.5)
    .lh(21.0);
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
pub const CODE: TextStyle = TextStyle::new(24.0, 600.0)
    .family(SANS)
    .tracking(2.5)
    .lh(28.0);
pub const CODE_COMPACT: TextStyle = TextStyle::new(20.0, 600.0)
    .family(SANS)
    .tracking(2.0)
    .lh(24.0);

pub const LINK: TextStyle = TextStyle::new(11.5, 400.0).family(SANS).lh(16.0);

pub const DROPDOWN_ITEM: TextStyle = TextStyle::new(12.5, 400.0).family(SANS).lh(18.0);
pub const DROPDOWN_ITEM_ACTIVE: TextStyle = TextStyle::new(12.5, 600.0).family(SANS).lh(18.0);

pub const STAT_VALUE: TextStyle = TextStyle::new(19.0, 600.0).family(SANS).lh(24.0);
pub const CARD_TITLE: TextStyle = TextStyle::new(13.5, 600.0).family(SANS).lh(19.0);
pub const BADGE: TextStyle = TextStyle::new(10.5, 600.0).family(SANS).lh(14.0);
pub const SLEEVE_KIND: TextStyle = TextStyle::new(8.0, 600.0)
    .family(SANS)
    .tracking(0.6)
    .lh(11.0);
pub const SLEEVE_ICON: TextStyle = TextStyle::new(16.0, 500.0).family(SANS).lh(18.0);
pub const SLEEVE_RES: TextStyle = TextStyle::new(9.0, 700.0)
    .family(SANS)
    .tracking(0.3)
    .lh(11.0);
pub const BUTTON_COMPACT: TextStyle = TextStyle::new(11.5, 500.0).family(SANS).lh(15.0);
