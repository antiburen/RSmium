//! Espacios de color (ISO 32000-1, 8.6). Sin gestion de color en v1: ICCBased va por su numero de
//! componentes (o su `/Alternate`), CalGray y CalRGB como DeviceGray y DeviceRGB, y CMYK con la
//! conversion ingenua. Indexed, Separation, DeviceN y Lab se calculan de verdad.

use crate::Error;
use crate::document::Document;
use crate::function::Function;
use crate::object::{Dict, Object};

/// Espacios anidados (Indexed sobre DeviceN sobre ICCBased...).
pub const MAX_DEPTH: usize = 6;
/// Componentes de DeviceN.
pub const MAX_COMPONENTS: usize = 32;

#[derive(Clone, Debug)]
pub enum ColorSpace {
    Gray,
    Rgb,
    Cmyk,
    Lab {
        white: [f64; 3],
        range: [f64; 4],
    },
    Indexed {
        base: Box<ColorSpace>,
        hival: usize,
        /// Compartida con la cache de streams de la pagina: un `cs` no la copia.
        lookup: std::rc::Rc<Vec<u8>>,
    },
    /// Separation (n = 1) y DeviceN. `none` es la separacion `/None`, que no pinta.
    Separation {
        n: usize,
        alt: Box<ColorSpace>,
        func: Function,
        none: bool,
    },
    Pattern(Option<Box<ColorSpace>>),
}

/// Pasos que cuesta leer un espacio de color con parametros (un array): resolverlos y copiarlos
/// (medido: unos 3 us un `ICCBased`). La tabla de un `Indexed` cuesta ademas un paso por cada dos
/// bytes (unos 7 us una de 768).
pub const COLORSPACE_STEPS: u64 = 300;

impl ColorSpace {
    /// Lee un espacio de color: nombre o array, resuelto contra `/ColorSpace` de los recursos.
    pub fn parse(doc: &Document, o: &Object, res: Option<&Dict>) -> Result<ColorSpace, Error> {
        ColorSpace::parse_at(doc, o, res, 0)
    }

    fn parse_at(doc: &Document, o: &Object, res: Option<&Dict>, depth: usize) -> Result<ColorSpace, Error> {
        if depth > MAX_DEPTH {
            return Err(Error::Limit("espacios de color anidados"));
        }
        let o = doc.resolve(o)?;
        // Las abreviaturas de las imagenes en linea (`/G`, `/RGB`, `/CMYK`, `/I`) pueden ser tambien
        // nombres de recursos: los recursos van antes.
        if let Object::Name(n) = &o
            && matches!(n.as_slice(), b"G" | b"RGB" | b"CMYK" | b"I")
            && let Some(res) = res
            && let Some(v) = doc.get_key(res, "ColorSpace")?.and_then(|d| d.as_dict().and_then(|d| d.get(&String::from_utf8_lossy(n)).cloned()))
        {
            return ColorSpace::parse_at(doc, &v, None, depth + 1);
        }
        match &o {
            Object::Name(n) => match n.as_slice() {
                b"DeviceGray" | b"G" | b"CalGray" => Ok(ColorSpace::Gray),
                b"DeviceRGB" | b"RGB" | b"CalRGB" => Ok(ColorSpace::Rgb),
                b"DeviceCMYK" | b"CMYK" => Ok(ColorSpace::Cmyk),
                b"Pattern" => Ok(ColorSpace::Pattern(None)),
                b"Indexed" | b"I" => Err(Error::Syntax("Indexed sin parametros", 0)),
                _ => {
                    // Nombre de los recursos.
                    let Some(res) = res else { return Err(Error::Syntax("espacio de color desconocido", 0)) };
                    let Some(dict) = doc.get_key(res, "ColorSpace")? else { return Err(Error::Syntax("sin /ColorSpace", 0)) };
                    let Some(dict) = dict.as_dict() else { return Err(Error::Syntax("/ColorSpace", 0)) };
                    let key = String::from_utf8_lossy(n).into_owned();
                    let v = dict.get(&key).cloned().ok_or(Error::Syntax("espacio de color desconocido", 0))?;
                    // El nombre de un recurso no se resuelve otra vez contra los recursos (ciclos).
                    ColorSpace::parse_at(doc, &v, None, depth + 1)
                }
            },
            Object::Array(a) => {
                doc.budget().steps(COLORSPACE_STEPS)?;
                let fam = a.first().map(|f| doc.resolve(f)).transpose()?.and_then(|f| f.as_name().map(<[u8]>::to_vec)).unwrap_or_default();
                let arg = |i: usize| -> Result<Object, Error> { a.get(i).map(|x| doc.resolve(x)).transpose().map(Option::unwrap_or_default) };
                match fam.as_slice() {
                    b"DeviceGray" | b"G" | b"CalGray" => Ok(ColorSpace::Gray),
                    b"DeviceRGB" | b"RGB" | b"CalRGB" => Ok(ColorSpace::Rgb),
                    b"DeviceCMYK" | b"CMYK" => Ok(ColorSpace::Cmyk),
                    b"ICCBased" => {
                        let s = arg(1)?;
                        let d = s.as_dict().ok_or(Error::Syntax("ICCBased", 0))?;
                        if let Some(alt) = d.get("Alternate")
                            && let Ok(cs) = ColorSpace::parse_at(doc, alt, None, depth + 1)
                            && !matches!(cs, ColorSpace::Pattern(_) | ColorSpace::Indexed { .. })
                        {
                            return Ok(cs);
                        }
                        match doc.get_key(d, "N")?.and_then(|n| n.as_int()) {
                            Some(1) => Ok(ColorSpace::Gray),
                            Some(4) => Ok(ColorSpace::Cmyk),
                            _ => Ok(ColorSpace::Rgb),
                        }
                    }
                    b"Lab" => {
                        let d = arg(1)?;
                        let d = d.as_dict().cloned().unwrap_or_default();
                        let w = nums(doc, &d, "WhitePoint")?;
                        let white = if w.len() == 3 && w[0] > 0.0 && w[2] > 0.0 && w[1] == 1.0 { [w[0], w[1], w[2]] } else { [0.9505, 1.0, 1.089] };
                        let r = nums(doc, &d, "Range")?;
                        let range = if r.len() == 4 { [r[0], r[1], r[2], r[3]] } else { [-100.0, 100.0, -100.0, 100.0] };
                        Ok(ColorSpace::Lab { white, range })
                    }
                    b"Indexed" | b"I" => {
                        let base = ColorSpace::parse_at(doc, a.get(1).unwrap_or(&Object::Null), res, depth + 1)?;
                        if matches!(base, ColorSpace::Pattern(_) | ColorSpace::Indexed { .. }) {
                            return Err(Error::Syntax("base de Indexed", 0));
                        }
                        let hival = arg(2)?.as_int().unwrap_or(0).clamp(0, 255) as usize;
                        let lookup = match arg(3)? {
                            Object::Str(s) => std::rc::Rc::new(s),
                            Object::Stream(s) => doc.shared_stream_bytes(&s)?,
                            _ => std::rc::Rc::new(Vec::new()),
                        };
                        doc.budget().steps(lookup.len() as u64 / 2)?;
                        Ok(ColorSpace::Indexed { base: Box::new(base), hival, lookup })
                    }
                    b"Separation" | b"DeviceN" => {
                        let names = arg(1)?;
                        let (n, none) = if fam == b"Separation" {
                            (1, names.is_name("None"))
                        } else {
                            let v = names.as_array().map(<[Object]>::len).unwrap_or(0);
                            let all_none = names.as_array().is_some_and(|a| a.iter().all(|x| x.is_name("None")));
                            (v, all_none)
                        };
                        if n == 0 || n > MAX_COMPONENTS {
                            return Err(Error::Limit("componentes de DeviceN"));
                        }
                        let alt = ColorSpace::parse_at(doc, a.get(2).unwrap_or(&Object::Null), res, depth + 1)?;
                        if matches!(alt, ColorSpace::Pattern(_) | ColorSpace::Indexed { .. } | ColorSpace::Separation { .. }) {
                            return Err(Error::Syntax("alternativo de Separation", 0));
                        }
                        // Ademas analizar su funcion (unos 3 us una exponencial directa).
                        doc.budget().steps(COLORSPACE_STEPS)?;
                        let func = Function::parse(doc, a.get(3).unwrap_or(&Object::Null))?;
                        Ok(ColorSpace::Separation { n, alt: Box::new(alt), func, none })
                    }
                    b"Pattern" => {
                        let under = match a.get(1) {
                            Some(u) => Some(Box::new(ColorSpace::parse_at(doc, u, res, depth + 1)?)),
                            None => None,
                        };
                        Ok(ColorSpace::Pattern(under))
                    }
                    _ => Err(Error::Unsupported("familia de espacio de color")),
                }
            }
            _ => Err(Error::Syntax("espacio de color", 0)),
        }
    }

    /// Componentes por color.
    pub fn ncomps(&self) -> usize {
        match self {
            ColorSpace::Gray | ColorSpace::Indexed { .. } => 1,
            ColorSpace::Rgb | ColorSpace::Lab { .. } => 3,
            ColorSpace::Cmyk => 4,
            ColorSpace::Separation { n, .. } => *n,
            ColorSpace::Pattern(_) => 0,
        }
    }

    /// Color inicial al fijar el espacio (8.6.5).
    pub fn initial(&self) -> Vec<f64> {
        match self {
            ColorSpace::Cmyk => vec![0.0, 0.0, 0.0, 1.0],
            ColorSpace::Lab { range, .. } => vec![0.0, 0.0f64.clamp(range[0], range[1]), 0.0f64.clamp(range[2], range[3])],
            ColorSpace::Separation { n, .. } => vec![1.0; *n],
            cs => vec![0.0; cs.ncomps()],
        }
    }

    /// Decode por defecto de una imagen con `bpc` bits por componente.
    pub fn default_decode(&self, bpc: u32) -> Vec<f64> {
        match self {
            ColorSpace::Indexed { .. } => vec![0.0, ((1u32 << bpc.min(16)) - 1) as f64],
            ColorSpace::Lab { range, .. } => vec![0.0, 100.0, range[0], range[1], range[2], range[3]],
            cs => [0.0, 1.0].repeat(cs.ncomps()),
        }
    }

    /// True si el espacio no pinta (Separation `/None`).
    pub fn paints_nothing(&self) -> bool {
        matches!(self, ColorSpace::Separation { none: true, .. })
    }

    /// Color en RGB 0..1. Faltan componentes: valen 0.
    pub fn to_rgb(&self, c: &[f64]) -> [f32; 3] {
        self.to_rgb_at(c, 0)
    }

    fn to_rgb_at(&self, c: &[f64], depth: usize) -> [f32; 3] {
        let g = |i: usize| c.get(i).copied().filter(|v| v.is_finite()).unwrap_or(0.0);
        let u = |v: f64| v.clamp(0.0, 1.0) as f32;
        if depth > MAX_DEPTH {
            return [0.0; 3];
        }
        match self {
            ColorSpace::Gray => {
                let v = u(g(0));
                [v; 3]
            }
            ColorSpace::Rgb => [u(g(0)), u(g(1)), u(g(2))],
            ColorSpace::Cmyk => cmyk_to_rgb(g(0), g(1), g(2), g(3)),
            ColorSpace::Lab { white, range } => lab_to_rgb(g(0), g(1).clamp(range[0], range[1]), g(2).clamp(range[2], range[3]), white),
            ColorSpace::Indexed { base, hival, lookup } => {
                let i = g(0).round().clamp(0.0, *hival as f64) as usize;
                let n = base.ncomps();
                let mut comps = [0.0f64; 4];
                for (k, v) in comps.iter_mut().enumerate().take(n.min(4)) {
                    let b = lookup.get(i * n + k).copied().unwrap_or(0) as f64 / 255.0;
                    *v = match base.as_ref() {
                        ColorSpace::Lab { range, .. } => match k {
                            0 => b * 100.0,
                            1 => range[0] + b * (range[1] - range[0]),
                            _ => range[2] + b * (range[3] - range[2]),
                        },
                        _ => b,
                    };
                }
                base.to_rgb_at(&comps[..n.min(4)], depth + 1)
            }
            ColorSpace::Separation { alt, func, .. } => {
                let mut out = Vec::new();
                func.eval(c, &mut out);
                alt.to_rgb_at(&out, depth + 1)
            }
            ColorSpace::Pattern(_) => [0.0; 3],
        }
    }
}

fn nums(doc: &Document, d: &Dict, key: &str) -> Result<Vec<f64>, Error> {
    let Some(o) = doc.get_key(d, key)? else { return Ok(Vec::new()) };
    Ok(o.as_array().map(|a| a.iter().take(16).map(|x| x.as_f64().unwrap_or(0.0)).collect()).unwrap_or_default())
}

/// CMYK a RGB sin perfil: la formula ingenua que usan los lectores sin gestion de color.
pub fn cmyk_to_rgb(c: f64, m: f64, y: f64, k: f64) -> [f32; 3] {
    let k = k.clamp(0.0, 1.0);
    let f = |x: f64| ((1.0 - x.clamp(0.0, 1.0)) * (1.0 - k)) as f32;
    [f(c), f(m), f(y)]
}

/// CIE L*a*b* a sRGB (D65 tras adaptar el blanco de forma simple).
fn lab_to_rgb(l: f64, a: f64, b: f64, white: &[f64; 3]) -> [f32; 3] {
    let fy = (l.clamp(0.0, 100.0) + 16.0) / 116.0;
    let fx = fy + a / 500.0;
    let fz = fy - b / 200.0;
    let g = |t: f64| if t >= 6.0 / 29.0 { t * t * t } else { 108.0 / 841.0 * (t - 4.0 / 29.0) };
    let (x, y, z) = (white[0] * g(fx), white[1] * g(fy), white[2] * g(fz));
    // Escalado de Von Kries muy simple al blanco D65.
    let (x, y, z) = (x * 0.9505 / white[0], y, z * 1.089 / white[2]);
    let r = 3.2406 * x - 1.5372 * y - 0.4986 * z;
    let gg = -0.9689 * x + 1.8758 * y + 0.0415 * z;
    let bb = 0.0557 * x - 0.2040 * y + 1.0570 * z;
    let enc = |v: f64| {
        let v = v.clamp(0.0, 1.0);
        (if v <= 0.0031308 { 12.92 * v } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }) as f32
    };
    [enc(r), enc(gg), enc(bb)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_conversions() {
        assert_eq!(ColorSpace::Gray.to_rgb(&[0.5]), [0.5; 3]);
        assert_eq!(ColorSpace::Rgb.to_rgb(&[2.0, -1.0, f64::NAN]), [1.0, 0.0, 0.0]);
        assert_eq!(ColorSpace::Cmyk.to_rgb(&[0.0, 0.0, 0.0, 1.0]), [0.0; 3]);
        assert_eq!(ColorSpace::Cmyk.to_rgb(&[1.0, 0.0, 0.0, 0.0]), [0.0, 1.0, 1.0]);
        // Faltan componentes: ceros, sin panico.
        assert_eq!(ColorSpace::Rgb.to_rgb(&[]), [0.0; 3]);
        let lab = ColorSpace::Lab { white: [0.9505, 1.0, 1.089], range: [-100.0, 100.0, -100.0, 100.0] };
        let w = lab.to_rgb(&[100.0, 0.0, 0.0]);
        assert!(w.iter().all(|&v| v > 0.99), "{w:?}");
    }

    #[test]
    fn indexed_lookup_is_bounded() {
        let cs = ColorSpace::Indexed { base: Box::new(ColorSpace::Rgb), hival: 1, lookup: vec![255, 0, 0, 0, 0, 255].into() };
        assert_eq!(cs.to_rgb(&[0.0]), [1.0, 0.0, 0.0]);
        assert_eq!(cs.to_rgb(&[1.0]), [0.0, 0.0, 1.0]);
        // Indice por encima de hival: se recorta; tabla corta: ceros.
        assert_eq!(cs.to_rgb(&[9.0]), [0.0, 0.0, 1.0]);
        let short = ColorSpace::Indexed { base: Box::new(ColorSpace::Rgb), hival: 255, lookup: vec![1].into() };
        assert_eq!(short.to_rgb(&[200.0]), [0.0; 3]);
    }
}
