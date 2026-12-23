//! `<link rel=preconnect>` y `<link rel=dns-prefetch>`: el documento pide que se prepare la conexion
//! con un origen antes de necesitarla. El motor no se adelanta por su cuenta a ninguno.

use crate::host::Host;
use rsm_url::Url;
use std::collections::HashSet;

/// Distintos que un documento puede decir al anfitrion (que pone ademas su propio tope).
const MAX_HINTS: usize = 32;

/// `rel` de un enlace a `url`: si pide preparar la conexion (o solo resolver el nombre), se le dice
/// al anfitrion, una vez por origen (`told`: los ya dichos) y sin la ruta. Con `crossorigin` (salvo
/// `use-credentials`) la conexion es para lo que se pida sin credenciales, que va aparte.
pub(super) fn connection_hint(told: &mut HashSet<(String, bool, bool)>, host: &mut dyn Host, rel: &str, url: &Url, crossorigin: Option<&str>) {
    let has = |w: &str| rel.split_ascii_whitespace().any(|r| r.eq_ignore_ascii_case(w));
    let dns_only = !has("preconnect");
    if (dns_only && !has("dns-prefetch")) || !matches!(url.scheme(), "http" | "https") {
        return;
    }
    let origin = url.origin().serialize();
    let anonymous = !dns_only && crossorigin.is_some_and(|v| !v.eq_ignore_ascii_case("use-credentials"));
    if told.len() < MAX_HINTS && told.insert((origin.clone(), dns_only, anonymous)) {
        host.preconnect(&origin, dns_only, anonymous);
    }
}
