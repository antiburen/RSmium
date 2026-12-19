//! CSP `connect-src` en todos los caminos de red de los scripts: `fetch`, XHR, `EventSource`,
//! `sendBeacon`, `WebSocket` y los modulos JSON, tambien tras una redireccion. Lo negado no
//! llega al integrador y se avisa con `securitypolicyviolation`.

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
    let reqs: Vec<(u64, Vec<Vec<String>>)> = sh.fetches.borrow().iter().map(|f| (f.0, f.1.connect_src.clone())).collect();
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
