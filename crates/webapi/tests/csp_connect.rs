//! CSP `connect-src` en todos los caminos de red de los scripts: `fetch`, XHR, `EventSource`,
//! `sendBeacon`, `WebSocket` y los modulos JSON, tambien tras una redireccion. Lo negado no
//! llega al integrador y se avisa con `securitypolicyviolation`.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_webapi::{ResponseHead, WindowOptions};

const POLICY: &str = "connect-src 'self' https://ok.test";

fn page(policy: &str) -> (rsm_webapi::Window, std::rc::Rc<Shared>) {
    let opts = WindowOptions { url: "https://example.test/p".into(), csp: vec![policy.into()], ..Default::default() };
    let (mut w, sh) = window_with("<!DOCTYPE html><html><body></body></html>", opts);
    js(
        &mut w,
        "window.log = []; addEventListener('securitypolicyviolation', e => log.push('csp:' + e.violatedDirective + ':' + e.effectiveDirective + ':' + e.blockedURI + ':' + (e instanceof SecurityPolicyViolationEvent) + ':' + e.disposition))",
    );
    (w, sh)
}

fn urls(sh: &Shared) -> Vec<String> {
    sh.fetches.borrow().iter().map(|f| f.1.url.clone()).collect()
}

#[test]
fn fetch() {
    let (mut w, sh) = page(POLICY);
    js(
        &mut w,
        r#"
        fetch('https://evil.test/a').then(() => log.push('ok'), e => log.push('rechazo:' + (e instanceof TypeError)));
        fetch('data:text/plain,x').then(() => log.push('data'), () => log.push('data negada'));
        fetch('https://ok.test/b');
        fetch('/c');
        "#,
    );
    w.run_tasks(10);
    assert_eq!(urls(&sh), ["https://ok.test/b", "https://example.test/c"]);
    assert_eq!(
        js(&mut w, "log.join('|')"),
        "rechazo:true|data negada|csp:connect-src:connect-src:https://evil.test/a:true:enforce|csp:connect-src:connect-src:data:text/plain,x:true:enforce"
    );
    assert!(errors(&sh).iter().any(|e| e.contains("Refused to connect to 'https://evil.test/a'")), "{:?}", errors(&sh));
}

#[test]
fn default_src_is_the_fallback() {
    let (mut w, sh) = page("default-src 'self'");
    js(&mut w, "fetch('https://evil.test/a').catch(() => log.push('negada')); fetch('/b')");
    w.run_tasks(10);
    assert_eq!(urls(&sh), ["https://example.test/b"]);
    assert_eq!(js(&mut w, "log[0]"), "negada");
}

#[test]
fn xhr() {
    let (mut w, sh) = page(POLICY);
    js(
        &mut w,
        r#"
        const x = new XMLHttpRequest();
        x.open('GET', 'https://evil.test/x');
        x.onerror = () => log.push('error:' + x.status + ':' + x.readyState);
        x.onload = () => log.push('load');
        x.send();
        const y = new XMLHttpRequest();
        y.open('GET', 'https://ok.test/y');
        y.send();
        "#,
    );
    w.run_tasks(10);
    assert_eq!(urls(&sh), ["https://ok.test/y"]);
    assert_eq!(js(&mut w, "log.join('|')"), "csp:connect-src:connect-src:https://evil.test/x:true:enforce|error:0:4");
}

#[test]
fn send_beacon() {
    let (mut w, sh) = page(POLICY);
    // Se acepta (la negativa llega despues, como en el estandar) pero no sale.
    assert_eq!(js(&mut w, "navigator.sendBeacon('https://evil.test/b', 'x')"), "true");
    assert_eq!(js(&mut w, "navigator.sendBeacon('https://ok.test/b', 'x')"), "true");
    w.run_tasks(10);
    assert_eq!(urls(&sh), ["https://ok.test/b"]);
    assert_eq!(js(&mut w, "log.join('|')"), "csp:connect-src:connect-src:https://evil.test/b:true:enforce");
}

#[test]
fn event_source_closes_without_retrying() {
    let (mut w, sh) = page(POLICY);
    js(&mut w, "window.es = new EventSource('https://evil.test/stream'); es.onerror = () => log.push('error:' + es.readyState)");
    for _ in 0..5 {
        w.run_tasks(100);
        sh.now.set(sh.now.get() + 10_000.0);
    }
    w.run_tasks(100);
    assert!(urls(&sh).is_empty(), "{:?}", urls(&sh));
    let log = js(&mut w, "log.join('|')");
    // Cerrado (2) al primer error, sin reintentos (un solo aviso de violacion).
    assert_eq!(js(&mut w, "es.readyState"), "2");
    assert_eq!(log.matches("csp:").count(), 1, "{log}");
    assert!(log.contains("error:2"), "{log}");
}

#[test]
fn websocket_reports_the_violation() {
    let (mut w, _) = page("connect-src 'self'");
    js(&mut w, "new WebSocket('wss://evil.test/s').onerror = () => log.push('error')");
    w.run_tasks(10);
    assert_eq!(js(&mut w, "log.join('|')"), "csp:connect-src:connect-src:wss://evil.test/s:true:enforce|error");
}

#[test]
fn json_modules_follow_connect_src() {
    // `script-src` no los rige: un JSON es un dato.
    let (mut w, sh) = page("connect-src https://ok.test; script-src 'self' 'unsafe-inline'");
    js(
        &mut w,
        r#"
        import('https://evil.test/d.json', { with: { type: 'json' } }).catch(() => log.push('json negado'));
        import('https://ok.test/d.json', { with: { type: 'json' } });
        "#,
    );
    w.run_tasks(10);
    assert_eq!(urls(&sh), ["https://ok.test/d.json"]);
    assert!(js(&mut w, "log.join('|')").contains("json negado"));
}

#[test]
fn redirect_to_a_blocked_url_fails() {
    let (mut w, sh) = page(POLICY);
    js(
        &mut w,
        r#"
        fetch('https://ok.test/r').then(() => log.push('fetch ok'), () => log.push('fetch negado'));
        const x = new XMLHttpRequest();
        x.open('GET', 'https://ok.test/x');
        x.onerror = () => log.push('xhr error');
        x.onload = () => log.push('xhr load');
        x.send();
        fetch('https://ok.test/bien').then(r => log.push('bien ' + r.url));
        "#,
    );
    let ids: Vec<u64> = sh.fetches.borrow().iter().map(|f| f.0).collect();
    assert_eq!(ids.len(), 3);
    let head = |url: &str, redirected: bool| ResponseHead {
        url: url.into(),
        status: 200,
        status_text: "OK".into(),
        headers: Vec::new(),
        response_type: "cors".into(),
        redirected,
    };
    w.fetch_response(ids[0], &head("https://evil.test/r2", true));
    w.fetch_response(ids[1], &head("https://evil.test/x2", true));
    w.fetch_response(ids[2], &head("https://ok.test/otra", true));
    w.run_tasks(10);
    let log = js(&mut w, "log.join('|')");
    assert!(log.contains("fetch negado") && log.contains("xhr error") && log.contains("bien https://ok.test/otra"), "{log}");
    assert!(!log.contains("fetch ok") && !log.contains("xhr load"), "{log}");
    // Redireccion a otro origen: el aviso solo lleva su origen (blockedURI), sin camino.
    assert!(log.matches("csp:connect-src:connect-src:https://evil.test:true").count() == 2, "{log}");
    assert!(!log.contains("evil.test/r2") && !log.contains("evil.test/x2"), "{log}");
    assert_eq!(*sh.aborted.borrow(), ids[..2].to_vec());
}

/// Redireccion que el integrador no siguio por la CSP (`fetch_blocked`): la peticion falla y se
/// avisa con el origen negado; si el integrador manda mas que un origen, se queda en el origen.
/// Tambien para las balizas, que no esperan respuesta.
#[test]
fn integrator_blocked_redirects() {
    let (mut w, sh) = page(POLICY);
    js(
        &mut w,
        r#"
        fetch('https://ok.test/r', { mode: 'no-cors' }).then(() => log.push('fetch ok'), e => log.push('fetch negado'));
        const x = new XMLHttpRequest();
        x.open('GET', 'https://ok.test/x');
        x.onerror = () => log.push('xhr error');
        x.send();
        navigator.sendBeacon('https://ok.test/b', 'x');
        "#,
    );
    let reqs: Vec<(u64, Vec<Vec<String>>)> = sh.fetches.borrow().iter().map(|f| (f.0, f.1.csp_src.clone())).collect();
    assert_eq!(reqs.len(), 3);
    // Cada peticion lleva las fuentes de `connect-src` para que el integrador compruebe los saltos.
    for (_, lists) in &reqs {
        assert_eq!(*lists, vec![vec!["'self'".to_string(), "https://ok.test".to_string()]]);
    }
    w.fetch_blocked(reqs[0].0, "https://evil.test");
    w.fetch_blocked(reqs[1].0, "https://evil.test/camino?secreto=1");
    w.fetch_blocked(reqs[2].0, "https://evil.test");
    // Algo que no es un origen no se avisa.
    w.fetch_blocked(reqs[2].0, "no es una url");
    for (id, _) in &reqs {
        w.fetch_finished(*id, false);
    }
    w.run_tasks(10);
    let log = js(&mut w, "log.join('|')");
    assert!(log.contains("fetch negado") && log.contains("xhr error"), "{log}");
    assert_eq!(log.matches("csp:connect-src:connect-src:https://evil.test:true").count(), 3, "{log}");
    assert!(!log.contains("camino") && !log.contains("secreto"), "{log}");
}

/// `Content-Security-Policy-Report-Only`: avisa (con `disposition` "report") y nunca bloquea, ni
/// se manda al integrador para las redirecciones.
#[test]
fn report_only_reports_and_never_blocks() {
    let (mut w, sh) = page("connect-src 'self' https://ok.test");
    w.add_csp_report_only("connect-src 'none'");
    js(&mut w, "fetch('https://ok.test/a').then(() => log.push('ok')); fetch('https://evil.test/b').catch(() => log.push('negada'))");
    w.run_tasks(10);
    // La de solo aviso no bloquea ok.test; la que bloquea niega evil.test.
    assert_eq!(urls(&sh), ["https://ok.test/a"]);
    let log = js(&mut w, "log.join('|')");
    assert!(log.contains("csp:connect-src:connect-src:https://ok.test/a:true:report"), "{log}");
    assert!(log.contains("csp:connect-src:connect-src:https://evil.test/b:true:enforce"), "{log}");
    assert!(log.contains("csp:connect-src:connect-src:https://evil.test/b:true:report"), "{log}");
    assert!(errors(&sh).iter().any(|e| e.starts_with("[Report Only] Refused to connect to 'https://ok.test/a'")), "{:?}", errors(&sh));
    // Al integrador solo van las listas de las que bloquean.
    let lists = sh.fetches.borrow()[0].1.csp_src.clone();
    assert_eq!(lists, vec![vec!["'self'".to_string(), "https://ok.test".to_string()]]);
    // Solo de aviso: nada se bloquea.
    let (mut w, sh) = page("script-src 'self' 'unsafe-inline'");
    w.add_csp_report_only("connect-src 'none'");
    js(&mut w, "fetch('https://evil.test/c')");
    w.run_tasks(10);
    assert_eq!(urls(&sh), ["https://evil.test/c"]);
}

/// Lo que niega `script-src` tambien se avisa con `securitypolicyviolation`, y la de solo aviso
/// no impide ejecutar.
#[test]
fn script_src_violations_are_reported() {
    let (mut w, sh) = page("script-src 'nonce-n' 'unsafe-eval'");
    w.add_csp_report_only("script-src 'none'");
    js(&mut w, "setTimeout('log.push(\"cadena\")', 0)");
    w.run_tasks(10);
    let log = js(&mut w, "log.join('|')");
    // La cadena se ejecuta ('unsafe-eval' en la que bloquea) y la de solo aviso la avisa.
    assert!(log.contains("cadena") && log.contains("csp:script-src:script-src:eval:true:report"), "{log}");
    let _ = sh;
}

/// Con mas politicas de las que caben en el mensaje, al integrador va una lista vacia (lo niega
/// todo) en vez de recortar politicas, que quitaria restricciones.
#[test]
fn too_many_policies_deny_instead_of_dropping() {
    let (mut w, sh) = page("connect-src https://ok.test");
    for _ in 0..8 {
        w.add_csp("connect-src https://ok.test");
    }
    js(&mut w, "fetch('https://ok.test/a')");
    w.run_tasks(10);
    let lists = sh.fetches.borrow()[0].1.csp_src.clone();
    assert_eq!(lists, vec![Vec::<String>::new()]);
}

/// Una cabecera con varias politicas separadas por comas: la segunda tambien rige.
#[test]
fn comma_separated_policies_all_apply() {
    let (mut w, _) = page("connect-src 'self', script-src 'none'");
    js(&mut w, "setTimeout('log.push(\"ejecutada\")', 0)");
    w.run_tasks(10);
    let log = js(&mut w, "log.join('|')");
    assert!(!log.contains("ejecutada") && log.contains("csp:script-src:script-src:eval:true:enforce"), "{log}");
}

/// Un script que el integrador no deja seguir por la CSP en una redireccion tambien se avisa,
/// con su directiva; su error llega con el fin de la peticion.
#[test]
fn blocked_script_redirects_are_reported() {
    let (mut w, sh) = page("script-src 'self' https://ok.test 'unsafe-inline'");
    js(&mut w, "const s = document.createElement('script'); s.src = 'https://ok.test/s.js'; s.onerror = () => log.push('error'); document.body.append(s)");
    let (id, lists) = sh.fetches.borrow().iter().map(|f| (f.0, f.1.csp_src.clone())).next().unwrap();
    // El script lleva su `script-src` para los saltos.
    assert_eq!(lists, vec![vec!["'self'".to_string(), "https://ok.test".to_string(), "'unsafe-inline'".to_string()]]);
    w.fetch_blocked(id, "https://evil.test/x.js");
    w.fetch_finished(id, false);
    w.run_tasks(10);
    let log = js(&mut w, "log.join('|')");
    assert!(log.contains("csp:script-src-elem:script-src-elem:https://evil.test:true:enforce") && log.contains("error"), "{log}");
}

/// Un modulo redirigido a donde `script-src` no deja no se evalua: la ventana comprueba la URL
/// final, avisa y el import falla.
#[test]
fn redirected_module_to_a_blocked_origin_fails() {
    let (mut w, sh) = page("script-src 'self' https://ok.test 'unsafe-inline'");
    js(&mut w, "import('https://ok.test/m.js').then(() => log.push('cargado'), () => log.push('fallo'))");
    let id = sh.fetches.borrow().iter().find(|f| f.1.url == "https://ok.test/m.js").map(|f| f.0).unwrap();
    let head = ResponseHead {
        url: "https://evil.test/m.js".into(),
        status: 200,
        status_text: "OK".into(),
        headers: vec![("content-type".into(), "text/javascript".into())],
        response_type: "cors".into(),
        redirected: true,
    };
    w.fetch_response(id, &head);
    w.fetch_data(id, b"globalThis.malo = 1");
    w.fetch_finished(id, true);
    w.run_tasks(20);
    let log = js(&mut w, "log.join('|') + '|' + (globalThis.malo === undefined)");
    assert!(log.contains("fallo") && log.contains("csp:script-src-elem:script-src-elem:https://evil.test") && log.ends_with("|true"), "{log}");
}

/// `form-action` y `base-uri` en la ventana: un envio negado no navega (y se avisa); un `<base>`
/// negado no cambia `document.baseURI`.
#[test]
fn form_action_and_base_uri() {
    let (mut w, sh) = page("form-action 'self'; base-uri 'self'; script-src 'unsafe-inline' 'unsafe-eval'");
    js(
        &mut w,
        r#"
        const f = document.createElement('form');
        f.action = 'https://evil.test/robar';
        document.body.append(f);
        f.submit();
        const g = document.createElement('form');
        g.action = '/ok';
        document.body.append(g);
        g.submit();
        const b = document.createElement('base');
        b.href = 'https://evil.test/';
        document.head.append(b);
        log.push(document.baseURI);
        "#,
    );
    w.run_tasks(10);
    let navs: Vec<(String, bool)> = sh.navigations.borrow().iter().map(|n| (n.url.clone(), n.form)).collect();
    assert_eq!(navs, [("https://example.test/ok?".to_string(), true)], "{navs:?}");
    let log = js(&mut w, "log.join('|')");
    assert!(log.starts_with("https://example.test/p") && log.contains("csp:form-action:form-action:https://evil.test/robar"), "{log}");
}

/// Pasado el tope de politicas de `<meta>` rige la que lo niega todo, que tambien niega lo que no
/// cae en `default-src`: ningun formulario sale.
#[test]
fn past_the_meta_policy_limit_no_form_is_submitted() {
    let (mut w, sh) = page("script-src 'unsafe-inline' 'unsafe-eval'");
    js(
        &mut w,
        r#"
        for (let i = 0; i < 80; i++) {
            const m = document.createElement('meta');
            m.httpEquiv = 'Content-Security-Policy';
            m.content = `img-src h${i}.example`;
            document.head.append(m);
        }
        const f = document.createElement('form');
        f.action = '/ok';
        document.body.append(f);
        f.submit();
        "#,
    );
    w.run_tasks(10);
    assert!(sh.navigations.borrow().is_empty());
    let log = js(&mut w, "log.join('|')");
    assert!(log.contains("csp:form-action:form-action:https://example.test/ok"), "{log}");
}

/// La `form-action` de un `<meta>` juzga el destino que de verdad tiene el envio: el `formaction`
/// del boton, con POST, a otra ventana o a `javascript:`. Como Chrome 159.
#[test]
fn form_action_judges_the_destination_of_every_way_of_submitting() {
    let (mut w, sh) = page("script-src 'unsafe-inline' 'unsafe-eval'");
    js(
        &mut w,
        r#"
        const m = document.createElement('meta');
        m.httpEquiv = 'Content-Security-Policy';
        m.content = "form-action 'self'";
        document.head.append(m);
        document.body.innerHTML = `
            <form action="/ok"><button id=a formaction="https://evil.test/formaction"></button></form>
            <form method=post action="https://evil.test/post"><button id=b></button></form>
            <form target=_blank action="https://evil.test/blank"><button id=c></button></form>
            <form target=otra method=post action="https://evil.test/nombre"><button id=d></button></form>
            <form action="javascript:void(0)"><button id=e></button></form>
            <form action="https://evil.test/no"><input name=q value=1><button id=f formaction="/permitida"></button></form>`;
        for (const id of 'abcdef') document.getElementById(id).click();
        "#,
    );
    w.run_tasks(10);
    let navs: Vec<String> = sh.navigations.borrow().iter().map(|n| n.url.clone()).collect();
    assert_eq!(navs, ["https://example.test/permitida?q=1"], "{navs:?}");
    let log = js(&mut w, "log.join('|')");
    for blocked in ["formaction", "post", "blank", "nombre"] {
        assert!(log.contains(&format!("https://evil.test/{blocked}")), "{blocked}: {log}");
    }
}

/// Un formulario GET sin campos deja la consulta vacia en la URL, con su `?`, como Chrome 159.
#[test]
fn a_get_form_without_fields_keeps_the_question_mark() {
    let (mut w, sh) = page("script-src 'unsafe-inline' 'unsafe-eval'");
    js(
        &mut w,
        r#"
        document.body.innerHTML = '<form action="/destino?a=1#f"><button></button></form>';
        document.querySelector('form').submit();
        "#,
    );
    w.run_tasks(10);
    let navs: Vec<String> = sh.navigations.borrow().iter().map(|n| n.url.clone()).collect();
    assert_eq!(navs, ["https://example.test/destino?#f"]);
}

/// El evento lleva la linea y la columna del guion que provoco el aviso, tambien si la
/// navegacion a `javascript:` se comprueba despues.
#[test]
fn el_aviso_dice_de_que_linea_sale() {
    let (mut w, _) = page("connect-src 'none'; script-src 'unsafe-inline'");
    js(&mut w, "addEventListener('securitypolicyviolation', e => log.push(e.blockedURI.split(':')[0] + ' ' + e.lineNumber + ':' + e.columnNumber))");
    js(&mut w, "\n  fetch('https://evil.test/a').catch(() => {});");
    js(&mut w, "\n\n try { eval('1'); } catch {}");
    w.run_tasks(20);
    let log = js(&mut w, "log.filter(l => !l.startsWith('csp:')).join()");
    let places: Vec<(&str, &str)> = log.split(',').filter_map(|l| l.split_once(' ')).collect();
    assert_eq!(places.iter().map(|p| (p.0, p.1.split(':').next().unwrap_or(""))).collect::<Vec<_>>(), [("https", "2"), ("eval", "3")], "{log}");
    assert!(places.iter().all(|p| p.1.split(':').nth(1).and_then(|c| c.parse::<u32>().ok()).is_some_and(|c| c > 1)), "{log}");
}

#[test]
fn con_dos_politicas_incumplidas_los_dos_avisos_dicen_la_linea() {
    let (mut w, _) = window_with(
        "<!DOCTYPE html><body></body>",
        WindowOptions { url: "https://example.test/".into(), csp: vec!["connect-src 'none'".into(), "connect-src 'self'".into()], ..Default::default() },
    );
    js(&mut w, "window.log = []; addEventListener('securitypolicyviolation', e => log.push(e.originalPolicy + ' ' + e.lineNumber)); 1");
    js(&mut w, "\n  fetch('https://evil.test/a').catch(() => {}); 1");
    w.run_tasks(20);
    assert_eq!(js(&mut w, "log.join()"), "connect-src 'none' 2,connect-src 'self' 2");
}

/// Como Chrome: el archivo del aviso es la direccion que se pidio, no la de tras redirigir, y sin
/// consulta ni fragmento; la pila de los errores tampoco ensena la final.
#[test]
fn el_archivo_del_aviso_es_el_que_se_pidio_y_sin_consulta() {
    let (mut w, sh) = page("connect-src 'none'");
    js(
        &mut w,
        "addEventListener('securitypolicyviolation', e => log.push('archivo ' + e.sourceFile));
         const s = document.createElement('script'); s.src = 'https://cdn.test/a.js?k=1#f'; document.body.appendChild(s); 1",
    );
    let (id, _) = sh.fetches.borrow().last().cloned().expect("la peticion del guion");
    let head = ResponseHead {
        url: "https://otro.test/final.js?clave=2".into(),
        status: 200,
        status_text: "OK".into(),
        headers: vec![("content-type".into(), "text/javascript".into())],
        response_type: "basic".into(),
        redirected: true,
    };
    w.fetch_response(id, &head);
    w.fetch_data(id, b"window.pila = new Error().stack; fetch('https://evil.test/').catch(() => {});");
    w.fetch_finished(id, true);
    w.run_tasks(20);
    assert_eq!(js(&mut w, "log.filter(l => l.startsWith('archivo')).join()"), "archivo https://cdn.test/a.js");
    assert_eq!(js(&mut w, "String(pila.includes('https://cdn.test/a.js?k=1')) + pila.includes('otro.test')"), "truefalse");
}
