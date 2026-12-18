//! Idioma que se pide a los sitios (`Accept-Language`).
//!
//! Se deduce de los idiomas preferidos en Windows, pero la lista que sale es corta y
//! generica para no facilitar la huella digital: solo el idioma principal, con la region
//! unicamente si es la mas habitual para ese idioma (`es-ES`, pero `es` para `es-MX`).

/// Lista para cuando Windows no da ninguna.
const FALLBACK: &str = "en-US,en;q=0.9";

/// Region mas habitual de cada idioma: la unica que se envia.
const USUAL_REGION: &[(&str, &str)] = &[
    ("ar", "SA"),
    ("bg", "BG"),
    ("ca", "ES"),
    ("cs", "CZ"),
    ("da", "DK"),
    ("de", "DE"),
    ("el", "GR"),
    ("en", "US"),
    ("es", "ES"),
    ("et", "EE"),
    ("eu", "ES"),
    ("fi", "FI"),
    ("fr", "FR"),
    ("gl", "ES"),
    ("he", "IL"),
    ("hr", "HR"),
    ("hu", "HU"),
    ("id", "ID"),
    ("it", "IT"),
    ("ja", "JP"),
    ("ko", "KR"),
    ("lt", "LT"),
    ("lv", "LV"),
    ("nb", "NO"),
    ("nl", "NL"),
    ("pl", "PL"),
    ("pt", "BR"),
    ("ro", "RO"),
    ("ru", "RU"),
    ("sk", "SK"),
    ("sl", "SI"),
    ("sv", "SE"),
    ("th", "TH"),
    ("tr", "TR"),
    ("uk", "UA"),
    ("vi", "VN"),
    ("zh", "CN"),
];

/// `Accept-Language` a partir de los idiomas preferidos (etiquetas BCP 47, el primero el
/// principal): `es-ES,es;q=0.9`, `es` o `en-US,en;q=0.9` si no hay ninguno valido.
pub fn accept_language(preferred: &[String]) -> String {
    let Some((lang, region)) = preferred.iter().find_map(|t| split_tag(t)) else { return FALLBACK.into() };
    let usual = USUAL_REGION.iter().find(|(l, _)| *l == lang).map(|(_, r)| *r);
    match (region, usual) {
        (Some(r), Some(u)) if r == u => format!("{lang}-{r},{lang};q=0.9"),
        _ => lang,
    }
}

/// `navigator.languages` (y el idioma de `Intl`): las mismas etiquetas que `Accept-Language`, en
/// el mismo orden y sin pesos, como hace Chrome, que saca las dos de la misma lista. Asi la pagina
/// no ve mas idiomas que el servidor ni otros distintos.
pub fn navigator_languages(preferred: &[String]) -> Vec<String> {
    accept_language(preferred).split(',').filter_map(|t| t.split(';').next()).map(str::trim).filter(|t| !t.is_empty()).map(str::to_string).collect()
}

/// Idioma (en minusculas) y region (en mayusculas, si la hay) de una etiqueta BCP 47.
fn split_tag(tag: &str) -> Option<(String, Option<String>)> {
    let mut parts = tag.trim().split(['-', '_']);
    let lang = parts.next()?.to_ascii_lowercase();
    if !(2..=3).contains(&lang.len()) || !lang.bytes().all(|b| b.is_ascii_lowercase()) {
        return None;
    }
    // La region va tras el idioma y, si lo hay, el sistema de escritura (`zh-Hans-CN`).
    let region = parts
        .take(2)
        .find(|p| (p.len() == 2 && p.bytes().all(|b| b.is_ascii_alphabetic())) || (p.len() == 3 && p.bytes().all(|b| b.is_ascii_digit())))
        .map(str::to_ascii_uppercase);
    Some((lang, region))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn al(tags: &[&str]) -> String {
        accept_language(&tags.iter().map(|t| t.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn short_and_generic() {
        assert_eq!(al(&["es-ES", "en-US"]), "es-ES,es;q=0.9");
        assert_eq!(al(&["es-MX", "en-US"]), "es");
        assert_eq!(al(&["en-US"]), "en-US,en;q=0.9");
        assert_eq!(al(&["en-GB"]), "en");
        assert_eq!(al(&["pt-PT"]), "pt");
        assert_eq!(al(&["zh-Hans-CN"]), "zh-CN,zh;q=0.9");
        assert_eq!(al(&["zh-Hant-TW"]), "zh");
        assert_eq!(al(&["es-419"]), "es");
        assert_eq!(al(&["fr"]), "fr");
        assert_eq!(al(&["qps-ploc"]), "qps");
        assert_eq!(al(&["sr-Latn-RS"]), "sr");
        // Solo el principal: los demas idiomas no se envian.
        assert!(!al(&["de-DE", "fr-FR", "en-US"]).contains("fr"));
        // Etiquetas invalidas se saltan; sin ninguna, ingles.
        assert_eq!(al(&["", "x", "123"]), FALLBACK);
        assert_eq!(al(&["", "it-IT"]), "it-IT,it;q=0.9");
        assert_eq!(al(&[]), FALLBACK);
    }

    /// Antes la pagina veia toda la lista de Windows (`["es-ES","en-US"]`) y el servidor solo
    /// `es-ES,es;q=0.9`: dos idiomas distintos segun a quien se preguntara.
    #[test]
    fn navigator_languages_match_the_header() {
        let nl = |tags: &[&str]| navigator_languages(&tags.iter().map(|t| t.to_string()).collect::<Vec<_>>());
        assert_eq!(nl(&["es-ES", "en-US"]), ["es-ES", "es"]);
        assert_eq!(nl(&["es-MX", "en-US"]), ["es"]);
        assert_eq!(nl(&["zh-Hans-CN"]), ["zh-CN", "zh"]);
        assert_eq!(nl(&[]), ["en-US", "en"]);
        for tags in [&["de-DE", "fr-FR"][..], &["pt-BR"], &["x"]] {
            let v: Vec<String> = tags.iter().map(|t| t.to_string()).collect();
            let header = accept_language(&v);
            let langs = navigator_languages(&v);
            assert_eq!(header.split(',').map(|t| t.split(';').next().unwrap()).collect::<Vec<_>>(), langs);
        }
    }
}
