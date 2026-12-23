//! Utilidades: conversion de colores, y las URL `data:` de `rsm-url`.

use rsm_css::AbsColor;
use rsm_gfx::Color;

pub(crate) use rsm_url::data::{base64, data_url};

// Recortes y espacios de texto, en `rsm-editing` (los usa la edicion de formularios).
pub(crate) use rsm_editing::util::{collapse, trim, truncate};

pub(crate) fn color(c: AbsColor) -> Color {
    let [r, g, b, a] = c.to_rgba8();
    Color::rgba(r, g, b, a)
}
