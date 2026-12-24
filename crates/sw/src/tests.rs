use crate::answer::{Answer, Kind, Verdict, judge};
use crate::credits::{Credits, MINIMUM, PER_READER, PER_RESPONSE};
use crate::op;
use crate::registry::*;
use rsm_idb::Client;
use rsm_idb::tlv::Item;
use rsm_url::Url;
use std::collections::HashMap;
use std::time::{Duration, Instant};

const ORIGIN: &str = "https://a.example";

fn key() -> Key {
    (ORIGIN.into(), ORIGIN.into())
}

fn page(n: u32) -> Client {
    Client { host: 1, page: n, doc: 1, ctx: 0 }
}

fn n(x: f64) -> Item {
    Item::Num(x)
}

fn s(x: &str) -> Item {
    Item::str(x)
}

fn js(body: &str) -> Fetched {
    Fetched {
        status: 200,
        content_type: "text/javascript".into(),
        allowed: None,
        csp: Vec::new(),
        body: body.as_bytes().to_vec(),
        from_cache: false,
        info: None,
    }
}

/// Lo que un service worker hace con cada evento.
#[derive(Clone, Copy, PartialEq)]
enum Sw {
    /// Ejecuta su script y termina bien todos sus eventos.
    Good,
    /// Su script lanza.
    Throws,
    /// Su `install` falla.
    FailsInstall,
    /// No termina nunca sus eventos.
    Hangs,
    /// Se instala y se activa, pero no termina los `message`.
    HoldsMessages,
}

/// Un navegador de mentira alrededor del registro: sirve los scripts, arranca hilos y les hace
/// contestar.
struct World {
    r: Registry,
    url: Url,
    /// Script -> respuesta.
    net: HashMap<String, Fetched>,
    sw: Sw,
    /// Lo recibido por cada cliente.
    got: HashMap<Client, Vec<Item>>,
    fetches: Vec<(String, bool, bool)>,
    running: HashMap<VerId, Client>,
    next_sw: u32,
    stops: usize,
    evicted: Vec<Client>,
    /// El script escucha `fetch`.
    fetch_listener: bool,
    unanswered: Vec<(u64, bool)>,
}

impl World {
    fn new() -> World {
        let mut w = World {
            r: Registry::new(),
            url: Url::parse("https://a.example/app/index.html").unwrap(),
            net: HashMap::new(),
            sw: Sw::Good,
            got: HashMap::new(),
            fetches: Vec::new(),
            running: HashMap::new(),
            next_sw: 100,
            stops: 0,
            evicted: Vec::new(),
            fetch_listener: false,
            unanswered: Vec::new(),
        };
        w.net.insert("https://a.example/app/sw.js".into(), js("v1"));
        w
    }

    fn send(&mut self, from: Client, it: Item) -> Result<(), String> {
        let key = key();
        let url = self.url.clone();
        let worker = self.running.iter().find(|(_, c)| **c == from).map(|(v, _)| *v);
        let script;
        let url = match worker {
            Some(_) => {
                script = Url::parse("https://a.example/app/sw.js").unwrap();
                &script
            }
            None => &url,
        };
        let r = self.r.handle(Caller { client: from, key: &key, url, secure: true, worker }, &it);
        self.pump();
        r
    }

    /// Atiende las acciones hasta que no quedan.
    fn pump(&mut self) {
        loop {
            let acts = self.r.take_actions();
            if acts.is_empty() {
                break;
            }
            for a in acts {
                match a {
                    Action::Send(c, it) => {
                        let sw = self.running.iter().find(|(_, x)| **x == c).map(|(v, _)| *v);
                        self.got.entry(c).or_default().push(it.clone());
                        if let Some(v) = sw {
                            self.worker_reacts(v, c, &it);
                        }
                    }
                    Action::Fetch { id, url, main, no_cache, .. } => {
                        self.fetches.push((url.as_str().to_string(), main, no_cache));
                        let res = self.net.get(url.as_str()).cloned();
                        self.r.fetched(id, res);
                    }
                    Action::Start { version, .. } => {
                        self.next_sw += 1;
                        let c = Client { host: 1, page: self.next_sw, doc: 1, ctx: 0 };
                        self.running.insert(version, c);
                        let start = self.r.attached(version, c).expect("arranque");
                        self.got.entry(c).or_default().push(start.clone());
                        self.worker_reacts(version, c, &start);
                    }
                    Action::Evict(c) => self.evicted.push(c),
                    Action::Unanswered { event, sent } => self.unanswered.push((event, sent)),
                    Action::Stop { version, .. } => {
                        self.stops += 1;
                        if let Some(c) = self.running.remove(&version) {
                            self.r.client_gone(|x| *x == c);
                        }
                    }
                }
            }
        }
    }

    fn worker_reacts(&mut self, v: VerId, c: Client, it: &Item) {
        let key = key();
        let script = Url::parse("https://a.example/app/sw.js").unwrap();
        let caller = |c| Caller { client: c, key: &key, url: &script, secure: true, worker: Some(v) };
        match op::code(it) {
            Some(op::START) => {
                let ok = self.sw != Sw::Throws;
                let said = vec![n(op::EVALUATED as f64), Item::Bool(ok), Item::Bool(self.fetch_listener)];
                self.r.handle(caller(c), &Item::List(said)).unwrap();
            }
            Some(op::DISPATCH) if self.sw != Sw::Hangs => {
                let l = it.list().unwrap();
                let kind = op::text(&l[2]).unwrap_or_default();
                if self.sw != Sw::HoldsMessages || kind != "message" {
                    let ok = !(self.sw == Sw::FailsInstall && kind == "install");
                    self.r.handle(caller(c), &Item::List(vec![n(op::EVENT_DONE as f64), l[1].clone(), Item::Bool(ok)])).unwrap();
                }
            }
            _ => {}
        }
    }

    fn register(&mut self, req: u32, script: &str, scope: Option<&str>) {
        let scope = scope.map_or(Item::Null, s);
        self.send(page(1), Item::List(vec![n(op::REGISTER as f64), n(req as f64), s(script), scope, s("classic"), s("imports")])).unwrap();
    }

    /// Codigos que recibio la pagina 1, y los vacia.
    fn codes(&mut self) -> Vec<u32> {
        self.got.remove(&page(1)).unwrap_or_default().iter().filter_map(op::code).collect()
    }

    fn take(&mut self) -> Vec<Item> {
        self.got.remove(&page(1)).unwrap_or_default()
    }

    fn registrations(&mut self) -> Vec<Item> {
        self.send(page(1), Item::List(vec![n(op::GET_REGISTRATIONS as f64), n(99.0)])).unwrap();
        let last = self.take().pop().unwrap();
        last.list().unwrap()[2].list().unwrap().to_vec()
    }
}

/// Estado de la version de un descriptor de registro (`slot`: 3 installing, 4 waiting, 5 active).
fn slot_state(reg: &Item, slot: usize) -> Option<u32> {
    reg.list().unwrap()[slot].list().map(|v| v[2].u32().unwrap())
}

fn error_name(it: &Item) -> String {
    assert_eq!(op::code(it), Some(op::R_ERROR), "esperaba un error");
    op::text(&it.list().unwrap()[2]).unwrap()
}

#[test]
fn registro_completo_en_el_orden_del_estandar() {
    let mut w = World::new();
    w.register(1, "https://a.example/app/sw.js", None);
    let got = w.take();
    let codes: Vec<u32> = got.iter().filter_map(op::code).collect();
    // Install: el registro y el estado, la promesa, `updatefound`; luego en espera e instalado;
    // y la activacion con sus dos estados.
    assert_eq!(codes, [op::REG, op::STATE, op::R_OK, op::UPDATE_FOUND, op::REG, op::STATE, op::REG, op::STATE, op::STATE], "{got:?}");
    let states: Vec<u32> = got.iter().filter(|i| op::code(i) == Some(op::STATE)).map(|i| i.list().unwrap()[1].list().unwrap()[2].u32().unwrap()).collect();
    assert_eq!(states, [State::Installing.code(), State::Installed.code(), State::Activating.code(), State::Activated.code()]);
    // La promesa ve la version instalandose.
    let ok = &got[2].list().unwrap()[2];
    assert_eq!(op::text(&ok.list().unwrap()[1]).unwrap(), "https://a.example/app/");
    assert_eq!(slot_state(ok, 3), Some(State::Installing.code()));
    assert_eq!(slot_state(ok, 5), None);
    // El script principal se pidio sin cache HTTP (`imports`).
    assert_eq!(w.fetches, [("https://a.example/app/sw.js".to_string(), true, true)]);
    let regs = w.registrations();
    assert_eq!(regs.len(), 1);
    assert_eq!(slot_state(&regs[0], 5), Some(State::Activated.code()));
}

#[test]
fn errores_de_descarga_y_de_ambito() {
    let mut w = World::new();
    let fail = |w: &mut World, f: Option<Fetched>, scope: Option<&str>| {
        match f {
            Some(f) => w.net.insert("https://a.example/app/sw.js".into(), f),
            None => w.net.remove("https://a.example/app/sw.js"),
        };
        w.register(1, "https://a.example/app/sw.js", scope);
        let got = w.take();
        assert_eq!(got.len(), 1, "{got:?}");
        let name = error_name(&got[0]);
        // Sin version nueva, el registro no queda (solo los que ya habia, en `/`).
        assert!(w.registrations().iter().all(|r| op::text(&r.list().unwrap()[1]).as_deref() == Some("https://a.example/")));
        name
    };
    assert_eq!(fail(&mut w, None, None), "TypeError");
    assert_eq!(fail(&mut w, Some(Fetched { status: 404, ..js("x") }), None), "TypeError");
    assert_eq!(fail(&mut w, Some(Fetched { content_type: "text/plain".into(), ..js("x") }), None), "SecurityError");
    // Ambito fuera del directorio del script.
    assert_eq!(fail(&mut w, Some(js("x")), Some("https://a.example/")), "SecurityError");
    // Con `Service-Worker-Allowed` si cabe, y de otro origen no vale.
    w.net.insert("https://a.example/app/sw.js".into(), Fetched { allowed: Some("/".into()), ..js("x") });
    w.register(2, "https://a.example/app/sw.js", Some("https://a.example/"));
    assert_eq!(w.codes()[2], op::R_OK);
    assert_eq!(fail(&mut w, Some(Fetched { allowed: Some("https://b.example/".into()), ..js("y") }), Some("https://a.example/otro/")), "SecurityError");
}

#[test]
fn origen_contexto_y_forma() {
    let mut w = World::new();
    // Script o ambito de otro origen: SecurityError, sin descargar nada.
    w.register(1, "https://b.example/sw.js", Some("https://a.example/"));
    assert_eq!(error_name(&w.take()[0]), "SecurityError");
    w.register(2, "https://a.example/app/sw.js", Some("https://b.example/"));
    assert_eq!(error_name(&w.take()[0]), "SecurityError");
    w.register(3, "ftp://a.example/sw.js", None);
    assert_eq!(error_name(&w.take()[0]), "TypeError");
    w.register(4, "https://a.example/app%2fsw.js", None);
    assert_eq!(error_name(&w.take()[0]), "TypeError");
    assert!(w.fetches.is_empty());
    // Mal formado, o lo que solo puede enviar un service worker: violacion.
    assert!(w.send(page(1), Item::List(vec![n(op::REGISTER as f64), n(5.0)])).is_err());
    assert!(w.send(page(1), Item::List(vec![n(op::EVENT_DONE as f64), n(1.0), Item::Bool(true)])).is_err());
    assert!(w.send(page(1), Item::List(vec![n(999.0)])).is_err());
    // Un contexto no seguro no puede hablar con el registro.
    let (k, u) = (key(), w.url.clone());
    let it = Item::List(vec![n(op::GET_REGISTRATIONS as f64), n(1.0)]);
    assert!(w.r.handle(Caller { client: page(2), key: &k, url: &u, secure: false, worker: None }, &it).is_err());
    // getRegistration de otro origen.
    w.send(page(1), Item::List(vec![n(op::GET_REGISTRATION as f64), n(6.0), s("https://b.example/")])).unwrap();
    assert_eq!(error_name(&w.take()[0]), "SecurityError");
}

#[test]
fn el_script_que_lanza_o_la_instalacion_que_falla() {
    let mut w = World::new();
    w.sw = Sw::Throws;
    w.register(1, "https://a.example/app/sw.js", None);
    assert_eq!(error_name(&w.take()[0]), "TypeError");
    assert!(w.registrations().is_empty());
    assert!(w.running.is_empty(), "el hilo se para");
    // `install` falla: la promesa ya se resolvio; la version pasa a redundante y el registro se va.
    w.sw = Sw::FailsInstall;
    w.register(2, "https://a.example/app/sw.js", None);
    let got = w.take();
    let codes: Vec<u32> = got.iter().filter_map(op::code).collect();
    assert_eq!(codes, [op::REG, op::STATE, op::R_OK, op::UPDATE_FOUND, op::STATE, op::REG]);
    assert_eq!(got[4].list().unwrap()[1].list().unwrap()[2].u32(), Some(State::Redundant.code()));
    assert!(w.registrations().is_empty());
}

#[test]
fn actualizar_compara_byte_a_byte() {
    let mut w = World::new();
    w.register(1, "https://a.example/app/sw.js", None);
    let reg = w.take()[2].list().unwrap()[2].clone();
    let id = reg.list().unwrap()[0].clone();
    // El mismo registro otra vez: sin descarga.
    w.register(2, "https://a.example/app/sw.js", None);
    assert_eq!(w.codes(), [op::R_OK]);
    assert_eq!(w.fetches.len(), 1);
    // update() con los mismos bytes: se descarga, pero no hay version nueva.
    let update = |req: f64| Item::List(vec![n(op::UPDATE as f64), n(req), id.clone()]);
    w.send(page(1), update(3.0)).unwrap();
    assert_eq!(w.codes(), [op::R_OK]);
    assert_eq!(w.fetches.len(), 2);
    // Con bytes nuevos, una version nueva sustituye a la activa, que pasa a redundante.
    w.net.insert("https://a.example/app/sw.js".into(), js("v2"));
    w.send(page(1), update(4.0)).unwrap();
    let got = w.take();
    let states: Vec<u32> = got.iter().filter(|i| op::code(i) == Some(op::STATE)).map(|i| i.list().unwrap()[1].list().unwrap()[2].u32().unwrap()).collect();
    assert_eq!(states, [State::Installing.code(), State::Installed.code(), State::Redundant.code(), State::Activating.code(), State::Activated.code()]);
    assert_eq!(w.running.len(), 1, "el hilo viejo se paro");
    // update() de un registro que no existe: InvalidStateError.
    w.send(page(1), Item::List(vec![n(op::UPDATE as f64), n(5.0), n(12345.0)])).unwrap();
    assert_eq!(error_name(&w.take()[0]), "InvalidStateError");
}

#[test]
fn an_identical_script_renews_what_is_noted_of_its_connection() {
    let mut w = World::new();
    let came = |info: f64, from_cache| Fetched { info: Some(n(info)), from_cache, ..js("v1") };
    w.net.insert("https://a.example/app/sw.js".into(), came(1.0, false));
    w.register(1, "https://a.example/app/sw.js", None);
    let id = w.take()[2].list().unwrap()[2].list().unwrap()[0].clone();
    let (v, _) = w.running.iter().next().map(|(v, c)| (*v, *c)).unwrap();
    let update = |req: f64| Item::List(vec![n(op::UPDATE as f64), n(req), id.clone()]);
    assert_eq!(w.r.script_info(v), Some(&n(1.0)));
    w.net.insert("https://a.example/app/sw.js".into(), came(2.0, false));
    w.send(page(1), update(2.0)).unwrap();
    assert_eq!(w.r.script_info(v), Some(&n(2.0)), "la de ahora, sin version nueva");
    // De la cache no viene de ninguna conexion.
    w.net.insert("https://a.example/app/sw.js".into(), came(3.0, true));
    w.send(page(1), update(3.0)).unwrap();
    assert_eq!(w.r.script_info(v), Some(&n(2.0)));
}

#[test]
fn trabajos_equivalentes_se_unen() {
    let mut w = World::new();
    w.sw = Sw::Hangs;
    w.register(1, "https://a.example/app/sw.js", None);
    assert_eq!(w.codes(), [op::REG, op::STATE, op::R_OK, op::UPDATE_FOUND]);
    // La instalacion sigue: un registro igual ya no se une (la promesa se resolvio) y espera.
    w.register(2, "https://a.example/app/sw.js", None);
    assert!(w.codes().is_empty());
    w.register(3, "https://a.example/app/sw.js", None);
    assert!(w.codes().is_empty());
    // Termina la instalacion: los dos que esperaban se resuelven con un solo trabajo, sin descargar.
    w.sw = Sw::Good;
    let (v, c) = w.running.iter().next().map(|(v, c)| (*v, *c)).unwrap();
    let ev = w.got[&c].iter().rev().find(|i| op::code(i) == Some(op::DISPATCH)).unwrap().list().unwrap()[1].clone();
    let (k, script) = (key(), Url::parse("https://a.example/app/sw.js").unwrap());
    w.r.handle(Caller { client: c, key: &k, url: &script, secure: true, worker: Some(v) }, &Item::List(vec![n(op::EVENT_DONE as f64), ev, Item::Bool(true)]))
        .unwrap();
    w.pump();
    let oks: Vec<u32> = w.take().iter().filter(|i| op::code(i) == Some(op::R_OK)).map(|i| i.list().unwrap()[1].u32().unwrap()).collect();
    assert_eq!(oks, [2, 3]);
    assert_eq!(w.fetches.len(), 1);
}

#[test]
fn quitar_el_registro() {
    let mut w = World::new();
    w.register(1, "https://a.example/app/sw.js", None);
    w.take();
    let unreg = |req: f64| Item::List(vec![n(op::UNREGISTER as f64), n(req), s("https://a.example/app/")]);
    w.send(page(1), unreg(2.0)).unwrap();
    let got = w.take();
    assert_eq!(got.iter().filter_map(op::code).collect::<Vec<_>>(), [op::R_OK, op::STATE, op::REG]);
    assert_eq!(got[0].list().unwrap()[2], Item::Bool(true));
    assert_eq!(got[1].list().unwrap()[1].list().unwrap()[2].u32(), Some(State::Redundant.code()));
    assert!(w.running.is_empty());
    w.send(page(1), unreg(3.0)).unwrap();
    assert_eq!(w.take()[0].list().unwrap()[2], Item::Bool(false));
    w.send(page(1), Item::List(vec![n(op::GET_REGISTRATION as f64), n(4.0), s("https://a.example/app/x")])).unwrap();
    assert_eq!(w.take()[0].list().unwrap()[2], Item::Undef);
}

#[test]
fn busqueda_por_el_ambito_mas_largo_y_ready() {
    let mut w = World::new();
    w.net.insert("https://a.example/app/sub/sw.js".into(), js("sub"));
    // `ready` espera a una version activa del registro de la URL del documento.
    w.send(page(1), Item::List(vec![n(op::READY as f64), n(7.0)])).unwrap();
    assert!(w.codes().is_empty());
    w.register(1, "https://a.example/app/sw.js", None);
    let got = w.take();
    let ready = got.iter().find(|i| op::code(i) == Some(op::R_OK) && i.list().unwrap()[1].u32() == Some(7)).expect("ready resuelto");
    assert_eq!(slot_state(&ready.list().unwrap()[2], 5), Some(State::Activating.code()));
    w.register(2, "https://a.example/app/sub/sw.js", None);
    w.take();
    let get = |w: &mut World, url: &str| {
        w.send(page(1), Item::List(vec![n(op::GET_REGISTRATION as f64), n(8.0), s(url)])).unwrap();
        let v = w.take()[0].list().unwrap()[2].clone();
        v.list().map(|l| op::text(&l[1]).unwrap())
    };
    assert_eq!(get(&mut w, "https://a.example/app/sub/x#f").as_deref(), Some("https://a.example/app/sub/"));
    assert_eq!(get(&mut w, "https://a.example/app/x").as_deref(), Some("https://a.example/app/"));
    assert_eq!(get(&mut w, "https://a.example/"), None);
    assert_eq!(w.registrations().len(), 2);
}

#[test]
fn plazos_de_eventos_arranque_e_inactividad() {
    let mut w = World::new();
    w.r.set_timeouts(Timeouts {
        idle: Duration::from_secs(30),
        event: Duration::from_secs(300),
        start_new: Duration::from_secs(300),
        start_installed: Duration::from_secs(60),
    });
    w.sw = Sw::Hangs;
    w.register(1, "https://a.example/app/sw.js", None);
    w.take();
    // Antes del plazo, nada; despues, la instalacion falla y el hilo se para.
    w.r.tick(Instant::now() + Duration::from_secs(299));
    w.pump();
    assert!(w.take().is_empty());
    w.r.tick(Instant::now() + Duration::from_secs(301));
    w.pump();
    assert!(w.take().iter().any(|i| op::code(i) == Some(op::STATE)));
    assert!(w.running.is_empty() && w.registrations().is_empty());
    // Un hilo sin eventos se para a los 30 s (sin cambiar de estado).
    w.sw = Sw::Good;
    w.register(2, "https://a.example/app/sw.js", None);
    w.take();
    assert_eq!(w.running.len(), 1);
    w.r.tick(Instant::now() + Duration::from_secs(29));
    w.pump();
    assert_eq!(w.running.len(), 1);
    w.r.tick(Instant::now() + Duration::from_secs(31));
    w.pump();
    assert!(w.running.is_empty());
    assert_eq!(slot_state(&w.registrations()[0], 5), Some(State::Activated.code()));
}

#[test]
fn el_hilo_que_muere_durante_la_instalacion() {
    let mut w = World::new();
    w.sw = Sw::Hangs;
    w.register(1, "https://a.example/app/sw.js", None);
    w.take();
    let c = *w.running.values().next().unwrap();
    w.running.clear();
    w.r.client_gone(|x| *x == c);
    w.pump();
    let got = w.take();
    assert_eq!(got.iter().filter_map(op::code).collect::<Vec<_>>(), [op::STATE, op::REG]);
    assert!(w.registrations().is_empty());
}

#[test]
fn scripts_importados_solo_durante_la_instalacion() {
    let mut w = World::new();
    w.sw = Sw::Hangs;
    w.register(1, "https://a.example/app/sw.js", None);
    w.take();
    let v = *w.running.keys().next().unwrap();
    assert!(matches!(w.r.script(v, "https://a.example/app/sw.js"), ScriptAnswer::Stored(s) if *s.body == b"v1"));
    assert_eq!(w.r.script(v, "https://a.example/app/lib.js"), ScriptAnswer::Fetch { no_cache: false });
    let lib = Script {
        url: "https://a.example/app/lib.js".into(),
        content_type: "text/javascript".into(),
        body: b"lib".to_vec().into(),
        csp: Vec::new(),
        info: None,
    };
    assert!(w.r.store_script(v, lib.clone()));
    assert!(!w.r.store_script(v, lib), "dos veces no");
    // Ya instalada: lo guardado se sirve y lo nuevo no.
    w.sw = Sw::Good;
    let c = w.running[&v];
    let ev = w.got[&c].iter().rev().find(|i| op::code(i) == Some(op::DISPATCH)).unwrap().list().unwrap()[1].clone();
    let (k, script) = (key(), Url::parse("https://a.example/app/sw.js").unwrap());
    w.r.handle(Caller { client: c, key: &k, url: &script, secure: true, worker: Some(v) }, &Item::List(vec![n(op::EVENT_DONE as f64), ev, Item::Bool(true)]))
        .unwrap();
    w.pump();
    assert!(matches!(w.r.script(v, "https://a.example/app/lib.js"), ScriptAnswer::Stored(_)));
    assert_eq!(w.r.script(v, "https://a.example/app/otro.js"), ScriptAnswer::Refuse);
    // Al actualizar se comprueba tambien el importado; si cambia, hay version nueva.
    let reg = w.registrations()[0].list().unwrap()[0].clone();
    w.net.insert("https://a.example/app/lib.js".into(), js("lib"));
    w.send(page(1), Item::List(vec![n(op::UPDATE as f64), n(2.0), reg.clone()])).unwrap();
    assert_eq!(w.codes(), [op::R_OK]);
    assert_eq!(w.fetches.last().unwrap(), &("https://a.example/app/lib.js".to_string(), false, false));
    w.net.insert("https://a.example/app/lib.js".into(), js("lib2"));
    w.send(page(1), Item::List(vec![n(op::UPDATE as f64), n(3.0), reg])).unwrap();
    assert!(w.codes().contains(&op::UPDATE_FOUND));
}

#[test]
fn regla_de_las_24_horas_y_update_via_cache() {
    fn day_later() -> f64 {
        1_000_000.0 + 86_401.0
    }
    fn start() -> f64 {
        1_000_000.0
    }
    let mut w = World::new();
    w.r.set_wall_clock(start);
    w.send(page(1), Item::List(vec![n(op::REGISTER as f64), n(1.0), s("https://a.example/app/sw.js"), Item::Null, s("classic"), s("all")])).unwrap();
    w.take();
    let reg = w.registrations()[0].list().unwrap()[0].clone();
    // `all`: el script principal puede venir de la cache HTTP...
    w.send(page(1), Item::List(vec![n(op::UPDATE as f64), n(2.0), reg.clone()])).unwrap();
    assert!(!w.fetches.last().unwrap().2);
    // ...salvo si la ultima comprobacion tiene mas de 24 horas.
    w.r.set_wall_clock(day_later);
    w.send(page(1), Item::List(vec![n(op::UPDATE as f64), n(3.0), reg])).unwrap();
    assert!(w.fetches.last().unwrap().2);
}

#[test]
fn se_guarda_y_se_recupera() {
    let mut w = World::new();
    w.register(1, "https://a.example/app/sw.js", None);
    w.take();
    let saved = w.r.take_dirty();
    assert_eq!(saved.len(), 1);
    assert!(!w.r.is_dirty());
    let mut r = Registry::new();
    r.load(&saved[0].0, &saved[0].1);
    assert_eq!(r.len(), 1);
    // Lo cargado contesta como antes y se sirve sin red.
    let (k, u) = (key(), w.url.clone());
    r.handle(Caller { client: page(1), key: &k, url: &u, secure: true, worker: None }, &Item::List(vec![n(op::GET_REGISTRATIONS as f64), n(1.0)])).unwrap();
    let acts = r.take_actions();
    let Action::Send(_, it) = &acts[0] else { panic!() };
    let regs = it.list().unwrap()[2].list().unwrap();
    assert_eq!(slot_state(&regs[0], 5), Some(State::Activated.code()));
    // Lo que no cuadra no se carga: un ambito de otro origen.
    let mut bad = saved[0].1.clone();
    if let Item::List(l) = &mut bad[0] {
        l[0] = s("https://b.example/");
    }
    let mut r = Registry::new();
    r.load(&saved[0].0, &bad);
    assert!(r.is_empty());
    // Borrar datos: el registro y su hilo se van.
    w.r.clear(|k| k.1 == ORIGIN);
    w.pump();
    assert!(w.registrations().is_empty() && w.running.is_empty());
    assert_eq!(w.r.take_dirty()[0].1, Vec::<Item>::new());
}

#[test]
fn la_precarga_de_navegacion_es_del_registro_y_se_guarda_con_el() {
    let mut w = World::active();
    let reg = w.registrations()[0].list().unwrap()[0].clone();
    let ask = |w: &mut World, set: Item, value: Item| {
        w.send(page(1), Item::List(vec![n(op::PRELOAD as f64), n(7.0), reg.clone(), set, value])).unwrap();
        let answer = w.take().pop().unwrap();
        answer.list().unwrap()[2].clone()
    };
    let state = |enabled, value| Item::List(vec![Item::Bool(enabled), s(value)]);
    assert_eq!(ask(&mut w, Item::Null, Item::Null), state(false, "true"));
    assert_eq!(ask(&mut w, Item::Null, s(" hola ")), state(false, "hola"));
    assert_eq!(ask(&mut w, Item::Bool(true), Item::Null), state(true, "hola"));
    // Lo que no vale como cabecera no cambia nada.
    assert_eq!(ask(&mut w, Item::Null, s("a\nb")), s("TypeError"));
    let v = w.version(5).unwrap();
    assert_eq!(w.r.navigation_preload(v), Some("hola"));
    let saved = w.r.take_dirty();
    let mut other = World::new();
    other.r.load(&saved[0].0, &saved[0].1);
    other.pump();
    assert_eq!(ask(&mut other, Item::Null, Item::Null), state(true, "hola"));
    // De un registro que no es suyo no sabe nada.
    other.send(page(1), Item::List(vec![n(op::PRELOAD as f64), n(8.0), n(12345.0), Item::Bool(true), Item::Null])).unwrap();
    assert_eq!(other.take().pop().unwrap().list().unwrap()[2], s("InvalidStateError"));
}

#[test]
fn sin_sitio_en_la_cuota_no_se_registra() {
    let mut w = World::new();
    w.r.set_room(Box::new(|_, total| total <= 1));
    w.register(1, "https://a.example/app/sw.js", None);
    assert!(w.take().iter().any(|m| op::code(m) == Some(op::R_ERROR) && error_name(m) == "QuotaExceededError"));
    assert!(w.r.is_empty());
}

#[test]
fn lo_que_quedo_en_espera_se_activa_al_cargarlo() {
    let mut w = World::active();
    let p = w.open(2, "https://a.example/app/a.html");
    w.update("v2");
    assert!(w.version(4).is_some() && w.r.controller_of(&p).is_some(), "espera: hay quien usa la anterior");
    let saved = w.r.take_dirty();
    let mut w = World::new();
    w.r.load(&saved[0].0, &saved[0].1);
    w.pump();
    let p = w.open(2, "https://a.example/app/a.html");
    assert!(w.version(4).is_none(), "ya no espera");
    assert_eq!(w.r.controller_of(&p), w.version(5));
    let saved = w.r.take_dirty();
    assert!(format!("{:?}", saved[0].1).contains(&format!("{:?}", Item::Bytes(b"v2".to_vec()))));
}

#[test]
fn skip_waiting_y_topes() {
    let mut w = World::new();
    w.register(1, "https://a.example/app/sw.js", None);
    w.take();
    let (v, c) = w.running.iter().next().map(|(v, c)| (*v, *c)).unwrap();
    w.send(c, Item::List(vec![n(op::SKIP_WAITING as f64), n(1.0)])).unwrap();
    assert_eq!(op::code(w.got[&c].last().unwrap()), Some(op::R_OK));
    // Un service worker no registra ni pregunta por los registros.
    assert!(w.send(c, Item::List(vec![n(op::GET_REGISTRATIONS as f64), n(2.0)])).is_err());
    let _ = v;
    // Tope de registros por origen.
    for i in 0..(MAX_REGISTRATIONS as u32 + 1) {
        let url = format!("https://a.example/app/{i}/sw.js");
        w.net.insert(url.clone(), js("x"));
        w.register(10 + i, &url, None);
    }
    let last = w.take().into_iter().rfind(|i| matches!(op::code(i), Some(op::R_OK | op::R_ERROR))).unwrap();
    assert_eq!(error_name(&last), "AbortError");
    assert_eq!(w.registrations().len(), MAX_REGISTRATIONS);
}

// ---- clientes ----

fn info(id: &str, url: &str, kind: ClientKind) -> ClientInfo {
    ClientInfo { id: id.into(), url: Url::parse(url).unwrap(), kind, frame: FrameKind::TopLevel, secure: true, bypass: false }
}

impl World {
    /// Abre un documento del origen de la prueba.
    fn open(&mut self, n: u32, url: &str) -> Client {
        assert!(self.r.client_added(page(n), &key(), info(&format!("c{n}"), url, ClientKind::Window)));
        self.pump();
        page(n)
    }

    /// Registra, deja activa la primera version y vacia lo recibido.
    fn active() -> World {
        let mut w = World::new();
        w.register(1, "https://a.example/app/sw.js", None);
        w.take();
        w
    }

    /// El hilo de la version `v`, arrancandolo con un mensaje si hace falta.
    fn thread(&self, v: VerId) -> Client {
        self.running[&v]
    }

    fn version(&mut self, slot: usize) -> Option<VerId> {
        let regs = self.registrations();
        regs.first()?.list()?[slot].list().map(|v| v[0].uint().unwrap())
    }

    /// Sirve una version nueva del script y pide actualizar.
    fn update(&mut self, body: &str) {
        self.net.insert("https://a.example/app/sw.js".into(), js(body));
        let reg = self.registrations()[0].list().unwrap()[0].clone();
        self.send(page(1), Item::List(vec![n(op::UPDATE as f64), n(50.0), reg])).unwrap();
        self.take();
    }

    /// Los avisos de controlador que recibio `c`: (version, avisar).
    fn controllers(&mut self, c: Client) -> Vec<(VerId, bool)> {
        let got = self.got.remove(&c).unwrap_or_default();
        got.iter()
            .filter(|i| op::code(i) == Some(op::CONTROLLER))
            .map(|i| {
                let l = i.list().unwrap();
                (l[1].list().unwrap()[0].uint().unwrap(), l[2].bool().unwrap())
            })
            .collect()
    }

    /// Las respuestas a un service worker: el valor de la ultima.
    fn answer(&mut self, c: Client, it: Vec<Item>) -> Item {
        self.got.remove(&c);
        self.send(c, Item::List(it)).unwrap();
        let got = self.got.remove(&c).unwrap_or_default();
        got.into_iter().rfind(|i| matches!(op::code(i), Some(op::R_OK | op::R_ERROR))).expect("respuesta")
    }

    fn match_all(&mut self, c: Client, all: bool, kind: &str) -> Vec<String> {
        let a = self.answer(c, vec![n(op::MATCH_ALL as f64), n(1.0), Item::Bool(all), s(kind)]);
        a.list().unwrap()[2].list().unwrap().iter().map(|x| op::text(&x.list().unwrap()[0]).unwrap()).collect()
    }

    fn post(&mut self, from: Client, to: VerId, data: &[u8]) {
        self.send(from, Item::List(vec![n(op::POST as f64), n(to as f64), Item::Bytes(data.to_vec())])).unwrap();
    }

    fn dispatched(&self, c: Client) -> Vec<Item> {
        self.got
            .get(&c)
            .into_iter()
            .flatten()
            .filter(|i| op::code(i) == Some(op::DISPATCH) && op::text(&i.list().unwrap()[2]).as_deref() == Some("message"))
            .cloned()
            .collect()
    }
}

#[test]
fn el_controlador_lo_decide_el_registro_y_retiene_la_version() {
    let mut w = World::active();
    let v1 = w.version(5).unwrap();
    let p = w.open(2, "https://a.example/app/a.html");
    assert_eq!(w.controllers(p), [(v1, false)]);
    assert_eq!(w.r.controller_of(&p), Some(v1));
    // Fuera del ambito, o no seguro, sin controlador.
    let out = w.open(3, "https://a.example/otro.html");
    assert_eq!(w.r.controller_of(&out), None);
    assert!(w.r.client_added(page(4), &key(), ClientInfo { secure: false, ..info("c4", "https://a.example/app/b", ClientKind::Window) }));
    assert_eq!(w.r.controller_of(&page(4)), None);
    // La version nueva espera mientras alguien use la activa.
    w.update("v2");
    let v2 = w.version(4).expect("en espera");
    assert_eq!(w.version(5), Some(v1));
    w.r.client_gone(|c| *c == p);
    w.pump();
    assert_eq!((w.version(4), w.version(5)), (None, Some(v2)));
}

#[test]
fn skip_waiting_cambia_el_controlador_de_sus_clientes() {
    let mut w = World::active();
    let v1 = w.version(5).unwrap();
    let p = w.open(2, "https://a.example/app/a.html");
    w.controllers(p);
    w.update("v2");
    let v2 = w.version(4).unwrap();
    let c = w.thread(v2);
    w.send(c, Item::List(vec![n(op::SKIP_WAITING as f64), n(1.0)])).unwrap();
    assert_eq!(w.version(5), Some(v2));
    assert_eq!(w.controllers(p), [(v2, true)]);
    assert!(v1 != v2);
}

#[test]
fn claim_toma_los_clientes_de_su_ambito() {
    let mut w = World::new();
    let inside = w.open(2, "https://a.example/app/a.html");
    let outside = w.open(3, "https://a.example/otro.html");
    w.register(1, "https://a.example/app/sw.js", None);
    w.take();
    let v1 = w.version(5).unwrap();
    assert!(w.controllers(inside).is_empty(), "sin claim no se toma");
    let c = w.thread(v1);
    let a = w.answer(c, vec![n(op::CLAIM as f64), n(1.0)]);
    assert_eq!(op::code(&a), Some(op::R_OK));
    assert_eq!(w.controllers(inside), [(v1, true)]);
    assert!(w.controllers(outside).is_empty());
    // Una version en espera no puede.
    w.update("v2");
    let v2 = w.version(4).unwrap();
    let c2 = w.thread(v2);
    let a = w.answer(c2, vec![n(op::CLAIM as f64), n(2.0)]);
    assert_eq!(error_name(&a), "InvalidStateError");
}

#[test]
fn match_all_y_get_solo_ven_su_origen_y_particion() {
    let mut w = World::active();
    let v1 = w.version(5).unwrap();
    w.open(2, "https://a.example/app/a.html");
    w.open(3, "https://a.example/otro.html");
    assert!(w.r.client_added(page(4), &key(), info("w4", "https://a.example/app/w.js", ClientKind::Worker)));
    // Otro origen, y el mismo origen en otra particion.
    let other: Key = ("https://b.example".into(), "https://b.example".into());
    assert!(w.r.client_added(page(5), &other, info("otro-origen", "https://b.example/", ClientKind::Window)));
    let framed: Key = ("https://b.example".into(), ORIGIN.into());
    assert!(w.r.client_added(page(6), &framed, info("otra-particion", "https://a.example/app/marco", ClientKind::Window)));
    // Ni identificadores repetidos ni URL de otro origen.
    assert!(!w.r.client_added(page(7), &key(), info("c2", "https://a.example/app/x", ClientKind::Window)));
    assert!(!w.r.client_added(page(8), &key(), info("c8", "https://b.example/x", ClientKind::Window)));
    w.pump();
    let c = w.thread(v1);
    assert_eq!(w.match_all(c, false, "window"), ["c2"]);
    assert_eq!(w.match_all(c, true, "window"), ["c2", "c3"]);
    w.r.client_focus(page(3), true, true);
    assert_eq!(w.match_all(c, true, "all"), ["c3", "c2", "w4"]);
    assert_eq!(w.match_all(c, true, "worker"), ["w4"]);
    for id in ["otro-origen", "otra-particion", "nada"] {
        let a = w.answer(c, vec![n(op::CLIENT_GET as f64), n(3.0), s(id)]);
        assert_eq!(a.list().unwrap()[2], Item::Undef, "{id}");
        w.send(c, Item::List(vec![n(op::CLIENT_POST as f64), s(id), Item::Bytes(vec![1])])).unwrap();
    }
    assert!([5, 6].iter().all(|p| w.got.get(&page(*p)).is_none_or(|g| g.iter().all(|i| op::code(i) != Some(op::MESSAGE)))));
    let a = w.answer(c, vec![n(op::CLIENT_GET as f64), n(4.0), s("c2")]);
    assert_eq!(op::text(&a.list().unwrap()[2].list().unwrap()[1]).unwrap(), "https://a.example/app/a.html");
    // Los clientes no piden lo del service worker.
    assert!(w.send(page(2), Item::List(vec![n(op::MATCH_ALL as f64), n(1.0), Item::Bool(true), s("all")])).is_err());
    assert!(w.send(page(2), Item::List(vec![n(op::CLAIM as f64), n(1.0)])).is_err());
    assert!(w.send(page(2), Item::List(vec![n(op::CLIENT_POST as f64), s("c3"), Item::Bytes(vec![1])])).is_err());
}

#[test]
fn mensajes_en_los_dos_sentidos_con_cola() {
    let mut w = World::active();
    let v1 = w.version(5).unwrap();
    let p = w.open(2, "https://a.example/app/a.html");
    let c = w.thread(v1);
    w.got.remove(&c);
    w.post(p, v1, b"hola");
    let d = w.dispatched(c);
    let l = d[0].list().unwrap();
    let source = l[3].list().unwrap();
    assert_eq!(op::text(&source[0]).unwrap(), "client");
    assert_eq!(op::text(&source[1].list().unwrap()[0]).unwrap(), "c2");
    assert_eq!(l[4], Item::Bytes(b"hola".to_vec()));
    w.send(c, Item::List(vec![n(op::CLIENT_POST as f64), s("c2"), Item::Bytes(b"eco".to_vec())])).unwrap();
    let m = w.got[&p].iter().find(|i| op::code(i) == Some(op::MESSAGE)).unwrap().list().unwrap().to_vec();
    assert_eq!(m[1].list().unwrap()[0].uint(), Some(v1));
    assert_eq!(m[2], Item::Bytes(b"eco".to_vec()));
    // Un hilo parado por inactividad arranca con el mensaje.
    w.r.tick(Instant::now() + Duration::from_secs(31));
    w.pump();
    assert!(w.running.is_empty());
    w.post(p, v1, b"despierta");
    let c = w.thread(v1);
    assert_eq!(w.dispatched(c).len(), 1);
    // Desde otro origen no llega.
    let other: Key = ("https://b.example".into(), "https://b.example".into());
    assert!(w.r.client_added(page(5), &other, info("x5", "https://b.example/", ClientKind::Window)));
    let url = Url::parse("https://b.example/").unwrap();
    let it = Item::List(vec![n(op::POST as f64), n(v1 as f64), Item::Bytes(vec![1])]);
    w.got.remove(&c);
    w.r.handle(Caller { client: page(5), key: &other, url: &url, secure: true, worker: None }, &it).unwrap();
    w.pump();
    assert!(w.dispatched(c).is_empty());
    // Como mucho 16 en vuelo; el resto espera, y la cola tiene tope.
    w.sw = Sw::HoldsMessages;
    w.got.remove(&c);
    for i in 0..(MAX_QUEUED_MESSAGES + 10) {
        w.post(p, v1, &(i as u32).to_le_bytes());
    }
    let sent = w.dispatched(c);
    assert_eq!(sent.len(), MAX_EVENTS_IN_FLIGHT);
    let done = |id: Item| Item::List(vec![n(op::EVENT_DONE as f64), id, Item::Bool(true)]);
    w.got.remove(&c);
    w.send(c, done(sent[0].list().unwrap()[1].clone())).unwrap();
    assert_eq!(w.dispatched(c)[0].list().unwrap()[4], Item::Bytes(16u32.to_le_bytes().to_vec()));
    // Terminar uno que aun espera no vale.
    let waiting = sent[0].list().unwrap()[1].uint().unwrap() + 500;
    w.got.remove(&c);
    w.send(c, done(n(waiting as f64))).unwrap();
    assert!(w.dispatched(c).is_empty());
    // Al terminar lo que va en vuelo sale el resto de la cola, hasta su tope: lo de mas se perdio.
    w.sw = Sw::Good;
    w.got.remove(&c);
    for i in &sent[1..] {
        w.send(c, done(i.list().unwrap()[1].clone())).unwrap();
    }
    // Los 16 primeros, el que salio al terminar uno (sigue en vuelo) y el resto de la cola.
    let rest = w.dispatched(c).len() + MAX_EVENTS_IN_FLIGHT + 1;
    assert_eq!(rest, MAX_QUEUED_MESSAGES);
}

#[test]
fn los_puertos_de_un_mensaje_viajan_con_el() {
    let mut w = World::active();
    let v1 = w.version(5).unwrap();
    let p = w.open(2, "https://a.example/app/a.html");
    let c = w.thread(v1);
    let ports = Item::Bytes(vec![7; 8]);
    let data = Item::Bytes(b"x".to_vec());
    w.got.remove(&c);
    w.send(p, Item::List(vec![n(op::POST as f64), n(v1 as f64), data.clone(), ports.clone()])).unwrap();
    assert_eq!(w.dispatched(c)[0].list().unwrap()[4..], [data.clone(), ports.clone()]);
    w.send(c, Item::List(vec![n(op::CLIENT_POST as f64), s("c2"), data.clone(), ports.clone()])).unwrap();
    let m = w.got[&p].iter().find(|i| op::code(i) == Some(op::MESSAGE)).unwrap().list().unwrap().to_vec();
    assert_eq!(m[2..], [data.clone(), ports]);
    // Vacio o de mas pares de los que caben, mal formado.
    for bad in [vec![], vec![0; 16 * op::MAX_PORTS + 1]] {
        let it = Item::List(vec![n(op::POST as f64), n(v1 as f64), data.clone(), Item::Bytes(bad)]);
        assert!(w.send(p, it).is_err());
    }
    let pairs = [(1 << 63, 2), (3, u64::MAX)];
    assert_eq!(op::ports_of(&op::ports_bytes(&pairs)).as_deref(), Some(&pairs[..]));
    assert_eq!(op::ports_of(&[0; 8]), None);
    assert_eq!(op::ports_of(&vec![0; 16 * (op::MAX_PORTS + 1)]), None);
}

#[test]
fn lo_que_va_sin_entregar_a_los_clientes_tiene_tope() {
    let mut w = World::active();
    let v1 = w.version(5).unwrap();
    let pages: Vec<Client> = (2..5).map(|i| w.open(i, "https://a.example/app/a.html")).collect();
    let c = w.thread(v1);
    // Manda `count` mensajes de 1 MiB a `to` y cuenta los que salen hacia el.
    let flood = |w: &mut World, to: Client, count: usize| {
        let data = Item::Bytes(vec![0; 1 << 20]);
        let mut sent = 0;
        for _ in 0..count {
            w.send(c, Item::List(vec![n(op::CLIENT_POST as f64), s(&format!("c{}", to.page)), data.clone()])).unwrap();
            sent += w.got.remove(&to).unwrap_or_default().iter().filter(|i| op::code(i) == Some(op::MESSAGE)).count();
        }
        sent
    };
    let delivered = |w: &mut World, from: Client, count: u32| {
        w.send(from, Item::List(vec![n(op::DELIVERED as f64), n(count as f64)])).unwrap();
    };
    let each = MAX_QUEUED_BYTES / (1 << 20) - 1;
    assert_eq!(flood(&mut w, pages[0], 100), each);
    // Todos los de un origen y particion, el doble que uno.
    assert_eq!(flood(&mut w, pages[1], 100), each);
    assert_eq!(flood(&mut w, pages[2], 100), MAX_UNREAD_BYTES / ((1 << 20) + MESSAGE_COST) - 2 * each);
    // Lo entregado deja sitio, y ni uno mas.
    delivered(&mut w, pages[0], 10);
    assert_eq!(flood(&mut w, pages[0], 100), 10);
    // Un aviso de mas no da mas sitio que el que ocupa.
    delivered(&mut w, pages[0], u32::MAX);
    assert_eq!(flood(&mut w, pages[0], 100), each);
    // Quien se va deja el suyo a los demas.
    w.r.client_gone(|x| *x == pages[1]);
    w.pump();
    assert!(flood(&mut w, pages[2], 100) > 0);
    // El service worker no avisa de entregas.
    assert!(w.send(c, Item::List(vec![n(op::DELIVERED as f64), n(1.0)])).is_err());
}

#[test]
fn las_paginas_en_la_cache_no_retienen_y_se_expulsan() {
    let mut w = World::active();
    let p = w.open(2, "https://a.example/app/a.html");
    w.r.client_cached(p, true);
    let v1 = w.version(5).unwrap();
    w.update("v2");
    let v2 = w.version(5).unwrap();
    assert!(v2 != v1, "una pagina en la cache no retiene");
    assert_eq!(w.evicted, [p]);
    // Tambien con `claim`; y en `matchAll` no salen.
    let mut w = World::new();
    let a = w.open(2, "https://a.example/app/a.html");
    let b = w.open(3, "https://a.example/app/b.html");
    w.r.client_cached(a, true);
    w.register(1, "https://a.example/app/sw.js", None);
    w.take();
    let v1 = w.version(5).unwrap();
    let c = w.thread(v1);
    assert_eq!(w.match_all(c, true, "window"), ["c3"]);
    w.answer(c, vec![n(op::CLAIM as f64), n(1.0)]);
    assert_eq!(w.evicted, [a]);
    assert_eq!(w.r.controller_of(&b), Some(v1));
    // La que vuelve de la cache sin cambios vuelve a contar.
    w.r.client_cached(b, true);
    w.r.client_cached(b, false);
    w.update("v2");
    assert!(w.version(4).is_some());
}

#[test]
fn quitar_un_registro_en_uso_lo_deja_hasta_que_se_van() {
    let mut w = World::active();
    let v1 = w.version(5).unwrap();
    let p = w.open(2, "https://a.example/app/a.html");
    w.send(page(1), Item::List(vec![n(op::UNREGISTER as f64), n(2.0), s("https://a.example/app/")])).unwrap();
    assert_eq!(w.take()[0].list().unwrap()[2], Item::Bool(true));
    assert!(w.registrations().is_empty());
    assert_eq!(w.r.controller_of(&p), Some(v1), "quien ya estaba controlado sigue");
    // Un documento nuevo no lo usa.
    let q = w.open(3, "https://a.example/app/b.html");
    assert_eq!(w.r.controller_of(&q), None);
    w.got.remove(&p);
    w.r.client_gone(|c| *c == p);
    w.pump();
    assert!(w.running.is_empty());
}

#[test]
fn la_csp_del_script_se_guarda_con_la_version() {
    let mut w = World::new();
    w.net.insert("https://a.example/app/sw.js".into(), Fetched { csp: vec!["connect-src 'self'".into()], ..js("v1") });
    w.register(1, "https://a.example/app/sw.js", None);
    w.take();
    let v = w.version(5).unwrap();
    assert_eq!(w.r.csp(v), ["connect-src 'self'"]);
    let saved = w.r.take_dirty();
    let mut r = Registry::new();
    r.load(&saved[0].0, &saved[0].1);
    assert_eq!(r.len(), 1);
}

#[test]
fn el_hilo_que_dice_que_salio_y_los_mensajes_mal_formados() {
    let mut w = World::active();
    let v1 = w.version(5).unwrap();
    let c = w.thread(v1);
    assert!(w.send(page(2), Item::List(vec![n(op::EXITED as f64)])).is_err());
    w.send(c, Item::List(vec![n(op::EXITED as f64)])).unwrap();
    w.running.clear();
    assert_eq!(w.version(5), Some(v1), "la version sigue activa");
    for bad in [
        vec![n(op::POST as f64), n(1.0), s("texto")],
        vec![n(op::CLIENT_POST as f64), s(""), Item::Bytes(vec![])],
        vec![n(op::CLIENT_GET as f64), n(1.0), s(&"x".repeat(65))],
        vec![n(op::MATCH_ALL as f64), n(1.0), Item::Bool(true), s("tab")],
    ] {
        assert!(op::check(&Item::List(bad)).is_err());
    }
}

// ---- la vida que dan los mensajes entre service workers ----

/// Plazos con los que un horizonte de `idle` segundos y otro nuevo de 5 veces mas se distinguen
/// sin mirar el reloj.
fn long(idle: u64, event: u64) -> Timeouts {
    Timeouts {
        idle: Duration::from_secs(idle),
        event: Duration::from_secs(event),
        start_new: Duration::from_secs(300),
        start_installed: Duration::from_secs(300),
    }
}

/// Un registro activo en `/app/` y otro en `/app/sub/`, con el hilo de cada uno en marcha y una
/// vida de 1000 s.
fn two_workers() -> (World, VerId, VerId) {
    let mut w = World::new();
    w.r.set_timeouts(long(1000, 300));
    w.net.insert("https://a.example/app/sub/sw.js".into(), js("v1"));
    w.register(1, "https://a.example/app/sw.js", None);
    w.register(2, "https://a.example/app/sub/sw.js", None);
    w.take();
    let regs = w.registrations();
    let active = |i: usize| regs[i].list().unwrap()[5].list().unwrap()[0].uint().unwrap();
    let (a, b) = (active(0), active(1));
    (w, a, b)
}

fn alive(w: &mut World, after: u64) -> Vec<VerId> {
    w.r.tick(Instant::now() + Duration::from_secs(after));
    w.pump();
    let mut v: Vec<VerId> = w.running.keys().copied().collect();
    v.sort_unstable();
    v
}

#[test]
fn un_service_worker_no_se_alarga_la_vida_con_sus_mensajes() {
    let (mut w, a, b) = two_workers();
    // Desde ahora, lo que venga de fuera daria 5000 s.
    w.r.set_timeouts(long(5000, 5000));
    for _ in 0..5 {
        let c = w.thread(a);
        w.post(c, a, b"yo");
        w.post(c, b, b"tu");
        let c = w.thread(b);
        w.post(c, a, b"vuelta");
    }
    assert_eq!(alive(&mut w, 990), [a, b]);
    assert!(alive(&mut w, 1001).is_empty(), "no pasan del horizonte que tenian");
    // Un cliente si la alarga.
    let p = w.open(2, "https://a.example/app/a.html");
    w.post(p, a, b"pagina");
    assert_eq!(alive(&mut w, 1001), [a]);
    assert!(alive(&mut w, 5001).is_empty());
}

#[test]
fn el_hilo_que_arranca_un_service_worker_vive_lo_que_le_quedaba_a_este() {
    let (mut w, a, b) = two_workers();
    let cb = w.thread(b);
    w.send(cb, Item::List(vec![n(op::EXITED as f64)])).unwrap();
    w.running.remove(&b);
    w.r.set_timeouts(long(5000, 5000));
    let ca = w.thread(a);
    w.post(ca, b, b"despierta");
    assert_eq!(alive(&mut w, 990), [a, b]);
    assert!(alive(&mut w, 1001).is_empty());
}

#[test]
fn el_plazo_de_un_evento_provocado_por_un_service_worker_es_el_que_quedaba() {
    let (mut w, a, b) = two_workers();
    w.sw = Sw::HoldsMessages;
    w.r.set_timeouts(long(5000, 5000));
    let ca = w.thread(a);
    w.post(ca, a, b"sin fin");
    assert_eq!(alive(&mut w, 990), [a, b]);
    assert!(alive(&mut w, 1001).is_empty(), "el evento heredado vence con quien lo provoco");
    // El mismo mensaje desde una pagina tiene su plazo entero.
    let p = w.open(2, "https://a.example/app/a.html");
    w.post(p, a, b"sin fin");
    assert_eq!(alive(&mut w, 4990), [a]);
    assert!(alive(&mut w, 5001).is_empty());
}

#[test]
fn el_controlador_se_refresca_al_cambiar_de_estado() {
    let mut w = World::active();
    let p = w.open(2, "https://a.example/app/a.html");
    w.update("v2");
    let v2 = w.version(4).unwrap();
    w.got.remove(&p);
    let c = w.thread(v2);
    w.send(c, Item::List(vec![n(op::SKIP_WAITING as f64), n(1.0)])).unwrap();
    // El controlador nuevo llega `activating` y despues, sin `controllerchange`, `activated`.
    let told: Vec<(u32, u32)> = w.got[&p]
        .iter()
        .filter(|i| matches!(op::code(i), Some(op::CONTROLLER | op::CONTROLLER_STATE)))
        .map(|i| (op::code(i).unwrap(), i.list().unwrap()[1].list().unwrap()[2].u32().unwrap()))
        .collect();
    assert_eq!(told, [(op::CONTROLLER, State::Activating.code()), (op::CONTROLLER_STATE, State::Activated.code())]);
    // Al borrar los datos del sitio se quedan sin controlador.
    w.r.clear(|_| true);
    w.pump();
    let last = w.got[&p].iter().rfind(|i| op::code(i) == Some(op::CONTROLLER)).unwrap().list().unwrap().to_vec();
    assert_eq!((last[1].clone(), last[2].bool()), (Item::Null, Some(false)));
    assert_eq!(w.r.controller_of(&p), None);
}

// ---- `fetch` ----

/// Un mundo con una version activa cuyo script escucha `fetch` (o no) y un documento controlado.
fn intercepting(listens: bool) -> (World, Client) {
    let mut w = World::new();
    w.fetch_listener = listens;
    w.register(1, "https://a.example/app/sw.js", None);
    let c = w.open(2, "https://a.example/app/page");
    (w, c)
}

fn request() -> Item {
    Item::Null
}

#[test]
fn only_a_listening_controller_gets_fetch_events() {
    let (w, c) = intercepting(false);
    assert!(w.r.controller_of(&c).is_some());
    assert_eq!(w.r.fetch_version(&c), None, "sin oyente no se arranca el hilo por una peticion");
    let (mut w, c) = intercepting(true);
    let v = w.r.fetch_version(&c).expect("intercepta");
    assert_eq!(w.r.fetch_version(&page(9)), None, "sin controlador, a la red");
    w.sw = Sw::Hangs;
    let event = w.r.dispatch_fetch(v, &c, request());
    w.pump();
    let thread = w.thread(v);
    let sent = w.got[&thread].iter().find(|i| op::code(i) == Some(op::DISPATCH) && op::text(&i.list().unwrap()[2]).as_deref() == Some("fetch"));
    assert_eq!(sent.and_then(|i| op::text(&i.list().unwrap()[4])).as_deref(), Some("c2"), "con el `clientId` que pone el registro");
    assert_eq!(w.r.fetch_worker(v, event), Some(thread));
    // Solo quien lo tiene entre manos puede contestarlo.
    assert!(w.r.fetch_in_flight(&thread, event));
    assert!(!w.r.fetch_in_flight(&thread, event + 1));
    assert!(!w.r.fetch_in_flight(&c, event));
    // Fuera de plazo cuesta el hilo y la peticion se queda sin respuesta.
    w.r.tick(Instant::now() + Duration::from_secs(3600));
    w.pump();
    assert_eq!(w.unanswered, [(event, true)]);
    assert!(!w.r.fetch_in_flight(&thread, event));
}

#[test]
fn a_fetch_whose_thread_cannot_start_was_never_sent() {
    let (mut w, c) = intercepting(true);
    let v = w.r.fetch_version(&c).unwrap();
    w.r.tick(Instant::now() + Duration::from_secs(3600));
    w.pump();
    assert!(w.running.is_empty(), "el hilo parado por inactividad");
    let event = w.r.dispatch_fetch(v, &c, request());
    assert_eq!(w.r.fetch_worker(v, event), None, "aun no ha salido");
    let start: Vec<Action> = w.r.take_actions();
    assert!(start.iter().any(|a| matches!(a, Action::Start { .. })));
    w.r.start_refused(v);
    w.pump();
    assert_eq!(w.unanswered, [(event, false)]);
}

#[test]
fn fetch_events_in_flight_are_bounded() {
    let (mut w, c) = intercepting(true);
    let v = w.r.fetch_version(&c).unwrap();
    w.sw = Sw::Hangs;
    let events: Vec<u64> = (0..MAX_FETCHES_IN_FLIGHT + 3).map(|_| w.r.dispatch_fetch(v, &c, request())).collect();
    w.pump();
    let thread = w.thread(v);
    let flying = events.iter().filter(|&&e| w.r.fetch_in_flight(&thread, e)).count();
    assert_eq!(flying, MAX_FETCHES_IN_FLIGHT);
    // El que aun no ha salido y ya nadie quiere, no sale.
    w.r.forget_fetch(v, events[MAX_FETCHES_IN_FLIGHT + 1]);
    let done = Item::List(vec![n(op::EVENT_DONE as f64), n(events[0] as f64), Item::Bool(true)]);
    w.send(thread, done).unwrap();
    assert!(w.r.fetch_in_flight(&thread, events[MAX_FETCHES_IN_FLIGHT]), "entra el siguiente");
    let done = Item::List(vec![n(op::EVENT_DONE as f64), n(events[1] as f64), Item::Bool(true)]);
    w.send(thread, done).unwrap();
    assert!(!w.r.fetch_in_flight(&thread, events[MAX_FETCHES_IN_FLIGHT + 1]));
    assert!(w.r.fetch_in_flight(&thread, events[MAX_FETCHES_IN_FLIGHT + 2]));
}

#[test]
fn credit_is_bounded_per_response_and_per_reader() {
    let mut c = Credits::default();
    c.open(1, 7);
    assert!(!c.received(1, 1), "sin credito no entra nada");
    assert_eq!(c.refill(7), [(1, PER_RESPONSE)]);
    assert!(c.received(1, PER_RESPONSE));
    assert!(!c.received(1, 1), "ni un byte mas de lo dado");
    assert!(c.refill(7).is_empty(), "sin leer no hay mas");
    c.read(1, PER_RESPONSE);
    assert_eq!(c.held(7), 0);
    assert_eq!(c.refill(7), [(1, PER_RESPONSE)]);
    for id in 2..20 {
        c.open(id, 7);
    }
    let given: u64 = c.refill(7).iter().map(|g| g.1).sum();
    // Siete se llevan lo que queda; a las que no tienen nada pendiente nunca les falta el minimo.
    assert_eq!(given + PER_RESPONSE, PER_READER + 11 * MINIMUM, "entre todas las suyas");
    c.open(30, 8);
    assert_eq!(c.refill(8), [(30, PER_RESPONSE)], "otro renderer tiene lo suyo");
    // Lo cerrado devuelve su sitio una sola vez, aunque despues llegue aviso de que se leyo.
    let before = c.held(7);
    c.close(1);
    assert_eq!(c.held(7), before - PER_RESPONSE);
    c.read(1, PER_RESPONSE);
    c.close(1);
    assert_eq!(c.held(7), before - PER_RESPONSE);
    // Acabada, devuelve lo que no llego a usar.
    c.end(2);
    assert_eq!(c.held(7), before - 2 * PER_RESPONSE);
    assert!(!c.received(2, 1));
}

#[test]
fn an_answer_is_judged_against_the_request() {
    let url = Url::parse("https://a.example/app/data").unwrap();
    let origin = url.origin().serialize();
    let answer = |kind, from: &str, redirected| Answer {
        kind,
        status: 200,
        status_text: "OK".into(),
        url: from.into(),
        redirected,
        headers: vec![("content-type".into(), "text/plain".into())],
        has_body: true,
        parked: None,
    };
    let judged = |a: &Answer, mode, redirect| judge(a, &url, &origin, mode, redirect);
    let own = Verdict::Supplied { url: url.clone() };
    let other = Url::parse("https://b.example/x").unwrap();
    assert_eq!(judged(&answer(Kind::Default, "https://b.example/x", false), "cors", "follow"), own, "la del script es de la URL pedida");
    assert_eq!(judged(&answer(Kind::Basic, "https://b.example/x", false), "cors", "follow"), Verdict::Refuse, "basic de otro origen");
    assert_eq!(judged(&answer(Kind::Cors, other.as_str(), false), "no-cors", "follow"), Verdict::Supplied { url: other });
    assert_eq!(judged(&answer(Kind::Cors, "https://b.example/x", false), "same-origin", "follow"), Verdict::Refuse);
    assert_eq!(judged(&answer(Kind::Cors, "file:///etc/passwd", false), "cors", "follow"), Verdict::Refuse);
    assert_eq!(judged(&answer(Kind::Basic, url.as_str(), true), "cors", "error"), Verdict::Refuse, "redirigida sin poder");
    assert_eq!(judged(&answer(Kind::Opaque, "", false), "no-cors", "follow"), Verdict::Parked(None));
    assert_eq!(judged(&answer(Kind::Opaque, "", false), "cors", "follow"), Verdict::Refuse);
    assert_eq!(judged(&answer(Kind::OpaqueRedirect, "", false), "cors", "follow"), Verdict::Refuse);
    let mut bad = answer(Kind::Default, "", false);
    bad.headers.push(("set\r\nx".into(), "1".into()));
    assert_eq!(judged(&bad, "cors", "follow"), Verdict::Refuse);
    bad = answer(Kind::Default, "", false);
    bad.status = 101;
    assert_eq!(judged(&bad, "cors", "follow"), Verdict::Refuse);
    // Las navegaciones van en `manual`: vale la redireccion sin seguir y nada opaco mas.
    assert_eq!(judged(&answer(Kind::OpaqueRedirect, "", false), "navigate", "manual"), Verdict::Refuse, "con cuerpo");
    let mut hop = answer(Kind::OpaqueRedirect, "", false);
    hop.has_body = false;
    assert_eq!(judged(&hop, "navigate", "manual"), Verdict::Parked(None));
    assert_eq!(judged(&hop, "cors", "follow"), Verdict::Refuse);
    assert_eq!(judged(&answer(Kind::Opaque, "", false), "navigate", "manual"), Verdict::Refuse);
    assert_eq!(judged(&answer(Kind::Cors, url.as_str(), true), "navigate", "manual"), Verdict::Refuse, "ya redirigida");
}
