//! Identidad en el renderer: lee del entorno lo que puso el navegador (agente de usuario,
//! `window.chrome`, Client Hints) y lo aplica a `rsm-webapi`. El navegador elige la identidad
//! (`rsmium::identity`) y escribe estas variables al lanzar cada renderer.

/// Variable de entorno del renderer con el agente de usuario de `navigator`.
pub const ENV_USER_AGENT: &str = "RSM_UA";
/// Variable de entorno del renderer: `1` crea `window.chrome` (vacio), `0` no.
pub const ENV_WINDOW_CHROME: &str = "RSM_WINDOW_CHROME";
/// Variable de entorno del renderer con las marcas de `navigator.userAgentData`.
pub const ENV_CLIENT_HINTS: &str = "RSM_CLIENT_HINTS";

/// Marcas que anuncian las Client Hints.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClientHints {
    /// RSmium y la marca GREASE.
    Own,
    /// RSmium, Chromium (el motor que se imita) y la marca GREASE.
    WithChromium,
}

impl ClientHints {
    pub fn parse(s: &str) -> Option<ClientHints> {
        match s {
            "rsmium" => Some(ClientHints::Own),
            "rsmium-chromium" => Some(ClientHints::WithChromium),
            _ => None,
        }
    }

    /// Marcas con su version mayor y completa, en el orden de Chromium para esta version.
    ///
    /// La marca GREASE sale del algoritmo de Chromium (`GenerateBrandVersionList`) con la version
    /// mayor como semilla, y el orden es el que da esa misma semilla: asi la lista es igual en cada
    /// arranque y la de Chromium coincide con la de un Chrome real de la misma version.
    pub fn brands(self) -> Vec<(String, String, String)> {
        const CHARS: [&str; 11] = [" ", "(", ":", "-", ".", "/", ")", ";", "=", "?", "_"];
        const VERSIONS: [&str; 3] = ["8", "99", "24"];
        let seed = rsm_url::ua::CHROME_MAJOR as usize;
        let grease_v = VERSIONS[seed % VERSIONS.len()];
        let grease = (format!("Not{}A{}Brand", CHARS[seed % CHARS.len()], CHARS[(seed + 1) % CHARS.len()]), grease_v.to_string(), format!("{grease_v}.0.0.0"));
        let v = env!("CARGO_PKG_VERSION");
        let own = ("RSmium".to_string(), v.split('.').next().unwrap_or("0").to_string(), v.to_string());
        let major = rsm_url::ua::CHROME_MAJOR.to_string();
        match self {
            // Chromium, con dos marcas: orden {1, 0} si la semilla es impar.
            ClientHints::Own => {
                if seed % 2 == 1 {
                    vec![own, grease]
                } else {
                    vec![grease, own]
                }
            }
            ClientHints::WithChromium => {
                let chromium = ("Chromium".to_string(), major.clone(), format!("{major}.0.0.0"));
                const ORDERS: [[usize; 3]; 6] = [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]];
                let order = ORDERS[seed % ORDERS.len()];
                let mut out = vec![grease.clone(); 3];
                out[order[0]] = grease;
                out[order[1]] = chromium;
                out[order[2]] = own;
                out
            }
        }
    }

    /// Valor de `Sec-CH-UA`.
    pub fn header(self) -> String {
        self.brands().iter().map(|(b, v, _)| format!("\"{b}\";v=\"{v}\"")).collect::<Vec<_>>().join(", ")
    }

    /// Preludio que instala `navigator.userAgentData` en cada realm del renderer.
    ///
    /// Datos de alta entropia reducidos y genericos, como la reduccion del agente de usuario de
    /// Chrome: version completa `<mayor>.0.0.0`, `platformVersion` fija `10.0.0` (lo mismo que ya
    /// dice `Windows NT 10.0` del agente: no distingue Windows 10 de 11), `x86` de 64 bits (lo que
    /// dice `Win64; x64`), sin modelo y sin WoW64.
    pub fn prelude(self) -> String {
        let brands: Vec<String> = self.brands().iter().map(|(b, v, f)| format!("[{},{},{}]", js_str(b), js_str(v), js_str(f))).collect();
        format!(
            "({})({{brands:[{}],platform:'Windows',platformVersion:'10.0.0',architecture:'x86',bitness:'64',uaFullVersion:'{}.0.0.0'}});",
            include_str!("uadata.js").trim_end(),
            brands.join(","),
            rsm_url::ua::CHROME_MAJOR
        )
    }
}

fn js_str(s: &str) -> String {
    let mut o = String::from("'");
    for c in s.chars() {
        match c {
            '\'' | '\\' => {
                o.push('\\');
                o.push(c);
            }
            _ => o.push(c),
        }
    }
    o.push('\'');
    o
}

/// En el renderer, al arrancar: aplica lo que el navegador puso en el entorno.
pub fn apply_in_renderer() {
    let ua = std::env::var(ENV_USER_AGENT).ok();
    let chrome = match std::env::var(ENV_WINDOW_CHROME).ok().as_deref() {
        Some("1") => Some(true),
        Some("0") => Some(false),
        _ => None,
    };
    rsm_webapi::set_identity(ua.as_deref(), chrome);
    if let Some(h) = std::env::var(ENV_CLIENT_HINTS).ok().as_deref().and_then(ClientHints::parse) {
        rsm_webapi::set_realm_prelude(h.prelude());
    }
}
