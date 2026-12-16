//! Colores de la interfaz: claro, oscuro e incognito.

use rsm_gfx::Color;

const fn c(rgb: u32) -> Color {
    Color::rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

const fn ca(rgb: u32, a: u8) -> Color {
    Color::rgba((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8, a)
}

#[derive(Clone, Copy, Debug)]
pub struct Theme {
    pub dark: bool,
    pub frame: Color,
    pub frame_inactive: Color,
    pub tab_hover: Color,
    pub tab_text: Color,
    pub tab_text_inactive: Color,
    pub toolbar: Color,
    pub icon: Color,
    pub icon_disabled: Color,
    pub button_hover: Color,
    pub button_pressed: Color,
    pub omnibox: Color,
    pub omnibox_hover: Color,
    pub text: Color,
    pub text_dim: Color,
    pub separator: Color,
    pub accent: Color,
    pub on_accent: Color,
    pub selection: Color,
    pub menu: Color,
    pub menu_hover: Color,
    pub row_selected: Color,
    pub shadow: Color,
    pub content: Color,
    pub danger: Color,
    pub warning: Color,
    pub focus_ring: Color,
    pub link: Color,
    pub card: Color,
    pub status: Color,
}

pub const LIGHT: Theme = Theme {
    dark: false,
    frame: c(0xDFE3E7),
    frame_inactive: c(0xEBEEF1),
    tab_hover: c(0xEAEDF1),
    tab_text: c(0x1F1F1F),
    tab_text_inactive: c(0x474747),
    toolbar: c(0xFFFFFF),
    icon: c(0x474747),
    icon_disabled: c(0xB4B7BA),
    button_hover: ca(0x1F1F1F, 0x14),
    button_pressed: ca(0x1F1F1F, 0x26),
    omnibox: c(0xEEF1F4),
    omnibox_hover: c(0xE3E7EB),
    text: c(0x1F1F1F),
    text_dim: c(0x5E5E5E),
    separator: c(0xC7CACD),
    accent: c(0x0B57D0),
    on_accent: c(0xFFFFFF),
    selection: ca(0x0B57D0, 0x40),
    menu: c(0xFFFFFF),
    menu_hover: c(0xE9EBEE),
    row_selected: c(0xD3E3FD),
    shadow: ca(0x000000, 0x40),
    content: c(0xFFFFFF),
    danger: c(0xB3261E),
    warning: c(0xA15C00),
    focus_ring: c(0x0B57D0),
    link: c(0x0B57D0),
    card: c(0xF3F5F7),
    status: c(0xF1F3F4),
};

pub const DARK: Theme = Theme {
    dark: true,
    frame: c(0x1F2023),
    frame_inactive: c(0x2A2B2E),
    tab_hover: c(0x2A2B2E),
    tab_text: c(0xE3E3E3),
    tab_text_inactive: c(0xB9BBBE),
    toolbar: c(0x35363A),
    icon: c(0xC7C7C7),
    icon_disabled: c(0x6E7073),
    button_hover: ca(0xFFFFFF, 0x18),
    button_pressed: ca(0xFFFFFF, 0x28),
    omnibox: c(0x26272A),
    omnibox_hover: c(0x2E2F33),
    text: c(0xE3E3E3),
    text_dim: c(0xA8ABAF),
    separator: c(0x4A4B4F),
    accent: c(0xA8C7FA),
    on_accent: c(0x062E6F),
    selection: ca(0xA8C7FA, 0x50),
    menu: c(0x2C2D30),
    menu_hover: c(0x3C3D41),
    row_selected: c(0x2F4C7A),
    shadow: ca(0x000000, 0x80),
    content: c(0x202124),
    danger: c(0xF2B8B5),
    warning: c(0xFDD663),
    focus_ring: c(0xA8C7FA),
    link: c(0xA8C7FA),
    card: c(0x2C2D30),
    status: c(0x35363A),
};

pub const INCOGNITO: Theme = Theme {
    frame: c(0x17181A),
    frame_inactive: c(0x222326),
    tab_hover: c(0x26272A),
    toolbar: c(0x2E2F33),
    omnibox: c(0x1E1F22),
    omnibox_hover: c(0x26272A),
    menu: c(0x2E2F33),
    content: c(0x2E2F33),
    ..DARK
};
