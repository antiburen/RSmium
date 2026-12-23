//! CSP en el navegador, como segunda barrera del renderer: con las cabeceras
//! `Content-Security-Policy` que conoce de cada documento aplica a cada peticion la directiva de
//! su destino, y comprueba cada redireccion antes de conectar con su destino. Las listas que
//! manda el renderer (las de `<meta>`) se suman y solo restringen. Las de solo aviso
//! (`-Report-Only`) nunca llegan aqui: el navegador no bloquea con ellas.
//!
//! La comparacion es la del renderer (`rsm_webapi::csp_redirect_allowed`), sin caminos.

use rsm_net::isolation::Coep;
use rsm_protocol::{Destination, limits};
use rsm_url::Url;
use rsm_webapi::CspPolicy;
use std::sync::{Arc, Mutex, OnceLock};

/// Cabeceras CSP que se guardan de un documento.
pub(crate) const MAX_HEADERS: usize = 16;
// Lo que se guarda en vez de unas politicas que no caben: lo niega todo (quitar una la
// relajaria), tambien con `sandbox`. La comparte con el renderer.
use rsm_webapi::CSP_DENY_ALL as DENY_ALL;

/// Directiva efectiva (con sus respaldos) de una peticion segun su destino. Un destino que no
/// tenga la suya cuenta como `connect-src`, nunca como «nada».
pub(crate) fn directive(d: Destination) -> &'static [&'static str] {
    match d {
        Destination::Image => &["img-src", "default-src"],
        Destination::Style => &["style-src-elem", "style-src", "default-src"],
        Destination::Font => &["font-src", "default-src"],
        Destination::Media => &["media-src", "default-src"],
        Destination::Worker => &["worker-src", "child-src", "script-src", "default-src"],
        Destination::Manifest => &["manifest-src", "default-src"],
        Destination::Script => &["script-src-elem", "script-src", "default-src"],
        Destination::Empty => &["connect-src", "default-src"],
    }
}

/// Las cabeceras CSP de un documento tal como las guarda el navegador. Con mas de las que caben,
/// una politica que lo niega todo.
pub(crate) fn document_headers<'a>(headers: impl Iterator<Item = &'a str>) -> Vec<String> {
    let all: Vec<String> = headers.map(str::to_string).collect();
    if all.len() > MAX_HEADERS { vec![DENY_ALL.to_string()] } else { all }
}

/// Politicas de `<meta>` que se guardan de un documento.
const MAX_META: usize = 64;
/// Directivas que en un `<meta>` no valen.
const NOT_IN_META: [&str; 4] = ["sandbox", "frame-ancestors", "report-uri", "report-to"];

/// Anade a `stored` la politica de un `<meta>` que cuenta el renderer, sin las directivas que no
/// valen en un `<meta>`. Solo restringe: cada politica se cumple por separado, y pasado el tope
/// se niega todo en vez de olvidar alguna.
pub(crate) fn add_meta_policy(stored: &mut Vec<String>, policy: &str) {
    for part in policy.split(',') {
        let kept: Vec<String> = part
            .split(';')
            .map(|d| d.split_ascii_whitespace().collect::<Vec<_>>().join(" ").chars().filter(|c| !c.is_control()).collect::<String>())
            .filter(|d| d.split(' ').next().is_some_and(|n| !n.is_empty() && !NOT_IN_META.iter().any(|x| n.eq_ignore_ascii_case(x))))
            .collect();
        let mut clean = kept.join("; ");
        if clean.is_empty() || stored.contains(&clean) {
            continue;
        }
        if stored.len() >= MAX_META {
            clean = DENY_ALL.to_string();
            if stored.contains(&clean) {
                return;
            }
        }
        stored.push(clean);
    }
}

/// Lo que hereda un documento sin red de quien lo crea: las politicas de sus cabeceras y las de
/// sus `<meta>` vigentes. Si son demasiadas, una que lo niega todo.
pub(crate) fn inheritable(headers: &[String], meta: &[String]) -> Vec<String> {
    if meta.is_empty() {
        return headers.to_vec();
    }
    let mut all = headers.to_vec();
    for m in meta {
        if !all.contains(m) {
            all.push(m.clone());
        }
    }
    if all.len() > MAX_META { vec![DENY_ALL.to_string()] } else { all }
}

/// Cabeceras con las que un documento sin red recibe la politica que hereda. Si alguna no cabe
/// en una cabecera, una que lo niega todo en vez de perderla.
pub(crate) fn inherited_headers(csp: &[String]) -> Vec<(String, String)> {
    let name = || "content-security-policy".to_string();
    if csp.iter().any(|c| c.len() > limits::MAX_HEADER_VALUE) {
        return vec![(name(), DENY_ALL.to_string())];
    }
    csp.iter().map(|c| (name(), c.clone())).collect()
}

/// Cabeceras de la respuesta de un documento para el renderer (sin `Set-Cookie`): las que caben
/// en el mensaje. Si una `Content-Security-Policy` no cabe (demasiado larga o pasado el tope de
/// cabeceras), va en su lugar una que lo niega todo: el renderer es el unico que aplica los
/// scripts en linea y `eval`, y perderla los dejaria pasar.
pub(crate) fn renderer_headers<N: AsRef<str>, V: AsRef<str>>(all: impl Iterator<Item = (N, V)>) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut lost = false;
    for (n, v) in all {
        let (n, v) = (n.as_ref(), v.as_ref());
        if n.eq_ignore_ascii_case("set-cookie") || n.eq_ignore_ascii_case("set-cookie2") {
            continue;
        }
        // Se guarda un hueco para la que lo niega todo.
        if n.len() <= limits::MAX_HEADER_NAME && v.len() <= limits::MAX_HEADER_VALUE && out.len() < limits::MAX_HEADERS - 1 {
            out.push((n.to_string(), v.to_string()));
        } else if n.eq_ignore_ascii_case("content-security-policy") {
            lost = true;
        }
    }
    if lost {
        out.push(("content-security-policy".to_string(), DENY_ALL.to_string()));
    }
    out
}

/// Listas de la CSP de una peticion: las de las cabeceras del documento para su destino mas
/// las que manda el renderer. De los scripts solo cuentan las politicas sin nonces ni
/// `'strict-dynamic'`, y de las hojas de estilo las sin nonces (alli `'strict-dynamic'` no hace
/// nada): las demas admiten URL que el navegador no puede juzgar (la del elemento con su nonce;
/// el renderer manda entonces las suyas).
pub(crate) fn lists(headers: &[String], dest: Destination, from_renderer: Vec<Vec<String>>) -> Vec<Vec<String>> {
    let names = directive(dest);
    let mut out = Vec::new();
    for p in headers.iter().flat_map(|h| CspPolicy::parse_list(h)) {
        let Some(list) = p.effective(names) else { continue };
        // Un worker no lleva nonce; con `'strict-dynamic'` se admite (CSP3), como un script que
        // no inserta el parser.
        let skip = |s: &String| {
            let s = s.to_ascii_lowercase();
            (s.starts_with("'nonce-") && dest != Destination::Worker) || (s == "'strict-dynamic'" && matches!(dest, Destination::Script | Destination::Worker))
        };
        if matches!(dest, Destination::Script | Destination::Style | Destination::Worker) && list.iter().any(skip) {
            continue;
        }
        out.push(list.to_vec());
    }
    out.extend(from_renderer);
    out
}

/// `url` cumple todas las listas, comparadas como en el renderer, desde el documento `own`.
pub(crate) fn allowed(lists: &[Vec<String>], url: &Url, own: &Url) -> bool {
    rsm_webapi::csp_redirect_allowed(lists, url, own)
}

/// Un WebSocket a `url` contra las listas `connect-src` de quien lo abre.
pub(crate) fn socket_allowed(lists: &[Vec<String>], url: &str, own: &Url) -> bool {
    lists.is_empty() || Url::parse(url).is_ok_and(|u| allowed(lists, &u, own))
}

/// Comprobacion de las redirecciones de una peticion. Al negar deja en `blocked` solo el origen
/// del destino.
pub(crate) fn redirect_check(lists: Vec<Vec<String>>, own: Url, blocked: Arc<Mutex<Option<String>>>) -> rsm_net::RedirectCheck {
    rsm_net::RedirectCheck(Arc::new(move |u: &Url| {
        let ok = allowed(&lists, u, &own);
        if !ok && let Ok(mut b) = blocked.lock() {
            *b = Some(u.origin().serialize());
        }
        ok
    }))
}

/// La peticion de un reproductor (`media-src`): negada con sus listas (ver [`lists`]), o con sus
/// redirecciones comprobadas. `own`: la URL del documento.
pub(crate) fn media(
    req: Result<rsm_net::Request, crate::host::broker::Reject>,
    lists: Vec<Vec<String>>,
    own: Url,
) -> Result<rsm_net::Request, crate::host::broker::Reject> {
    let mut r = req?;
    if lists.is_empty() {
        return Ok(r);
    }
    if !allowed(&lists, &r.url, &own) {
        return Err(crate::host::broker::Reject::Policy("CSP media-src"));
    }
    r.redirect_check = Some(redirect_check(lists, own, Arc::new(Mutex::new(None))));
    Ok(r)
}

/// `form-action` de las politicas de un documento (cabeceras y `<meta>`) para el envio de un
/// formulario a `url`: `Err` si lo niega; si no, la comprobacion de sus redirecciones (`None` sin
/// la directiva). Todo POST cuenta como envio; un renderer comprometido aun puede hacer pasar un
/// envio con GET por un enlace: es una segunda barrera.
pub(crate) fn form_action(form: bool, headers: &[String], url: &Url, ctx: &crate::host::broker::DocContext) -> Result<Option<rsm_net::RedirectCheck>, ()> {
    if !form {
        return Ok(None);
    }
    let own = ctx.network_url().unwrap_or_else(|| ctx.url.clone());
    let lists: Vec<Vec<String>> =
        headers.iter().flat_map(|h| CspPolicy::parse_list(h)).filter_map(|p| p.effective(&["form-action"]).map(<[String]>::to_vec)).collect();
    if lists.is_empty() {
        return Ok(None);
    }
    if !allowed(&lists, url, &own) {
        return Err(());
    }
    Ok(Some(redirect_check(lists, own, Arc::new(Mutex::new(None)))))
}

/// Hueco donde el que bombea la respuesta del script principal de un worker deja las cabeceras
/// CSP de esa respuesta (`None` mientras no llegan, o si no es un script valido del mismo
/// origen que el documento `origin`).
#[derive(Clone)]
pub struct WorkerSlot {
    origin: rsm_url::Origin,
    csp: Arc<Mutex<Option<Vec<String>>>>,
    coep: Arc<OnceLock<Coep>>,
}

impl WorkerSlot {
    /// Para un script que tiene que ser de `origin`.
    pub(crate) fn new(origin: rsm_url::Origin) -> WorkerSlot {
        WorkerSlot { origin, csp: Arc::default(), coep: Arc::default() }
    }

    /// Para un script sin respuesta de red (`blob:` o `data:`): rige la politica heredada.
    pub(crate) fn inherited(origin: rsm_url::Origin, csp: Vec<String>) -> WorkerSlot {
        WorkerSlot { origin, csp: Arc::new(Mutex::new(Some(csp))), coep: Arc::default() }
    }

    /// Las cabeceras CSP de la respuesta; `None` mientras no llega una que valga como script.
    pub(crate) fn policies(&self) -> Option<Vec<String>> {
        self.csp.lock().ok()?.clone()
    }
}

/// Workers de red que el navegador conoce de un documento: su CSP es la de la respuesta de su
/// script principal, que el navegador recibio (el renderer no puede elegirla). Los que no conoce
/// (`blob:`, `data:`, o pasado el tope) se juzgan con la del documento, que heredan.
#[derive(Default)]
pub(crate) struct Workers(Mutex<(rsm_protocol::DocumentId, std::collections::HashMap<u32, WorkerSlot>)>);

/// Workers que se recuerdan por documento.
const MAX_WORKERS: usize = 64;

impl Workers {
    /// Listas CSP de una peticion del documento `doc` (cabeceras `headers`) o de su worker
    /// `worker` (0: el documento), mas las que manda el renderer; y, si es el script principal de
    /// un worker nuevo, el hueco para la CSP de su respuesta.
    ///
    /// Lo de destino `Worker` (el script principal y los `import` estaticos de un worker de
    /// modulo) se juzga siempre con la CSP del documento, que lo crea. Un worker solo se
    /// registra con un script principal pedido en modo `same-origin` a una URL del mismo origen
    /// que el documento (como exige el estandar), y su CSP solo cuenta si la respuesta final
    /// tambien lo es ([`note_worker`]): un renderer no puede hacer pasar las peticiones del
    /// documento por las de un worker de otra procedencia, ni con una redireccion.
    pub(crate) fn lists(
        &self,
        (doc, headers, own): (rsm_protocol::DocumentId, &[String], &Url),
        (worker, url, dest, mode): (u32, &str, Destination, rsm_protocol::RequestMode),
        from_renderer: Vec<Vec<String>>,
    ) -> (Vec<Vec<String>>, Option<WorkerSlot>) {
        let Ok(mut g) = self.0.lock() else { return (lists(headers, dest, from_renderer), None) };
        if g.0 != doc {
            *g = (doc, Default::default());
        }
        if worker == 0 {
            return (lists(headers, dest, from_renderer), None);
        }
        if dest == Destination::Worker {
            let origin = own.origin();
            let same = mode == rsm_protocol::RequestMode::SameOrigin && Url::parse(url).is_ok_and(|u| u.origin().same_origin(&origin));
            let fresh = same && g.1.len() < MAX_WORKERS && !g.1.contains_key(&worker);
            let slot = fresh.then(|| WorkerSlot::new(origin));
            if let Some(s) = &slot {
                g.1.insert(worker, s.clone());
            }
            return (lists(headers, dest, from_renderer), slot);
        }
        let own_csp = g.1.get(&worker).and_then(|s| s.csp.lock().ok().and_then(|c| c.clone()));
        (lists(own_csp.as_deref().unwrap_or(headers), dest, from_renderer), None)
    }

    /// La COEP de la respuesta del script del worker `worker` del documento `doc`; `None` si no
    /// es un worker de red conocido (hereda la del documento).
    pub(crate) fn coep(&self, doc: rsm_protocol::DocumentId, worker: u32) -> Option<Coep> {
        let g = self.0.lock().ok()?;
        g.1.get(&worker).filter(|_| g.0 == doc)?.coep.get().copied()
    }
}

/// Deja en `slot` las cabeceras CSP (y la COEP) de la respuesta del script principal de un
/// worker, si es un script (2xx y tipo JavaScript) cuya URL final `url` es del mismo origen que el
/// documento; si no, el worker se sigue juzgando con las del documento.
pub(crate) fn note_worker(slot: &WorkerSlot, url: &Url, status: u16, headers: &rsm_net::Headers) {
    let essence = headers.get("content-type").unwrap_or("").split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    let script = (200..300).contains(&status) && (essence.ends_with("/javascript") || essence.ends_with("/ecmascript"));
    if script
        && url.origin().same_origin(&slot.origin)
        && let Ok(mut s) = slot.csp.lock()
    {
        *s = Some(document_headers(headers.get_all("content-security-policy")));
        let _ = slot.coep.set(rsm_net::isolation::coep(headers, url.is_potentially_trustworthy()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    /// Como Chrome: `'self'` admite el WebSocket del mismo servidor, cifrado o, desde un
    /// documento `http:`, sin cifrar.
    #[test]
    fn self_admits_websockets_of_the_same_site() {
        let connect = lists(&["connect-src 'self'".to_string()], Destination::Empty, Vec::new());
        for (own, url, ok) in [
            ("http://a.test/p", "ws://a.test/s", true),
            ("http://a.test/p", "wss://a.test/s", true),
            ("https://a.test/p", "wss://a.test/s", true),
            ("http://a.test:8000/p", "ws://a.test:8000/s", true),
            ("https://a.test/p", "ws://a.test/s", false),
            ("https://a.test/p", "wss://b.test/s", false),
            ("http://a.test:8000/p", "ws://a.test:9000/s", false),
        ] {
            assert_eq!(socket_allowed(&connect, url, &u(own)), ok, "{own} {url}");
        }
    }

    /// Lo que no cae en `default-src` tambien queda negado.
    #[test]
    fn deny_all_closes_what_has_no_fallback() {
        let (own, policy) = (u("http://a.test/p"), CspPolicy::parse_list(DENY_ALL));
        for directive in ["default-src", "base-uri", "form-action", "frame-ancestors"] {
            assert!(!policy[0].allows(&[directive], &own, &own), "{directive}");
        }
    }

    #[test]
    fn meta_policies_only_restrict_and_are_bounded() {
        let mut m = Vec::new();
        add_meta_policy(&mut m, "SANDBOX allow-scripts; frame-src  'none' ; Frame-Ancestors *; report-uri /r; report-to g, img-src 'self'");
        assert_eq!(m, ["frame-src 'none'", "img-src 'self'"]);
        add_meta_policy(&mut m, "frame-src 'none'");
        add_meta_policy(&mut m, "sandbox, ,;");
        assert_eq!(m.len(), 2);
        // Una mas amplia se suma, no sustituye.
        add_meta_policy(&mut m, "frame-src *");
        assert_eq!(m, ["frame-src 'none'", "img-src 'self'", "frame-src *"]);
        assert_eq!(inheritable(&["x".into()], &m), ["x", "frame-src 'none'", "img-src 'self'", "frame-src *"]);
        for i in 0..200 {
            add_meta_policy(&mut m, &format!("img-src h{i}.example"));
        }
        assert_eq!((m.len(), m.last().map(String::as_str)), (MAX_META + 1, Some(DENY_ALL)));
        assert_eq!(inheritable(&[], &m), [DENY_ALL]);
    }

    /// La comparacion es la del renderer: `'self'` admite la subida de http a https del mismo
    /// servidor y puerto; `*` y `https://*` lo mismo que en el renderer.
    #[test]
    fn matching_is_the_renderers() {
        let own = u("http://a.test/p");
        let lists = lists(&["connect-src 'self'".to_string()], Destination::Empty, Vec::new());
        assert!(allowed(&lists, &u("https://a.test/otra"), &own), "subida a https del mismo servidor");
        assert!(allowed(&lists, &u("http://a.test/x"), &own));
        assert!(!allowed(&lists, &u("https://b.test/"), &own));
        assert!(allowed(&[vec!["*".into()]], &u("https://b.test/"), &own));
        let https_any = vec![vec!["https://*".to_string()]];
        assert!(allowed(&https_any, &u("https://b.c.test/"), &own));
        assert!(!allowed(&https_any, &u("http://b.test/"), &own));
        // La subida exige el mismo puerto, o los dos por defecto.
        let own_port = u("http://a.test:9999/");
        assert!(allowed(&lists, &u("https://a.test:9999/"), &own_port));
        assert!(!allowed(&lists, &u("https://a.test:8443/"), &own));
        assert!(!allowed(&lists, &u("https://a.test/"), &own_port));
        // Una lista vacia lo niega todo.
        assert!(!allowed(&[Vec::new()], &u("http://a.test/x"), &own));
    }

    /// Cada destino con su directiva (y `default-src`); un renderer que cambia el destino no se
    /// salta la cabecera.
    #[test]
    fn each_destination_has_its_directive() {
        let own = u("https://a.test/");
        let h = vec!["img-src 'self'; style-src 'self'; font-src 'self'; media-src 'self'; worker-src 'self'; connect-src 'self'".to_string()];
        let other = u("https://b.test/x");
        for d in [Destination::Image, Destination::Style, Destination::Font, Destination::Media, Destination::Worker, Destination::Empty] {
            assert!(!allowed(&lists(&h, d, Vec::new()), &other, &own), "{d:?}");
        }
        // `default-src` cubre lo que no se declara; el manifiesto y los scripts tambien.
        let d = vec!["default-src 'self'".to_string()];
        for dest in [Destination::Manifest, Destination::Script, Destination::Image] {
            assert!(!allowed(&lists(&d, dest, Vec::new()), &other, &own), "{dest:?}");
        }
        // Scripts: las politicas con nonce o 'strict-dynamic' no se juzgan aqui.
        let n = vec!["script-src 'nonce-x' https://ok.test".to_string(), "script-src 'strict-dynamic'".to_string()];
        assert!(lists(&n, Destination::Script, Vec::new()).is_empty());
        // Hojas de estilo igual: un `<link nonce>` que la politica admite no se niega aqui.
        let s = vec!["style-src 'nonce-x'".to_string()];
        assert!(lists(&s, Destination::Style, Vec::new()).is_empty());
        // 'strict-dynamic' no cambia nada en las hojas: el navegador las sigue juzgando.
        let sd = vec!["default-src 'self' 'strict-dynamic'".to_string()];
        assert!(!allowed(&lists(&sd, Destination::Style, Vec::new()), &other, &own));
        assert!(lists(&sd, Destination::Script, Vec::new()).is_empty());
        // Workers: con 'strict-dynamic' se admiten (CSP3); un nonce no los admite.
        let sdw = vec!["script-src 'nonce-x' 'strict-dynamic'".to_string()];
        assert!(lists(&sdw, Destination::Worker, Vec::new()).is_empty());
        let nw = vec!["worker-src 'nonce-x'".to_string()];
        assert!(!allowed(&lists(&nw, Destination::Worker, Vec::new()), &other, &own));
        // Las imagenes no llevan nonce: esa politica las sigue negando.
        let dn = vec!["default-src 'nonce-x'".to_string()];
        assert!(!allowed(&lists(&dn, Destination::Image, Vec::new()), &other, &own));
        // Varias politicas en una cabecera, separadas por comas: cada una cuenta.
        let c = vec!["connect-src *, img-src 'none'".to_string()];
        assert!(!allowed(&lists(&c, Destination::Image, Vec::new()), &u("https://a.test/i"), &own));
    }

    /// Medios: las listas de `<meta>` que manda el renderer se suman a las de las cabeceras y
    /// solo restringen; lo admitido sale con la comprobacion de sus redirecciones.
    #[test]
    fn media_adds_the_renderers_lists() {
        let own = u("https://a.test/");
        let req = |s: &str| Ok(rsm_net::Request::get(u(s)));
        let h = vec!["media-src https://a.test https://b.test".to_string()];
        let meta = vec![vec!["https://a.test".to_string()]];
        assert!(media(req("https://b.test/v.mp4"), lists(&h, Destination::Media, Vec::new()), own.clone()).is_ok());
        assert!(media(req("https://b.test/v.mp4"), lists(&h, Destination::Media, meta.clone()), own.clone()).is_err());
        let ok = media(req("https://a.test/v.mp4"), lists(&[], Destination::Media, meta), own.clone()).expect("admitido");
        assert!(ok.redirect_check.is_some());
        assert!(media(req("https://b.test/v.mp4"), lists(&[], Destination::Media, Vec::new()), own).unwrap().redirect_check.is_none());
    }

    /// Una CSP que no cabe en la cabecera que recibe el renderer (9 KB, o pasado el tope de
    /// cabeceras) llega como una que lo niega todo, no desaparece.
    #[test]
    fn renderer_never_loses_a_csp() {
        let long = "script-src 'self' ".to_string() + &"https://x.test ".repeat(9 * 1024 / 15);
        assert!(long.len() > limits::MAX_HEADER_VALUE);
        let got = renderer_headers([("Content-Type", "text/html"), ("Content-Security-Policy", long.as_str()), ("Set-Cookie", "a=1")].into_iter());
        assert_eq!(got, [("Content-Type".to_string(), "text/html".to_string()), ("content-security-policy".to_string(), DENY_ALL.to_string())]);
        let mut many: Vec<(String, String)> = (0..limits::MAX_HEADERS).map(|i| (format!("x-{i}"), "1".to_string())).collect();
        many.push(("Content-Security-Policy".into(), "img-src *".into()));
        let got = renderer_headers(many.iter().map(|(a, b)| (a.as_str(), b.as_str())));
        assert!(got.len() <= limits::MAX_HEADERS);
        assert_eq!(got.last().unwrap().1, DENY_ALL);
        // Lo que cabe pasa tal cual.
        let ok = renderer_headers([("Content-Security-Policy", "img-src *")].into_iter());
        assert_eq!(ok, [("Content-Security-Policy".to_string(), "img-src *".to_string())]);
    }

    /// Mas cabeceras de las que caben, o una que no cabe al heredarla: se niega todo.
    #[test]
    fn too_many_or_too_long_headers_deny() {
        let many: Vec<String> = (0..=MAX_HEADERS).map(|_| "img-src *".to_string()).collect();
        let kept = document_headers(many.iter().map(String::as_str));
        assert_eq!(kept, [DENY_ALL]);
        assert!(!allowed(&lists(&kept, Destination::Image, Vec::new()), &u("https://b.test/"), &u("https://a.test/")));
        let long = vec!["img-src *".to_string() + &" https://x.test".repeat(limits::MAX_HEADER_VALUE / 10)];
        assert_eq!(inherited_headers(&long), [("content-security-policy".to_string(), DENY_ALL.to_string())]);
    }

    /// Un worker solo se registra con su script principal pedido en modo `same-origin` a una URL
    /// del mismo origen, y su CSP solo cuenta si la respuesta final tambien es de ese origen: un
    /// renderer no registra la CSP de otro origen pasando por una redireccion del propio.
    #[test]
    fn workers_need_a_same_origin_main_script() {
        use rsm_protocol::RequestMode::{NoCors, SameOrigin};
        let own = u("http://a.test/p");
        let doc = ["connect-src 'self'".to_string()];
        let w = Workers::default();
        let main = "http://a.test/redir?a=http://b.test/w.js";
        assert!(w.lists((1, &doc, &own), (11, main, Destination::Worker, NoCors), Vec::new()).1.is_none(), "no-cors no registra");
        let slot = w.lists((1, &doc, &own), (12, main, Destination::Worker, SameOrigin), Vec::new()).1.expect("same-origin registra");
        let mut js = rsm_net::Headers::new();
        js.append("content-type", "text/javascript");
        note_worker(&slot, &u("http://b.test/w.js"), 200, &js);
        assert!(slot.csp.lock().unwrap().is_none(), "respuesta final de otro origen");
        note_worker(&slot, &u("http://a.test/w.js"), 200, &js);
        assert_eq!(slot.csp.lock().unwrap().as_deref(), Some(&[][..]), "respuesta final del mismo origen, sin CSP");
        // Sin CSP propia, lo de otro origen pasa por ese worker; por uno sin registrar, no.
        let ask = |worker| w.lists((1, &doc, &own), (worker, "http://b.test/x", Destination::Empty, NoCors), Vec::new()).0;
        assert!(allowed(&ask(12), &u("http://b.test/x"), &own));
        assert!(!allowed(&ask(11), &u("http://b.test/x"), &own));
    }
}
