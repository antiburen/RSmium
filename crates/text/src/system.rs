//! Lo que Chrome en Windows hace con las fuentes del sistema, que se las pide a DirectWrite y no
//! sigue CSS Fonts 4: se queda con el peso mas cercano (a igual distancia, el que se aleja mas de
//! 400), y una fuente variable solo ofrece sus instancias con nombre, repartidas en las familias
//! que separa su tamano optico («Segoe UI Variable Text», «Sitka Small»...). Medido contra Chrome.
//! Las fuentes de una pagina (@font-face) si siguen la especificacion.

use crate::db::FaceInfo;
use crate::font::{Tag, name, var};

/// Datos propios de una cara del sistema.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SystemFace {
    /// Pesos de las instancias con nombre de una fuente variable.
    pub weights: Vec<f32>,
    /// Tamano optico que fija su familia.
    pub opsz: Option<f32>,
}

/// Orden de un peso `v` para el pedido `wanted`: primero la distancia y despues el lado.
pub(crate) fn weight_order(wanted: f32, v: f32) -> (f32, u8) {
    let away = if wanted < 400.0 { v <= wanted } else { v >= wanted };
    ((v - wanted).abs(), u8::from(!away))
}

/// La instancia que DirectWrite daria para un peso.
pub(crate) fn nearest_weight(wanted: f32, weights: &[f32]) -> Option<f32> {
    weights.iter().copied().min_by(|a, b| {
        let (a, b) = (weight_order(wanted, *a), weight_order(wanted, *b));
        a.0.total_cmp(&b.0).then(a.1.cmp(&b.1))
    })
}

/// Palabras de un nombre de instancia que dicen peso o inclinacion, no tamano optico.
const STYLE_WORDS: [&str; 11] = ["thin", "extralight", "light", "semilight", "regular", "medium", "semibold", "bold", "extrabold", "black", "italic"];

struct Size {
    opsz: f32,
    label: String,
    weights: Vec<f32>,
}

/// Las caras que ofrece una fuente variable del sistema: ella misma con los pesos de sus
/// instancias o, si separa tamanos opticos, una por cada tamano, con su propia familia.
pub(crate) fn faces(mut face: FaceInfo, name_table: &[u8], fvar: &[u8]) -> Vec<FaceInfo> {
    let axes = var::parse_axes(fvar);
    let wght = axes.iter().position(|a| a.tag == Tag(*b"wght"));
    let opsz = axes.iter().position(|a| a.tag == Tag(*b"opsz"));
    let mut all: Vec<f32> = Vec::new();
    let mut sizes: Vec<Size> = Vec::new();
    for (id, coords) in var::named_instances(fvar) {
        let weight = wght.and_then(|i| coords.get(i).copied());
        if let Some(w) = weight.filter(|w| !all.contains(w)) {
            all.push(w);
        }
        let Some(size) = opsz.and_then(|i| coords.get(i).copied()) else { continue };
        let label = name::lookup(name_table, id).unwrap_or_default();
        let label: Vec<&str> = label.split_whitespace().filter(|word| !STYLE_WORDS.iter().any(|s| word.eq_ignore_ascii_case(s))).collect();
        let at = sizes.iter().position(|s| s.opsz == size).unwrap_or_else(|| {
            sizes.push(Size { opsz: size, label: String::new(), weights: Vec::new() });
            sizes.len() - 1
        });
        let s = &mut sizes[at];
        if s.label.is_empty() {
            s.label = label.join(" ");
        }
        if let Some(w) = weight.filter(|w| !s.weights.contains(w)) {
            s.weights.push(w);
        }
    }
    sizes.retain(|s| !s.label.is_empty());
    if sizes.len() < 2 {
        face.system = Some(SystemFace { weights: all, opsz: None });
        return vec![face];
    }
    let default_size = opsz.and_then(|i| axes.get(i)).map(|a| a.default);
    sizes
        .into_iter()
        .map(|s| {
            let family = format!("{} {}", face.family, s.label);
            let main = default_size == Some(s.opsz);
            FaceInfo {
                family: family.clone(),
                families: vec![family],
                // Chrome no encuentra la familia sin el nombre del tamano («Segoe UI Variable»).
                full_name: String::new(),
                postscript_name: if main { face.postscript_name.clone() } else { String::new() },
                system: Some(SystemFace { weights: s.weights, opsz: Some(s.opsz) }),
                ..face.clone()
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_nearest_weight_wins_and_a_tie_goes_away_from_regular() {
        let segoe = [300.0, 350.0, 400.0, 600.0, 700.0, 900.0];
        let asked = [100.0, 350.0, 450.0, 500.0, 550.0, 650.0, 750.0, 800.0];
        let got = [300.0, 350.0, 400.0, 600.0, 600.0, 700.0, 700.0, 900.0];
        for (a, g) in asked.into_iter().zip(got) {
            assert_eq!(nearest_weight(a, &segoe), Some(g), "{a}");
        }
        // Sin Semilight, 350 queda a la misma distancia de dos y va a la ligera.
        assert_eq!(nearest_weight(350.0, &[300.0, 400.0, 700.0]), Some(300.0));
        assert_eq!(nearest_weight(550.0, &[400.0, 700.0]), Some(700.0));
    }
}
