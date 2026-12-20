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

// Lo que tambien lee el renderer (entorno y Client Hints) vive en `rsm-renderer`.
pub use rsm_renderer::identity::{ClientHints, ENV_CLIENT_HINTS, ENV_USER_AGENT, ENV_WINDOW_CHROME, apply_in_renderer, platform_version};

/// Client Hints de la red con estas marcas: las mismas versiones que ve `navigator.userAgentData`
/// en el renderer, y la misma `platformVersion` (de este Windows).
pub fn net_client_hints(h: ClientHints) -> rsm_net::ClientHints {
    let full = h.brands().iter().map(|(b, _, f)| format!("\"{b}\";v=\"{f}\"")).collect::<Vec<_>>().join(", ");
    rsm_net::ClientHints {
        brands: h.header(),
        full_version_list: full,
        full_version: format!("{}.0.0.0", rsm_url::ua::CHROME_MAJOR),
        platform_version: rsm_renderer::identity::platform_version().to_string(),
    }
}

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
