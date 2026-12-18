//! Identidad que anuncia el navegador: el agente de usuario de la cabecera `User-Agent` y de
//! `navigator` (ventanas y workers), si existe `window.chrome` y las Client Hints de agente de
//! usuario (`Sec-CH-UA*` y `navigator.userAgentData`).
//!
//! Por defecto: el agente de Chrome, `window.chrome` vacio y sin Client Hints. Las opciones ocultas
//! `--ua=chrome|propio|minimo|hibrido`, `--window-chrome=si|no` y
//! `--client-hints=rsmium|rsmium-chromium` sirven para medir que hacen las webs con cada identidad:
//! el navegador usa lo mismo en su red y se lo pasa a los renderers por el entorno, asi que todas
//! las superficies dicen lo mismo.

use std::ffi::OsString;

/// Variable de entorno del renderer con el agente de usuario de `navigator`.
pub const ENV_USER_AGENT: &str = "RSM_UA";
/// Variable de entorno del renderer: `1` crea `window.chrome` (vacio), `0` no.
pub const ENV_WINDOW_CHROME: &str = "RSM_WINDOW_CHROME";
/// Variable de entorno del renderer con las marcas de `navigator.userAgentData`.
pub const ENV_CLIENT_HINTS: &str = "RSM_CLIENT_HINTS";

/// Agente de usuario que se anuncia.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UaVariant {
    /// El de Chrome (reducido), el mismo que manda la red por defecto.
    Chrome,
    /// Con la forma de los de escritorio, pero diciendo que es RSmium y sin `Chrome/` ni `Safari/`.
    Own,
    /// Solo el nombre y la version.
    Minimal,
    /// El de Chrome con `RSmium/<version>` al final, como hacen Edge (`Edg/`) y Opera (`OPR/`).
    Hybrid,
}

impl UaVariant {
    pub fn parse(s: &str) -> Option<UaVariant> {
        match s {
            "chrome" => Some(UaVariant::Chrome),
            "propio" => Some(UaVariant::Own),
            "minimo" => Some(UaVariant::Minimal),
            "hibrido" => Some(UaVariant::Hybrid),
            _ => None,
        }
    }

    pub fn user_agent(self) -> String {
        let v = env!("CARGO_PKG_VERSION");
        match self {
            UaVariant::Chrome => rsm_net::default_user_agent(),
            UaVariant::Own => format!("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) RSmium/{v}"),
            UaVariant::Minimal => format!("RSmium/{v}"),
            UaVariant::Hybrid => format!("{} RSmium/{v}", rsm_net::default_user_agent()),
        }
    }
}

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
        let seed = rsm_net::CHROME_MAJOR as usize;
        let grease_v = VERSIONS[seed % VERSIONS.len()];
        let grease = (format!("Not{}A{}Brand", CHARS[seed % CHARS.len()], CHARS[(seed + 1) % CHARS.len()]), grease_v.to_string(), format!("{grease_v}.0.0.0"));
        let v = env!("CARGO_PKG_VERSION");
        let own = ("RSmium".to_string(), v.split('.').next().unwrap_or("0").to_string(), v.to_string());
        let major = rsm_net::CHROME_MAJOR.to_string();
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
            rsm_net::CHROME_MAJOR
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

/// Variables de entorno de los renderers para esta identidad (vacio si no se pidio nada).
pub fn renderer_env(ua: Option<UaVariant>, window_chrome: Option<bool>, hints: Option<ClientHints>) -> Vec<(OsString, OsString)> {
    let mut env = Vec::new();
    if let Some(u) = ua {
        env.push((ENV_USER_AGENT.into(), u.user_agent().into()));
    }
    if let Some(on) = window_chrome {
        env.push((ENV_WINDOW_CHROME.into(), if on { "1" } else { "0" }.into()));
    }
    if let Some(h) = hints {
        env.push((ENV_CLIENT_HINTS.into(), if h == ClientHints::Own { "rsmium" } else { "rsmium-chromium" }.into()));
    }
    env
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variants_are_coherent() {
        let v = env!("CARGO_PKG_VERSION");
        assert_eq!(UaVariant::parse("chrome").unwrap().user_agent(), rsm_net::default_user_agent());
        let own = UaVariant::parse("propio").unwrap().user_agent();
        assert_eq!(own, format!("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) RSmium/{v}"));
        assert!(!own.contains("Chrome/") && !own.contains("Safari/"));
        assert_eq!(UaVariant::parse("minimo").unwrap().user_agent(), format!("RSmium/{v}"));
        assert_eq!(UaVariant::parse("hibrido").unwrap().user_agent(), format!("{} RSmium/{v}", rsm_net::default_user_agent()));
        assert_eq!(UaVariant::parse("otro"), None);
        assert!(renderer_env(None, None, None).is_empty());
        let env = renderer_env(Some(UaVariant::Minimal), Some(true), Some(ClientHints::Own));
        assert_eq!(
            env,
            vec![(ENV_USER_AGENT.into(), format!("RSmium/{v}").into()), (ENV_WINDOW_CHROME.into(), "1".into()), (ENV_CLIENT_HINTS.into(), "rsmium".into())]
        );
    }

    /// Con la version 143 la marca GREASE y el orden coinciden con los de Chrome 143
    /// (`"Google Chrome";v="143", "Chromium";v="143", "Not A(Brand";v="24"`), con RSmium en el
    /// lugar de la marca del producto.
    #[test]
    fn brands_follow_chromium() {
        assert_eq!(rsm_net::CHROME_MAJOR, 143, "revisar las marcas esperadas al cambiar de version");
        let v = env!("CARGO_PKG_VERSION");
        let major = v.split('.').next().unwrap();
        assert_eq!(ClientHints::Own.header(), format!("\"RSmium\";v=\"{major}\", \"Not A(Brand\";v=\"24\""));
        assert_eq!(ClientHints::WithChromium.header(), format!("\"RSmium\";v=\"{major}\", \"Chromium\";v=\"143\", \"Not A(Brand\";v=\"24\""));
        let full: Vec<String> = ClientHints::WithChromium.brands().into_iter().map(|b| b.2).collect();
        assert_eq!(full, vec![v.to_string(), "143.0.0.0".into(), "24.0.0.0".into()]);
        assert_eq!(ClientHints::parse("rsmium"), Some(ClientHints::Own));
        assert_eq!(ClientHints::parse("rsmium-chromium"), Some(ClientHints::WithChromium));
        assert_eq!(ClientHints::parse("chrome"), None);
    }

    #[test]
    fn hidden_options() {
        let args = |a: &[&str]| crate::app::parse_args(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        let o = args(&[]);
        assert_eq!((o.user_agent, o.window_chrome, o.client_hints), (None, None, None));
        let o = args(&["--ua=propio", "--window-chrome=si", "--client-hints=rsmium"]);
        assert_eq!((o.user_agent, o.window_chrome, o.client_hints), (Some(UaVariant::Own), Some(true), Some(ClientHints::Own)));
        let o = args(&["--ua=hibrido", "--window-chrome=no", "--client-hints=rsmium-chromium"]);
        assert_eq!((o.user_agent, o.window_chrome, o.client_hints), (Some(UaVariant::Hybrid), Some(false), Some(ClientHints::WithChromium)));
        let o = args(&["--ua=firefox", "--window-chrome=quiza", "--client-hints=google"]);
        assert_eq!((o.user_agent, o.window_chrome, o.client_hints), (None, None, None));
    }
}
