//! Reglas del estandar que no dependen del estado: URL de script y de ambito, tipo MIME del
//! script, ambito maximo (`Service-Worker-Allowed`) y busqueda del registro de una URL.

use rsm_url::Url;

/// Error de un algoritmo: nombre de la excepcion y mensaje.
pub type Fail = (&'static str, String);

fn type_error(m: String) -> Fail {
    ("TypeError", m)
}

/// La ruta tiene `%2f` o `%5c` (una barra escapada): el estandar no la admite ni en el script ni
/// en el ambito.
fn escaped_slash(u: &Url) -> bool {
    let p = u.path().to_ascii_lowercase();
    p.contains("%2f") || p.contains("%5c")
}

/// URL del script de `register()` ya resuelta (Start Register, pasos 2 a 4): sin fragmento,
/// `http(s)` y sin barras escapadas.
pub fn script_url(mut u: Url) -> Result<Url, Fail> {
    u.set_fragment(None);
    if !matches!(u.scheme(), "http" | "https") {
        return Err(type_error(format!("The URL protocol of the script ('{}') is not supported.", u.as_str())));
    }
    if escaped_slash(&u) {
        return Err(type_error(format!("The provided scriptURL ('{}') includes a disallowed escape character.", u.as_str())));
    }
    Ok(u)
}

/// Ambito de `register()` (pasos 5 a 9): el dado, o `./` del script.
pub fn scope_url(scope: Option<Url>, script: &Url) -> Result<Url, Fail> {
    let mut u = match scope {
        Some(u) => u,
        None => script.join("./").map_err(|_| type_error("The scope URL is invalid.".into()))?,
    };
    u.set_fragment(None);
    if !matches!(u.scheme(), "http" | "https") {
        return Err(type_error(format!("The URL protocol of the scope ('{}') is not supported.", u.as_str())));
    }
    if escaped_slash(&u) {
        return Err(type_error(format!("The provided scope ('{}') includes a disallowed escape character.", u.as_str())));
    }
    Ok(u)
}

/// Esencia MIME en minusculas.
pub fn essence(content_type: &str) -> String {
    content_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase()
}

/// Tipo MIME de JavaScript (MIME Sniffing): el unico que se admite para un script de service
/// worker y para sus `importScripts`.
pub fn is_js_mime(content_type: &str) -> bool {
    matches!(
        essence(content_type).as_str(),
        "application/ecmascript"
            | "application/javascript"
            | "application/x-ecmascript"
            | "application/x-javascript"
            | "text/ecmascript"
            | "text/javascript"
            | "text/javascript1.0"
            | "text/javascript1.1"
            | "text/javascript1.2"
            | "text/javascript1.3"
            | "text/javascript1.4"
            | "text/javascript1.5"
            | "text/jscript"
            | "text/livescript"
            | "text/x-ecmascript"
            | "text/x-javascript"
    )
}

/// Comprueba que `scope` cabe en el ambito maximo del script (Update, paso de la cabecera
/// `Service-Worker-Allowed`): sin cabecera, el directorio del script; con ella, la ruta que da,
/// si es del mismo origen.
pub fn max_scope_allows(scope: &Url, script: &Url, allowed: Option<&str>) -> Result<(), Fail> {
    let max = match allowed {
        None => script.join("./").ok().map(|u| u.path().to_string()),
        Some(v) => script.join(v.trim()).ok().filter(|u| u.origin().same_origin(&script.origin())).map(|u| u.path().to_string()),
    };
    let path = scope.path();
    match max {
        Some(m) if path.starts_with(m.as_str()) => Ok(()),
        Some(m) => Err((
            "SecurityError",
            format!(
                "The path of the provided scope ('{path}') is not under the max scope allowed ('{m}'). Adjust the scope, move the Service Worker script, or use the Service-Worker-Allowed HTTP header to allow the scope."
            ),
        )),
        None => Err(("SecurityError", "The Service-Worker-Allowed header is not a valid same-origin URL.".into())),
    }
}

/// El registro de ambito mas largo que es prefijo de `client` (Match Service Worker
/// Registration): entre `scopes`, el indice del elegido.
pub fn best_match<'a>(scopes: impl Iterator<Item = &'a str>, client: &Url) -> Option<usize> {
    let c = client.without_fragment();
    let c = c.as_str();
    let mut best: Option<(usize, usize)> = None;
    for (i, s) in scopes.enumerate() {
        if c.starts_with(s) && best.is_none_or(|b| s.len() > b.1) {
            best = Some((i, s.len()));
        }
    }
    best.map(|b| b.0)
}
