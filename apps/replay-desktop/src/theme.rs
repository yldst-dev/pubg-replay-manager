use std::borrow::Cow;

use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Theme, ThemeMode};
use gpui_kit::*;

pub const APP_FONT_FAMILY: &str = "Pretendard";

const PRETENDARD_REGULAR: &[u8] = include_bytes!("../assets/fonts/Pretendard-Regular.ttf");
const PRETENDARD_MEDIUM: &[u8] = include_bytes!("../assets/fonts/Pretendard-Medium.ttf");
const PRETENDARD_SEMIBOLD: &[u8] = include_bytes!("../assets/fonts/Pretendard-SemiBold.ttf");
const PRETENDARD_BOLD: &[u8] = include_bytes!("../assets/fonts/Pretendard-Bold.ttf");

/// Adobe Spectrum / Premiere Pro Dark palette matching the Figma Component Kit tokens.
#[derive(Debug, Clone, Copy)]
pub struct AppPalette {
    pub bg_deep: Hsla,
    pub bg_panel: Hsla,
    pub bg_elevated: Hsla,
    pub bg_hover: Hsla,
    pub bg_selected: Hsla,
    pub bg_status_bar: Hsla,
    pub border_subtle: Hsla,
    pub border_strong: Hsla,
    pub text_primary: Hsla,
    pub text_secondary: Hsla,
    pub text_muted: Hsla,
    pub accent_blue: Hsla,
    pub accent_blue_soft: Hsla,
    pub accent_blue_text: Hsla,
    pub accent_amber: Hsla,
    pub accent_amber_soft: Hsla,
    pub accent_amber_border: Hsla,
    pub status_green: Hsla,
    pub status_teal: Hsla,
    pub status_red: Hsla,
}

impl AppPalette {
    pub fn adobe_dark() -> Self {
        Self {
            bg_deep: rgb(0x161618).into(),
            bg_panel: rgb(0x1E1E20).into(),
            bg_elevated: rgb(0x262629).into(),
            bg_hover: rgb(0x2D2D31).into(),
            bg_selected: rgb(0x1B2F4A).into(),
            bg_status_bar: rgb(0x1A1A1C).into(),
            border_subtle: rgb(0x2D2D31).into(),
            border_strong: rgb(0x3D3D43).into(),
            text_primary: rgb(0xEDEDEF).into(),
            text_secondary: rgb(0xA4A4AC).into(),
            text_muted: rgb(0x707078).into(),
            accent_blue: rgb(0x2B7CE9).into(),
            accent_blue_soft: rgb(0x1D3554).into(),
            accent_blue_text: rgb(0x7AB8FF).into(),
            accent_amber: rgb(0xE5A31A).into(),
            accent_amber_soft: rgb(0x3A2D12).into(),
            accent_amber_border: rgb(0x8E6919).into(),
            status_green: rgb(0x22C55E).into(),
            status_teal: rgb(0x2DD4BF).into(),
            status_red: rgb(0xEF5350).into(),
        }
    }
}

pub fn palette() -> AppPalette {
    AppPalette::adobe_dark()
}

/// Registers bundled Pretendard weights into GPUI's in-memory DirectWrite font set
/// whenever Pretendard is not already installed on the host OS.
pub fn ensure_pretendard_loaded(cx: &mut App) {
    let installed = cx
        .text_system()
        .all_font_names()
        .iter()
        .any(|name| name.eq_ignore_ascii_case(APP_FONT_FAMILY));
    if !installed {
        let _ = cx.text_system().add_fonts(vec![
            Cow::Borrowed(PRETENDARD_REGULAR),
            Cow::Borrowed(PRETENDARD_MEDIUM),
            Cow::Borrowed(PRETENDARD_SEMIBOLD),
            Cow::Borrowed(PRETENDARD_BOLD),
        ]);
    }
}

/// Applies Adobe Spectrum Dark color tokens and enforces global Pretendard typography.
pub fn apply_adobe_theme(cx: &mut App) {
    ensure_pretendard_loaded(cx);
    Theme::change(ThemeMode::Dark, None, cx);
    let p = palette();
    let theme = Theme::global_mut(cx);
    theme.font_family = APP_FONT_FAMILY.into();
    theme.radius = px(0.0);
    theme.radius_lg = px(0.0);
    theme.colors.background = p.bg_deep;
    theme.colors.foreground = p.text_primary;
    theme.colors.muted = p.bg_elevated;
    theme.colors.muted_foreground = p.text_muted;
    theme.colors.border = p.border_strong;
    theme.colors.input = p.border_strong;
    theme.colors.ring = p.accent_blue;
    theme.colors.primary = p.accent_blue;
    theme.colors.primary_foreground = rgb(0xFFFFFF).into();
    theme.colors.secondary = p.bg_elevated;
    theme.colors.secondary_foreground = p.text_primary;
    theme.colors.accent = p.bg_hover;
    theme.colors.accent_foreground = p.text_primary;
    theme.colors.popover = p.bg_panel;
    theme.colors.popover_foreground = p.text_primary;
    theme.colors.title_bar = p.bg_status_bar;
    theme.colors.title_bar_border = p.border_subtle;
}

/// Renders a crisp bundled Lucide vector SVG icon with exact pixel size and tint.
pub fn ui_icon(name: IconName, size_px: f32, color: Hsla) -> impl IntoElement {
    Icon::new(name).size(px(size_px)).text_color(color)
}

/// Inline 270-degree arc SVG so loading spinners never depend on external icon path resolution.
const SPINNER_ARC_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="3" stroke-linecap="round"><path d="M21 12a9 9 0 1 1-6.219-8.56"/></svg>"##;

/// Renders a crisp GPU-composited rotating loading spinner driven directly by GPUI's scene clock.
pub fn ui_spinner(size_px: f32, color: Hsla) -> impl IntoElement {
    svg()
        .data(SPINNER_ARC_SVG)
        .flex_shrink_0()
        .size(px(size_px))
        .text_color(color)
        .with_timed_transformation(TimedTransformation::rotation(
            std::time::Duration::from_millis(750),
            Transformation::default(),
        ))
}

pub fn format_bytes_human(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}
