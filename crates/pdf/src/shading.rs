//! Sombreados (ISO 32000-1, 8.7.4.5): por funcion (tipo 1), axial (2), radial (3) y mallas de
//! triangulos y parches (4 a 7).
//!
//! Los tipos 2 y 3 pasan a degradados de `rsm-gfx` con la funcion muestreada en [`STOPS`] paradas;
//! sin `/Extend` se recorta al tramo (en el radial, al circulo final y fuera del inicial cuando son
//! concentricos o casi). El tipo 1 se rasteriza a una imagen pequena. Las mallas se dividen en
//! poligonos de color plano, con [`MAX_POLYS`] como tope por sombreado.

use crate::Error;
use crate::color::ColorSpace;
use crate::document::Document;
use crate::function::{BitReader, Function};
use crate::image::Raster;
use crate::object::{Dict, Object};
use rsm_gfx::{Color, Gradient, Path, Point};

/// Paradas con que se muestrea la funcion de un degradado.
pub const STOPS: usize = 64;
/// Poligonos de una malla.
pub const MAX_POLYS: usize = 1 << 16;
/// Vertices que se leen de una malla.
pub const MAX_VERTICES: usize = 1 << 18;
/// Lado de la imagen de un sombreado por funcion.
pub const FUNCTION_SIDE: u32 = 128;
/// Subdivision de cada lado de un parche.
pub const PATCH_STEPS: usize = 8;

/// Lo que hay que pintar, en el espacio del sombreado.
pub enum Shade {
    Gradient {
        gradient: Gradient,
        clip: Option<(Path, bool)>,
    },
    Polys(Vec<(Vec<Point>, Color)>),
    /// Imagen sobre el cuadrado unidad (fila 0 arriba, como las imagenes de PDF) que `matrix`
    /// lleva al espacio del sombreado.
    Image {
        raster: Raster,
        matrix: [f64; 6],
    },
}

pub struct Shading {
    pub shade: Shade,
    pub bbox: Option<[f64; 4]>,
    pub background: Option<Color>,
}

fn nums(doc: &Document, d: &Dict, key: &str, max: usize) -> Result<Vec<f64>, Error> {
    let Some(o) = doc.get_key(d, key)? else { return Ok(Vec::new()) };
    let Some(a) = o.as_array() else { return Ok(Vec::new()) };
    let mut v = Vec::with_capacity(a.len().min(max));
    for x in a.iter().take(max) {
        v.push(doc.resolve(x)?.as_f64().unwrap_or(0.0));
    }
    Ok(v)
}

pub(crate) fn color(rgb: [f32; 3], alpha: f32) -> Color {
    let c = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
    Color::rgba(c(rgb[0]), c(rgb[1]), c(rgb[2]), c(alpha))
}

/// Color de una malla o funcion: con funcion, `t` es su entrada; si no, los componentes.
fn eval_color(cs: &ColorSpace, f: Option<&Function>, input: &[f64], tmp: &mut Vec<f64>) -> [f32; 3] {
    match f {
        Some(f) => {
            f.eval(input, tmp);
            cs.to_rgb(tmp)
        }
        None => cs.to_rgb(input),
    }
}

impl Shading {
    /// Lee un sombreado (diccionario o stream).
    pub fn parse(doc: &Document, o: &Object, res: Option<&Dict>) -> Result<Shading, Error> {
        let o = doc.resolve(o)?;
        let d = o.as_dict().ok_or(Error::Syntax("sombreado", 0))?.clone();
        let cs_obj = d.get("ColorSpace").cloned().ok_or(Error::Syntax("sombreado sin /ColorSpace", 0))?;
        let cs = ColorSpace::parse(doc, &cs_obj, res)?;
        if matches!(cs, ColorSpace::Pattern(_)) {
            return Err(Error::Syntax("sombreado en espacio Pattern", 0));
        }
        let func = match d.get("Function") {
            Some(f) => Some(Function::parse(doc, f)?),
            None => None,
        };
        let bbox = nums(doc, &d, "BBox", 4)?;
        let bbox = (bbox.len() == 4).then(|| [bbox[0].min(bbox[2]), bbox[1].min(bbox[3]), bbox[0].max(bbox[2]), bbox[1].max(bbox[3])]);
        let bg = nums(doc, &d, "Background", 32)?;
        let background = (!bg.is_empty()).then(|| color(cs.to_rgb(&bg), 1.0));
        doc.charge_functions()?;
        let kind = doc.get_key(&d, "ShadingType")?.and_then(|t| t.as_int()).unwrap_or(0);
        let mut tmp = Vec::new();
        let shade = match kind {
            1 => {
                let dom = nums(doc, &d, "Domain", 4)?;
                let dom = if dom.len() == 4 { dom } else { vec![0.0, 1.0, 0.0, 1.0] };
                let m = nums(doc, &d, "Matrix", 6)?;
                let f = func.as_ref().ok_or(Error::Syntax("sombreado sin funcion", 0))?;
                let n = FUNCTION_SIDE as usize;
                let mut rgba = vec![0u8; n * n * 4];
                doc.budget().steps((n * n) as u64)?;
                for y in 0..n {
                    for x in 0..n {
                        let fx = dom[0] + (x as f64 + 0.5) / n as f64 * (dom[1] - dom[0]);
                        // La imagen va de arriba abajo; el dominio, de y0 a y1.
                        let fy = dom[3] - (y as f64 + 0.5) / n as f64 * (dom[3] - dom[2]);
                        let c = eval_color(&cs, Some(f), &[fx, fy], &mut tmp);
                        let px = color(c, 1.0);
                        rgba[(y * n + x) * 4..(y * n + x) * 4 + 4].copy_from_slice(&[px.r, px.g, px.b, 255]);
                    }
                    // La funcion puede ser cara: se cobra por filas, y se corta a tiempo.
                    doc.charge_functions()?;
                }
                let raster = Raster { width: FUNCTION_SIDE, height: FUNCTION_SIDE, rgba };
                // Cuadrado unidad -> dominio -> `/Matrix`.
                let dm = [dom[1] - dom[0], 0.0, 0.0, dom[3] - dom[2], dom[0], dom[2]];
                let m = if m.len() == 6 { [m[0], m[1], m[2], m[3], m[4], m[5]] } else { [1.0, 0.0, 0.0, 1.0, 0.0, 0.0] };
                Shade::Image { raster, matrix: concat(&dm, &m) }
            }
            2 | 3 => {
                let coords = nums(doc, &d, "Coords", 6)?;
                let need = if kind == 2 { 4 } else { 6 };
                if coords.len() < need || coords.iter().any(|v| !v.is_finite()) {
                    return Err(Error::Syntax("/Coords", 0));
                }
                let dom = nums(doc, &d, "Domain", 2)?;
                let (t0, t1) = if dom.len() == 2 { (dom[0], dom[1]) } else { (0.0, 1.0) };
                let ext = doc
                    .get_key(&d, "Extend")?
                    .and_then(|e| {
                        e.as_array().map(|a| [a.first().and_then(Object::as_bool).unwrap_or(false), a.get(1).and_then(Object::as_bool).unwrap_or(false)])
                    })
                    .unwrap_or([false, false]);
                let f = func.as_ref().ok_or(Error::Syntax("sombreado sin funcion", 0))?;
                let stops: Vec<(f32, Color)> = (0..STOPS)
                    .map(|i| {
                        let s = i as f64 / (STOPS - 1) as f64;
                        let c = eval_color(&cs, Some(f), &[t0 + s * (t1 - t0)], &mut tmp);
                        (s as f32, color(c, 1.0))
                    })
                    .collect();
                doc.charge_functions()?;
                let p = |i: usize| coords[i] as f32;
                if kind == 2 {
                    let (a, b) = (Point::new(p(0), p(1)), Point::new(p(2), p(3)));
                    let clip = axial_clip(a, b, ext);
                    Shade::Gradient { gradient: Gradient::linear(a, b, stops), clip }
                } else {
                    let (r0, r1) = (p(2).max(0.0), p(5).max(0.0));
                    let (c0, c1) = (Point::new(p(0), p(1)), Point::new(p(3), p(4)));
                    let mut g = Gradient::linear(c0, c1, stops);
                    g.kind = rsm_gfx::list::GradientKind::Radial { c0, r0, c1, r1 };
                    let clip = radial_clip(c0, r0, c1, r1, ext);
                    Shade::Gradient { gradient: g, clip }
                }
            }
            4..=7 => {
                let s = o.as_stream().ok_or(Error::Syntax("malla sin stream", 0))?;
                let data = doc.shared_stream_bytes(s)?;
                let polys = mesh(doc, &d, kind, &data, &cs, func.as_ref())?;
                // Lo que ocupan, que se guarda mientras dure la pagina.
                doc.budget().decoded(polys_bytes(&polys))?;
                Shade::Polys(polys)
            }
            _ => return Err(Error::Unsupported("tipo de sombreado")),
        };
        Ok(Shading { shade, bbox, background })
    }
}

/// `a` seguida de `b` (matrices de PDF `[a b c d e f]`).
pub(crate) fn concat(a: &[f64; 6], b: &[f64; 6]) -> [f64; 6] {
    [
        a[0] * b[0] + a[1] * b[2],
        a[0] * b[1] + a[1] * b[3],
        a[2] * b[0] + a[3] * b[2],
        a[2] * b[1] + a[3] * b[3],
        a[4] * b[0] + a[5] * b[2] + b[4],
        a[4] * b[1] + a[5] * b[3] + b[5],
    ]
}

/// Recorte de un degradado axial sin extension: la banda entre las perpendiculares por los extremos
/// (o el semiplano del lado que no se extiende).
fn axial_clip(a: Point, b: Point, ext: [bool; 2]) -> Option<(Path, bool)> {
    if ext[0] && ext[1] {
        return None;
    }
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let len = (dx * dx + dy * dy).sqrt();
    if len < 1e-9 || !len.is_finite() {
        return None;
    }
    let (ux, uy) = (dx / len, dy / len);
    // Perpendicular y alcance grande (el recorte de pagina acota el resto).
    let (px, py) = (-uy, ux);
    let big = 1.0e6f32;
    let start = if ext[0] { -big } else { 0.0 };
    let end = if ext[1] { len + big } else { len };
    let at = |s: f32, t: f32| (a.x + ux * s + px * t, a.y + uy * s + py * t);
    let mut p = Path::new();
    let (x, y) = at(start, -big);
    p.move_to(x, y);
    let (x, y) = at(end, -big);
    p.line_to(x, y);
    let (x, y) = at(end, big);
    p.line_to(x, y);
    let (x, y) = at(start, big);
    p.line_to(x, y);
    p.close();
    Some((p, false))
}

/// Recorte de un degradado radial sin extension: dentro del circulo final y, si el inicial tiene
/// radio, fuera de el (par-impar). Exacto para circulos concentricos; aproximado si no.
fn radial_clip(c0: Point, r0: f32, c1: Point, r1: f32, ext: [bool; 2]) -> Option<(Path, bool)> {
    let mut p = Path::new();
    let mut any = false;
    if !ext[1] && r1 > r0 {
        p = Path::ellipse(c1, r1, r1);
        any = true;
    }
    if !ext[0] && r0 > 0.0 && r0 < r1 {
        if !any {
            // Un rectangulo enorme menos el circulo inicial.
            p = Path::rect(rsm_gfx::Rect::new(c0.x - 1.0e6, c0.y - 1.0e6, 2.0e6, 2.0e6));
        }
        let inner = Path::ellipse(c0, r0, r0);
        p.verbs.extend_from_slice(&inner.verbs);
        p.points.extend_from_slice(&inner.points);
        any = true;
    }
    any.then_some((p, true))
}

/// Vertice de una malla con su color ya calculado.
#[derive(Clone, Copy)]
struct Vtx {
    p: Point,
    c: [f32; 3],
}

/// Lee una malla (tipos 4 a 7) y la divide en poligonos planos.
fn mesh(doc: &Document, d: &Dict, kind: i64, data: &[u8], cs: &ColorSpace, f: Option<&Function>) -> Result<Vec<(Vec<Point>, Color)>, Error> {
    let bpc = doc.get_key(d, "BitsPerCoordinate")?.and_then(|v| v.as_int()).unwrap_or(0);
    let bpcomp = doc.get_key(d, "BitsPerComponent")?.and_then(|v| v.as_int()).unwrap_or(0);
    let bpf = doc.get_key(d, "BitsPerFlag")?.and_then(|v| v.as_int()).unwrap_or(8);
    if !matches!(bpc, 1 | 2 | 4 | 8 | 12 | 16 | 24 | 32) || !matches!(bpcomp, 1 | 2 | 4 | 8 | 12 | 16) || !matches!(bpf, 2 | 4 | 8) {
        return Err(Error::Syntax("bits de la malla", 0));
    }
    let ncomp = if f.is_some() { 1 } else { cs.ncomps() };
    let decode = nums(doc, d, "Decode", 4 + 2 * ncomp)?;
    if decode.len() < 4 + 2 * ncomp {
        return Err(Error::Syntax("/Decode de la malla", 0));
    }
    let per_row = doc.get_key(d, "VerticesPerRow")?.and_then(|v| v.as_int()).unwrap_or(0);
    let mut r = BitReader { data, pos: 0 };
    let cmax = if bpc == 32 { u32::MAX as f64 } else { ((1u64 << bpc) - 1) as f64 };
    let kmax = ((1u64 << bpcomp) - 1) as f64;
    let mut tmp = Vec::new();
    let read_point = |r: &mut BitReader| -> Point {
        let x = r.read(bpc as u32) as f64;
        let y = r.read(bpc as u32) as f64;
        Point::new((decode[0] + x * (decode[1] - decode[0]) / cmax) as f32, (decode[2] + y * (decode[3] - decode[2]) / cmax) as f32)
    };
    let mut read_color = |r: &mut BitReader| -> [f32; 3] {
        let mut comps = [0f64; 32];
        for (k, c) in comps.iter_mut().enumerate().take(ncomp.min(32)) {
            let v = r.read(bpcomp as u32) as f64;
            *c = decode[4 + 2 * k] + v * (decode[5 + 2 * k] - decode[4 + 2 * k]) / kmax;
        }
        eval_color(cs, f, &comps[..ncomp.min(32)], &mut tmp)
    };
    let bits_left = |r: &BitReader| data.len() * 8 > r.pos;
    let mut polys = Vec::new();
    let mut steps = 0u64;
    match kind {
        4 | 5 => {
            let mut verts: Vec<Vtx> = Vec::new();
            let mut flags: Vec<u32> = Vec::new();
            while bits_left(&r) && verts.len() < MAX_VERTICES {
                let flag = if kind == 4 { r.read(bpf as u32) } else { 0 };
                let p = read_point(&mut r);
                let c = read_color(&mut r);
                if kind == 4 {
                    r.align();
                }
                verts.push(Vtx { p, c });
                flags.push(flag);
                if verts.len().is_multiple_of(256) {
                    doc.charge_functions()?;
                }
            }
            steps += verts.len() as u64;
            if kind == 4 {
                // Triangulos libres: bandera 0 empieza uno nuevo; 1 y 2 comparten arista.
                let mut tri: Vec<Vtx> = Vec::new();
                let mut i = 0;
                while i < verts.len() {
                    match flags[i] {
                        0 => {
                            if i + 2 >= verts.len() {
                                break;
                            }
                            tri = vec![verts[i], verts[i + 1], verts[i + 2]];
                            i += 3;
                        }
                        fl if tri.len() == 3 => {
                            let (a, b) = if fl == 1 { (tri[1], tri[2]) } else { (tri[0], tri[2]) };
                            tri = vec![a, b, verts[i]];
                            i += 1;
                        }
                        _ => {
                            i += 1;
                            continue;
                        }
                    }
                    triangle(&tri, &mut polys);
                    if polys.len() >= MAX_POLYS {
                        break;
                    }
                }
            } else {
                let w = per_row.clamp(2, MAX_VERTICES as i64) as usize;
                let rows = verts.len() / w;
                for y in 0..rows.saturating_sub(1) {
                    for x in 0..w - 1 {
                        let v = |yy: usize, xx: usize| verts[yy * w + xx];
                        triangle(&[v(y, x), v(y, x + 1), v(y + 1, x)], &mut polys);
                        triangle(&[v(y, x + 1), v(y + 1, x + 1), v(y + 1, x)], &mut polys);
                    }
                    if polys.len() >= MAX_POLYS {
                        break;
                    }
                }
            }
        }
        _ => {
            // Parches de Coons (6) y de producto tensorial (7, sin sus puntos interiores).
            let npts = if kind == 6 { 12 } else { 16 };
            let mut prev: Option<([Point; 12], [[f32; 3]; 4])> = None;
            while bits_left(&r) && polys.len() < MAX_POLYS {
                let flag = r.read(bpf as u32);
                let mut pts = [Point::new(0.0, 0.0); 12];
                let mut cols = [[0f32; 3]; 4];
                let (first_pt, first_col) = match (flag, &prev) {
                    (0, _) => (0, 0),
                    (1..=3, Some((pp, pc))) => {
                        // Arista compartida del parche anterior (8.7.4.5.7).
                        let (e, ec): ([usize; 4], [usize; 2]) = match flag {
                            1 => ([3, 4, 5, 6], [1, 2]),
                            2 => ([6, 7, 8, 9], [2, 3]),
                            _ => ([9, 10, 11, 0], [3, 0]),
                        };
                        for k in 0..4 {
                            pts[k] = pp[e[k]];
                        }
                        cols[0] = pc[ec[0]];
                        cols[1] = pc[ec[1]];
                        (4, 2)
                    }
                    _ => break,
                };
                let total = if first_pt == 0 { npts } else { npts - 4 };
                let mut read = Vec::with_capacity(total);
                for _ in 0..total {
                    read.push(read_point(&mut r));
                }
                for (k, p) in read.into_iter().take(12 - first_pt).enumerate() {
                    pts[first_pt + k] = p;
                }
                for c in cols.iter_mut().skip(first_col) {
                    *c = read_color(&mut r);
                }
                r.align();
                patch(&pts, &cols, &mut polys);
                prev = Some((pts, cols));
                steps += 1;
                if steps.is_multiple_of(64) {
                    doc.charge_functions()?;
                }
            }
        }
    }
    doc.charge_functions()?;
    doc.budget().steps(steps + polys.len() as u64)?;
    Ok(polys)
}

/// Memoria de los poligonos de una malla: cada uno, su entrada, sus puntos y la cabecera del
/// asignador.
pub fn polys_bytes(polys: &[(Vec<Point>, Color)]) -> usize {
    polys.iter().map(|(p, _)| std::mem::size_of::<(Vec<Point>, Color)>() + p.capacity() * std::mem::size_of::<Point>() + ALLOC_HEADER).sum()
}

/// Lo que el asignador anade a cada bloque, como poco.
pub const ALLOC_HEADER: usize = 16;

fn triangle(t: &[Vtx], out: &mut Vec<(Vec<Point>, Color)>) {
    // El tope de poligonos lo pone `split`.
    if t.len() != 3 {
        return;
    }
    // Se divide en 4 si los colores de los vertices difieren mucho.
    let diff = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max);
    let spread = diff(t[0].c, t[1].c).max(diff(t[1].c, t[2].c)).max(diff(t[0].c, t[2].c));
    let depth = if spread > 0.25 {
        3
    } else if spread > 0.06 {
        2
    } else if spread > 0.01 {
        1
    } else {
        0
    };
    split(t[0], t[1], t[2], depth, out);
}

fn mid(a: Vtx, b: Vtx) -> Vtx {
    Vtx { p: Point::new((a.p.x + b.p.x) / 2.0, (a.p.y + b.p.y) / 2.0), c: [(a.c[0] + b.c[0]) / 2.0, (a.c[1] + b.c[1]) / 2.0, (a.c[2] + b.c[2]) / 2.0] }
}

fn split(a: Vtx, b: Vtx, c: Vtx, depth: u32, out: &mut Vec<(Vec<Point>, Color)>) {
    if out.len() >= MAX_POLYS {
        return;
    }
    if depth == 0 {
        let avg = [(a.c[0] + b.c[0] + c.c[0]) / 3.0, (a.c[1] + b.c[1] + c.c[1]) / 3.0, (a.c[2] + b.c[2] + c.c[2]) / 3.0];
        out.push((vec![a.p, b.p, c.p], color(avg, 1.0)));
        return;
    }
    let (ab, bc, ca) = (mid(a, b), mid(b, c), mid(c, a));
    split(a, ab, ca, depth - 1, out);
    split(ab, b, bc, depth - 1, out);
    split(ca, bc, c, depth - 1, out);
    split(ab, bc, ca, depth - 1, out);
}

fn cubic(p: [Point; 4], t: f32) -> Point {
    let u = 1.0 - t;
    let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
    Point::new(a * p[0].x + b * p[1].x + c * p[2].x + d * p[3].x, a * p[0].y + b * p[1].y + c * p[2].y + d * p[3].y)
}

/// Parche de Coons: los 12 puntos del borde en el orden de la norma y los colores de sus esquinas
/// (p00, p03, p33, p30). Se muestrea en una rejilla de [`PATCH_STEPS`].
fn patch(pts: &[Point; 12], cols: &[[f32; 3]; 4], out: &mut Vec<(Vec<Point>, Color)>) {
    // Curvas: D1 (u=0) p00..p03, C2 (v=1) p03..p33, D2 (u=1) p30..p33, C1 (v=0) p00..p30.
    let d1 = [pts[0], pts[1], pts[2], pts[3]];
    let c2 = [pts[3], pts[4], pts[5], pts[6]];
    let d2 = [pts[9], pts[8], pts[7], pts[6]];
    let c1 = [pts[0], pts[11], pts[10], pts[9]];
    let (p00, p03, p33, p30) = (pts[0], pts[3], pts[6], pts[9]);
    let at = |u: f32, v: f32| -> Point {
        let (a, b, c, d) = (cubic(c1, u), cubic(c2, u), cubic(d1, v), cubic(d2, v));
        let x = (1.0 - v) * a.x + v * b.x + (1.0 - u) * c.x + u * d.x
            - ((1.0 - u) * (1.0 - v) * p00.x + (1.0 - u) * v * p03.x + u * (1.0 - v) * p30.x + u * v * p33.x);
        let y = (1.0 - v) * a.y + v * b.y + (1.0 - u) * c.y + u * d.y
            - ((1.0 - u) * (1.0 - v) * p00.y + (1.0 - u) * v * p03.y + u * (1.0 - v) * p30.y + u * v * p33.y);
        Point::new(x, y)
    };
    let col = |u: f32, v: f32| -> [f32; 3] {
        let mut c = [0f32; 3];
        for (k, ck) in c.iter_mut().enumerate() {
            *ck = (1.0 - u) * (1.0 - v) * cols[0][k] + (1.0 - u) * v * cols[1][k] + u * v * cols[2][k] + u * (1.0 - v) * cols[3][k];
        }
        c
    };
    let n = PATCH_STEPS;
    for i in 0..n {
        for j in 0..n {
            if out.len() >= MAX_POLYS {
                return;
            }
            let (u0, u1) = (i as f32 / n as f32, (i + 1) as f32 / n as f32);
            let (v0, v1) = (j as f32 / n as f32, (j + 1) as f32 / n as f32);
            let quad = vec![at(u0, v0), at(u1, v0), at(u1, v1), at(u0, v1)];
            out.push((quad, color(col((u0 + u1) / 2.0, (v0 + v1) / 2.0), 1.0)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn triangles_split_by_color_spread() {
        let v = |x: f32, y: f32, c: f32| Vtx { p: Point::new(x, y), c: [c; 3] };
        let mut out = Vec::new();
        triangle(&[v(0.0, 0.0, 0.5), v(1.0, 0.0, 0.5), v(0.0, 1.0, 0.5)], &mut out);
        assert_eq!(out.len(), 1);
        out.clear();
        triangle(&[v(0.0, 0.0, 0.0), v(1.0, 0.0, 1.0), v(0.0, 1.0, 0.0)], &mut out);
        assert_eq!(out.len(), 64);
    }

    #[test]
    fn patch_corners() {
        let mut pts = [Point::new(0.0, 0.0); 12];
        // Cuadrado unidad: D1 sube por x=0, C2 por y=1, D2 baja por x=1, C1 vuelve por y=0.
        let border = [(0, 0), (0, 1), (0, 2), (0, 3), (1, 3), (2, 3), (3, 3), (3, 2), (3, 1), (3, 0), (2, 0), (1, 0)];
        for (k, (x, y)) in border.iter().enumerate() {
            pts[k] = Point::new(*x as f32, *y as f32);
        }
        let mut out = Vec::new();
        patch(&pts, &[[0.0; 3], [0.0; 3], [1.0; 3], [1.0; 3]], &mut out);
        assert_eq!(out.len(), PATCH_STEPS * PATCH_STEPS);
        let first = &out[0].0;
        assert!((first[0].x).abs() < 1e-5 && (first[0].y).abs() < 1e-5);
        let last = &out[out.len() - 1].0;
        assert!((last[2].x - 3.0).abs() < 1e-4 && (last[2].y - 3.0).abs() < 1e-4);
    }
}
