use rsm_css::AbsColor;
use rsm_gfx::Color;

/// Como `String::trim`, con los espacios de HTML.
pub(crate) fn trim(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_ascii_whitespace())
}

pub(crate) fn color(c: AbsColor) -> Color {
    let [r, g, b, a] = c.to_rgba8();
    Color::rgba(r, g, b, a)
}
