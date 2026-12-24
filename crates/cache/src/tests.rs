use super::*;
use rsm_cache_wire::{
    BatchOp, Call, Failure, MARK_EMBEDDABLE, MARK_NO_CREDENTIALS, MARK_PARKED, Mode, Options, Outcome, Reply, Request, Response, ResponseType, Target,
};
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

/// Dentro de un lote, dos `put` de la misma URL solo chocan si la peticion posterior coincide con la
/// anterior segun el `Vary` de la respuesta anterior (como Batch Cache Operations).
#[test]
fn lote_duplicado_segun_vary_de_la_anterior() {
    let mut t = t();
    let (c, p) = (cl(1), part("https://a.example"));
    let h = t.open(c, &p, "c");
    let req = |shape: &str, size: &str| {
        let mut r = rq("https://a.example/v");
        r.headers = vec![("x-shape".into(), shape.into()), ("x-size".into(), size.into())];
        r
    };
    let resp = |vary: &str| {
        let mut r = rs(b"x");
        r.headers.push(("vary".into(), vary.into()));
        r
    };
    // Difieren en la cabecera que nombra el Vary de la primera: se guardan las dos.
    let r = t.call(
        c,
        &p,
        Call::Batch { handle: h, ops: vec![BatchOp::Put(req("circle", "big"), resp("x-shape")), BatchOp::Put(req("square", "big"), resp("x-size"))] },
    );
    assert_eq!(r, Outcome::Batch(vec![true, true]));
    // En el otro orden, segun el Vary de la primera (x-size) son la misma: InvalidStateError.
    let r = t.call(
        c,
        &p,
        Call::Batch { handle: h, ops: vec![BatchOp::Put(req("square", "big"), resp("x-size")), BatchOp::Put(req("circle", "big"), resp("x-shape"))] },
    );
    assert_eq!(r, Outcome::Failed(Failure::InvalidState));
    // Un `delete` detras de un `put` del lote: tambien con el Vary de la respuesta del `put`.
    let h = t.open(c, &p, "d");
    let del = |r: Request| BatchOp::Delete(r, Options::default());
    let r = t.call(c, &p, Call::Batch { handle: h, ops: vec![BatchOp::Put(req("circle", "big"), resp("x-shape")), del(req("square", "big"))] });
    assert_eq!(r, Outcome::Batch(vec![true, false]));
    let r = t.call(c, &p, Call::Batch { handle: h, ops: vec![BatchOp::Put(req("circle", "small"), resp("x-shape")), del(req("circle", "big"))] });
    assert_eq!(r, Outcome::Failed(Failure::InvalidState));
}

#[test]
fn cuotas_por_sitio() {
    let mut t = t();
    t.e.set_quota(Quota { per_site: 10_000, total: 1 << 30 });
    let (c, a, sub) = (cl(1), part("https://a.example"), part("https://sub.a.example"));
    let ha = t.open(c, &a, "c");
    assert_eq!(t.put(c, &a, ha, "https://a.example/1", &[0; 9000]), Outcome::Batch(vec![true]));
    // Los subdominios comparten la cuota del sitio: no sirven para agotar la del perfil.
    let hs = t.open(c, &sub, "c");
    assert_eq!(t.put(c, &sub, hs, "https://sub.a.example/1", &[0; 2000]), Outcome::Failed(Failure::Quota));
    // Reemplazar por algo mas pequeno si cabe.
    assert_eq!(t.put(c, &a, ha, "https://a.example/1", &[0; 100]), Outcome::Batch(vec![true]));
    assert_eq!(t.put(c, &sub, hs, "https://sub.a.example/1", &[0; 2000]), Outcome::Batch(vec![true]));
    // El uso de otras APIs (IndexedDB) del sitio cuenta en la misma cuota.
    let b = part("https://b.example");
    let hb = t.open(cl(2), &b, "c");
    t.e.set_other_usage(Box::new(|site: &str| if site == "https://b.example" { 9_500 } else { 0 }));
    assert_eq!(t.put(cl(2), &b, hb, "https://b.example/1", &[0; 600]), Outcome::Failed(Failure::Quota));
    assert_eq!(t.put(cl(2), &b, hb, "https://b.example/1", &[0; 100]), Outcome::Batch(vec![true]));
}

#[test]
fn la_cuota_total_desaloja_a_los_menos_usados() {
    let mut t = t();
    t.e.set_quota(Quota { per_site: 1 << 30, total: 15_000 });
    let (a, b, c) = (part("https://a.example"), part("https://b.example"), part("https://c.example"));
    let ha = t.open(cl(1), &a, "c");
    assert_eq!(t.put(cl(1), &a, ha, "https://a.example/1", &[0; 6000]), Outcome::Batch(vec![true]));
    let hb = t.open(cl(2), &b, "c");
    assert_eq!(t.put(cl(2), &b, hb, "https://b.example/1", &[0; 6000]), Outcome::Batch(vec![true]));
    // Con a y b abiertas no hay a quien desalojar: falla, sin decir nada del uso ajeno.
    let hc = t.open(cl(3), &c, "c");
    assert_eq!(t.put(cl(3), &c, hc, "https://c.example/1", &[0; 6000]), Outcome::Failed(Failure::Quota));
    // Se cierra a (la menos usada) y b sigue abierta: se desaloja a, no b, y c cabe.
    t.e.handle(cl(1), &a, &Call::Release { handle: ha }.encode(1)).unwrap();
    t.e.usage(&b);
    assert_eq!(t.put(cl(3), &c, hc, "https://c.example/1", &[0; 6000]), Outcome::Batch(vec![true]));
    assert_eq!(t.e.usage(&a), 0);
    assert!(t.e.usage(&b) > 6000);
    assert!(t.find(cl(2), &b, Target::Handle(hb), Some("https://b.example/1"), Options::default(), Mode::First).len() == 1);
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
    // Sin contenido cuenta lo maximo y su relleno, que es el mismo al volver a guardarla (no se
    // puede promediar).
    let u1 = t.e.usage(&p);
    assert!(u1 >= MAX_OPAQUE as u64 && u1 < MAX_OPAQUE as u64 + PADDING_RANGE + 1000);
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
    t.e.clear(|_, o, _| o == "https://a.example");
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

// ---- disco ----

struct Xor;
impl rsm_idb::disk::Cipher for Xor {
    fn seal(&self, plain: &[u8]) -> Option<Vec<u8>> {
        let mut v: Vec<u8> = plain.iter().map(|b| b ^ 0x5A).collect();
        v.insert(0, 0xC5);
        Some(v)
    }
    fn open(&self, sealed: &[u8]) -> Option<Vec<u8>> {
        let (h, rest) = sealed.split_first()?;
        (*h == 0xC5).then(|| rest.iter().map(|b| b ^ 0x5A).collect())
    }
}

fn dir(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("rsm-cache-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn disk(d: &std::path::Path) -> T {
    T { e: Engine::with_store(Box::new(DiskStore::open(d, Some(std::sync::Arc::new(Xor))))) }
}

fn files(d: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for sub in std::fs::read_dir(d).unwrap().flatten() {
        for f in std::fs::read_dir(sub.path()).unwrap().flatten() {
            out.push(f.path());
        }
    }
    out.sort();
    out
}

#[test]
fn persiste_sellado_y_con_la_misma_clave_de_relleno() {
    let d = dir("persiste");
    let p = part("https://a.example");
    let (u, body_plain);
    {
        let mut t = disk(&d);
        let h = t.open(cl(1), &p, "v1");
        body_plain = b"contenido-que-no-debe-verse-en-claro".to_vec();
        t.put(cl(1), &p, h, "https://a.example/x", &body_plain);
        let mut opaque = rs(b"");
        opaque.kind = ResponseType::Opaque;
        t.call(cl(1), &p, Call::Batch { handle: h, ops: vec![BatchOp::Put(rq("https://otro.example/i"), opaque)] });
        u = t.e.usage(&p);
        t.e.flush();
    }
    // Sellado: ni el cuerpo ni la URL aparecen en claro.
    for f in files(&d) {
        let raw = std::fs::read(&f).unwrap();
        assert!(!raw.windows(body_plain.len()).any(|w| w == body_plain), "{f:?}");
        assert!(!raw.windows(9).any(|w| w == b"a.example"), "{f:?}");
    }
    // Otro motor sobre la misma carpeta: lo mismo, con el mismo uso (la clave del relleno persiste).
    let mut t = disk(&d);
    assert_eq!(t.call(cl(2), &p, Call::Names), Outcome::Names(vec![name("v1")]));
    let m = t.find(cl(2), &p, Target::Storage { cache_name: None }, Some("https://a.example/x"), Options::default(), Mode::First);
    assert_eq!(m[0].1.as_ref().unwrap().body, body_plain);
    assert_eq!(t.e.usage(&p), u);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn disco_hostil_y_cuerpos_huerfanos() {
    let d = dir("hostil");
    let (a, b) = (part("https://a.example"), part("https://b.example"));
    {
        let mut t = disk(&d);
        let ha = t.open(cl(1), &a, "c");
        t.put(cl(1), &a, ha, "https://a.example/1", b"uno");
        t.put(cl(1), &a, ha, "https://a.example/2", b"dos");
        let hb = t.open(cl(1), &b, "c");
        t.put(cl(1), &b, hb, "https://b.example/1", b"de b");
        t.e.flush();
    }
    let dir_of = |t: &str| {
        std::fs::read_dir(&d)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .find(|p| std::fs::read(p.join("index")).ok().is_some_and(|raw| Xor_open(&raw).windows(t.len()).any(|w| w == t.as_bytes())))
            .unwrap()
    };
    let (da, db) = (dir_of("https://a.example"), dir_of("https://b.example"));
    // Un cuerpo huerfano (escritura interrumpida) se borra al cargar.
    std::fs::write(da.join("b999"), b"basura").unwrap();
    // Un cuerpo alterado: la entrada no se devuelve.
    let bodies: Vec<_> =
        std::fs::read_dir(&da).unwrap().flatten().map(|e| e.path()).filter(|p| p.file_name().unwrap().to_string_lossy().starts_with("b1")).collect();
    let mut raw = std::fs::read(&bodies[0]).unwrap();
    let n = raw.len();
    raw[n - 1] ^= 0xFF;
    raw.truncate(n - 2);
    std::fs::write(&bodies[0], raw).unwrap();
    // El indice de b copiado a la carpeta de a no se acepta como de a.
    let mut t = disk(&d);
    let all = t.find(cl(2), &a, Target::Storage { cache_name: None }, None, Options::default(), Mode::All);
    assert_eq!(all.len(), 1, "solo la entrada con el cuerpo intacto");
    assert!(!da.join("b999").exists());
    std::fs::copy(db.join("index"), da.join("index")).unwrap();
    let mut t = disk(&d);
    assert_eq!(t.call(cl(2), &a, Call::Names), Outcome::Failed(Failure::Unknown));
    let _ = std::fs::remove_dir_all(&d);
}

#[allow(non_snake_case)]
fn Xor_open(raw: &[u8]) -> Vec<u8> {
    use rsm_idb::disk::Cipher;
    Xor.open(raw).unwrap_or_default()
}

#[test]
fn borrar_del_disco_y_descargar_por_memoria() {
    let d = dir("borrar");
    let mut t = disk(&d);
    t.e.set_memory_budget(1);
    let parts: Vec<_> = (0..5).map(|i| part(&format!("https://s{i}.example"))).collect();
    for (i, p) in parts.iter().enumerate() {
        let h = t.open(cl(i as u64), p, "c");
        t.put(cl(i as u64), p, h, &format!("{}/x", p.1), b"cuerpo");
        t.e.handle(cl(i as u64), p, &Call::Release { handle: h }.encode(1)).unwrap();
    }
    t.e.flush();
    // Sin manejadores ni cambios pendientes, por encima del presupuesto se descargan.
    assert!(t.e.loaded() <= 1, "{}", t.e.loaded());
    // Y se vuelven a cargar al usarse.
    let m = t.find(cl(9), &parts[2], Target::Storage { cache_name: None }, Some("https://s2.example/x"), Options::default(), Mode::First);
    assert_eq!(m[0].1.as_ref().unwrap().body, b"cuerpo");
    // Borrar datos de un sitio llega tambien a lo que no esta cargado.
    t.e.clear(|_, o, _| o == "https://s3.example" || o == "https://s2.example");
    assert_eq!(files(&d).len(), 3 * 2);
    let mut t2 = disk(&d);
    assert_eq!(t2.call(cl(1), &parts[3], Call::Names), Outcome::Names(vec![]));
    assert_eq!(t2.call(cl(1), &parts[4], Call::Names), Outcome::Names(vec![name("c")]));
    let _ = std::fs::remove_dir_all(&d);
}

/// Directorio de la particion cuyo indice nombra `origin`.
fn dir_of(d: &std::path::Path, origin: &str) -> std::path::PathBuf {
    std::fs::read_dir(d)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| std::fs::read(p.join("index")).ok().is_some_and(|raw| Xor_open(&raw).windows(origin.len()).any(|w| w == origin.as_bytes())))
        .unwrap()
}

/// Un cuerpo copiado de otra particion (mismo numero de archivo) no se acepta.
#[test]
fn cuerpo_de_otra_particion() {
    let d = dir("ajeno");
    let (a, b) = (part("https://a.example"), part("https://b.example"));
    {
        let mut t = disk(&d);
        let ha = t.open(cl(1), &a, "c");
        t.put(cl(1), &a, ha, "https://a.example/1", b"de a");
        let hb = t.open(cl(1), &b, "c");
        t.put(cl(1), &b, hb, "https://b.example/1", b"de b");
        t.e.flush();
    }
    let (da, db) = (dir_of(&d, "https://a.example"), dir_of(&d, "https://b.example"));
    std::fs::copy(db.join("b1"), da.join("b1")).unwrap();
    let mut t = disk(&d);
    let m = t.find(cl(2), &a, Target::Storage { cache_name: None }, Some("https://a.example/1"), Options::default(), Mode::All);
    assert!(m.is_empty(), "{m:?}");
    let _ = std::fs::remove_dir_all(&d);
}

/// Un indice que no se puede leer no se pisa: la particion no se usa en esta sesion.
#[test]
fn indice_ilegible_no_se_sobrescribe() {
    let d = dir("ilegible");
    let a = part("https://a.example");
    {
        let mut t = disk(&d);
        let h = t.open(cl(1), &a, "c");
        t.put(cl(1), &a, h, "https://a.example/1", b"uno");
        t.e.flush();
    }
    let da = dir_of(&d, "https://a.example");
    let mut raw = std::fs::read(da.join("index")).unwrap();
    raw[0] ^= 0xFF;
    std::fs::write(da.join("index"), &raw).unwrap();
    let before = files(&d);
    let mut t = disk(&d);
    assert_eq!(t.call(cl(2), &a, Call::Open { name: name("c") }), Outcome::Failed(Failure::Unknown));
    assert_eq!(t.call(cl(2), &a, Call::Open { name: name("otra") }), Outcome::Failed(Failure::Unknown));
    assert_eq!(t.call(cl(2), &a, Call::Names), Outcome::Failed(Failure::Unknown), "no es un sitio sin caches");
    assert_eq!(t.call(cl(2), &a, Call::Has { name: name("c") }), Outcome::Failed(Failure::Unknown));
    t.e.flush();
    drop(t);
    assert_eq!(std::fs::read(da.join("index")).unwrap(), raw, "el indice sigue intacto");
    assert_eq!(files(&d), before, "y sus cuerpos tambien");
    let _ = std::fs::remove_dir_all(&d);
}

/// Tomado el indice, el sitio recibe un error (no una cache vacia) y en cuanto se deja leer
/// esta todo, sin reiniciar.
#[cfg(windows)]
#[test]
fn indice_tomado_da_error_y_se_reintenta() {
    use std::os::windows::fs::OpenOptionsExt;
    let p = part("https://a.example");
    let (d, index, _) = saved("reintento", &p);
    let before = std::fs::read(&index).unwrap();
    let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(&index).unwrap();
    let mut t = disk(&d);
    let asks = [Call::Has { name: name("v1") }, Call::Names, Call::Delete { name: name("v1") }, Call::Open { name: name("v1") }];
    for ask in asks {
        assert_eq!(t.call(cl(2), &p, ask), Outcome::Failed(Failure::Unknown));
    }
    drop(held);
    assert_eq!(t.call(cl(2), &p, Call::Names), Outcome::Names(vec![name("v1")]));
    assert_eq!(std::fs::read(&index).unwrap(), before);
    let _ = std::fs::remove_dir_all(&d);
}

/// Un cifrado que no abre nada y ya lo da por perdido.
struct Lost;
impl rsm_idb::disk::Cipher for Lost {
    fn seal(&self, plain: &[u8]) -> Option<Vec<u8>> {
        Xor.seal(plain)
    }
    fn open(&self, _: &[u8]) -> Option<Vec<u8>> {
        None
    }
    fn lost(&self, _: &std::path::Path, _: &[u8]) -> bool {
        true
    }
}

/// Lo que ya no se va a descifrar se aparta y el sitio empieza de nuevo.
#[test]
fn indice_dado_por_perdido_se_aparta() {
    let d = dir("perdido");
    let a = part("https://a.example");
    {
        let mut t = disk(&d);
        let h = t.open(cl(1), &a, "c");
        t.put(cl(1), &a, h, "https://a.example/1", b"uno");
        t.e.flush();
    }
    let index = dir_of(&d, "https://a.example").join("index");
    let before = std::fs::read(&index).unwrap();
    let mut store = DiskStore::open(&d, Some(std::sync::Arc::new(Lost)));
    assert!(store.load(&a).is_none() && !store.exists(&a), "sigue sin dejar al sitio");
    assert_eq!(std::fs::read(index.with_file_name("index.apartado")).unwrap(), before);
    let _ = std::fs::remove_dir_all(&d);
}

/// El borrado por intervalo usa el ultimo cambio guardado, no la hora a la que se cargo.
#[test]
fn borrado_por_intervalo_tras_cargar() {
    let d = dir("intervalo");
    let a = part("https://a.example");
    {
        let mut t = disk(&d);
        let h = t.open(cl(1), &a, "c");
        t.put(cl(1), &a, h, "https://a.example/1", b"uno");
        t.e.flush();
    }
    let idx = dir_of(&d, "https://a.example").join("index");
    let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
    std::fs::File::options().write(true).open(&idx).unwrap().set_modified(old).unwrap();
    let mut t = disk(&d);
    assert!(t.e.usage(&a) > 0, "cargada");
    // Borrar lo de la ultima hora no la toca.
    let since = super::engine::now() - 3600;
    t.e.clear(move |_, _, m| m >= since);
    assert_eq!(t.call(cl(2), &a, Call::Names), Outcome::Names(vec![name("c")]));
    let _ = std::fs::remove_dir_all(&d);
}

/// Tras borrar con caches abiertas: siguen sirviendo, en memoria, sin escribir nada en disco, y la
/// particion estrena clave de relleno.
#[test]
fn borrar_con_caches_abiertas() {
    let d = dir("abiertas");
    let a = part("https://a.example");
    let mut t = disk(&d);
    let h = t.open(cl(1), &a, "c");
    // Lo que cuenta una respuesta opaca: su entrada y su relleno, que depende de la clave.
    let opaque_put = |t: &mut T| {
        let u0 = t.e.usage(&a);
        let mut o = rs(b"");
        o.kind = ResponseType::Opaque;
        assert_eq!(t.call(cl(1), &a, Call::Batch { handle: h, ops: vec![BatchOp::Put(rq("https://otro.example/i"), o)] }), Outcome::Batch(vec![true]));
        let u = t.e.usage(&a);
        assert_eq!(
            t.call(cl(1), &a, Call::Batch { handle: h, ops: vec![BatchOp::Delete(rq("https://otro.example/i"), Options::default())] }),
            Outcome::Batch(vec![true])
        );
        u - u0
    };
    let before = opaque_put(&mut t);
    t.put(cl(1), &a, h, "https://a.example/1", b"uno");
    t.e.flush();
    t.e.clear(|_, _, _| true);
    assert!(std::fs::read_dir(&d).unwrap().next().is_none(), "borrado del disco");
    assert_eq!(t.put(cl(1), &a, h, "https://a.example/2", b"dos"), Outcome::Batch(vec![true]));
    let m = t.find(cl(1), &a, Target::Handle(h), Some("https://a.example/2"), Options::default(), Mode::First);
    assert_eq!(m[0].1.as_ref().unwrap().body, b"dos");
    t.e.flush();
    assert!(std::fs::read_dir(&d).unwrap().next().is_none(), "nada vuelve al disco: {:?}", files(&d));
    let after = opaque_put(&mut t);
    assert_ne!(before, after, "otra clave de relleno");
    let _ = std::fs::remove_dir_all(&d);
}

/// Por encima del doble del presupuesto se descargan tambien particiones con caches abiertas (con
/// nombre: se recargan sin perder nada), y sus manejadores siguen valiendo.
#[test]
fn descarga_con_tope_duro() {
    let d = dir("tope");
    let mut t = disk(&d);
    t.e.set_memory_budget(1);
    let parts: Vec<_> = (0..5).map(|i| part(&format!("https://s{i}.example"))).collect();
    let mut hs = Vec::new();
    for (i, p) in parts.iter().enumerate() {
        let h = t.open(cl(i as u64), p, "c");
        t.put(cl(i as u64), p, h, &format!("{}/x", p.1), b"cuerpo");
        hs.push(h);
    }
    t.e.flush();
    assert!(t.e.loaded() <= 1, "{}", t.e.loaded());
    // El manejador de una descargada sigue valiendo, y la cache sigue viva tras borrarla por nombre.
    let (c0, p0, h0) = (cl(0), &parts[0], hs[0]);
    assert_eq!(t.call(c0, p0, Call::Delete { name: name("c") }), Outcome::Bool(true));
    assert_eq!(t.put(c0, p0, h0, "https://s0.example/y", b"otro"), Outcome::Batch(vec![true]));
    assert_eq!(t.find(c0, p0, Target::Handle(h0), None, Options::default(), Mode::All).len(), 2);
    let _ = std::fs::remove_dir_all(&d);
}

/// Un lote que falla deja la cache como estaba, en el mismo orden.
#[test]
fn lote_fallido_conserva_el_orden() {
    let mut t = t();
    let (c, p) = (cl(1), part("https://a.example"));
    let h = t.open(c, &p, "c");
    for u in ["1", "2", "3"] {
        t.put(c, &p, h, &format!("https://a.example/{u}"), u.as_bytes());
    }
    let mut post = rq("https://a.example/9");
    post.method = "POST".into();
    let ops = vec![
        BatchOp::Delete(rq("https://a.example/2"), Options::default()),
        BatchOp::Put(rq("https://a.example/1"), rs(b"nuevo")),
        BatchOp::Put(post, rs(b"x")),
    ];
    assert_eq!(t.call(c, &p, Call::Batch { handle: h, ops }), Outcome::Failed(Failure::Type));
    let all = t.find(c, &p, Target::Handle(h), None, Options::default(), Mode::All);
    let got: Vec<_> = all.iter().map(|(q, r)| (q.url.clone(), r.as_ref().unwrap().body.clone())).collect();
    let want: Vec<_> = ["1", "2", "3"].iter().map(|u| (format!("https://a.example/{u}"), u.as_bytes().to_vec())).collect();
    assert_eq!(got, want);
}

/// Una cache borrada con manejadores abiertos guarda sus cuerpos nuevos en memoria, con tope y
/// contados en `memory()`, sin escribir en disco; se sueltan con el ultimo manejador.
#[test]
fn cuerpos_de_caches_sin_nombre_en_memoria() {
    let d = dir("sinnombre");
    let a = part("https://a.example");
    let mut t = disk(&d);
    t.e.set_ram_bodies_limit(10_000, 10_000);
    let h = t.open(cl(1), &a, "c");
    t.put(cl(1), &a, h, "https://a.example/1", b"uno");
    t.e.flush();
    assert_eq!(t.call(cl(1), &a, Call::Delete { name: name("c") }), Outcome::Bool(true));
    let before = (files(&d), t.e.memory());
    assert_eq!(t.put(cl(1), &a, h, "https://a.example/2", &[7; 6000]), Outcome::Batch(vec![true]));
    assert_eq!(files(&d), before.0, "nada nuevo en disco");
    assert!(t.e.memory() >= before.1 + 6000, "cuenta en memoria");
    let m = t.find(cl(1), &a, Target::Handle(h), Some("https://a.example/2"), Options::default(), Mode::First);
    assert_eq!(m[0].1.as_ref().unwrap().body.len(), 6000);
    // Tope de cuerpos en memoria.
    assert_eq!(t.put(cl(1), &a, h, "https://a.example/3", &[7; 6000]), Outcome::Failed(Failure::Quota));
    // Al soltar el ultimo manejador, fuera.
    t.e.handle(cl(1), &a, &Call::Release { handle: h }.encode(1)).unwrap();
    assert!(t.e.memory() < 6000, "{}", t.e.memory());
    let _ = std::fs::remove_dir_all(&d);
}

/// Lo que cuesta leer una entrada del indice es exactamente lo que dice `decode_cost`.
#[test]
fn coste_de_leer_una_entrada() {
    for (hq, hr, ul) in [(0, 0, 0), (3, 10, 2), (256, 256, 21)] {
        let mut req = rq("https://a.example/x");
        req.headers = (0..hq).map(|i| (format!("q{i}"), "v".into())).collect();
        let mut resp = rs(b"cuerpo");
        resp.headers = (0..hr).map(|i| (format!("r{i}"), "v".into())).collect();
        resp.url_list = (0..ul).map(|i| format!("https://a.example/{i}")).collect();
        let e = Entry { req, resp, padding: 0, body_id: 0, body_len: 0, vary: None };
        let it = Item::List(vec![e.req.to_item(), e.resp.to_item(), Item::Num(0.0), Item::Num(0.0), Item::Num(0.0)]);
        let bytes = it.to_bytes();
        let cost = super::engine::decode_cost(&e) as usize;
        assert!(Item::decode_with_budget(&bytes, cost).is_some());
        assert!(Item::decode_with_budget(&bytes, cost - 1).is_none());
    }
}

/// Un indice lleno hasta su tope se vuelve a leer al reiniciar.
#[test]
fn indice_lleno_se_relee() {
    let d = dir("lleno");
    let a = part("https://a.example");
    let budget = 2 << 20;
    let mut n = 0;
    {
        let mut t = disk(&d);
        t.e.set_index_budget(budget);
        let h = t.open(cl(1), &a, "c");
        loop {
            let mut req = rq(&format!("https://a.example/{n}"));
            req.headers = (0..20).map(|i| (format!("h{i}"), "v".into())).collect();
            let mut resp = rs(b"");
            resp.headers = req.headers.clone();
            match t.call(cl(1), &a, Call::Batch { handle: h, ops: vec![BatchOp::Put(req, resp)] }) {
                Outcome::Batch(_) => n += 1,
                Outcome::Failed(Failure::Quota) => break,
                o => panic!("{o:?}"),
            }
        }
        t.e.flush();
    }
    assert!(n > 100, "{n}");
    let mut t = disk(&d);
    t.e.set_index_budget(budget);
    assert_eq!(t.call(cl(2), &a, Call::Names), Outcome::Names(vec![name("c")]));
    let keys = t.find(cl(2), &a, Target::Storage { cache_name: None }, None, Options::default(), Mode::Keys);
    assert_eq!(keys.len(), n);
    let _ = std::fs::remove_dir_all(&d);
}

/// Las cuotas con disco salen de su espacio libre, con un minimo.
#[test]
fn cuota_segun_el_disco() {
    let q = quota_for_disk(100 << 30, 0);
    assert_eq!(q.total, 60 << 30);
    assert_eq!(q.per_site, 12 << 30);
    let q = quota_for_disk(10 << 20, 0);
    assert_eq!(q.total, MIN_TOTAL);
    assert_eq!(q.per_site, 512 << 20);
}

/// El desalojo empieza por la particion usada hace mas tiempo, tambien entre sesiones (sin la
/// fecha guardada, acertar seria cuestion de suerte: 1 entre 12).
#[test]
fn desalojo_por_ultimo_uso_guardado() {
    let d = dir("ultimouso");
    let parts: Vec<_> = (0..12).map(|i| part(&format!("https://s{i}.example"))).collect();
    {
        let mut t = disk(&d);
        for (i, p) in parts.iter().enumerate() {
            let h = t.open(cl(i as u64), p, "c");
            t.put(cl(i as u64), p, h, &format!("{}/x", p.1), &[1; 3000]);
            t.e.handle(cl(i as u64), p, &Call::Release { handle: h }.encode(1)).unwrap();
        }
        t.e.flush();
    }
    // Ultimo uso: s3 es la mas antigua.
    for (i, p) in parts.iter().enumerate() {
        let used = dir_of(&d, &p.1).join("uso");
        let secs = if i == 3 { 1_000_000 } else { 2_000_000 + i as u64 };
        let f = std::fs::File::options().create(true).truncate(false).write(true).open(&used).unwrap();
        f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs)).unwrap();
    }
    let mut t = disk(&d);
    // Cabe lo que hay y algo mas, pero no otra particion entera: hay que desalojar una.
    let on_disk: u64 = files(&d).iter().map(|f| std::fs::metadata(f).unwrap().len()).sum();
    t.e.set_quota(Quota { per_site: 1 << 30, total: on_disk + 1500 });
    let c = part("https://nuevo.example");
    let h = t.open(cl(9), &c, "c");
    assert_eq!(t.put(cl(9), &c, h, "https://nuevo.example/x", &[1; 3000]), Outcome::Batch(vec![true]));
    let mut t2 = disk(&d);
    for (i, p) in parts.iter().enumerate() {
        let names = t2.call(cl(1), p, Call::Names);
        assert_eq!(names == Outcome::Names(vec![]), i == 3, "s{i}: {names:?}");
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// Un mismo sitio no puede desalojar a los demas sin limite: como mucho la mitad del total por
/// hora.
#[test]
fn desalojo_limitado_por_sitio() {
    let mut t = t();
    t.e.set_quota(Quota { per_site: 1 << 30, total: 15_000 });
    for (i, o) in ["https://a.example", "https://b.example", "https://c.example"].iter().enumerate() {
        let p = part(o);
        let h = t.open(cl(i as u64), &p, "c");
        assert_eq!(t.put(cl(i as u64), &p, h, &format!("{o}/1"), &[0; 4000]), Outcome::Batch(vec![true]));
        t.e.handle(cl(i as u64), &p, &Call::Release { handle: h }.encode(1)).unwrap();
    }
    let x = part("https://x.example");
    let hx = t.open(cl(9), &x, "c");
    // La primera vez desaloja una particion (unos 4 KB).
    assert_eq!(t.put(cl(9), &x, hx, "https://x.example/1", &[0; 5000]), Outcome::Batch(vec![true]));
    // La segunda pasaria de la mitad del total: falla en vez de seguir desalojando.
    assert_eq!(t.put(cl(9), &x, hx, "https://x.example/2", &[0; 6000]), Outcome::Failed(Failure::Quota));
    // Lo que se le niega no destruye nada.
    for o in ["https://b.example", "https://c.example"] {
        assert_eq!(t.call(cl(1), &part(o), Call::Names), Outcome::Names(vec![name("c")]), "{o}");
    }
}

/// El tope de desalojo no dice cuanto ocupa la victima: con el mismo uso total, el resultado de
/// un `put` que necesita desalojar es el mismo sea la victima grande o pequena.
#[test]
fn el_tope_de_desalojo_no_es_un_oraculo() {
    let probe = |v: usize| {
        let mut t = t();
        t.e.set_quota(Quota { per_site: 1 << 30, total: 100_000 });
        let fill = |t: &mut T, c: u64, o: &str, n: usize, release: bool| {
            let p = part(o);
            let h = t.open(cl(c), &p, "c");
            let r = t.put(cl(c), &p, h, &format!("{o}/x"), &vec![0; n]);
            if release {
                t.e.handle(cl(c), &p, &Call::Release { handle: h }.encode(1)).unwrap();
            }
            r
        };
        fill(&mut t, 1, "https://x.atacante.example", 30_000, true);
        fill(&mut t, 2, "https://victima.example", v, true);
        fill(&mut t, 3, "https://f.relleno.example", 100_000 - (30_000 + v + 200) - 1_000, false);
        fill(&mut t, 4, "https://sonda.example", 40_000, false)
    };
    assert_eq!(probe(15_000), probe(25_000));
}

/// Al cargar una particion se apunta su ultimo uso en disco.
#[test]
fn cargar_apunta_el_ultimo_uso() {
    let d = dir("touch");
    let a = part("https://a.example");
    {
        let mut t = disk(&d);
        let h = t.open(cl(1), &a, "c");
        t.put(cl(1), &a, h, "https://a.example/1", b"uno");
        t.e.flush();
    }
    let used = dir_of(&d, "https://a.example").join("uso");
    assert!(!used.exists());
    let mut t = disk(&d);
    t.e.usage(&a);
    let m = std::fs::metadata(&used).unwrap().modified().unwrap();
    assert!(m.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64 >= super::engine::now() - 60);
    let _ = std::fs::remove_dir_all(&d);
}

/// El tope de cuerpos en memoria de caches sin nombre tambien es por sitio.
#[test]
fn cuerpos_en_memoria_con_tope_por_sitio() {
    let d = dir("ramsitio");
    let mut t = disk(&d);
    t.e.set_ram_bodies_limit(100_000, 10_000);
    let mut hs = Vec::new();
    for (i, o) in ["https://a.example", "https://sub.a.example", "https://b.example"].iter().enumerate() {
        let p = part(o);
        let h = t.open(cl(i as u64), &p, "c");
        assert_eq!(t.call(cl(i as u64), &p, Call::Delete { name: name("c") }), Outcome::Bool(true));
        hs.push((p, h));
    }
    let (pa, ha) = hs[0].clone();
    let (ps, hsub) = hs[1].clone();
    let (pb, hb) = hs[2].clone();
    assert_eq!(t.put(cl(0), &pa, ha, "https://a.example/1", &[1; 6000]), Outcome::Batch(vec![true]));
    // El mismo sitio (otro subdominio) ya no cabe; otro sitio si.
    assert_eq!(t.put(cl(1), &ps, hsub, "https://sub.a.example/1", &[1; 6000]), Outcome::Failed(Failure::Quota));
    assert_eq!(t.put(cl(2), &pb, hb, "https://b.example/1", &[1; 6000]), Outcome::Batch(vec![true]));
    let _ = std::fs::remove_dir_all(&d);
}

/// Borrar todo llega tambien a las particiones con el indice ilegible; un borrado de un sitio, no.
#[test]
fn borrar_todo_quita_las_ilegibles() {
    let d = dir("ilegibles");
    let a = part("https://a.example");
    {
        let mut t = disk(&d);
        let h = t.open(cl(1), &a, "c");
        t.put(cl(1), &a, h, "https://a.example/1", b"uno");
        t.e.flush();
    }
    let da = dir_of(&d, "https://a.example");
    let mut raw = std::fs::read(da.join("index")).unwrap();
    raw[0] ^= 0xFF;
    std::fs::write(da.join("index"), &raw).unwrap();
    let mut t = disk(&d);
    t.e.usage(&a);
    t.e.clear(|_, o, _| o == "https://a.example");
    assert!(da.exists(), "un borrado por sitio no sabe de quien es");
    t.e.clear(|_, _, _| true);
    assert!(!da.exists());
    // Y la particion vuelve a poder usarse.
    assert!(matches!(t.call(cl(2), &a, Call::Open { name: name("c") }), Outcome::Handle(_)));
    let _ = std::fs::remove_dir_all(&d);
}

/// `estimate` da el uso de la particion que pregunta (Cache Storage, con el relleno de las
/// opacas, e IndexedDB de la suya), nunca el de otras.
#[test]
fn estimacion_de_la_propia_particion() {
    let mut t = t();
    t.e.set_idb_usage(Box::new(|p: &OriginKey| if p.1 == "https://a.example" { 1000 } else { 7 }));
    let (c, a, b) = (cl(1), part("https://a.example"), part("https://b.example"));
    let h = t.open(c, &a, "c");
    t.put(c, &a, h, "https://a.example/x", &[1; 300]);
    let Outcome::Usage { idb, cache } = t.call(c, &a, Call::Estimate) else { panic!() };
    assert_eq!((idb, cache), (1000, t.e.usage(&a)));
    assert!(cache >= 300);
    assert_eq!(t.call(c, &b, Call::Estimate), Outcome::Usage { idb: 7, cache: 0 });
}

/// `Gone` suelta los manejadores del cliente (un worker que termino) y no tiene respuesta.
#[test]
fn gone_suelta_los_manejadores() {
    let mut t = t();
    let (w, p) = (Client { host: 1, page: 1, doc: 1, ctx: 3 }, part("https://a.example"));
    let h = t.open(w, &p, "c");
    assert_eq!(t.e.handle(w, &p, &Call::Gone.encode(0)).expect("valida"), None);
    // El manejador ya no es suyo: usarlo es una violacion.
    assert!(t.e.handle(w, &p, &Call::Release { handle: h }.encode(0)).is_err());
}

/// Empieza una llamada y cuenta los turnos hasta su respuesta.
fn turns(t: &mut T, c: Client, p: &OriginKey, call: Call) -> (usize, Outcome) {
    let mut progress = t.e.start(c, p, &call.encode(5)).expect("violacion");
    let mut n = 1;
    loop {
        match progress {
            Progress::Done(r) => return (n, Reply::decode(&r.expect("sin respuesta")).expect("respuesta ilegible").outcome),
            Progress::More => {
                assert!(t.e.busy(p));
                n += 1;
                progress = t.e.resume(p);
            }
        }
    }
}

fn puts(h: u32, urls: impl Iterator<Item = String>) -> Call {
    Call::Batch { handle: h, ops: urls.map(|u| BatchOp::Put(rq(&u), rs(b"x"))).collect() }
}

fn count(t: &mut T, c: Client, p: &OriginKey, h: u32) -> usize {
    t.find(c, p, Target::Handle(h), None, Options::default(), Mode::Keys).len()
}

/// Por turnos, un lote y una consulta dan lo mismo que de una vez; la particion queda ocupada.
#[test]
fn por_turnos_da_lo_mismo() {
    let mut t = t();
    let (c, p) = (cl(1), part("https://a.example"));
    let h = t.open(c, &p, "c");
    t.e.set_turn_steps(1);
    let urls = || (0..5).map(|i| format!("https://a.example/{i}"));
    let (n, r) = turns(&mut t, c, &p, puts(h, urls()));
    assert_eq!((n, r), (5, Outcome::Batch(vec![true; 5])));
    let all = Call::Match { target: Target::Handle(h), query: None, options: Options::default(), mode: Mode::All, skip: 1 };
    let (n, r) = turns(&mut t, c, &p, all.clone());
    assert!(n > 4, "{n}");
    t.e.set_turn_steps(TURN_STEPS);
    assert_eq!(turns(&mut t, c, &p, all), (1, r));
    // Con la particion ocupada no se admite otra llamada de ella (el que la atiende espera).
    t.e.set_turn_steps(1);
    assert!(matches!(t.e.start(c, &p, &puts(h, urls()).encode(1)), Ok(Progress::More)));
    assert!(t.e.busy(&p) && t.e.start(cl(2), &p, &Call::Names.encode(2)).is_err());
    assert!(!t.e.busy(&part("https://b.example")));
}

/// Abandonar un lote a medias deja la cache como estaba.
#[test]
fn abandonar_un_lote_a_medias() {
    let mut t = t();
    let (c, p) = (cl(1), part("https://a.example"));
    let h = t.open(c, &p, "c");
    t.put(c, &p, h, "https://a.example/0", b"antes");
    let usage = t.e.usage(&p);
    t.e.set_turn_steps(1);
    // Reemplaza la que habia y anade otra: se abandona con las dos hechas.
    let call = puts(h, (0..3).map(|i| format!("https://a.example/{i}")));
    assert!(matches!(t.e.start(c, &p, &call.encode(1)), Ok(Progress::More)));
    assert!(matches!(t.e.resume(&p), Progress::More));
    t.e.abort_pending();
    assert!(!t.e.busy(&p));
    assert_eq!(t.e.usage(&p), usage);
    t.e.set_turn_steps(TURN_STEPS);
    let m = t.find(c, &p, Target::Handle(h), None, Options::default(), Mode::All);
    assert_eq!(m.len(), 1);
    assert_eq!(m[0].1.as_ref().unwrap().body, b"antes");
}

/// Si quien pidio un lote se va a medias, el lote termina y lo que solo el tenia abierto se suelta.
#[test]
fn irse_con_un_lote_a_medias() {
    let mut t = t();
    let (c, p) = (cl(1), part("https://a.example"));
    let h = t.open(c, &p, "c");
    t.call(c, &p, Call::Delete { name: name("c") });
    t.e.set_turn_steps(1);
    assert!(matches!(t.e.start(c, &p, &puts(h, (0..3).map(|i| format!("https://a.example/{i}"))).encode(1)), Ok(Progress::More)));
    t.e.clients_gone(|_| true);
    let reply = loop {
        if let Progress::Done(r) = t.e.resume(&p) {
            break Reply::decode(&r.expect("sin respuesta")).expect("respuesta ilegible").outcome;
        }
    };
    assert_eq!(reply, Outcome::Batch(vec![true; 3]));
    assert_eq!((t.e.usage(&p), t.e.memory()), (0, 0));
}

/// Una particion con un lote a medias no se descarga de memoria, aunque sobre.
#[test]
fn con_un_lote_a_medias_no_se_descarga() {
    let d = dir("medias");
    let mut t = disk(&d);
    let (c, p) = (cl(1), part("https://a.example"));
    let h = t.open(c, &p, "c");
    t.put(c, &p, h, "https://a.example/antes", b"x");
    t.e.set_memory_budget(1);
    t.e.set_turn_steps(1);
    assert!(matches!(t.e.start(c, &p, &puts(h, (0..3).map(|i| format!("https://a.example/{i}"))).encode(1)), Ok(Progress::More)));
    // Otra particion entra y se guarda todo: se descargaria la menos usada.
    let other = part("https://b.example");
    t.e.set_turn_steps(TURN_STEPS);
    t.open(cl(2), &other, "c");
    t.e.flush();
    while let Progress::More = t.e.resume(&p) {}
    assert_eq!(count(&mut t, c, &p, h), 4);
    let _ = std::fs::remove_dir_all(&d);
}

/// Buscar y sustituir no recorre las entradas que solo comparten la ruta: un lote grande sobre
/// miles de ellas cabe en un turno.
#[test]
fn un_lote_no_recorre_las_entradas_de_la_misma_ruta() {
    let mut t = t();
    let (c, p) = (cl(1), part("https://a.example"));
    let h = t.open(c, &p, "c");
    for k in 0..4 {
        let (n, r) = turns(&mut t, c, &p, puts(h, (0..1000).map(|i| format!("https://a.example/v?{k}-{i}"))));
        assert_eq!(r, Outcome::Batch(vec![true; 1000]));
        assert!(n <= 2, "lote {k}: {n} turnos");
    }
}

/// Un `Vary` enorme se guarda leido y sin repetidos; con demasiados nombres distintos no se guarda.
#[test]
fn vary_enorme() {
    let mut t = t();
    let (c, p) = (cl(1), part("https://a.example"));
    let h = t.open(c, &p, "c");
    let with = |vary: String| {
        let mut r = rs(b"x");
        r.headers.push(("vary".into(), vary));
        r
    };
    let put = |t: &mut T, vary: String| t.call(c, &p, Call::Batch { handle: h, ops: vec![BatchOp::Put(rq("https://a.example/v"), with(vary))] });
    assert_eq!(put(&mut t, "a,".repeat(30_000)), Outcome::Batch(vec![true]));
    let kept: Vec<_> = t.e.parts[&p].caches.values().flat_map(|c| c.entries.values()).map(|e| e.vary.clone()).collect();
    assert_eq!(kept, [Some("a".into())]);
    let many = |n: usize| (0..n).map(|i| format!("x{i}")).collect::<Vec<_>>().join(",");
    assert_eq!(put(&mut t, many(crate::MAX_VARY)), Outcome::Batch(vec![true]));
    assert_eq!(put(&mut t, many(crate::MAX_VARY + 1)), Outcome::Failed(Failure::Type));
}

/// Borrar la cache por nombre y guardar no pierde lo que un manejador abierto sigue usando; al
/// soltarlo, no queda nada en disco.
#[test]
fn guardar_no_borra_lo_que_un_manejador_usa() {
    let d = dir("usada");
    let mut t = disk(&d);
    let (c, p) = (cl(1), part("https://a.example"));
    let h = t.open(c, &p, "c");
    t.put(c, &p, h, "https://a.example/1", b"uno");
    assert_eq!(t.call(c, &p, Call::Delete { name: name("c") }), Outcome::Bool(true));
    t.e.flush();
    let m = t.find(c, &p, Target::Handle(h), Some("https://a.example/1"), Options::default(), Mode::First);
    assert_eq!(m.first().and_then(|m| m.1.as_ref()).map(|r| r.body.clone()), Some(b"uno".to_vec()));
    assert!(t.e.handle(c, &p, &Call::Release { handle: h }.encode(1)).unwrap().is_none());
    t.e.flush();
    assert!(std::fs::read_dir(&d).unwrap().next().is_none(), "{:?}", files(&d));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn tope_de_manejadores_por_cliente() {
    let mut t = t();
    let (c, p) = (cl(1), part("https://a.example"));
    let first = t.open(c, &p, "c");
    for _ in 1..MAX_HANDLES {
        t.open(c, &p, "c");
    }
    let open = Call::Open { name: name("c") }.encode(1);
    assert!(t.e.handle(c, &p, &open).is_err());
    // Otro cliente no se ve afectado, y soltar uno deja sitio.
    t.open(cl(2), &p, "c");
    assert!(t.e.handle(c, &p, &Call::Release { handle: first }.encode(1)).unwrap().is_none());
    t.open(c, &p, "c");
    assert!(t.e.handle(c, &p, &open).is_err());
}

#[test]
fn tope_de_caches_por_particion() {
    let mut t = t();
    let (c, p) = (cl(1), part("https://a.example"));
    for i in 0..MAX_CACHES {
        t.open(c, &p, &i.to_string());
    }
    assert_eq!(t.call(c, &p, Call::Open { name: name("otra") }), Outcome::Failed(Failure::Quota));
    t.open(c, &p, "0");
}

#[test]
fn cada_entrada_cuenta_su_estructura() {
    let mut t = t();
    let (c, p) = (cl(1), part("https://a.example"));
    let h = t.open(c, &p, "c");
    t.put(c, &p, h, "https://a.example/x", b"");
    let e = "https://a.example/x".len() + "GET".len() + "OK".len() + "content-type".len() + "text/plain".len();
    assert_eq!(t.e.usage(&p), e as u64 + 64);
}

#[test]
fn una_respuesta_de_consulta_se_parte_por_bytes() {
    let mut t = t();
    let (c, p) = (cl(1), part("https://a.example"));
    let h = t.open(c, &p, "c");
    let body = vec![0u8; MAX_REPLY_BYTES / 4 + 1];
    for i in 0..5 {
        t.put(c, &p, h, &format!("https://a.example/{i}"), &body);
    }
    let all = |skip| Call::Match { target: Target::Handle(h), query: None, options: Options::default(), mode: Mode::All, skip };
    let page = |o| match o {
        Outcome::Entries { entries, more } => (entries.len(), more),
        o => panic!("{o:?}"),
    };
    assert_eq!(page(t.call(c, &p, all(0))), (3, true));
    assert_eq!(page(t.call(c, &p, all(3))), (2, false));
}

#[test]
fn tope_de_entradas() {
    let mut t = t();
    let (c, p) = (cl(1), part("https://a.example"));
    let h = t.open(c, &p, "c");
    for k in 0..MAX_ENTRIES / 1000 {
        let call = puts(h, (0..1000).map(|i| format!("https://a.example/{k}-{i}")));
        assert_eq!(t.call(c, &p, call), Outcome::Batch(vec![true; 1000]), "lote {k}");
    }
    assert_eq!(t.put(c, &p, h, "https://a.example/otra", b""), Outcome::Failed(Failure::Quota));
    // Sustituir una no anade ninguna.
    assert_eq!(t.put(c, &p, h, "https://a.example/0-0", b""), Outcome::Batch(vec![true]));
}

/// Una opaca guardada por un documento sin COEP solo llega a quien su politica admita: con
/// `require-corp`, si su CORP la deja incrustar; con `credentialless`, tambien si se pidio sin
/// credenciales. Si no, la consulta entera falla (`TypeError`), salvo `keys`. Las guardadas sin
/// marcas (versiones anteriores) no llegan a ninguna de las dos.
#[test]
fn una_opaca_no_llega_a_un_documento_que_exige_coep() {
    let mut t = t();
    let (writer, p) = (cl(1), part("https://a.example"));
    let h = t.open(writer, &p, "v");
    let mark = |m: (&str, &str)| (m.0.to_string(), m.1.to_string());
    let opaque = |marks: &[(&str, &str)]| {
        let mut headers: Vec<(String, String)> = marks.iter().map(|m| mark(*m)).collect();
        headers.push(("set-cookie".into(), "x".into()));
        Response { kind: ResponseType::Opaque, status: 0, status_text: String::new(), headers, ..rs(b"") }
    };
    let cases = [("sin", vec![]), ("corp", vec![MARK_EMBEDDABLE]), ("omit", vec![MARK_NO_CREDENTIALS])];
    for (path, marks) in &cases {
        let url = format!("https://b.example/{path}");
        let op = BatchOp::Put(rq(&url), opaque(marks));
        assert_eq!(t.call(writer, &p, Call::Batch { handle: h, ops: vec![op] }), Outcome::Batch(vec![true]));
    }
    let readers = [(Embedder::UnsafeNone, [true, true, true]), (Embedder::RequireCorp, [false, true, false]), (Embedder::Credentialless, [false, true, true])];
    for (doc, (embedder, allowed)) in (2..).zip(readers) {
        let c = cl(doc);
        t.e.set_embedder(c, embedder);
        let handle = t.open(c, &p, "v");
        let mut ask = |target, url: Option<&str>, mode| t.call(c, &p, Call::Match { target, query: url.map(rq), options: Options::default(), mode, skip: 0 });
        for ((path, marks), ok) in cases.iter().zip(allowed) {
            let url = format!("https://b.example/{path}");
            for target in [Target::Handle(handle), Target::Storage { cache_name: None }] {
                match ask(target, Some(&url), Mode::First) {
                    Outcome::Entries { entries, .. } if ok => {
                        // Solo las marcas: nada mas de lo que mando quien la guardo.
                        let resp = entries[0].1.as_ref().expect("respuesta");
                        assert_eq!(resp.headers, marks.iter().map(|m| mark(*m)).collect::<Vec<_>>(), "{embedder:?} {path}");
                    }
                    o => assert_eq!((ok, o), (false, Outcome::Failed(Failure::Type)), "{embedder:?} {path}"),
                }
            }
        }
        let all = ask(Target::Handle(handle), None, Mode::All);
        assert_eq!(matches!(all, Outcome::Failed(Failure::Type)), allowed.contains(&false), "{embedder:?} {all:?}");
        let keys = ask(Target::Handle(handle), None, Mode::Keys);
        assert!(matches!(&keys, Outcome::Entries { entries, .. } if entries.len() == 3), "{embedder:?} {keys:?}");
    }
    // Al irse, el cliente pierde su politica.
    t.e.clients_gone(|c| *c == cl(3));
    let found = t.find(cl(3), &p, Target::Storage { cache_name: None }, Some("https://b.example/sin"), Options::default(), Mode::First);
    assert_eq!(found.len(), 1);
}

/// Como lo tiene un programa que no deja borrarlo: se comparte leer y escribir, no borrar.
#[cfg(windows)]
fn hold(path: &std::path::Path) -> std::fs::File {
    use std::os::windows::fs::OpenOptionsExt;
    std::fs::OpenOptions::new().read(true).share_mode(1 | 2).open(path).unwrap()
}

/// Una particion guardada con una entrada, y sus dos archivos: indice y cuerpo.
#[cfg(windows)]
fn saved(tag: &str, p: &OriginKey) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
    let d = dir(tag);
    let mut t = disk(&d);
    let h = t.open(cl(1), p, "v1");
    t.put(cl(1), p, h, "https://a.example/x", b"guardado");
    t.e.flush();
    let f = files(&d);
    let index = f.iter().find(|f| f.ends_with("index")).unwrap().clone();
    let body = f.iter().find(|f| f.file_name().unwrap().to_string_lossy().starts_with('b')).unwrap().clone();
    (d, index, body)
}

/// Lo borrado no vuelve aunque el sistema no deje borrar el indice, y se quita cuando deja.
#[cfg(windows)]
#[test]
fn lo_borrado_no_vuelve_aunque_el_indice_no_se_deje_borrar() {
    let p = part("https://a.example");
    let (d, index, _) = saved("tomado", &p);
    let held = hold(&index);
    let mut t = disk(&d);
    t.e.clear(|_, _, _| true);
    assert!(index.exists(), "no se ha podido borrar");
    // Ni en la misma sesion ni al arrancar.
    assert_eq!(t.call(cl(2), &p, Call::Names), Outcome::Names(vec![]));
    drop(t);
    let mut t = disk(&d);
    assert_eq!(t.call(cl(3), &p, Call::Names), Outcome::Names(vec![]), "vuelve al arrancar");
    drop(held);
    t.e.flush();
    assert!(!index.parent().unwrap().exists(), "se reintenta y no queda la carpeta");
    assert_eq!(std::fs::read_dir(&d).unwrap().count(), 0, "queda algo en disco");
    let _ = std::fs::remove_dir_all(&d);
}

/// Con un cuerpo tomado el indice se va y el cuerpo quedaba en disco para siempre.
#[cfg(windows)]
#[test]
fn un_cuerpo_tomado_se_borra_despues() {
    let p = part("https://a.example");
    let (d, _, body) = saved("cuerpo", &p);
    let held = hold(&body);
    let mut t = disk(&d);
    t.e.clear(|_, _, _| true);
    assert!(body.exists(), "no se ha podido borrar");
    drop(t);
    drop(held);
    // El arranque lo borra sin que nadie abra la particion.
    let mut t = disk(&d);
    t.e.flush();
    assert!(!body.exists(), "el cuerpo se queda en disco");
    let _ = std::fs::remove_dir_all(&d);
}

/// «Borrar este sitio» alcanza, por el nombre, a la particion cuyo indice no se puede ni leer.
#[cfg(windows)]
#[test]
fn olvidar_la_particion_alcanza_a_lo_que_no_se_puede_leer() {
    use std::os::windows::fs::OpenOptionsExt;
    let p = part("https://a.example");
    let (d, index, body) = saved("olvidar", &p);
    let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(&index).unwrap();
    let mut t = disk(&d);
    t.e.forget(&part("https://otro.example"));
    assert!(index.exists(), "un borrado de otro sitio no la toca");
    t.e.forget(&p);
    drop(t);
    drop(held);
    let mut t = disk(&d);
    t.e.flush();
    assert!(!index.exists() && !body.exists(), "borrar el sitio");
    let _ = std::fs::remove_dir_all(&d);
}

/// Con la lista de borrados tomada no se lee nada de lo que habia, y aun asi «borrar todo» se
/// cumple.
#[cfg(windows)]
#[test]
fn borrar_todo_alcanza_a_lo_que_no_se_puede_leer() {
    let p = part("https://a.example");
    let (d, index, body) = saved("oculto", &p);
    std::fs::write(d.join("pendientes"), b"sin leer").unwrap();
    let exclusive = {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new().read(true).share_mode(0).open(d.join("pendientes")).unwrap()
    };
    let mut t = disk(&d);
    assert_eq!(t.call(cl(2), &p, Call::Names), Outcome::Failed(Failure::Unknown));
    t.e.clear(|_, origin, _| origin == "https://otro.example");
    assert!(index.exists(), "un borrado de otro sitio no lo toca");
    t.e.clear(|_, _, _| true);
    assert!(!index.exists() && !body.exists(), "borrar todo");
    drop(t);
    drop(exclusive);
    let _ = std::fs::remove_dir_all(&d);
}

/// Lo que haria el navegador: guarda opacas por pagina y numero.
#[derive(Default)]
struct Browser {
    held: std::sync::Mutex<Vec<(u32, u64, Option<Opaque>)>>,
}

impl Browser {
    fn add(&self, page: u32, o: Option<Opaque>) -> u64 {
        let mut held = self.held.lock().unwrap();
        let token = held.len() as u64 + 1;
        held.push((page, token, o));
        token
    }
    fn get(&self, token: u64) -> Opaque {
        self.held.lock().unwrap()[token as usize - 1].2.clone().expect("guardada")
    }
}

impl Bodies for Browser {
    fn held(&self, client: Client, token: u64) -> Held {
        match self.held.lock().unwrap().iter().find(|h| h.0 == client.page && h.1 == token) {
            Some((.., Some(o))) => Held::Yes(Box::new(o.clone())),
            Some(_) => Held::TooLarge { url: "https://otro.example/img".into(), identity: 9, embeddable: true, credentials: true },
            None => Held::Gone,
        }
    }
    fn hold(&self, client: Client, opaque: Opaque) -> Option<u64> {
        Some(self.add(client.page, Some(opaque)))
    }
}

fn opaque(status: u16, headers: &[(&str, &str)], body: &[u8]) -> Opaque {
    Opaque {
        status,
        status_text: "secreto".into(),
        headers: headers.iter().map(|h| (h.0.into(), h.1.into())).collect(),
        url_list: vec!["https://otro.example/img".into()],
        embeddable: false,
        credentials: true,
        identity: 1,
        body: body.to_vec(),
    }
}

/// Lo que un renderer manda para guardar una opaca: el tipo que diga y el numero.
fn sent(kind: ResponseType, token: u64) -> Response {
    let headers = vec![(format!("{MARK_PARKED}{token}"), "1".into())];
    Response { kind, status: 0, status_text: String::new(), headers, url_list: vec![], body: vec![] }
}

fn put_sent(t: &mut T, c: Client, p: &OriginKey, h: u32, path: &str, resp: Response) -> Outcome {
    t.call(c, p, Call::Batch { handle: h, ops: vec![BatchOp::Put(rq(&format!("https://otro.example/{path}")), resp)] })
}

fn one(t: &mut T, c: Client, p: &OriginKey, h: u32, path: &str) -> Response {
    let url = format!("https://otro.example/{path}");
    let m = t.find(c, p, Target::Handle(h), Some(&url), Options::default(), Mode::First);
    m[0].1.clone().expect("respuesta")
}

/// El cuerpo de una opaca lo guarda el motor con lo que tiene el navegador; al renderer solo le
/// vuelven las marcas y un numero, tambien despues de guardarla en disco.
#[test]
fn una_opaca_se_guarda_entera_y_no_vuelve_al_renderer() {
    let d = dir("opacas");
    let browser = std::sync::Arc::new(Browser::default());
    let (c, p) = (cl(1), part("https://a.example"));
    let body = vec![7u8; 100_000];
    let real = opaque(200, &[("Content-Type", "image/png"), ("Set-Cookie", "s=1"), ("rsm-no-credentials", "1")], &body);
    let used = {
        let mut t = disk(&d);
        t.e.set_bodies(browser.clone());
        let h = t.open(c, &p, "v");
        let token = browser.add(c.page, Some(real.clone()));
        assert_eq!(put_sent(&mut t, c, &p, h, "img", sent(ResponseType::Opaque, token)), Outcome::Batch(vec![true]));
        let used = t.e.usage(&p);
        t.e.flush();
        used
    };
    // Cuenta el cuerpo y, encima, su relleno.
    assert!(used > body.len() as u64 && used < body.len() as u64 + PADDING_RANGE + 1000, "{used}");
    let mut t = disk(&d);
    t.e.set_bodies(browser.clone());
    let h = t.open(c, &p, "v");
    assert_eq!(t.e.usage(&p), used);
    let got = one(&mut t, c, &p, h, "img");
    assert_eq!((got.kind, got.status, got.status_text.as_str(), got.body.len(), got.url_list.len()), (ResponseType::Opaque, 0, "", 0, 0));
    let token: u64 = got.headers[0].0.strip_prefix(MARK_PARKED).expect("numero").parse().unwrap();
    assert_eq!(got.headers.len(), 1, "{got:?}");
    // Lo que se deja al navegador: lo de la red, sin cookies ni marcas que no puso el.
    let held = browser.get(token);
    assert_eq!((held.status, held.status_text.as_str(), held.body.len()), (200, "secreto", body.len()));
    assert_eq!(held.headers, vec![("content-type".to_string(), "image/png".to_string())]);
    assert_eq!((held.embeddable, held.credentials, &held.url_list), (false, true, &real.url_list));
    let _ = std::fs::remove_dir_all(&d);
}

/// Un renderer que miente: no elige el tipo de lo guardado, no saca el cuerpo poniendo la opaca de
/// `basic`, ni usa el numero de otra pagina.
#[test]
fn un_renderer_que_miente_no_lee_una_opaca() {
    let browser = std::sync::Arc::new(Browser::default());
    let mut t = t();
    t.e.set_bodies(browser.clone());
    let (c, p) = (cl(1), part("https://a.example"));
    let h = t.open(c, &p, "v");
    let token = browser.add(c.page, Some(opaque(200, &[], b"secreto de otro origen")));
    let empty = |r: &Response| r.body.is_empty() && r.status_text.is_empty() && r.url_list.is_empty();
    // Como `basic` se guarda lo que el renderer manda (nada), no lo del navegador.
    put_sent(&mut t, c, &p, h, "basica", sent(ResponseType::Basic, token));
    assert!(empty(&one(&mut t, c, &p, h, "basica")));
    let used = t.e.usage(&p);
    // El numero de otra pagina no vale.
    let theirs = browser.add(c.page + 1, Some(opaque(200, &[], &[1; 50_000])));
    let mut lie = sent(ResponseType::Opaque, theirs);
    (lie.status, lie.body) = (200, b"inventado".to_vec());
    put_sent(&mut t, c, &p, h, "ajena", lie);
    let got = one(&mut t, c, &p, h, "ajena");
    assert!(empty(&got) && got.headers.is_empty(), "{got:?}");
    let charged = t.e.usage(&p) - used;
    assert!((MAX_OPAQUE as u64..MAX_OPAQUE as u64 + PADDING_RANGE + 1000).contains(&charged), "{charged}");
    // La suya, guardada, tampoco se lee de ninguna forma.
    put_sent(&mut t, c, &p, h, "opaca", sent(ResponseType::Opaque, token));
    for target in [Target::Handle(h), Target::Storage { cache_name: None }] {
        let all = t.find(c, &p, target, None, Options { ignore_vary: true, ..Options::default() }, Mode::All);
        assert_eq!(all.len(), 3);
        assert!(all.iter().all(|e| e.1.as_ref().is_some_and(empty)));
    }
}

/// Ni el 206 ni `Vary` de una opaca se miran (la pagina no los ve): se guarda y se encuentra
/// igual (WPT `cache-put`, "opaque-filtered HTTP 206" y "VARY:* opaque response").
#[test]
fn una_opaca_no_se_juzga_por_lo_que_la_pagina_no_ve() {
    let browser = std::sync::Arc::new(Browser::default());
    let mut t = t();
    t.e.set_bodies(browser.clone());
    let (c, p) = (cl(1), part("https://a.example"));
    let h = t.open(c, &p, "v");
    let real = [opaque(206, &[], b"x"), opaque(200, &[("vary", "*")], b"x"), opaque(200, &[("vary", "accept")], b"x")];
    for (n, o) in real.into_iter().enumerate() {
        let token = browser.add(c.page, Some(o));
        assert_eq!(put_sent(&mut t, c, &p, h, &n.to_string(), sent(ResponseType::Opaque, token)), Outcome::Batch(vec![true]), "{n}");
        let mut other = rq(&format!("https://otro.example/{n}"));
        other.headers.push(("accept".into(), "text/plain".into()));
        let call = Call::Match { target: Target::Handle(h), query: Some(other), options: Options::default(), mode: Mode::First, skip: 0 };
        let found = t.call(c, &p, call);
        assert!(matches!(&found, Outcome::Entries { entries, .. } if entries.len() == 1), "{n}: {found:?}");
    }
}

/// Lo que se guarda sin contenido (no cabe, o el navegador ya no lo tiene) se guarda igual y
/// cuenta lo maximo: el uso no dice si cabia.
#[test]
fn una_opaca_sin_contenido_cuenta_lo_maximo() {
    let browser = std::sync::Arc::new(Browser::default());
    let mut t = t();
    t.e.set_bodies(browser.clone());
    let (c, p) = (cl(1), part("https://a.example"));
    let h = t.open(c, &p, "v");
    let max = MAX_OPAQUE as u64;
    for (n, token) in [browser.add(c.page, None), 1000].into_iter().enumerate() {
        let before = t.e.usage(&p);
        assert_eq!(put_sent(&mut t, c, &p, h, &n.to_string(), sent(ResponseType::Opaque, token)), Outcome::Batch(vec![true]));
        let used = t.e.usage(&p) - before;
        assert!(used >= max && used < max + PADDING_RANGE + 1000, "{n}: {used}");
        let got = one(&mut t, c, &p, h, &n.to_string());
        assert!(got.body.is_empty() && got.url_list.is_empty() && got.headers.iter().all(|h| !h.0.starts_with(MARK_PARKED)), "{got:?}");
    }
}

/// El relleno sale de la respuesta de red (su URL y su numero), no de su contenido: el mismo
/// contenido en dos respuestas da usos distintos, y la misma respuesta el mismo uso, se guarde con
/// la URL que se guarde y tambien tras `match`.
#[test]
fn el_relleno_de_una_opaca_depende_de_su_respuesta() {
    let browser = std::sync::Arc::new(Browser::default());
    let mut t = t();
    t.e.set_bodies(browser.clone());
    let (c, p) = (cl(1), part("https://a.example"));
    let h = t.open(c, &p, "v");
    let used = |t: &mut T, path: &str, identity: u64, len: usize| {
        let token = browser.add(c.page, Some(Opaque { identity, ..opaque(200, &[], &vec![0; len]) }));
        assert_eq!(put_sent(t, c, &p, h, path, sent(ResponseType::Opaque, token)), Outcome::Batch(vec![true]));
        t.e.usage(&p)
    };
    let a = used(&mut t, "x", 1, 1000);
    assert_eq!(used(&mut t, "x", 1, 1000), a);
    assert_ne!(used(&mut t, "x", 2, 1000), a, "mismo contenido, otra respuesta");
    assert_eq!(used(&mut t, "x", 1, 1001), a + 1, "el relleno no mira el contenido");
    let both = used(&mut t, "y", 1, 1001);
    assert_eq!(both, 2 * (a + 1), "otra clave de peticion, mismo relleno");
    // Sacada con `match` y vuelta a guardar.
    let back = one(&mut t, c, &p, h, "x");
    put_sent(&mut t, c, &p, h, "x", back);
    assert_eq!(t.e.usage(&p), both);
}
