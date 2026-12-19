use super::*;
use rsm_cache_wire::{BatchOp, Call, Failure, Mode, Options, Outcome, Reply, Request, Response, ResponseType, Target};
use rsm_idb::engine::{Client, OriginKey};
use rsm_idb::tlv::Item;

fn cl(doc: u64) -> Client {
    Client { host: 1, page: 1, doc, ctx: 0 }
}

fn part(o: &str) -> OriginKey {
    ("https://top.example".into(), o.into())
}

fn name(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn rq(url: &str) -> Request {
    Request { url: url.into(), method: "GET".into(), headers: vec![] }
}

fn rs(body: &[u8]) -> Response {
    Response {
        kind: ResponseType::Basic,
        status: 200,
        status_text: "OK".into(),
        headers: vec![("content-type".into(), "text/plain".into())],
        url_list: vec![],
        body: body.to_vec(),
    }
}

struct T {
    e: Engine,
}

impl T {
    fn call(&mut self, c: Client, p: &OriginKey, call: Call) -> Outcome {
        let r = self.e.handle(c, p, &call.encode(5)).expect("violacion").expect("sin respuesta");
        Reply::decode(&r).expect("respuesta ilegible").outcome
    }
    fn open(&mut self, c: Client, p: &OriginKey, n: &str) -> u32 {
        match self.call(c, p, Call::Open { name: name(n) }) {
            Outcome::Handle(h) => h,
            o => panic!("{o:?}"),
        }
    }
    fn put(&mut self, c: Client, p: &OriginKey, h: u32, url: &str, body: &[u8]) -> Outcome {
        self.call(c, p, Call::Batch { handle: h, ops: vec![BatchOp::Put(rq(url), rs(body))] })
    }
    fn find(&mut self, c: Client, p: &OriginKey, target: Target, url: Option<&str>, o: Options, mode: Mode) -> Vec<(Request, Option<Response>)> {
        match self.call(c, p, Call::Match { target, query: url.map(rq), options: o, mode, skip: 0 }) {
            Outcome::Entries { entries, .. } => entries,
            o => panic!("{o:?}"),
        }
    }
}

fn t() -> T {
    T { e: Engine::new() }
}

#[test]
fn abrir_poner_buscar_y_borrar() {
    let mut t = t();
    let (c, p) = (cl(1), part("https://a.example"));
    let h = t.open(c, &p, "v1");
    assert_eq!(t.put(c, &p, h, "https://a.example/x", b"uno"), Outcome::Batch(vec![true]));
    assert_eq!(t.put(c, &p, h, "https://a.example/y", b"dos"), Outcome::Batch(vec![true]));
    // match y matchAll por manejador y por toda la particion.
    let m = t.find(c, &p, Target::Handle(h), Some("https://a.example/x"), Options::default(), Mode::First);
    assert_eq!(m.len(), 1);
    assert_eq!(m[0].1.as_ref().unwrap().body, b"uno");
    let all = t.find(c, &p, Target::Handle(h), None, Options::default(), Mode::All);
    assert_eq!(all.len(), 2);
    let keys = t.find(c, &p, Target::Handle(h), None, Options::default(), Mode::Keys);
    assert!(keys.iter().all(|k| k.1.is_none()) && keys[0].0.url == "https://a.example/x");
    let s = t.find(c, &p, Target::Storage { cache_name: None }, Some("https://a.example/y"), Options::default(), Mode::First);
    assert_eq!(s[0].1.as_ref().unwrap().body, b"dos");
    assert!(t.find(c, &p, Target::Storage { cache_name: Some(name("otra")) }, Some("https://a.example/y"), Options::default(), Mode::First).is_empty());
    // Reemplazar: misma peticion, una sola entrada.
    t.put(c, &p, h, "https://a.example/x", b"tres");
    let all = t.find(c, &p, Target::Handle(h), None, Options::default(), Mode::All);
    assert_eq!(all.len(), 2);
    assert_eq!(all[1].1.as_ref().unwrap().body, b"tres");
    // Borrar una entrada.
    let del = t.call(
        c,
        &p,
        Call::Batch { handle: h, ops: vec![BatchOp::Delete(rq("https://a.example/x?z"), Options { ignore_search: true, ..Default::default() })] },
    );
    assert_eq!(del, Outcome::Batch(vec![true]));
    let del = t.call(c, &p, Call::Batch { handle: h, ops: vec![BatchOp::Delete(rq("https://a.example/nada"), Options::default())] });
    assert_eq!(del, Outcome::Batch(vec![false]));
    // has, keys de las caches, delete; la cache borrada sigue valiendo para quien la tiene abierta.
    assert_eq!(t.call(c, &p, Call::Has { name: name("v1") }), Outcome::Bool(true));
    t.open(c, &p, "v2");
    assert_eq!(t.call(c, &p, Call::Names), Outcome::Names(vec![name("v1"), name("v2")]));
    assert_eq!(t.call(c, &p, Call::Delete { name: name("v1") }), Outcome::Bool(true));
    assert_eq!(t.call(c, &p, Call::Delete { name: name("v1") }), Outcome::Bool(false));
    assert_eq!(t.call(c, &p, Call::Has { name: name("v1") }), Outcome::Bool(false));
    assert_eq!(t.find(c, &p, Target::Handle(h), None, Options::default(), Mode::All).len(), 1);
    // Al soltarla, su espacio se libera.
    let u = t.e.usage(&p);
    assert!(t.e.handle(c, &p, &Call::Release { handle: h }.encode(1)).unwrap().is_none());
    assert!(t.e.usage(&p) < u);
}

#[test]
fn particiones_y_manejadores_ajenos() {
    let mut t = t();
    let (a, b) = (part("https://a.example"), part("https://b.example"));
    let h = t.open(cl(1), &a, "c");
    t.put(cl(1), &a, h, "https://a.example/x", b"secreto");
    // Otra particion no ve nada.
    assert_eq!(t.call(cl(2), &b, Call::Names), Outcome::Names(vec![]));
    assert!(t.find(cl(2), &b, Target::Storage { cache_name: None }, Some("https://a.example/x"), Options::default(), Mode::First).is_empty());
    // Usar el manejador de otro cliente o desde otra particion: el renderer es hostil.
    let other = Call::Match { target: Target::Handle(h), query: None, options: Options::default(), mode: Mode::All, skip: 0 }.encode(1);
    assert!(t.e.handle(cl(2), &a, &other).is_err());
    assert!(t.e.handle(cl(1), &b, &other).is_err());
    assert!(t.e.handle(cl(1), &a, &Call::Release { handle: 999 }.encode(1)).is_err());
    // Mensajes mal formados.
    assert!(t.e.handle(cl(1), &a, &Item::Num(1.0)).is_err());
    // Al irse el cliente, sus manejadores se sueltan.
    t.e.clients_gone(|c| c.doc == 1);
    assert!(t.e.handle(cl(1), &a, &other).is_err());
}

#[test]
fn lotes_atomicos_y_estado_invalido() {
    let mut t = t();
    let (c, p) = (cl(1), part("https://a.example"));
    let h = t.open(c, &p, "c");
    // Dos puts de la misma peticion en un lote: InvalidStateError y nada cambia.
    let r = t.call(
        c,
        &p,
        Call::Batch { handle: h, ops: vec![BatchOp::Put(rq("https://a.example/1"), rs(b"a")), BatchOp::Put(rq("https://a.example/1"), rs(b"b"))] },
    );
    assert_eq!(r, Outcome::Failed(Failure::InvalidState));
    assert!(t.find(c, &p, Target::Handle(h), None, Options::default(), Mode::All).is_empty());
    // POST, 206 y Vary: * no se guardan; un fallo deshace lo anterior del lote.
    let mut post = rq("https://a.example/2");
    post.method = "POST".into();
    let mut partial = rs(b"x");
    partial.status = 206;
    let mut star = rs(b"x");
    star.headers.push(("vary".into(), "*".into()));
    for bad in [BatchOp::Put(post, rs(b"x")), BatchOp::Put(rq("https://a.example/3"), partial), BatchOp::Put(rq("https://a.example/4"), star)] {
        let r = t.call(c, &p, Call::Batch { handle: h, ops: vec![BatchOp::Put(rq("https://a.example/ok"), rs(b"ok")), bad] });
        assert_eq!(r, Outcome::Failed(Failure::Type));
        assert!(t.find(c, &p, Target::Handle(h), None, Options::default(), Mode::All).is_empty());
    }
    assert_eq!(t.e.usage(&p), 0);
}

#[test]
fn cuotas() {
    let mut t = t();
    t.e.set_quota(Quota { per_partition: 10_000, total: 15_000 });
    let (c, a, b) = (cl(1), part("https://a.example"), part("https://b.example"));
    let ha = t.open(c, &a, "c");
    assert_eq!(t.put(c, &a, ha, "https://a.example/1", &[0; 9000]), Outcome::Batch(vec![true]));
    assert_eq!(t.put(c, &a, ha, "https://a.example/2", &[0; 2000]), Outcome::Failed(Failure::Quota));
    // Reemplazar por algo mas pequeno si cabe.
    assert_eq!(t.put(c, &a, ha, "https://a.example/1", &[0; 100]), Outcome::Batch(vec![true]));
    // La cuota total la comparten las particiones.
    t.put(c, &a, ha, "https://a.example/1", &[0; 9000]);
    let hb = t.open(cl(2), &b, "c");
    assert_eq!(t.put(cl(2), &b, hb, "https://b.example/1", &[0; 7000]), Outcome::Failed(Failure::Quota));
    // El uso de otras APIs (IndexedDB) cuenta en la misma cuota por particion.
    t.e.set_other_usage(Box::new(|p: &OriginKey| if p.1 == "https://b.example" { 9_500 } else { 0 }));
    assert_eq!(t.put(cl(2), &b, hb, "https://b.example/1", &[0; 600]), Outcome::Failed(Failure::Quota));
    assert_eq!(t.put(cl(2), &b, hb, "https://b.example/1", &[0; 100]), Outcome::Batch(vec![true]));
}

#[test]
fn opacas_sin_cuerpo_y_con_relleno() {
    let mut t = t();
    let (c, p) = (cl(1), part("https://a.example"));
    let h = t.open(c, &p, "c");
    let mut opaque = rs(b"cuerpo de otro origen");
    opaque.kind = ResponseType::Opaque;
    let r = t.call(c, &p, Call::Batch { handle: h, ops: vec![BatchOp::Put(rq("https://otro.example/img"), opaque)] });
    assert_eq!(r, Outcome::Batch(vec![true]));
    let m = t.find(c, &p, Target::Handle(h), Some("https://otro.example/img"), Options::default(), Mode::First);
    let got = m[0].1.as_ref().unwrap();
    assert_eq!((got.kind, got.body.len(), got.status, got.headers.len()), (ResponseType::Opaque, 0, 0, 0));
    // El relleno cuenta y es el mismo al volver a guardarla (no se puede promediar).
    let u1 = t.e.usage(&p);
    assert!(u1 < PADDING_RANGE + 1000);
    let mut again = rs(b"otro tamano completamente distinto");
    again.kind = ResponseType::Opaque;
    t.call(c, &p, Call::Batch { handle: h, ops: vec![BatchOp::Put(rq("https://otro.example/img"), again)] });
    assert_eq!(t.e.usage(&p), u1);
    // Otra particion: otra clave, otro relleno (casi siempre).
    let q = part("https://b.example");
    let hq = t.open(cl(2), &q, "c");
    let mut o2 = rs(b"");
    o2.kind = ResponseType::Opaque;
    t.call(cl(2), &q, Call::Batch { handle: hq, ops: vec![BatchOp::Put(rq("https://otro.example/img"), o2)] });
    assert_ne!(t.e.usage(&q), u1);
}

#[test]
fn borrar_datos_del_sitio() {
    let mut t = t();
    let (c, a) = (cl(1), part("https://a.example"));
    let h = t.open(c, &a, "c");
    t.put(c, &a, h, "https://a.example/1", b"x");
    t.e.clear(|_, o| o == "https://a.example");
    assert_eq!(t.e.usage(&a), 0);
    assert_eq!(t.call(c, &a, Call::Names), Outcome::Names(vec![]));
    // El manejador abierto sigue valiendo (cache vacia y sin nombre).
    assert!(t.find(c, &a, Target::Handle(h), None, Options::default(), Mode::All).is_empty());
}

#[test]
fn consultas_paginadas() {
    let mut t = t();
    let (c, p) = (cl(1), part("https://a.example"));
    let h = t.open(c, &p, "c");
    let n = rsm_cache_wire::MAX_RESULTS + 5;
    let ops: Vec<_> = (0..n).map(|i| BatchOp::Put(rq(&format!("https://a.example/{i}")), rs(b"x"))).collect();
    for chunk in ops.chunks(rsm_cache_wire::MAX_BATCH) {
        t.call(c, &p, Call::Batch { handle: h, ops: chunk.to_vec() });
    }
    let r = t.call(c, &p, Call::Match { target: Target::Handle(h), query: None, options: Options::default(), mode: Mode::Keys, skip: 0 });
    let Outcome::Entries { entries, more } = r else { panic!() };
    assert_eq!((entries.len(), more), (rsm_cache_wire::MAX_RESULTS, true));
    let r = t.call(
        c,
        &p,
        Call::Match { target: Target::Handle(h), query: None, options: Options::default(), mode: Mode::Keys, skip: rsm_cache_wire::MAX_RESULTS as u32 },
    );
    let Outcome::Entries { entries, more } = r else { panic!() };
    assert_eq!((entries.len(), more), (5, false));
}

#[test]
fn mensajes_al_azar_sin_panico() {
    let mut t = t();
    let p = part("https://a.example");
    let h = t.open(cl(1), &p, "c");
    t.put(cl(1), &p, h, "https://a.example/1", b"x");
    let mut x: u64 = 99;
    for _ in 0..20_000 {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        let pick = |n: u64| (x >> 8) % n;
        let item = Item::List(vec![
            Item::Num((pick(9)) as f64),
            Item::Num(1.0),
            match pick(4) {
                0 => Item::Num(h as f64),
                1 => Item::Null,
                2 => Item::Str(vec![65]),
                _ => Item::Bytes(vec![1, 2]),
            },
            Item::Null,
            Item::List(vec![Item::Bool(true), Item::Bool(false), Item::Bool(true)]),
            Item::Num((pick(4)) as f64),
            Item::Num(0.0),
        ]);
        let _ = t.e.handle(cl(1), &p, &item);
    }
}
