//! Iconos vectoriales propios, dibujados en una caja de 20x20 unidades.

use rsm_gfx::{Builder, Color, FillRule, LineCap, LineJoin, Path, Point, Rect, Stroke, Transform};
use std::f32::consts::PI;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Back,
    Forward,
    Reload,
    Close,
    Home,
    Star,
    StarFilled,
    Menu,
    Plus,
    Tune,
    Info,
    Warning,
    Lock,
    Download,
    Search,
    Globe,
    ZoomIn,
    ZoomOut,
    Incognito,
    Minimize,
    Maximize,
    Restore,
    WinClose,
    ChevronUp,
    ChevronDown,
    ChevronRight,
    Folder,
    Document,
    History,
    Bookmark,
    Settings,
    Check,
    NewWindow,
    SadPage,
    Fullscreen,
    Trash,
    Pin,
    /// La pagina esta usando la ubicacion.
    Location,
    Sound,
    SoundOff,
    /// Cookies de terceros permitidas en el sitio.
    Eye,
    /// Cookies de terceros bloqueadas en el sitio.
    EyeOff,
    Play,
    Pause,
    /// Volver a la pestana desde la ventana flotante.
    BackToTab,
}

fn stroke(w: f32) -> Stroke {
    Stroke { width: w, cap: LineCap::Round, join: LineJoin::Round, ..Stroke::default() }
}

fn poly(points: &[(f32, f32)], close: bool) -> Path {
    let mut p = Path::new();
    for (i, &(x, y)) in points.iter().enumerate() {
        if i == 0 {
            p.move_to(x, y);
        } else {
            p.line_to(x, y);
        }
    }
    if close {
        p.close();
    }
    p
}

fn circle(cx: f32, cy: f32, r: f32) -> Path {
    Path::ellipse(Point::new(cx, cy), r, r)
}

fn arc(cx: f32, cy: f32, r: f32, start: f32, sweep: f32) -> Path {
    let mut p = Path::new();
    p.arc(Point::new(cx, cy), r, r, start, sweep, false);
    p
}

fn star(cx: f32, cy: f32, ro: f32, ri: f32) -> Path {
    let pts: Vec<(f32, f32)> = (0..10)
        .map(|i| {
            let a = -PI / 2.0 + i as f32 * PI / 5.0;
            let r = if i % 2 == 0 { ro } else { ri };
            (cx + r * a.cos(), cy + r * a.sin())
        })
        .collect();
    poly(&pts, true)
}

/// Dibuja `icon` ocupando `r` con color `col`.
pub fn draw(b: &mut Builder, icon: Icon, r: Rect, col: Color) {
    let s = r.w.min(r.h) / 20.0;
    b.push_transform(Transform::translate(r.x + (r.w - 20.0 * s) / 2.0, r.y + (r.h - 20.0 * s) / 2.0).pre(&Transform::scale(s, s)));
    let sw = 1.7;
    let st = |b: &mut Builder, p: Path| {
        b.stroke_path(p, stroke(sw), col);
    };
    match icon {
        Icon::Back => {
            st(b, poly(&[(16.0, 10.0), (4.0, 10.0)], false));
            st(b, poly(&[(9.5, 4.5), (4.0, 10.0), (9.5, 15.5)], false));
        }
        Icon::Forward => {
            st(b, poly(&[(4.0, 10.0), (16.0, 10.0)], false));
            st(b, poly(&[(10.5, 4.5), (16.0, 10.0), (10.5, 15.5)], false));
        }
        Icon::Reload => {
            st(b, arc(10.0, 10.0, 6.0, -PI * 0.25, PI * 1.6));
            b.fill_path(poly(&[(12.2, 2.4), (17.2, 3.6), (14.6, 8.2)], true), FillRule::NonZero, col);
        }
        Icon::Close => {
            st(b, poly(&[(5.0, 5.0), (15.0, 15.0)], false));
            st(b, poly(&[(15.0, 5.0), (5.0, 15.0)], false));
        }
        Icon::WinClose => {
            let t = stroke(1.0);
            b.stroke_path(poly(&[(5.0, 5.0), (15.0, 15.0)], false), t.clone(), col);
            b.stroke_path(poly(&[(15.0, 5.0), (5.0, 15.0)], false), t, col);
        }
        Icon::Minimize => {
            b.stroke_path(poly(&[(5.0, 10.0), (15.0, 10.0)], false), stroke(1.0), col);
        }
        Icon::Maximize => {
            b.stroke_path(Path::rect(Rect::new(5.0, 5.0, 10.0, 10.0)), Stroke { width: 1.0, ..Stroke::default() }, col);
        }
        Icon::Restore => {
            let t = Stroke { width: 1.0, ..Stroke::default() };
            b.stroke_path(Path::rect(Rect::new(5.0, 7.0, 8.0, 8.0)), t.clone(), col);
            b.stroke_path(poly(&[(7.0, 7.0), (7.0, 5.0), (15.0, 5.0), (15.0, 13.0), (13.0, 13.0)], false), t, col);
        }
        Icon::Home => {
            st(b, poly(&[(3.0, 10.0), (10.0, 3.5), (17.0, 10.0)], false));
            st(b, poly(&[(5.5, 8.5), (5.5, 16.5), (14.5, 16.5), (14.5, 8.5)], false));
            st(b, poly(&[(8.5, 16.5), (8.5, 12.0), (11.5, 12.0), (11.5, 16.5)], false));
        }
        Icon::Star => st(b, star(10.0, 10.5, 7.5, 3.3)),
        Icon::StarFilled => {
            b.fill_path(star(10.0, 10.5, 7.8, 3.5), FillRule::NonZero, col);
        }
        Icon::Menu => {
            for y in [4.5, 10.0, 15.5] {
                b.fill_path(circle(10.0, y, 1.6), FillRule::NonZero, col);
            }
        }
        Icon::Plus => {
            st(b, poly(&[(10.0, 4.0), (10.0, 16.0)], false));
            st(b, poly(&[(4.0, 10.0), (16.0, 10.0)], false));
        }
        Icon::Tune => {
            st(b, poly(&[(3.0, 6.5), (17.0, 6.5)], false));
            st(b, poly(&[(3.0, 13.5), (17.0, 13.5)], false));
            b.fill_path(circle(7.0, 6.5, 2.3), FillRule::NonZero, col);
            b.fill_path(circle(13.0, 13.5, 2.3), FillRule::NonZero, col);
        }
        Icon::Info => {
            st(b, circle(10.0, 10.0, 7.0));
            st(b, poly(&[(10.0, 9.0), (10.0, 13.8)], false));
            b.fill_path(circle(10.0, 6.4, 1.1), FillRule::NonZero, col);
        }
        Icon::Warning => {
            st(b, poly(&[(10.0, 3.0), (17.5, 16.5), (2.5, 16.5)], true));
            st(b, poly(&[(10.0, 8.0), (10.0, 11.8)], false));
            b.fill_path(circle(10.0, 14.2, 1.0), FillRule::NonZero, col);
        }
        Icon::Lock => {
            st(b, arc(10.0, 8.0, 3.5, PI, PI));
            st(b, poly(&[(6.5, 8.0), (6.5, 9.0)], false));
            st(b, poly(&[(13.5, 8.0), (13.5, 9.0)], false));
            b.fill_path(Path::rounded_rect(Rect::new(4.5, 9.0, 11.0, 8.0), rsm_gfx::Radii::uniform(1.5)), FillRule::NonZero, col);
        }
        Icon::Download => {
            st(b, poly(&[(10.0, 3.0), (10.0, 12.5)], false));
            st(b, poly(&[(6.0, 8.5), (10.0, 12.5), (14.0, 8.5)], false));
            st(b, poly(&[(4.0, 16.5), (16.0, 16.5)], false));
        }
        Icon::Search => {
            st(b, circle(8.5, 8.5, 5.0));
            st(b, poly(&[(12.3, 12.3), (16.5, 16.5)], false));
        }
        Icon::ZoomIn | Icon::ZoomOut => {
            st(b, circle(8.5, 8.5, 5.5));
            st(b, poly(&[(12.6, 12.6), (16.8, 16.8)], false));
            st(b, poly(&[(6.0, 8.5), (11.0, 8.5)], false));
            if icon == Icon::ZoomIn {
                st(b, poly(&[(8.5, 6.0), (8.5, 11.0)], false));
            }
        }
        Icon::Globe => {
            let t = stroke(1.3);
            b.stroke_path(circle(10.0, 10.0, 7.0), t.clone(), col);
            b.stroke_path(Path::ellipse(Point::new(10.0, 10.0), 3.0, 7.0), t.clone(), col);
            b.stroke_path(poly(&[(3.0, 10.0), (17.0, 10.0)], false), t, col);
        }
        Icon::Incognito => {
            b.fill_path(poly(&[(4.0, 9.0), (6.5, 3.5), (13.5, 3.5), (16.0, 9.0)], true), FillRule::NonZero, col);
            b.fill_path(poly(&[(2.0, 9.0), (18.0, 9.0), (18.0, 10.3), (2.0, 10.3)], true), FillRule::NonZero, col);
            let t = stroke(1.4);
            b.stroke_path(circle(6.3, 14.0, 2.4), t.clone(), col);
            b.stroke_path(circle(13.7, 14.0, 2.4), t.clone(), col);
            b.stroke_path(poly(&[(8.7, 13.6), (11.3, 13.6)], false), t, col);
        }
        Icon::ChevronUp => st(b, poly(&[(5.0, 12.5), (10.0, 7.5), (15.0, 12.5)], false)),
        Icon::ChevronDown => st(b, poly(&[(5.0, 7.5), (10.0, 12.5), (15.0, 7.5)], false)),
        Icon::ChevronRight => st(b, poly(&[(7.5, 5.0), (12.5, 10.0), (7.5, 15.0)], false)),
        Icon::Folder => {
            st(b, poly(&[(3.0, 5.0), (8.0, 5.0), (9.5, 6.8), (17.0, 6.8), (17.0, 15.5), (3.0, 15.5)], true));
        }
        Icon::Document => {
            st(b, poly(&[(5.0, 2.8), (11.5, 2.8), (15.0, 6.3), (15.0, 17.2), (5.0, 17.2)], true));
            st(b, poly(&[(11.5, 2.8), (11.5, 6.3), (15.0, 6.3)], false));
        }
        Icon::History => {
            st(b, arc(10.0, 10.0, 7.0, PI, PI * 1.75));
            st(b, poly(&[(10.0, 6.0), (10.0, 10.0), (13.0, 12.0)], false));
            b.fill_path(poly(&[(1.2, 8.0), (5.0, 8.0), (3.0, 11.5)], true), FillRule::NonZero, col);
        }
        Icon::Bookmark => st(b, poly(&[(5.0, 3.0), (15.0, 3.0), (15.0, 17.0), (10.0, 13.0), (5.0, 17.0)], true)),
        Icon::Settings => {
            let pts: Vec<(f32, f32)> = (0..32)
                .map(|i| {
                    let a = i as f32 * PI / 16.0;
                    let r = if (i / 2) % 2 == 0 { 7.5 } else { 5.8 };
                    (10.0 + r * a.cos(), 10.0 + r * a.sin())
                })
                .collect();
            st(b, poly(&pts, true));
            st(b, circle(10.0, 10.0, 2.4));
        }
        Icon::Check => st(b, poly(&[(4.0, 10.5), (8.0, 14.5), (16.0, 6.0)], false)),
        Icon::NewWindow => {
            st(b, poly(&[(9.0, 4.0), (4.0, 4.0), (4.0, 16.0), (16.0, 16.0), (16.0, 11.0)], false));
            st(b, poly(&[(11.0, 4.0), (16.0, 4.0), (16.0, 9.0)], false));
            st(b, poly(&[(16.0, 4.0), (9.5, 10.5)], false));
        }
        Icon::SadPage => {
            st(b, poly(&[(4.0, 2.5), (12.5, 2.5), (16.0, 6.0), (16.0, 17.5), (4.0, 17.5)], true));
            let t = stroke(1.3);
            for (x, y) in [(7.5, 8.5), (12.5, 8.5)] {
                b.stroke_path(poly(&[(x - 1.2, y - 1.2), (x + 1.2, y + 1.2)], false), t.clone(), col);
                b.stroke_path(poly(&[(x + 1.2, y - 1.2), (x - 1.2, y + 1.2)], false), t.clone(), col);
            }
            b.stroke_path(arc(10.0, 16.0, 3.0, PI * 1.15, PI * 0.7), t, col);
        }
        Icon::Play => {
            b.fill_path(poly(&[(6.0, 4.0), (16.5, 10.0), (6.0, 16.0)], true), FillRule::NonZero, col);
        }
        Icon::Pause => {
            for x in [5.0, 11.5] {
                b.fill_path(poly(&[(x, 4.5), (x + 3.5, 4.5), (x + 3.5, 15.5), (x, 15.5)], true), FillRule::NonZero, col);
            }
        }
        Icon::BackToTab => {
            st(b, poly(&[(9.0, 4.0), (4.0, 4.0), (4.0, 16.0), (16.0, 16.0), (16.0, 11.0)], false));
            st(b, poly(&[(16.5, 3.5), (10.0, 10.0)], false));
            st(b, poly(&[(10.0, 5.0), (10.0, 10.0), (15.0, 10.0)], false));
        }
        Icon::Fullscreen => {
            st(b, poly(&[(3.5, 7.5), (3.5, 3.5), (7.5, 3.5)], false));
            st(b, poly(&[(12.5, 3.5), (16.5, 3.5), (16.5, 7.5)], false));
            st(b, poly(&[(16.5, 12.5), (16.5, 16.5), (12.5, 16.5)], false));
            st(b, poly(&[(7.5, 16.5), (3.5, 16.5), (3.5, 12.5)], false));
        }
        Icon::Trash => {
            st(b, poly(&[(3.5, 5.5), (16.5, 5.5)], false));
            st(b, poly(&[(8.0, 5.5), (8.0, 3.5), (12.0, 3.5), (12.0, 5.5)], false));
            st(b, poly(&[(5.0, 5.5), (6.0, 17.0), (14.0, 17.0), (15.0, 5.5)], false));
        }
        Icon::Location => {
            let mut drop = Path::new();
            drop.move_to(10.0, 17.5);
            drop.quad_to(4.0, 11.0, 4.0, 8.0);
            drop.quad_to(4.0, 2.5, 10.0, 2.5);
            drop.quad_to(16.0, 2.5, 16.0, 8.0);
            drop.quad_to(16.0, 11.0, 10.0, 17.5);
            drop.close();
            st(b, drop);
            b.fill_path(circle(10.0, 8.0, 2.2), FillRule::NonZero, col);
        }
        Icon::Sound | Icon::SoundOff => {
            b.fill_path(poly(&[(2.5, 7.5), (5.5, 7.5), (10.0, 3.5), (10.0, 16.5), (5.5, 12.5), (2.5, 12.5)], true), FillRule::NonZero, col);
            if icon == Icon::Sound {
                st(b, arc(10.5, 10.0, 3.0, -PI * 0.3, PI * 0.6));
                st(b, arc(10.5, 10.0, 6.0, -PI * 0.3, PI * 0.6));
            } else {
                st(b, poly(&[(12.5, 7.5), (17.5, 12.5)], false));
                st(b, poly(&[(17.5, 7.5), (12.5, 12.5)], false));
            }
        }
        Icon::Eye | Icon::EyeOff => {
            let mut lid = Path::new();
            lid.move_to(2.5, 10.0);
            lid.quad_to(10.0, 2.0, 17.5, 10.0);
            lid.quad_to(10.0, 18.0, 2.5, 10.0);
            lid.close();
            st(b, lid);
            b.fill_path(circle(10.0, 10.0, 2.6), FillRule::NonZero, col);
            if icon == Icon::EyeOff {
                st(b, poly(&[(4.0, 16.0), (16.0, 4.0)], false));
            }
        }
        Icon::Pin => {
            st(b, poly(&[(7.0, 3.0), (13.0, 3.0), (12.0, 9.0), (15.0, 12.0), (5.0, 12.0), (8.0, 9.0)], true));
            st(b, poly(&[(10.0, 12.0), (10.0, 17.5)], false));
        }
    }
    b.pop_transform();
}
