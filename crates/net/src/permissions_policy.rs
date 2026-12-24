//! Permissions Policy: que puede usar cada documento. La decide el navegador con la politica de
//! quien contiene un marco, sus atributos `allow` y `allowfullscreen` y la cabecera
//! `Permissions-Policy` de cada documento. De los rasgos de la plataforma, los de [`Feature`].
//!
//! No soportado: el resto de rasgos, `Permissions-Policy-Report-Only` y los informes.

use crate::headers::Headers;
use crate::isolation::{Bare, Sf};
use rsm_url::{Origin, Url};

/// Cuantos rasgos hay.
const COUNT: usize = 14;

/// Los rasgos que se aplican.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Feature {
    CrossOriginIsolated,
    Fullscreen,
    PictureInPicture,
    ClipboardRead,
    ClipboardWrite,
    PublicKeyCredentialsCreate,
    PublicKeyCredentialsGet,
    Camera,
    Microphone,
    Geolocation,
    Gamepad,
    Accelerometer,
    Gyroscope,
    Magnetometer,
}

impl Feature {
    pub const ALL: [Feature; COUNT] = [
        Feature::CrossOriginIsolated,
        Feature::Fullscreen,
        Feature::PictureInPicture,
        Feature::ClipboardRead,
        Feature::ClipboardWrite,
        Feature::PublicKeyCredentialsCreate,
        Feature::PublicKeyCredentialsGet,
        Feature::Camera,
        Feature::Microphone,
        Feature::Geolocation,
        Feature::Gamepad,
        Feature::Accelerometer,
        Feature::Gyroscope,
        Feature::Magnetometer,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Feature::CrossOriginIsolated => "cross-origin-isolated",
            Feature::Fullscreen => "fullscreen",
            Feature::PictureInPicture => "picture-in-picture",
            Feature::ClipboardRead => "clipboard-read",
            Feature::ClipboardWrite => "clipboard-write",
            Feature::PublicKeyCredentialsCreate => "publickey-credentials-create",
            Feature::PublicKeyCredentialsGet => "publickey-credentials-get",
            Feature::Camera => "camera",
            Feature::Microphone => "microphone",
            Feature::Geolocation => "geolocation",
            Feature::Gamepad => "gamepad",
            Feature::Accelerometer => "accelerometer",
            Feature::Gyroscope => "gyroscope",
            Feature::Magnetometer => "magnetometer",
        }
    }

    /// Sin decir nada llega a los marcos de cualquier origen (lista por defecto `*`); los demas,
    /// solo a los del mismo (`self`).
    fn everywhere(self) -> bool {
        matches!(self, Feature::PictureInPicture | Feature::Gamepad)
    }
}

/// Origenes a los que una directiva concede un rasgo.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Allowlist {
    /// `*`: cualquiera.
    pub all: bool,
    /// `'src'` de un marco cuyo documento pedido tiene un origen opaco (`data:`, `sandbox`).
    pub opaque_src: bool,
    pub origins: Vec<Origin>,
}

impl Allowlist {
    pub fn matches(&self, origin: &Origin) -> bool {
        self.all || (self.opaque_src && origin.is_opaque()) || self.origins.iter().any(|o| !o.is_opaque() && o.same_origin(origin))
    }

    fn add_src(&mut self, src: &Origin) {
        if src.is_opaque() {
            self.opaque_src = true;
        } else {
            self.origins.push(src.clone());
        }
    }
}

/// Lista que la cabecera `Permissions-Policy` de un documento de origen `own` declara para
/// `feature`; `None` si no la declara (o la cabecera no se puede analizar: se ignora entera).
pub fn declared_allowlist(headers: &Headers, feature: Feature, own: &Origin) -> Option<Allowlist> {
    // Sin tope propio, como Chrome: el analisis es lineal y las cabeceras ya vienen acotadas
    // (`h1::MAX_HEADER_BYTES`). Un tope que la ignorase devolveria la lista por defecto y perderia
    // un `()` del sitio.
    let v = headers.get_combined("permissions-policy")?;
    let items = Sf::new(&v).dictionary_member(feature.name())??;
    let mut out = Allowlist::default();
    for it in items {
        match it {
            Bare::Token("*") => out.all = true,
            Bare::Token("self") if !own.is_opaque() => out.origins.push(own.clone()),
            Bare::Str(s) => {
                if let Some(o) = Url::parse(&s).ok().map(|u| u.origin()).filter(|o| !o.is_opaque()) {
                    out.origins.push(o);
                }
            }
            _ => {}
        }
    }
    Some(out)
}

/// Lista que el atributo `allow` de un marco concede a `feature` ("process permissions policy
/// attributes"): `'self'` es el origen de quien lo contiene; `'src'` (lo que vale sin lista), el de
/// lo que pide su elemento. `None` si el atributo no lo nombra.
pub fn container_allowlist(allow: &str, feature: Feature, parent: &Origin, src: &Origin) -> Option<Allowlist> {
    for directive in allow.split(';') {
        let mut tokens = directive.split_ascii_whitespace();
        if !tokens.next().is_some_and(|name| name.eq_ignore_ascii_case(feature.name())) {
            continue;
        }
        let mut out = Allowlist::default();
        let mut any = false;
        for t in tokens {
            any = true;
            if t == "*" {
                out.all = true;
            } else if t.eq_ignore_ascii_case("'self'") {
                out.origins.push(parent.clone());
            } else if t.eq_ignore_ascii_case("'src'") {
                out.add_src(src);
            } else if t.eq_ignore_ascii_case("'none'") {
            } else if let Some(o) = Url::parse(t).ok().map(|u| u.origin()).filter(|o| !o.is_opaque()) {
                out.origins.push(o);
            }
        }
        if !any {
            out.add_src(src);
        }
        return Some(out);
    }
    None
}

/// Lo que el elemento de un marco concede a cada rasgo.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Container([Option<Allowlist>; COUNT]);

impl Container {
    /// `allow` y `allowfullscreen`, los atributos del elemento; `parent`, el origen de quien lo
    /// contiene; `src`, el de lo que pide (opaco si es `data:` o lleva `sandbox` sin mismo origen;
    /// el de `parent` con `srcdoc` o sin URL).
    pub fn new(allow: &str, allowfullscreen: bool, parent: &Origin, src: &Origin) -> Container {
        let mut lists = Feature::ALL.map(|f| container_allowlist(allow, f, parent, src));
        // `allowfullscreen` es `allow="fullscreen *"`, si `allow` no dice otra cosa.
        let full = &mut lists[Feature::Fullscreen as usize];
        if allowfullscreen && full.is_none() {
            *full = Some(Allowlist { all: true, ..Allowlist::default() });
        }
        Container(lists)
    }
}

/// La politica de un documento. Sin calcular (`default`), no permite nada.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Policy {
    enabled: [bool; COUNT],
    /// Lo que declara su cabecera, que tambien limita a sus marcos.
    declared: [Option<Allowlist>; COUNT],
}

impl Policy {
    pub fn enabled(&self, feature: Feature) -> bool {
        self.enabled[feature as usize]
    }

    /// Documento de nivel superior de origen `origin`, con las cabeceras de su respuesta.
    pub fn top(headers: &Headers, origin: &Origin) -> Policy {
        Policy::with(headers, origin, [true; COUNT])
    }

    /// Documento de origen `origin` en un marco de este, de origen `own`, cuyo elemento concede
    /// `container` ("define an inherited policy for feature in container at origin").
    pub fn frame(&self, own: &Origin, container: &Container, origin: &Origin, headers: &Headers) -> Policy {
        let inherited = Feature::ALL.map(|f| {
            let i = f as usize;
            if !self.enabled[i] || self.declared[i].as_ref().is_some_and(|d| !d.matches(origin)) {
                return false;
            }
            match &container.0[i] {
                Some(list) => list.matches(origin),
                None => f.everywhere() || (!origin.is_opaque() && origin.same_origin(own)),
            }
        });
        Policy::with(headers, origin, inherited)
    }

    /// "Is feature enabled in document for origin": lo heredado y lo que declara su cabecera.
    fn with(headers: &Headers, origin: &Origin, inherited: [bool; COUNT]) -> Policy {
        let declared = Feature::ALL.map(|f| declared_allowlist(headers, f, origin));
        let enabled = Feature::ALL.map(|f| inherited[f as usize] && declared[f as usize].as_ref().is_none_or(|d| d.matches(origin)));
        Policy { enabled, declared }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(pairs: &[(&str, &str)]) -> Headers {
        let mut h = Headers::new();
        for (k, v) in pairs {
            h.append(k, v);
        }
        h
    }
    fn o(s: &str) -> Origin {
        Url::parse(s).unwrap().origin()
    }
    fn list(origins: &[&Origin]) -> Allowlist {
        Allowlist { origins: origins.iter().map(|&o| o.clone()).collect(), ..Allowlist::default() }
    }
    fn any() -> Allowlist {
        Allowlist { all: true, ..Allowlist::default() }
    }

    #[test]
    fn permissions_policy_header() {
        let me = o("https://a.com");
        let d = |v: &str| declared_allowlist(&h(&[("permissions-policy", v)]), Feature::CrossOriginIsolated, &me);
        assert_eq!(d("cross-origin-isolated=()"), Some(Allowlist::default()));
        assert_eq!(d("cross-origin-isolated=*"), Some(any()));
        assert_eq!(d("geolocation=(), cross-origin-isolated=(self \"https://b.com\")"), Some(list(&[&me, &o("https://b.com")])));
        assert_eq!(d("cross-origin-isolated=self"), Some(list(&[&me])));
        // La ultima gana; sin el rasgo, nada; mal formada, se ignora entera.
        assert_eq!(d("cross-origin-isolated=(), cross-origin-isolated=*"), Some(any()));
        assert_eq!(d("geolocation=()"), None);
        assert_eq!(d("cross-origin-isolated=(), ,"), None);
        assert_eq!(d("cross-origin-isolated=(self"), None);
        assert_eq!(d("Cross-Origin-Isolated=()"), None);
    }

    /// El portapapeles: por defecto solo el mismo origen; un marco ajeno necesita `allow`, y la
    /// cabecera de quien lo contiene lo limita.
    #[test]
    fn clipboard_features() {
        let (a, b) = (o("https://a.com"), o("https://b.com"));
        for (feature, name) in [(Feature::ClipboardRead, "clipboard-read"), (Feature::ClipboardWrite, "clipboard-write")] {
            assert_eq!(feature.name(), name);
            let run = |header: &str, allow: &str, child: &Origin| in_frame(feature, header, allow, false, child, child, "");
            assert!(Policy::top(&h(&[]), &a).enabled(feature));
            assert!(!Policy::top(&h(&[("permissions-policy", &format!("{name}=()"))]), &a).enabled(feature));
            assert!(run("", "", &a));
            assert!(!run("", "", &b));
            assert!(run("", name, &b));
            assert!(!run(&format!("{name}=(self)"), name, &b));
        }
    }

    #[test]
    fn allow_attribute() {
        let (a, b) = (o("https://a.com"), o("https://b.com"));
        let c = |allow: &str| container_allowlist(allow, Feature::CrossOriginIsolated, &a, &b);
        assert_eq!(c("cross-origin-isolated"), Some(list(&[&b])));
        assert_eq!(c("fullscreen; cross-origin-isolated *"), Some(any()));
        assert_eq!(c("cross-origin-isolated 'none'"), Some(Allowlist::default()));
        assert_eq!(c("cross-origin-isolated 'SELF'"), Some(list(&[&a])));
        assert_eq!(c("cross-origin-isolated https://c.com/x"), Some(list(&[&o("https://c.com")])));
        assert_eq!(c("camera"), None);
        assert_eq!(container_allowlist("Fullscreen", Feature::Fullscreen, &a, &b), Some(list(&[&b])));
        let opaque = container_allowlist("fullscreen", Feature::Fullscreen, &a, &Origin::new_opaque()).unwrap();
        assert!(opaque.matches(&Origin::new_opaque()) && !opaque.matches(&a) && !opaque.matches(&b));
    }

    /// Si el documento de origen `child` de un marco de `https://a.com` puede usar `feature`.
    fn in_frame(feature: Feature, parent_header: &str, allow: &str, legacy: bool, src: &Origin, child: &Origin, child_header: &str) -> bool {
        let a = o("https://a.com");
        let top = Policy::top(&h(&[("permissions-policy", parent_header)]), &a);
        let container = Container::new(allow, legacy, &a, src);
        top.frame(&a, &container, child, &h(&[("permissions-policy", child_header)])).enabled(feature)
    }

    #[test]
    fn credential_features_default_to_the_same_origin_and_can_be_delegated() {
        let (a, b) = (o("https://a.com"), o("https://b.com"));
        for f in [Feature::PublicKeyCredentialsCreate, Feature::PublicKeyCredentialsGet] {
            assert!(Policy::top(&Headers::new(), &a).enabled(f));
            assert!(in_frame(f, "", "", false, &a, &a, ""));
            assert!(!in_frame(f, "", "", false, &b, &b, ""));
            assert!(in_frame(f, "", f.name(), false, &b, &b, ""));
            let header = format!("{}=()", f.name());
            assert!(!Policy::top(&h(&[("permissions-policy", &header)]), &a).enabled(f));
        }
        // Delegar la firma no delega el alta.
        assert!(!in_frame(Feature::PublicKeyCredentialsCreate, "", "publickey-credentials-get", false, &b, &b, ""));
    }

    #[test]
    fn frames_inherit_the_policy() {
        let (a, b, c) = (o("https://a.com"), o("https://b.com"), o("https://c.com"));
        let full = |allow: &str, legacy: bool, src: &Origin, child: &Origin| in_frame(Feature::Fullscreen, "", allow, legacy, src, child, "");
        // Sin nada, solo el mismo origen.
        assert!(full("", false, &a, &a));
        assert!(!full("", false, &b, &b));
        assert!(!full("autoplay; camera *", false, &b, &b));
        // `allowfullscreen` y `allow="fullscreen"`; lo segundo solo para el origen de `src`.
        assert!(full("", true, &b, &b));
        assert!(full("", true, &b, &c));
        assert!(full("autoplay; fullscreen", false, &b, &b));
        assert!(!full("fullscreen", false, &b, &c));
        assert!(full("fullscreen *", false, &b, &c));
        assert!(full("fullscreen https://b.com", false, &b, &b));
        assert!(!full("fullscreen 'self'", false, &b, &b));
        // `allow` manda sobre `allowfullscreen`.
        assert!(!full("fullscreen 'none'", true, &a, &a));
        assert!(!full("fullscreen https://c.com", true, &b, &b));
        // Aislado (origen opaco): solo si `allow` la nombra.
        let opaque = Origin::new_opaque();
        assert!(!full("", false, &opaque, &opaque));
        assert!(full("fullscreen", false, &opaque, &opaque));
        // La cabecera de quien lo contiene limita lo que puede delegar, y la suya, lo que usa.
        let with = |parent: &str, child: &str| in_frame(Feature::Fullscreen, parent, "fullscreen", false, &b, &b, child);
        assert!(with("", ""));
        assert!(!with("fullscreen=()", ""));
        assert!(!with("fullscreen=(self)", ""));
        assert!(with("fullscreen=(self \"https://b.com\")", ""));
        assert!(!with("", "fullscreen=()"));
        assert!(with("", "fullscreen=(self)"));
        // Imagen en imagen llega a cualquiera salvo que se diga lo contrario.
        let pip = |parent: &str, allow: &str| in_frame(Feature::PictureInPicture, parent, allow, false, &b, &b, "");
        assert!(pip("", ""));
        assert!(!pip("", "picture-in-picture 'none'"));
        assert!(!pip("picture-in-picture=(self)", ""));
        // La raiz: todo, salvo lo que quite su cabecera.
        let top = Policy::top(&h(&[("permissions-policy", "fullscreen=()")]), &a);
        assert!(!top.enabled(Feature::Fullscreen) && top.enabled(Feature::PictureInPicture));
        assert!(!Policy::default().enabled(Feature::Fullscreen));
    }
}
