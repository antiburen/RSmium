//! Cache Storage de extremo a extremo sin procesos: la ventana habla con un `rsm_cache::Engine`
//! en el mismo hilo, como lo haria con el navegador, y la red la contesta la prueba.

mod common;
use common::*;
use rsm_cache::Engine;
use rsm_idb::Client;
use rsm_idb::tlv::{Item, Stream, frame};
use rsm_webapi::*;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

const ORIGIN: &str = "https://example.test";

/// El "navegador": el motor, la corriente de la ventana y la cuenta de bytes sin atender que
/// lleva el de verdad (`MAX_QUEUED` por renderer).
struct Browser {
    e: Engine,
    stream: Stream,
    /// Llamadas recibidas y aun sin atender, con sus bytes.
    held: VecDeque<(Item, usize)>,
    /// No atender hasta que la prueba lo diga.
    hold: bool,
    outstanding: usize,
    max_outstanding: usize,
    /// Las respuestas se cambian por estos bytes (para probar un navegador que habla mal).
    corrupt: Option<Vec<u8>>,
    /// Cambia cada respuesta antes de enviarla (bien formada, pero con datos que la pagina no
    /// puede convertir en objetos).
    tweak: Option<fn(&mut rsm_cache_wire::Reply)>,
}

impl Browser {
    fn new() -> Browser {
        Browser {
            e: Engine::new(),
            stream: Stream::default(),
            held: VecDeque::new(),
            hold: false,
            outstanding: 0,
            max_outstanding: 0,
            corrupt: None,
            tweak: None,
        }
    }

    /// Recibe lo enviado por la ventana y, si no retiene, lo atiende y contesta.
    fn serve(&mut self, w: &mut Window, sh: &Shared) {
        let msgs: Vec<(u32, Vec<u8>)> = std::mem::take(&mut *sh.cache.borrow_mut());
        for (ctx, data) in msgs {
            assert_eq!(ctx, 0);
            for f in self.stream.push(&data).expect("corriente valida") {
                let mut b = Vec::new();
                frame(&f, &mut b);
                self.outstanding += b.len();
                self.max_outstanding = self.max_outstanding.max(self.outstanding);
                self.held.push_back((f, b.len()));
            }
        }
        if self.hold {
            return;
        }
        let part = (ORIGIN.to_string(), ORIGIN.to_string());
        while let Some((f, size)) = self.held.pop_front() {
            self.outstanding -= size;
            let r = self.e.handle(Client { host: 1, page: 1, doc: 1, ctx: 0 }, &part, &f).expect("mensaje valido: el renderer no se salta los limites");
            if let Some(mut r) = r {
                if let Some(t) = self.tweak {
                    let mut rep = rsm_cache_wire::Reply::decode(&r).expect("respuesta del motor");
                    t(&mut rep);
                    r = rep.encode();
                }
                let mut out = Vec::new();
                frame(&r, &mut out);
                if let Some(c) = &self.corrupt {
                    out = c.clone();
                }
                w.cache_message(0, &out);
            }
        }
    }
}

/// Contesta las peticiones de red nuevas: `404` en la ruta da 404, `opaca` una respuesta opaca,
/// `vary` una con `Vary: *`, `grande` 100 MiB y lo demas 200 con un cuerpo que dice su URL.
fn serve_net(w: &mut Window, sh: &Shared, served: &mut usize) {
    let reqs: Vec<(RequestId, String)> = sh.fetches.borrow()[*served..].iter().map(|r| (r.0, r.1.url.clone())).collect();
    *served += reqs.len();
    for (id, url) in reqs {
        let (status, ty, headers) = if url.contains("404") {
            (404, "basic", vec![("Content-Type".to_string(), "text/plain".to_string())])
        } else if url.contains("opaca") {
            (0, "opaque", vec![])
        } else if url.contains("vary") {
            (200, "basic", vec![("Vary".to_string(), "Accept, *".to_string())])
        } else {
            (200, "basic", vec![("Content-Type".to_string(), "text/plain".to_string()), ("X-Uno".to_string(), "1".to_string())])
        };
        let head = ResponseHead { url: url.clone(), status, status_text: "OK".into(), headers, response_type: ty.into(), redirected: false };
        w.fetch_response(id, &head);
        if url.contains("grande") {
            w.fetch_data(id, &vec![7u8; 100 << 20]);
        } else if ty != "opaque" {
            w.fetch_data(id, format!("cuerpo de {url}").as_bytes());
        }
        w.fetch_finished(id, true);
    }
}

fn finished(w: &mut Window) -> bool {
    js(w, "String(self.done === true)") == "true"
}

/// Atiende tareas, red y Cache Storage hasta que `done` sea verdad. `between` se llama en cada
/// vuelta con el navegador (para soltar lo retenido).
fn pump(w: &mut Window, sh: &Shared, br: &mut Browser, mut between: impl FnMut(&mut Window, &mut Browser)) {
    let end = Instant::now() + Duration::from_secs(60);
    let mut served = 0;
    loop {
        w.run_tasks(1000);
        serve_net(w, sh, &mut served);
        br.serve(w, sh);
        between(w, br);
        w.run_tasks(1000);
        if finished(w) {
            return;
        }
        assert!(Instant::now() < end, "tiempo agotado; consola: {:?}; log: {}", sh.console.borrow(), js(w, "JSON.stringify(self.log)"));
        if w.next_wakeup().is_none() {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

fn start(w: &mut Window, src: &str) {
    js(
        w,
        &format!(
            "self.log = []; self.done = false; {ASSERT}\n(async () => {{ try {{ {src} }} catch (e) {{ log.push('EXC ' + e.name + ': ' + e.message); }} self.done = true; }})();"
        ),
    );
}

fn run_in(url: &str, src: &str) -> (String, Vec<String>) {
    run_with(WindowOptions { url: url.into(), ..Default::default() }, src)
}

fn run_with(opts: WindowOptions, src: &str) -> (String, Vec<String>) {
    let (mut w, sh) = window_with("<!DOCTYPE html><body>", opts);
    let mut br = Browser::new();
    start(&mut w, src);
    pump(&mut w, &sh, &mut br, |_, _| {});
    (js(&mut w, "log.join('\\n')"), errors(&sh))
}

fn run(src: &str) -> (String, Vec<String>) {
    run_in(&format!("{ORIGIN}/a.html"), src)
}

/// Rechazo de una promesa: el nombre del error.
const R: &str = "const rej = async p => { try { await p; return 'ok'; } catch (e) { return e.name; } };";

#[test]
fn guardar_buscar_y_borrar() {
    let (log, errs) = run(&format!(
        "{R}
        const c = await caches.open('v1');
        log.push('open ' + (c instanceof Cache) + ' ' + Object.prototype.toString.call(c) + ' ' + Object.prototype.toString.call(caches));
        await c.put('/x?q=1', new Response('hola', {{ status: 201, statusText: 'Creado', headers: {{ 'X-A': 'b' }} }}));
        await c.put(new Request('/y'), new Response(new Uint8Array([1, 2, 3])));
        const r = await c.match('/x?q=1');
        log.push('match ' + r.status + ' ' + r.statusText + ' ' + r.headers.get('x-a') + ' ' + r.type + ' ' + (await r.text()));
        log.push('sin query ' + (await c.match('/x')) + ' ' + (await c.match('/x', {{ ignoreSearch: true }})).status);
        log.push('post ' + (await c.match(new Request('/x?q=1', {{ method: 'POST' }}))) + ' ' + (await c.match(new Request('/x?q=1', {{ method: 'POST' }}), {{ ignoreMethod: true }})).status);
        const all = await c.matchAll();
        log.push('matchAll ' + all.length + ' ' + Object.isFrozen(all));
        const keys = await c.keys();
        log.push('keys ' + keys.map(k => new URL(k.url).pathname + new URL(k.url).search).join(',') + ' ' + (keys[0] instanceof Request) + ' ' + keys[0].method);
        log.push('bytes ' + new Uint8Array(await (await c.match('/y')).arrayBuffer()).join(','));
        log.push('caches.match ' + (await caches.match('/y')).status + ' ' + (await caches.match('/y', {{ cacheName: 'otra' }})));
        log.push('has ' + await caches.has('v1') + ' ' + await caches.has('no'));
        await caches.open('v2');
        log.push('names ' + (await caches.keys()).join(','));
        log.push('delete entry ' + await c.delete('/y') + ' ' + await c.delete('/y') + ' ' + (await c.keys()).length);
        log.push('delete cache ' + await caches.delete('v1') + ' ' + await caches.delete('v1') + ' ' + (await caches.keys()).join(','));
        log.push('sigue abierta ' + (await c.match('/x?q=1')).status);
        log.push('nombre largo ' + await rej(caches.open('n'.repeat(1025))));
        log.push('sin args ' + await rej(caches.open()) + ' ' + await rej(c.put('/z')));
        log.push('ajeno ' + await rej(Cache.prototype.match.call({{}}, '/x')) + ' ' + await rej(CacheStorage.prototype.keys.call(c)));
        log.push('ctor ' + (() => {{ try {{ new Cache(); }} catch (e) {{ return e.name; }} }})());
        "
    ));
    assert_eq!(
        log,
        "open true [object Cache] [object CacheStorage]\n\
         match 201 Creado b default hola\n\
         sin query undefined 201\n\
         post undefined 201\n\
         matchAll 2 true\n\
         keys /x?q=1,/y true GET\n\
         bytes 1,2,3\n\
         caches.match 200 undefined\n\
         has true false\n\
         names v1,v2\n\
         delete entry true false 1\n\
         delete cache true false v2\n\
         sigue abierta 201\n\
         nombre largo TypeError\n\
         sin args TypeError TypeError\n\
         ajeno TypeError TypeError\n\
         ctor TypeError"
    );
    assert!(errs.is_empty(), "{errs:?}");
}

#[test]
fn put_comprueba_peticion_y_respuesta() {
    let (log, errs) = run(&format!(
        "{R}
        const c = await caches.open('v');
        log.push('post ' + await rej(c.put(new Request('/a', {{ method: 'POST', body: 'x' }}), new Response('b'))));
        log.push('esquema ' + await rej(c.put('data:text/plain,a', new Response('b'))));
        log.push('206 ' + await rej(c.put('/a', new Response('b', {{ status: 206 }}))));
        log.push('vary ' + await rej(c.put('/a', new Response('b', {{ headers: {{ Vary: 'Accept, *' }} }}))));
        const usada = new Response('b'); await usada.text();
        log.push('usada ' + await rej(c.put('/a', usada)));
        log.push('no respuesta ' + await rej(c.put('/a', 'b')));
        const r = new Response('cuerpo');
        await c.put('/a', r);
        log.push('consumida ' + r.bodyUsed);
        const s = new Response(new ReadableStream({{ start(k) {{ k.enqueue(new TextEncoder().encode('flujo')); k.close(); }} }}));
        await c.put('/s', s);
        log.push('flujo ' + await (await c.match('/s')).text());
        log.push('vacia ' + (await c.match('/a')).bodyUsed + ' ' + await (await c.match('/a')).text());
        log.push('match data ' + await c.match('data:text/plain,a') + ' ' + await c.delete('data:text/plain,a'));
        "
    ));
    assert_eq!(
        log,
        "post TypeError\n\
         esquema TypeError\n\
         206 TypeError\n\
         vary TypeError\n\
         usada TypeError\n\
         no respuesta TypeError\n\
         consumida true\n\
         flujo flujo\n\
         vacia false cuerpo\n\
         match data undefined false"
    );
    assert!(errs.is_empty(), "{errs:?}");
}

#[test]
fn add_y_add_all_con_la_red() {
    let (log, errs) = run(&format!(
        "{R}
        const c = await caches.open('v');
        await c.add('/uno');
        const r = await c.match('/uno');
        log.push('add ' + r.status + ' ' + r.type + ' ' + r.headers.get('x-uno') + ' ' + new URL(r.url).pathname + ' ' + await r.text());
        await c.addAll(['/dos', new Request('/tres')]);
        log.push('addAll ' + (await c.keys()).length);
        log.push('404 ' + await rej(c.addAll(['/cuatro', '/404'])) + ' ' + (await c.keys()).length);
        log.push('vary ' + await rej(c.add('/vary')));
        log.push('opaca ' + await rej(c.add(new Request('/opaca', {{ mode: 'no-cors' }}))));
        log.push('duplicada ' + await rej(c.addAll(['/cinco', '/cinco'])) + ' ' + (await c.keys()).length);
        log.push('esquema ' + await rej(c.add('data:text/plain,a')));
        log.push('no iterable ' + await rej(c.addAll(5)));
        await c.addAll([]);
        const o = await fetch('/opaca', {{ mode: 'no-cors' }});
        await c.put('/o', o);
        const m = await c.match('/o');
        log.push('opaca guardada ' + m.type + ' ' + m.status + ' ' + m.body + ' ' + [...m.headers].length);
        "
    ));
    assert_eq!(
        log,
        "add 200 basic 1 /uno cuerpo de https://example.test/uno\n\
         addAll 3\n\
         404 TypeError 3\n\
         vary TypeError\n\
         opaca TypeError\n\
         duplicada InvalidStateError 3\n\
         esquema TypeError\n\
         no iterable TypeError\n\
         opaca guardada opaque 0 null 0"
    );
    assert!(errs.is_empty(), "{errs:?}");
}

/// `caches` es `[SecureContext]`: no existe en una pagina http.
#[test]
fn solo_en_contexto_seguro() {
    let (log, _) = run_in(
        "http://inseguro.test/a.html",
        "log.push(typeof caches + ' ' + ('caches' in self) + ' ' + typeof Cache + ' ' + typeof CacheStorage + ' ' + isSecureContext);",
    );
    assert_eq!(log, "undefined false undefined undefined false");
    let (log, _) = run("log.push(typeof caches + ' ' + Object.keys(self).includes('caches') + ' ' + typeof Cache + ' ' + (caches === caches));");
    assert_eq!(log, "object true function true");
}

/// Un origen opaco (marco aislado) no tiene particion: las operaciones fallan con SecurityError
/// sin llegar al navegador.
#[test]
fn origen_opaco_falla_sin_enviar() {
    let (mut w, sh) =
        window_with("<!DOCTYPE html><body>", WindowOptions { url: format!("{ORIGIN}/a.html"), origin: Some("null".into()), ..Default::default() });
    let mut br = Browser::new();
    start(&mut w, &format!("{R} log.push(await rej(caches.open('a')) + ' ' + await rej(caches.keys()) + ' ' + await rej(caches.match('/x')));"));
    pump(&mut w, &sh, &mut br, |_, _| {});
    assert_eq!(js(&mut w, "log.join('\\n')"), "SecurityError SecurityError SecurityError");
    assert_eq!(br.max_outstanding, 0, "no se envio nada");
}

/// Lo enviado y sin respuesta nunca pasa del tope: lo demas espera en la cola, en orden, y sale
/// cuando llegan respuestas.
#[test]
fn bytes_sin_respuesta_acotados() {
    const LIMIT: usize = 4000;
    cache_in_flight_limit_for_tests(Some(LIMIT));
    let (mut w, sh) = window_with("<!DOCTYPE html><body>", WindowOptions { url: format!("{ORIGIN}/a.html"), ..Default::default() });
    let mut br = Browser::new();
    br.hold = true;
    start(
        &mut w,
        "const c = await caches.open('v');
         const body = 'x'.repeat(1500);
         await Promise.all([0, 1, 2, 3, 4, 5, 6, 7].map(i => c.put('/p' + i, new Response(body))));
         const ks = await c.keys();
         log.push(ks.length + ' ' + (await (await c.match('/p7')).text()).length);",
    );
    // Se sueltan las llamadas retenidas de una en una vuelta.
    let mut turns = 0;
    pump(&mut w, &sh, &mut br, |w, br| {
        turns += 1;
        if turns % 3 == 0 {
            br.hold = false;
            br.serve(w, &Shared::default());
            br.hold = true;
        }
    });
    cache_in_flight_limit_for_tests(None);
    assert_eq!(js(&mut w, "log.join('\\n')"), "8 1500");
    assert!(br.max_outstanding <= LIMIT, "sin respuesta: {} > {LIMIT}", br.max_outstanding);
    assert!(br.max_outstanding > LIMIT / 2, "la prueba llena la cola: {}", br.max_outstanding);
}

/// Un lote mayor que una llamada del navegador se rechaza en la pagina (el navegador expulsaria
/// al renderer).
#[test]
fn lote_demasiado_grande() {
    // Con heap para crear cuerpos del tamano del limite.
    let opts = WindowOptions { url: format!("{ORIGIN}/a.html"), limits: rsm_js::Limits { heap_bytes: 2 << 30, ..Default::default() }, ..Default::default() };
    let (log, errs) = run_with(opts, &format!(
        "{R}
        const c = await caches.open('v');
        const big = new Uint8Array(100 * 1024 * 1024);
        log.push('vacio ' + await rej(c.addAll([])));
        const reqs = [];
        for (let i = 0; i < 1001; i++) reqs.push('/r' + i);
        log.push('mil y una ' + await rej(c.addAll(reqs)));
        log.push('cuerpo grande ' + await rej(c.put('/g', new Response(new Uint8Array(128 * 1024 * 1024 + 1)))));
        log.push('cabeceras ' + await rej(c.put('/h', new Response('x', {{ headers: Object.fromEntries(Array.from({{ length: 300 }}, (_, i) => ['x-' + i, 'v']) ) }}))));
        log.push('dos de cien ' + await rej(c.addAll(['/grande1', '/grande2'])) + ' ' + (await c.keys()).length);
        await c.put('/b', new Response(big));
        log.push('grande cabe ' + (await (await c.match('/b')).arrayBuffer()).byteLength);
        "
    ));
    assert_eq!(
        log,
        "vacio ok\n\
         mil y una QuotaExceededError\n\
         cuerpo grande QuotaExceededError\n\
         cabeceras QuotaExceededError\n\
         dos de cien QuotaExceededError 0\n\
         grande cabe 104857600"
    );
    assert!(errs.is_empty(), "{errs:?}");
}

/// Mas `Cache` abiertos que los que admite el navegador: el que sobra falla en la pagina.
#[test]
fn manejadores_acotados() {
    let (log, errs) = run(&format!(
        "{R}
        const all = [];
        for (let i = 0; i < 10000; i++) all.push(caches.open('v'));
        await Promise.all(all);
        log.push('sobra ' + await rej(caches.open('v')));
        log.push('otras siguen ' + await caches.has('v'));
        "
    ));
    assert_eq!(log, "sobra QuotaExceededError\notras siguen true");
    assert!(errs.is_empty(), "{errs:?}");
}

/// Una respuesta ilegible del navegador: lo pendiente falla y Cache Storage deja de funcionar en
/// la pagina, sin colgarla.
#[test]
fn respuesta_ilegible() {
    let (mut w, sh) = window_with("<!DOCTYPE html><body>", WindowOptions { url: format!("{ORIGIN}/a.html"), ..Default::default() });
    let mut br = Browser::new();
    // Bien formada como corriente, pero no como respuesta.
    let mut bad = Vec::new();
    frame(&Item::List(vec![Item::Num(1.0), Item::Num(99.0)]), &mut bad);
    br.corrupt = Some(bad);
    start(&mut w, &format!("{R} log.push(await rej(caches.keys()) + ' ' + await rej(caches.open('a')));"));
    pump(&mut w, &sh, &mut br, |_, _| {});
    assert_eq!(js(&mut w, "log.join('\\n')"), "UnknownError UnknownError");
    assert!(sh.console.borrow().iter().any(|m| m.1.contains("Cache Storage")), "{:?}", sh.console.borrow());
}

/// Una respuesta a una peticion que no se hizo tambien cuenta como ilegible.
#[test]
fn respuesta_a_peticion_desconocida() {
    let (mut w, sh) = window_with("<!DOCTYPE html><body>", WindowOptions { url: format!("{ORIGIN}/a.html"), ..Default::default() });
    let mut br = Browser::new();
    let mut bad = Vec::new();
    frame(&rsm_cache_wire::Reply { id: 77777, outcome: rsm_cache_wire::Outcome::Bool(true) }.encode(), &mut bad);
    br.corrupt = Some(bad);
    start(&mut w, &format!("{R} log.push(await rej(caches.has('a')));"));
    pump(&mut w, &sh, &mut br, |_, _| {});
    assert_eq!(js(&mut w, "log.join('\\n')"), "UnknownError");
}

/// `Response.error()` se guarda y vuelve como tal; una respuesta sin cuerpo se guarda sin quedar
/// usada; la misma peticion (GET, sin cuerpo) sirve para dos `add`.
#[test]
fn respuestas_y_peticiones_especiales() {
    let (log, errs) = run(&format!(
        "{R}
        const c = await caches.open('v');
        log.push('error ' + await rej(c.put('/e', Response.error())));
        const e = await c.match('/e');
        log.push('vuelve ' + e.type + ' ' + e.status + ' ' + e.body);
        const n = new Response(null);
        await c.put('/n', n);
        log.push('nulo ' + n.bodyUsed + ' ' + JSON.stringify(await (await c.match('/n')).text()));
        const q = new Request('/uno');
        await c.add(q);
        log.push('copia ' + q.bodyUsed + ' ' + await rej(c.add(q)));
        "
    ));
    assert_eq!(log, "error ok\nvuelve error 0 null\nnulo false \"\"\ncopia false ok");
    assert!(errs.is_empty(), "{errs:?}");
}

/// El documento inicial en blanco de un marco no tiene particion propia: falla sin enviar.
#[test]
fn marco_en_blanco_falla_sin_enviar() {
    let (mut w, sh) = window_with("<!DOCTYPE html><body>", WindowOptions { url: format!("{ORIGIN}/a.html"), ..Default::default() });
    let mut br = Browser::new();
    start(
        &mut w,
        &format!(
            "{R} const f = document.createElement('iframe'); document.body.append(f);
             const cw = f.contentWindow;
             log.push(typeof cw.caches + ' ' + await rej(cw.caches.open('a')) + ' ' + await rej(cw.caches.keys()));"
        ),
    );
    pump(&mut w, &sh, &mut br, |_, _| {});
    assert_eq!(js(&mut w, "log.join('\\n')"), "object SecurityError SecurityError");
    assert_eq!(br.max_outstanding, 0, "no se envio nada");
}

/// Con llamadas sin respuesta la pagina no entra en la cache de ida y vuelta; al responderse, si.
#[test]
fn llamadas_pendientes_impiden_la_cache_de_ida_y_vuelta() {
    let (mut w, sh) = window_with("<!DOCTYPE html><body>", WindowOptions { url: format!("{ORIGIN}/a.html"), ..Default::default() });
    let mut br = Browser::new();
    assert!(!w.blocks_back_forward_cache());
    br.hold = true;
    start(&mut w, "await caches.keys();");
    let end = Instant::now() + Duration::from_secs(60);
    while br.held.is_empty() {
        assert!(Instant::now() < end, "no se envio la llamada");
        w.run_tasks(1000);
        br.serve(&mut w, &sh);
    }
    assert!(w.blocks_back_forward_cache(), "llamada sin respuesta");
    br.hold = false;
    pump(&mut w, &sh, &mut br, |_, _| {});
    assert!(!w.blocks_back_forward_cache(), "todo respondido");
}

/// Una respuesta bien formada que no se puede convertir en objetos (una URL con credenciales, que
/// `Request` rechaza) falla con UnknownError; lo demas sigue funcionando.
#[test]
fn respuesta_que_no_se_puede_construir() {
    let (mut w, sh) = window_with("<!DOCTYPE html><body>", WindowOptions { url: format!("{ORIGIN}/a.html"), ..Default::default() });
    let mut br = Browser::new();
    br.tweak = Some(|r| {
        if let rsm_cache_wire::Outcome::Entries { entries, .. } = &mut r.outcome {
            for (q, _) in entries {
                q.url = "https://u:p@example.test/x".into();
            }
        }
    });
    start(
        &mut w,
        &format!("{R} const c = await caches.open('v'); await c.put('/x', new Response('a')); log.push(await rej(c.keys()) + ' ' + await caches.has('v'));"),
    );
    pump(&mut w, &sh, &mut br, |_, _| {});
    assert_eq!(js(&mut w, "log.join('\\n')"), "UnknownError true");
}
