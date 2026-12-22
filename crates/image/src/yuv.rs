//! De YUV (lo que entrega un decodificador de video) a RGBA8, segun la matriz y el rango de CICP
//! (ITU-T H.273): BT.601, BT.709, BT.2020, FCC, SMPTE 240M, YCgCo e identidad (GBR), en rango
//! completo o limitado, de 8 a 12 bits, en 4:2:0, 4:2:2, 4:4:4 o monocromo. La croma se
//! interpola de forma bilineal con las muestras centradas. Sin gestion de color: primarios y
//! funcion de transferencia no cambian los valores (como los muestra hoy el resto de imagenes).

use crate::Error;

/// Senalizacion de color (ITU-T H.273).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Cicp {
    pub primaries: u16,
    pub transfer: u16,
    pub matrix: u16,
    pub full_range: bool,
}

impl Cicp {
    /// Lo que vale en AVIF sin `colr` ni nada en el flujo: sRGB con matriz BT.601 y rango
    /// completo.
    pub const AVIF_DEFAULT: Cicp = Cicp { primaries: 1, transfer: 13, matrix: 6, full_range: true };
}

/// Imagen decodificada en planos, una muestra `u16` por valor (de 8 a 12 bits).
#[derive(Clone, Debug)]
pub(crate) struct Planes {
    pub width: u32,
    pub height: u32,
    pub depth: u8,
    pub mono: bool,
    /// Croma a mitad de resolucion en horizontal y en vertical.
    pub sub_x: bool,
    pub sub_y: bool,
    /// Rango completo segun el propio flujo.
    pub full_range: bool,
    /// Color que declara el propio flujo, si lo declara.
    pub cicp: Option<Cicp>,
    pub y: Vec<u16>,
    pub u: Vec<u16>,
    pub v: Vec<u16>,
}

impl Planes {
    pub fn chroma_size(&self) -> (u32, u32) {
        ((self.width + self.sub_x as u32) >> self.sub_x as u32, (self.height + self.sub_y as u32) >> self.sub_y as u32)
    }

    /// Los planos tienen el tamano que dicen (un decodificador con un fallo no hace leer fuera).
    pub fn check(&self) -> Result<(), Error> {
        let n = self.width as usize * self.height as usize;
        let (cw, ch) = self.chroma_size();
        let c = if self.mono { 0 } else { cw as usize * ch as usize };
        if !(8..=12).contains(&self.depth) || self.y.len() != n || self.u.len() != c || self.v.len() != c {
            return Err(Error::Corrupt("planos de otro tamano"));
        }
        Ok(())
    }
}

/// Bits de fraccion de los coeficientes en coma fija.
const FRAC: u32 = 20;

/// Una fila de croma interpolada a la anchura de la luma, en dieciseisavos: los pesos de la
/// interpolacion (3/4 y 1/4 en cada sentido, con las muestras centradas) son exactos en enteros.
/// `near` es la fila de croma mas cercana y `far` la otra (la misma sin submuestreo vertical).
fn chroma_row(near: &[u16], far: &[u16], sub_x: bool, sub_y: bool, tmp: &mut [i32], out: &mut [i32]) {
    let (wn, wf) = if sub_y { (3, 1) } else { (4, 0) };
    for ((t, &a), &b) in tmp.iter_mut().zip(near).zip(far) {
        *t = wn * i32::from(a) + wf * i32::from(b);
    }
    if !sub_x {
        for (o, &t) in out.iter_mut().zip(tmp.iter()) {
            *o = 4 * t;
        }
        return;
    }
    let last = tmp.len() - 1;
    for (x, o) in out.iter_mut().enumerate() {
        let k = x >> 1;
        // La par cae a un cuarto de la anterior, la impar a un cuarto de la siguiente.
        let other = if x & 1 == 0 { k.saturating_sub(1) } else { (k + 1).min(last) };
        *o = 3 * tmp[k] + tmp[other];
    }
}

/// Kr y Kb de cada matriz; `None` para identidad y YCgCo, que van aparte.
fn coefficients(matrix: u16) -> Option<(f64, f64)> {
    Some(match matrix {
        0 | 8 => return None,
        1 => (0.2126, 0.0722),
        4 => (0.30, 0.11),
        7 => (0.212, 0.087),
        9 | 10 => (0.2627, 0.0593),
        // 5, 6 y las que no sabemos (sin especificar, reservadas o derivadas de los primarios):
        // BT.601, lo que suponen tambien los demas navegadores cuando no se dice.
        _ => (0.299, 0.114),
    })
}

/// Cada canal de salida como funcion afin de la muestra: `(a * Y + b * U16 + d * V16 + e) >> FRAC`,
/// con la croma en dieciseisavos y el valor ya en la escala de 0 a 255.
#[derive(Clone, Copy)]
struct Affine {
    a: i32,
    b: i32,
    d: i32,
    e: i32,
}

/// Coeficientes de R, G y B en coma fija para la matriz, el rango y la profundidad.
fn affine(depth: u8, matrix: u16, full: bool, mono: bool) -> [Affine; 3] {
    let scale = f64::from(1u32 << (depth - 8));
    let max = f64::from((1u32 << depth) - 1);
    let mid = f64::from(1u32 << (depth - 1));
    let (y_off, y_range, c_range) = if full { (0.0, max, max) } else { (16.0 * scale, 219.0 * scale, 224.0 * scale) };
    let one = f64::from(1u32 << FRAC);
    // Peso de la luma, de la croma (por dieciseisavo) y de una croma ya centrada.
    let ky = 255.0 / y_range;
    let kc = 255.0 / c_range / 16.0;
    // (luma, u, v, constante) en unidades de salida; la croma se centra en `mid`.
    let lin = |y: f64, u: f64, v: f64| (y, u, v, -y * y_off - (u + v) * mid * 16.0);
    let rows: [(f64, f64, f64, f64); 3] = if mono {
        [lin(ky, 0.0, 0.0); 3]
    } else {
        match (coefficients(matrix), matrix) {
            (Some((kr, kb)), _) => {
                let kg = 1.0 - kr - kb;
                let rv = 2.0 * (1.0 - kr) * kc;
                let bu = 2.0 * (1.0 - kb) * kc;
                [lin(ky, 0.0, rv), lin(ky, -kb * bu / kg, -kr * rv / kg), lin(ky, bu, 0.0)]
            }
            // YCgCo: U es Cg y V es Co.
            (None, 8) => [lin(ky, -kc, kc), lin(ky, kc, 0.0), lin(ky, -kc, -kc)],
            // Identidad: Y es G, U es B y V es R, las tres con el rango de la luma.
            _ => {
                let k = ky / 16.0;
                [(0.0, 0.0, k, -ky * y_off), (ky, 0.0, 0.0, -ky * y_off), (0.0, k, 0.0, -ky * y_off)]
            }
        }
    };
    // Con medio de redondeo: `>> FRAC` da el entero mas cercano.
    rows.map(|(y, u, v, c)| Affine {
        a: (y * one).round() as i32,
        b: (u * one).round() as i32,
        d: (v * one).round() as i32,
        e: (c * one).round() as i32 + (1 << (FRAC - 1)),
    })
}

/// Con muestras de `depth` bits cada termino cabe de sobra en i32; con muestras mayores (un
/// decodificador con un fallo) el resultado no tiene sentido pero no desborda.
#[inline]
fn apply(c: Affine, y: i32, u: i32, v: i32) -> u8 {
    (c.a.wrapping_mul(y).wrapping_add(c.b.wrapping_mul(u)).wrapping_add(c.d.wrapping_mul(v)).wrapping_add(c.e) >> FRAC).clamp(0, 255) as u8
}

/// Escribe `p` en `rgba` (lienzo de `w` x `h`) con su esquina en (x0, y0), recortando lo que se
/// sale; el alfa queda opaco. En coma fija, fila a fila.
#[allow(clippy::too_many_arguments)]
pub(crate) fn to_rgba(p: &Planes, matrix: u16, full: bool, rgba: &mut [u8], w: u32, h: u32, x0: u32, y0: u32) -> Result<(), Error> {
    p.check()?;
    let (cw, ch) = p.chroma_size();
    let [cr, cg, cb] = affine(p.depth, matrix, full, p.mono);
    let vis_w = p.width.min(w.saturating_sub(x0)) as usize;
    let vis_h = p.height.min(h.saturating_sub(y0));
    // Nada que pintar: sin depender de que el contenedor no deje un plano vacio.
    if vis_w == 0 {
        return Ok(());
    }
    let (cw, ch) = (cw as usize, ch as usize);
    let mut tmp = vec![0i32; if p.mono { 0 } else { cw }];
    let (mut u, mut v) = (vec![0i32; if p.mono { 0 } else { p.width as usize }], vec![0i32; if p.mono { 0 } else { p.width as usize }]);
    for y in 0..vis_h {
        let ys = &p.y[(y * p.width) as usize..][..vis_w];
        if !p.mono {
            let (near, far) = if p.sub_y {
                let k = (y >> 1) as usize;
                (k, if y & 1 == 0 { k.saturating_sub(1) } else { (k + 1).min(ch - 1) })
            } else {
                (y as usize, y as usize)
            };
            fn row(pl: &[u16], k: usize, cw: usize) -> &[u16] {
                &pl[k * cw..(k + 1) * cw]
            }
            chroma_row(row(&p.u, near, cw), row(&p.u, far, cw), p.sub_x, p.sub_y, &mut tmp, &mut u);
            chroma_row(row(&p.v, near, cw), row(&p.v, far, cw), p.sub_x, p.sub_y, &mut tmp, &mut v);
        }
        let d = (((y0 + y) * w + x0) * 4) as usize;
        let out = &mut rgba[d..d + vis_w * 4];
        if p.mono {
            for (o, &yy) in out.chunks_exact_mut(4).zip(ys) {
                let g = apply(cr, i32::from(yy), 0, 0);
                o.copy_from_slice(&[g, g, g, 255]);
            }
        } else {
            for (((o, &yy), &uu), &vv) in out.chunks_exact_mut(4).zip(ys).zip(&u).zip(&v) {
                let yy = i32::from(yy);
                o.copy_from_slice(&[apply(cr, yy, uu, vv), apply(cg, yy, uu, vv), apply(cb, yy, uu, vv), 255]);
            }
        }
    }
    Ok(())
}

/// Escribe la luma de `p` como alfa de `rgba`, con su rango.
pub(crate) fn alpha_into(p: &Planes, rgba: &mut [u8], w: u32, h: u32, x0: u32, y0: u32) -> Result<(), Error> {
    p.check()?;
    let [c, ..] = affine(p.depth, 0, p.full_range, true);
    let vis_w = p.width.min(w.saturating_sub(x0)) as usize;
    let vis_h = p.height.min(h.saturating_sub(y0));
    // Nada que pintar: sin depender de que el contenedor no deje un plano vacio.
    if vis_w == 0 {
        return Ok(());
    }
    for y in 0..vis_h {
        let ys = &p.y[(y * p.width) as usize..][..vis_w];
        let d = (((y0 + y) * w + x0) * 4) as usize;
        for (o, &a) in rgba[d..d + vis_w * 4].chunks_exact_mut(4).zip(ys) {
            o[3] = apply(c, i32::from(a), 0, 0);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn planes(w: u32, h: u32, depth: u8, sub: (bool, bool), y: u16, u: u16, v: u16) -> Planes {
        let mut p = Planes {
            width: w,
            height: h,
            depth,
            mono: false,
            sub_x: sub.0,
            sub_y: sub.1,
            full_range: true,
            cicp: None,
            y: vec![y; (w * h) as usize],
            u: vec![],
            v: vec![],
        };
        let (cw, ch) = p.chroma_size();
        p.u = vec![u; (cw * ch) as usize];
        p.v = vec![v; (cw * ch) as usize];
        p
    }

    fn px(p: &Planes, matrix: u16, full: bool) -> [u8; 4] {
        let mut out = vec![0u8; (p.width * p.height * 4) as usize];
        to_rgba(p, matrix, full, &mut out, p.width, p.height, 0, 0).unwrap();
        [out[0], out[1], out[2], out[3]]
    }

    /// Un plano que cae entero a la derecha del lienzo no escribe nada (ni se sale del bufer),
    /// sin depender de que el contenedor lo impida.
    #[test]
    fn plane_right_of_canvas_writes_nothing() {
        let p = planes(4, 4, 8, (true, true), 200, 128, 128);
        let mut out = vec![7u8; 4 * 4 * 4];
        to_rgba(&p, 6, true, &mut out, 4, 4, 9, 1).unwrap();
        alpha_into(&p, &mut out, 4, 4, 9, 1).unwrap();
        assert!(out.iter().all(|&b| b == 7));
    }

    /// Valores de referencia calculados a mano con las formulas de H.273.
    #[test]
    fn matrices_and_ranges() {
        // Gris medio, negro y blanco en rango completo y limitado.
        assert_eq!(px(&planes(2, 2, 8, (true, true), 128, 128, 128), 6, true), [128, 128, 128, 255]);
        assert_eq!(px(&planes(2, 2, 8, (true, true), 16, 128, 128), 6, false), [0, 0, 0, 255]);
        assert_eq!(px(&planes(2, 2, 8, (true, true), 235, 128, 128), 6, false), [255, 255, 255, 255]);
        // Rojo puro en BT.601 completo: Y = 76,245, Cb = 84,97, Cr = 255,5 (redondeados).
        assert_eq!(px(&planes(1, 1, 8, (false, false), 76, 85, 255), 6, true), [254, 0, 0, 255]);
        // El mismo rojo en BT.709: Y = 54,2, Cb = 98,7, Cr = 255,5.
        assert_eq!(px(&planes(1, 1, 8, (false, false), 54, 99, 255), 1, true), [254, 0, 0, 255]);
        // 10 bits: los mismos valores por 4 dan lo mismo.
        assert_eq!(px(&planes(2, 2, 10, (true, false), 64, 512, 512), 6, false), [0, 0, 0, 255]);
        assert_eq!(px(&planes(2, 2, 10, (true, false), 940, 512, 512), 6, false), [255, 255, 255, 255]);
        assert_eq!(px(&planes(1, 1, 12, (false, false), 2048, 2048, 2048), 9, true), [128, 128, 128, 255]);
        // Identidad (GBR): Y es G, U es B, V es R.
        assert_eq!(px(&planes(1, 1, 8, (false, false), 10, 20, 30), 0, true), [30, 10, 20, 255]);
        // YCgCo: Y=128, Cg=128, Co=128 es gris.
        assert_eq!(px(&planes(1, 1, 8, (false, false), 128, 128, 128), 8, true), [128, 128, 128, 255]);
    }

    /// La coma fija da lo mismo que las formulas de H.273 en coma flotante, como mucho a 1 de
    /// distancia (en los empates del redondeo), en todas las matrices, rangos y profundidades, con
    /// muestras de todo el rango (las de fuera del nominal incluidas).
    #[test]
    fn fixed_point_matches_formulas() {
        let mut seed = 12345u32;
        let mut next = |bits: u8| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            ((seed >> 8) & ((1 << bits) - 1)) as u16
        };
        let to8 = |v: f64| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as i32;
        let n = 4096u32;
        let mut ones = 0;
        for depth in [8u8, 10, 12] {
            for full in [true, false] {
                for matrix in [0u16, 1, 4, 5, 6, 7, 8, 9] {
                    let mut p = planes(n, 1, depth, (false, false), 0, 0, 0);
                    for i in 0..n as usize {
                        (p.y[i], p.u[i], p.v[i]) = (next(depth), next(depth), next(depth));
                    }
                    let mut out = vec![0u8; (n * 4) as usize];
                    to_rgba(&p, matrix, full, &mut out, n, 1, 0, 0).unwrap();
                    let scale = f64::from(1u32 << (depth - 8));
                    let (max, mid) = (f64::from((1u32 << depth) - 1), f64::from(1u32 << (depth - 1)));
                    let (yo, yr, cr) = if full { (0.0, max, max) } else { (16.0 * scale, 219.0 * scale, 224.0 * scale) };
                    for i in 0..n as usize {
                        let (y, u, v) = (f64::from(p.y[i]), f64::from(p.u[i]), f64::from(p.v[i]));
                        let yy = (y - yo) / yr;
                        let (cb, cr) = ((u - mid) / cr, (v - mid) / cr);
                        let rgb = match matrix {
                            0 => [(v - yo) / yr, yy, (u - yo) / yr],
                            8 => [yy - cb + cr, yy + cb, yy - cb - cr],
                            _ => {
                                let (kr, kb) = coefficients(matrix).unwrap();
                                let (r, b) = (yy + 2.0 * (1.0 - kr) * cr, yy + 2.0 * (1.0 - kb) * cb);
                                [r, (yy - kr * r - kb * b) / (1.0 - kr - kb), b]
                            }
                        };
                        for c in 0..3 {
                            let d = (i32::from(out[i * 4 + c]) - to8(rgb[c])).abs();
                            assert!(d <= 1, "{depth} bits, completo {full}, matriz {matrix}: {:?} da {} y no {}", (y, u, v), out[i * 4 + c], to8(rgb[c]));
                            ones += d;
                        }
                    }
                    // Alfa con el mismo rango.
                    let mut a = p.clone();
                    a.full_range = full;
                    alpha_into(&a, &mut out, n, 1, 0, 0).unwrap();
                    for i in 0..n as usize {
                        assert!((i32::from(out[i * 4 + 3]) - to8((f64::from(p.y[i]) - yo) / yr)).abs() <= 1);
                    }
                }
            }
        }
        // Las diferencias de 1 son empates raros, no un sesgo.
        assert!(ones < 3 * 4096 * 48 / 200, "{ones}");
    }

    #[test]
    fn monochrome_and_alpha() {
        let mut p = planes(2, 1, 8, (false, false), 200, 0, 0);
        p.mono = true;
        p.u.clear();
        p.v.clear();
        assert_eq!(px(&p, 6, true), [200, 200, 200, 255]);
        let mut out = vec![0u8; 8];
        let mut a = p.clone();
        a.y = vec![16, 235];
        a.full_range = false;
        alpha_into(&a, &mut out, 2, 1, 0, 0).unwrap();
        assert_eq!((out[3], out[7]), (0, 255));
    }

    /// La croma a mitad de resolucion se interpola: el borde entre dos colores queda suave y
    /// las muestras de los extremos conservan su valor.
    #[test]
    fn chroma_upsampling() {
        let mut p = planes(4, 1, 8, (true, false), 128, 128, 128);
        p.v = vec![128, 255];
        let mut out = vec![0u8; 16];
        to_rgba(&p, 0, true, &mut out, 4, 1, 0, 0).unwrap();
        let r: Vec<u8> = out.chunks(4).map(|c| c[0]).collect();
        assert_eq!(r, [128, 160, 223, 255]);
        // Lo mismo en vertical (4:2:0, una columna).
        let mut p = planes(1, 4, 8, (true, true), 128, 128, 128);
        p.v = vec![128, 255];
        to_rgba(&p, 0, true, &mut out, 1, 4, 0, 0).unwrap();
        let r: Vec<u8> = out.chunks(4).map(|c| c[0]).collect();
        assert_eq!(r, [128, 160, 223, 255]);
    }

    #[test]
    fn wrong_plane_sizes_are_rejected() {
        let mut p = planes(3, 3, 8, (true, true), 0, 0, 0);
        p.u.pop();
        let mut out = vec![0u8; 36];
        assert!(to_rgba(&p, 6, true, &mut out, 3, 3, 0, 0).is_err());
        let mut p = planes(3, 3, 8, (true, true), 0, 0, 0);
        p.depth = 16;
        assert!(to_rgba(&p, 6, true, &mut out, 3, 3, 0, 0).is_err());
    }

    /// Una tesela que se sale del lienzo se recorta.
    #[test]
    fn clipped_at_the_canvas_edge() {
        let p = planes(4, 4, 8, (false, false), 255, 128, 128);
        let mut out = vec![0u8; 3 * 3 * 4];
        to_rgba(&p, 6, true, &mut out, 3, 3, 2, 2).unwrap();
        assert_eq!(out.chunks(4).filter(|c| c[3] == 255).count(), 1);
    }
}
