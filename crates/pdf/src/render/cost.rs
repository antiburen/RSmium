//! Coste estimado de rasterizar lo que se graba, en pasos de unos 10 ns (medidos en release con
//! `rsm-gfx`): cada relleno se aplana con la tolerancia del rasterizador, cada segmento aplanado se
//! mira en todas las baldosas que toca la caja y recorre las filas y columnas que cruza, y la
//! mascara cubre la caja entera. Solo cuenta lo que cae dentro del recorte y de la pagina.

use super::*;

/// Baldosas de `rsm-gfx` (las de `RenderOptions` por defecto): cada relleno recorre todos sus
/// segmentos en cada baldosa que toca su caja.
const TILE_W: f64 = 256.0;
const TILE_H: f64 = 32.0;
/// Tolerancia de aplanado de los rellenos en `rsm-gfx`, en pixeles.
const FLAT_TOLERANCE: f64 = 0.05;
/// Segmentos por curva como mucho al aplanar (`rsm-gfx`).
const MAX_CURVE_SEGMENTS: f64 = 256.0;
/// Pasos fijos de cada relleno o recorte grabado: grabarlo, prepararlo y abrir su mascara y su
/// mezcla en la baldosa. Medido: unos 2 us por relleno diminuto entre grabar y rasterizar.
pub const FILL_STEPS: u64 = 200;
/// Pasos fijos de cada trazo: ademas los poligonos del contorno, sus uniones y sus extremos
/// (medido: unos 5 us por trazo corto).
pub const STROKE_STEPS: u64 = 400;
/// Pasos de cada segmento aplanado: aplanarlo, guardarlo y empezar a recorrerlo.
pub const SEGMENT_STEPS: u64 = 2;
/// Segmentos que se descartan por paso en una baldosa que no cruzan.
pub const SEGMENTS_PER_TILE_STEP: u64 = 8;
/// Pasos por pixel que cruza un segmento (una fila, o una columna dentro de una fila): unos 10 ns
/// medidos con poligonos de muchos lados altos y estrechos.
pub const CROSSING_STEPS: f64 = 1.5;
/// Veces de mas que cuesta el area de un trazado que no es un rectangulo derecho (diagonales,
/// curvas, glifos): muchas filas con cobertura parcial (medido: de 6 a 12 ns por pixel de la caja
/// frente a unos 3 de un rectangulo; menos en las formas grandes de pocos lados).
pub const SHAPE_WEIGHT: f64 = 1.25;

/// Lo que cuesta rasterizar un trazado.
#[derive(Clone, Copy, Default, Debug)]
pub(super) struct PathWork {
    /// Segmentos tras aplanar.
    pub segments: u64,
    /// Filas y columnas que cruzan dentro del recorte.
    pub crossings: f64,
    /// Baldosas que toca su caja dentro del recorte.
    pub tiles: u64,
    /// Area en pixeles de su caja dentro del recorte y la pagina.
    pub area: f64,
    /// Tiene algun lado que no es horizontal ni vertical.
    pub shaped: bool,
}

impl PathWork {
    /// Pasos de todo menos la parte fija.
    pub fn steps(&self) -> u64 {
        let per_tile = self.segments.saturating_mul(self.tiles) / SEGMENTS_PER_TILE_STEP;
        let crossings = (self.crossings * CROSSING_STEPS).min(1e15) as u64;
        let weight = if self.shaped { 1.0 + SHAPE_WEIGHT } else { 1.0 };
        self.segments
            .saturating_mul(SEGMENT_STEPS)
            .saturating_add(per_tile)
            .saturating_add(crossings)
            .saturating_add((weight * self.area / AREA_PER_STEP) as u64)
    }
}

/// Segmentos en que `rsm-gfx` aplana una curva de puntos `p` (los mismos calculos).
fn curve_segments(p: &[Point]) -> f64 {
    let d = |a: Point, b: Point, c: Point| ((a.x - 2.0 * b.x + c.x) as f64).hypot((a.y - 2.0 * b.y + c.y) as f64);
    let k = match p {
        [p0, p1, p2] => (d(*p0, *p1, *p2) / (8.0 * FLAT_TOLERANCE)).sqrt(),
        [p0, p1, p2, p3] => (0.75 * d(*p0, *p1, *p2).max(d(*p1, *p2, *p3)) / FLAT_TOLERANCE).sqrt(),
        _ => 1.0,
    };
    if k.is_finite() { k.ceil().clamp(1.0, MAX_CURVE_SEGMENTS) } else { MAX_CURVE_SEGMENTS }
}

/// Filas y columnas de `c` que cruza el segmento de `a` a `b`. Lo que queda a los lados se
/// proyecta en el borde (cuesta sus filas); lo de arriba y abajo no cuesta.
fn crossings(a: Point, b: Point, c: &Rect) -> f64 {
    let (y0, y1) = ((a.y.min(b.y)) as f64, (a.y.max(b.y)) as f64);
    let dy = y1 - y0;
    let rows = (y1.min((c.y + c.h) as f64) - y0.max(c.y as f64)).max(0.0);
    if rows <= 0.0 || !dy.is_finite() {
        return 0.0;
    }
    let dx = ((b.x - a.x) as f64).abs();
    rows + (dx * rows / dy).min(c.w as f64)
}

impl Painter<'_> {
    /// Recorte actual dentro de la pagina.
    fn visible(&self) -> Rect {
        self.gs.clip.intersect(&Rect::new(0.0, 0.0, self.size.0 as f32, self.size.1 as f32))
    }

    /// Lo que cuesta rasterizar `p` (en el dispositivo) como relleno o recorte.
    pub(super) fn path_work(&self, p: &Path) -> PathWork {
        let c = self.visible();
        let mut w = PathWork::default();
        let (mut segs, mut cross) = (0.0f64, 0.0f64);
        let mut pi = 0usize;
        let (mut last, mut start) = (Point::new(0.0, 0.0), Point::new(0.0, 0.0));
        for v in &p.verbs {
            let n = v.points();
            let Some(pts) = p.points.get(pi..pi + n) else { break };
            pi += n;
            match v {
                Verb::Move => {
                    // Cerrar lo abierto: el rasterizador une el ultimo punto con el primero.
                    cross += crossings(last, start, &c);
                    segs += 1.0;
                    last = pts[0];
                    start = pts[0];
                }
                Verb::Line => {
                    segs += 1.0;
                    w.shaped |= pts[0].x != last.x && pts[0].y != last.y;
                    cross += crossings(last, pts[0], &c);
                    last = pts[0];
                }
                Verb::Quad | Verb::Cubic => {
                    let mut all = [last; 4];
                    all[1..=n].copy_from_slice(pts);
                    segs += curve_segments(&all[..=n]);
                    w.shaped = true;
                    // El poligono de control es al menos tan largo como la curva.
                    for k in 0..n {
                        cross += crossings(all[k], all[k + 1], &c);
                    }
                    last = pts[n - 1];
                }
                Verb::Close => {
                    segs += 1.0;
                    w.shaped |= start.x != last.x && start.y != last.y;
                    cross += crossings(last, start, &c);
                    last = start;
                }
            }
        }
        cross += crossings(last, start, &c);
        w.segments = segs.min(1e15) as u64;
        w.crossings = cross;
        let b = p.bounds().intersect(&c);
        if !b.is_empty() && b.is_finite() {
            w.area = b.w as f64 * b.h as f64;
            w.tiles = (((b.w as f64 / TILE_W).ceil() + 1.0) * ((b.h as f64 / TILE_H).ceil() + 1.0)) as u64;
        }
        w
    }

    /// Lo que cuesta un trazo de `p` (en el dispositivo): su contorno tiene dos lados por
    /// segmento mas los de cada tramo del discontinuo (`dashes`), su mascara cubre la caja con el
    /// alcance `reach` del grosor, y `body` es su area aproximada (largo por ancho).
    pub(super) fn stroke_cost(&self, p: &Path, reach: f32, body: f64, dashes: f64) -> u64 {
        let mut w = self.path_work(p);
        let b = p.bounds().inflate(reach, reach).intersect(&self.visible());
        (w.area, w.tiles) = if !b.is_empty() && b.is_finite() {
            (b.w as f64 * b.h as f64, (((b.w as f64 / TILE_W).ceil() + 1.0) * ((b.h as f64 / TILE_H).ceil() + 1.0)) as u64)
        } else {
            (0.0, 0)
        };
        w.segments = w.segments.saturating_mul(2).saturating_add(dashes.min(1e15) as u64);
        w.crossings *= 2.0;
        STROKE_STEPS.saturating_add(w.steps()).saturating_add((body / AREA_PER_STEP).min(1e15) as u64)
    }
}
