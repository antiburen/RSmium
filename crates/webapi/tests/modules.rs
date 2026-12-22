//! Modulos ES en la ventana: orden frente a los clasicos, grafos, mapas de importacion,
//! `import()`, `import.meta`, CSP y precarga.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_webapi::*;
use std::collections::HashMap;
use std::rc::Rc;

const BASE: &str = "https://example.test/";

struct Net {
    w: Window,
    sh: Rc<Shared>,
    files: HashMap<String, String>,
    served: usize,
}

impl Net {
    /// Analiza `html` hasta el final, atendiendo solo lo que detiene al parser.
    fn new(html: &str, files: &[(&str, &str)], csp: &[&str]) -> Net {
        let sh = Rc::new(Shared::default());
        let files = files.iter().map(|(k, v)| (if k.contains("://") { k.to_string() } else { format!("{BASE}{k}") }, v.to_string())).collect();
        let mut parser = rsm_html::Parser::new(rsm_html::ParserOptions::default());
        parser.feed_str(html);
        parser.finish();
        let opts = WindowOptions { url: BASE.into(), csp: csp.iter().map(|s| s.to_string()).collect(), ..Default::default() };
        let w = Window::with_parser(Box::new(TestHost(sh.clone())), opts, parser).unwrap();
        let mut n = Net { w, sh, files, served: 0 };
        loop {
            let ev = n.w.parser().unwrap().run();
            match ev {
                rsm_html::ParseEvent::Script(s) => {
                    if n.w.parser_script(s) == ScriptOutcome::Blocking {
                        n.serve();
                        n.w.run_blocking_script();
                    }
                    n.w.parser().unwrap().script_finished();
                }
                rsm_html::ParseEvent::Done => break,
                _ => {}
            }
        }
        n.w.finish_parsing();
        n
    }
    fn serve(&mut self) -> usize {
        let reqs: Vec<_> = self.sh.fetches.borrow()[self.served..].to_vec();
        self.served += reqs.len();
        // La red responde en orden inverso: el resultado no puede depender de ello.
        for (id, r) in reqs.iter().rev() {
            match self.files.get(&r.url) {
                Some(src) => {
                    let mime = if r.url.ends_with(".json") {
                        "application/json"
                    } else if r.url.ends_with(".txt") {
                        "text/plain"
                    } else {
                        "text/javascript"
                    };
                    let head = ResponseHead {
                        url: r.url.clone(),
                        status: 200,
                        status_text: "OK".into(),
                        headers: vec![("Content-Type".into(), format!("{mime}; charset=utf-8"))],
                        response_type: "cors".into(),
                        redirected: false,
                    };
                    self.w.fetch_response(*id, &head);
                    self.w.fetch_data(*id, src.as_bytes());
                    self.w.fetch_finished(*id, true);
                }
                None => self.w.fetch_finished(*id, false),
            }
        }
        reqs.len()
    }
    /// Red y tareas hasta que no quede nada.
    fn settle(&mut self) -> &mut Net {
        while self.serve() + self.w.run_tasks(100) > 0 {}
        self
    }
    fn log(&mut self) -> String {
        js(&mut self.w, "log.join()")
    }
    fn urls(&self) -> Vec<String> {
        self.sh.fetches.borrow().iter().map(|r| r.1.url.replace(BASE, "")).collect()
    }
}

fn run(html: &str, files: &[(&str, &str)]) -> Net {
    let mut n = Net::new(html, files, &[]);
    n.settle();
    n
}

#[test]
fn orden_con_los_clasicos() {
    let html = r#"<!DOCTYPE html><script>var log = []; document.addEventListener('DOMContentLoaded', () => log.push('dcl'));</script>
        <script type=module>log.push('m1:' + document.currentScript + ':' + document.readyState + ':' + !!document.getElementById('p')); Promise.resolve().then(() => log.push('micro'))</script>
        <script src=d.js defer></script>
        <script type=module src=m2.js onload="log.push('carga')"></script>
        <script nomodule>log.push('NO')</script><script nomodule src=no.js></script>
        <script type=module async>log.push('async')</script>
        <script>log.push('clasico')</script><p id=p>x</p>"#;
    let mut n = run(html, &[("d.js", "log.push('defer')"), ("m2.js", "import './sub/dep.js'; log.push('m2')"), ("sub/dep.js", "log.push('dep')")]);
    let log = n.log().replace(",async", "");
    assert_eq!(log, "clasico,m1:null:interactive:true,micro,defer,dep,m2,carga,dcl");
    assert!(js(&mut n.w, "String(log.includes('async') && HTMLScriptElement.supports('module') && HTMLScriptElement.supports('importmap'))") == "true");
    assert_eq!(n.w.pending_scripts(), 0);
    assert!(n.w.dom_content_loaded());
    assert!(errors(&n.sh).is_empty(), "{:?}", errors(&n.sh));
}

#[test]
fn grafo_compartido_y_peticiones() {
    let html = "<!DOCTYPE html><script>var log = []</script><script type=module src=a.js crossorigin=use-credentials></script><script type=module>import { n } from './c.js'; log.push(n.k)</script>";
    let files = [
        ("a.js", "import './b.js'; import './c.js'; log.push('a')"),
        ("b.js", "import { n } from './c.js'; n.k++; log.push('b')"),
        ("c.js", "export const n = { k: 1 }; log.push('c')"),
    ];
    let mut n = run(html, &files);
    assert_eq!(n.log(), "c,b,a,2");
    // Cada modulo se pide una vez, con CORS.
    let mut urls = n.urls();
    urls.sort();
    assert_eq!(urls, ["a.js", "b.js", "c.js"]);
    let reqs = n.sh.fetches.borrow();
    assert!(reqs.iter().all(|r| r.1.mode == "cors" && r.1.destination == Destination::Module));
    let creds = |u: &str| reqs.iter().find(|r| r.1.url.ends_with(u)).map(|r| r.1.credentials.clone()).unwrap();
    assert_eq!((creds("a.js"), creds("b.js"), creds("c.js")), ("include".into(), "include".into(), "same-origin".into()));
}

#[test]
fn errores() {
    let html = r#"<!DOCTYPE html><script>var log = []; addEventListener('error', e => { log.push(e.message); e.preventDefault() }, true);</script>
        <script type=module src=falta.js onerror="log.push('E1')"></script>
        <script type=module onerror="log.push('E2')">import './falta2.js'</script>
        <script type=module src=sintaxis.js onload="log.push('L3')"></script>
        <script type=module>import { nada } from './ok.js'</script>
        <script type=module>import 'desnudo'</script>
        <script type=module src=tipo.txt onerror="log.push('E4')"></script>
        <script type=module>throw new Error('lanzado')</script>
        <script type=module>await 0; throw new Error('tarde')</script>
        <script type=module>log.push('fin')</script>"#;
    let mut n = run(html, &[("sintaxis.js", "let let"), ("ok.js", "export let n"), ("tipo.txt", "log.push('no')")]);
    let log = n.log();
    let find = |s: &str| log.find(s).unwrap_or_else(|| panic!("falta {s} en {log}"));
    let order = [
        "E1",
        "E2",
        "SyntaxError",
        "L3",
        "does not provide an export named 'nada'",
        "Failed to resolve module specifier \"desnudo\"",
        "E4",
        "lanzado",
        "tarde",
        "fin",
    ]
    .map(find);
    assert!(order.is_sorted(), "{log}");
    assert!(!log.contains("no,"), "{log}");
}

#[test]
fn importacion_dinamica_y_meta() {
    let html = "<!DOCTYPE html><base href=/base/><script>var log = []; import('./d.js').then(m => { log.push(m.default); return import('./d.js') }).then(m => log.push(m.url))</script>
        <script src=/js/c.js></script>
        <script type=module>log.push(import.meta.url, import.meta.resolve('./x')); import('./no.js').catch(e => log.push(e.name)); import('nada').catch(e => log.push(e.name));
        const j = await import('./j.json', { with: { type: 'json' } }); log.push(j.default.v)</script>";
    let files = [
        ("base/d.js", "export default 'd'; export const url = import.meta.url"),
        ("js/c.js", "import('./e.js').then(m => log.push(m.e))"),
        ("js/e.js", "export let e = 'e'"),
        ("base/j.json", "{\"v\": 7}"),
    ];
    let mut n = run(html, &files);
    let log = n.log();
    let mut parts: Vec<&str> = log.split(',').collect();
    parts.sort();
    assert_eq!(parts, ["7", "TypeError", "TypeError", "d", "e", "https://example.test/base/", "https://example.test/base/d.js", "https://example.test/base/x"]);
    // Un fallo de red no se recuerda.
    js(&mut n.w, "log = []");
    n.files.insert(format!("{BASE}base/no.js"), "export let v = 'ahora si'".into());
    js(&mut n.w, "import('./no.js').then(m => log.push(m.v)); 0");
    assert_eq!(n.settle().log(), "ahora si");
}

#[test]
fn mapas_de_importacion() {
    let html = r#"<!DOCTYPE html><script>var log = []; addEventListener('error', e => log.push(e.error.name));</script>
        <script type=importmap>{ "imports": { "lib": "/v1/lib.js", "lib/": "/v1/", "lib/especial/": "/v2/", "nulo": null, "/directo.js": "./otro.js" },
          "scopes": { "/viejo/": { "lib": "/v0/lib.js" } }, "integrity": { "/v1/lib.js": "sha256-AAAA" } }</script>
        <script type=importmap>{ "imports": { "lib": "/no.js", "nuevo": "/v1/nuevo.js" } }</script>
        <script type=module>import 'lib'; import 'lib/a.js'; import 'lib/especial/b.js'; import '/directo.js'; import './viejo/m.js'; import 'nuevo'</script>
        <script type=module>import 'nulo'</script><script type=module>import 'lib/../fuera.js'</script>
        <script type=importmap>[]</script>"#;
    let names = ["v1/lib.js", "v1/a.js", "v2/b.js", "otro.js", "v0/lib.js", "v1/nuevo.js"];
    let mut files: Vec<(&str, String)> = names.iter().map(|n| (*n, format!("log.push('{n}')"))).collect();
    files.push(("viejo/m.js", "import 'lib'; log.push('m')".into()));
    let files: Vec<(&str, &str)> = files.iter().map(|(a, b)| (*a, b.as_str())).collect();
    let mut n = run(html, &files);
    assert_eq!(n.log(), "TypeError,v1/lib.js,v1/a.js,v2/b.js,otro.js,v0/lib.js,m,v1/nuevo.js,TypeError,TypeError");
    let reqs = n.sh.fetches.borrow();
    assert_eq!(reqs.iter().find(|r| r.1.url.ends_with("v1/lib.js")).unwrap().1.integrity, "sha256-AAAA");
}

#[test]
fn csp_en_cada_modulo() {
    let html = r#"<!DOCTYPE html><script nonce=n>var log = []; import('https://otro.test/x.js').catch(() => log.push('din'))</script>
        <script type=module>log.push('NO')</script>
        <script type=module nonce=n src=https://otro.test/raiz.js></script>
        <script type=module src=/propio.js onerror="1"></script>"#;
    let files = [
        ("https://otro.test/raiz.js", "import './hijo.js'; log.push('raiz')"),
        ("https://otro.test/hijo.js", "log.push('hijo')"),
        ("propio.js", "import 'https://otro.test/raiz2.js'; log.push('NO')"),
        ("https://otro.test/x.js", "log.push('x')"),
    ];
    let mut n = Net::new(html, &files, &["script-src 'self' 'nonce-n'"]);
    n.settle();
    let log = n.log();
    assert!(matches!(log.as_str(), "x,hijo,raiz" | "hijo,raiz,x" | "hijo,x,raiz"), "{log}");
    // Con nonce, sus importaciones lo heredan; sin el, el hijo de otro origen ni se pide.
    assert!(!n.urls().iter().any(|u| u.contains("raiz2")));
    assert!(errors(&n.sh).iter().any(|e| e.contains("raiz2.js") && e.contains("Content Security Policy")));
    // `strict-dynamic`: lo que importa un script de confianza se admite.
    let mut n = Net::new(
        "<!DOCTYPE html><script nonce=n>var log = []; import('https://otro.test/hijo.js')</script>",
        &files,
        &["script-src 'nonce-n' 'strict-dynamic'"],
    );
    n.settle();
    assert_eq!(n.log(), "hijo");
}

#[test]
fn insertados_por_script_y_precarga() {
    let mut n = run(
        "<!DOCTYPE html><script>var log = []</script><link id=l rel=modulepreload href=p.js><body>",
        &[("p.js", "log.push('p')"), ("q.js", "import './p.js'; log.push('q')"), ("r.js", "log.push('r')")],
    );
    js(&mut n.w, "document.getElementById('l').onload = () => log.push('precargado'); 0");
    let link = n.w.document().element_by_id("l").unwrap();
    n.w.preload_module(link);
    n.settle();
    assert_eq!(n.log(), "precargado");
    js(
        &mut n.w,
        "for (const s of ['q.js', 'r.js']) { const e = document.createElement('script'); e.type = 'module'; e.async = false; e.src = s; e.onload = () => log.push('+' + s); document.body.append(e) }
         const i = document.createElement('script'); i.type = 'module'; i.textContent = 'log.push(\"en linea\")'; document.body.append(i); log.push('despues');",
    );
    assert_eq!(n.settle().log(), "precargado,despues,en linea,p,q,+q.js,r,+r.js");
    assert_eq!(n.urls().iter().filter(|u| *u == "p.js").count(), 1);
}

#[test]
fn limites() {
    // Cadena sin fin: cada modulo importa otro distinto.
    let mut n = Net::new("<!DOCTYPE html><script>var log = []; import('/0.js').catch(e => log.push(e.name))</script>", &[], &[]);
    for i in 0..limits::MAX_MODULE_DEPTH + 10 {
        n.files.insert(format!("{BASE}{i}.js"), format!("import './{}.js'", i + 1));
    }
    assert_eq!(n.settle().log(), "TypeError");
    assert!(n.urls().len() <= limits::MAX_MODULE_DEPTH as usize + 1);
}
