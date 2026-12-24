//! Redirecciones de una en una. Una navegacion con service workers pregunta en cada salto quien
//! responde, asi que la red no los sigue sola: entrega cada redireccion con la peticion que la
//! seguiria, que lleva lo andado. Cada salto sigue las mismas reglas que seguidos de una vez
//! (metodo, cuerpo, `Referer`, `Sec-Fetch-Site`, cookies y el tope de saltos).

use std::time::Instant;

use rsm_url::Url;

use crate::response::SecurityInfo;

/// Lo que una peticion lleva andado de una cadena de redirecciones.
#[derive(Clone, Debug)]
pub struct Chain {
    /// Las URL recorridas; la ultima, la de la peticion.
    pub(crate) url_list: Vec<Url>,
    pub(crate) tainted: bool,
    pub(crate) fetch_site: &'static str,
    /// Subidas a HTTPS ya probadas, para no entrar en bucle.
    pub(crate) upgraded: Vec<String>,
    pub(crate) security: SecurityInfo,
    /// Cuando empezo el primer salto.
    pub(crate) started: Instant,
}
