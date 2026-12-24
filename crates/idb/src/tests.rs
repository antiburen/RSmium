//! Pruebas del motor con valores de mentira: una lista `[nombre, valor, nombre, valor...]`.

use crate::disk::{Cipher, Disk};
use crate::engine::op::*;
use crate::engine::{Backend, Client, Extracted, Extractor, Quota};
use crate::key::{Key, KeyPath};
use crate::tlv::{Item, Stream};
use std::sync::Arc;

fn extractor() -> Extractor {
    Arc::new(|value: &[u8], path: &KeyPath, multi: bool| {
        let Some(Item::List(l)) = Item::decode(value) else { return Extracted::Invalid };
        let one = |name: &[u16]| -> Option<Item> { l.chunks(2).find(|c| c[0].as_str() == Some(name)).map(|c| c[1].clone()) };
        match path {
            KeyPath::String(s) => match one(s) {
                None => Extracted::None,
                Some(Item::List(items)) if multi => {
                    let mut v: Vec<Key> = items.iter().filter_map(Key::from_item).collect();
                    v.sort();
                    v.dedup();
                    Extracted::Keys(v)
                }
                Some(x) => Key::from_item(&x).map_or(Extracted::Invalid, |k| Extracted::Keys(vec![k])),
            },
            KeyPath::Array(parts) => {
                let mut v = Vec::new();
                for p in parts {
                    match one(p).as_ref().and_then(Key::from_item) {
                        Some(k) => v.push(k),
                        None => return Extracted::Invalid,
                    }
                }
                Extracted::Keys(vec![Key::Array(v)])
            }
        }
    })
}

fn val(pairs: &[(&str, Item)]) -> Item {
    let mut v = Vec::new();
    for (k, x) in pairs {
        v.push(Item::str(k));
        v.push(x.clone());
    }
    Item::Bytes(Item::List(v).to_bytes())
}

fn n(x: f64) -> Item {
    Item::Num(x)
}

const A: Client = Client { host: 1, page: 1, doc: 1, ctx: 0 };
const B: Client = Client { host: 2, page: 2, doc: 1, ctx: 0 };
/// Otra pagina en el renderer de `A`.
const A2: Client = Client { host: 1, page: 3, doc: 1, ctx: 0 };

fn origin() -> (String, String) {
    ("https://a.test".into(), "https://a.test".into())
}

struct T {
    b: Backend,
    pending: Vec<(Client, Vec<Item>)>,
}

impl T {
    fn new() -> T {
        T::with(Backend::new(extractor()))
    }
    fn with(b: Backend) -> T {
        T { b, pending: Vec::new() }
    }
    fn send(&mut self, c: Client, items: Vec<Item>) {
        self.b.handle(c, &origin(), Item::List(items)).expect("mensaje valido");
    }
    /// Lo que llego para `c`; lo de otros clientes espera su turno.
    fn recv(&mut self, c: Client) -> Vec<Vec<Item>> {
        for (cl, bytes) in self.b.take_out() {
            let mut s = Stream::default();
            for i in s.push(&bytes).unwrap() {
                self.pending.push((cl, i.into_list().unwrap()));
            }
        }
        let (mine, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.pending).into_iter().partition(|x| x.0 == c);
        self.pending = rest;
        mine.into_iter().map(|x| x.1).collect()
    }
}

fn code(m: &[Item]) -> u32 {
    m[0].u32().unwrap()
}

/// Abre `db` en version `v` con una actualizacion que crea el almacen 1 (`keyPath` `id`).
fn open_with_store(t: &mut T, c: Client, conn: u32, txn: u32) {
    open_named(t, c, "db", conn, txn);
}

fn open_named(t: &mut T, c: Client, name: &str, conn: u32, txn: u32) {
    t.send(c, vec![n(OPEN as f64), n(1.0), Item::str(name), n(1.0), n(conn as f64), n(txn as f64)]);
    let r = t.recv(c);
    assert_eq!(code(&r[0]), R_UPGRADE, "{r:?}");
    t.send(c, vec![n(CREATE_STORE as f64), n(txn as f64), n(1.0), Item::str("s"), Item::str("id"), Item::Bool(false)]);
    t.send(c, vec![n(CREATE_INDEX as f64), n(txn as f64), n(1.0), n(1.0), Item::str("by_tag"), Item::str("tag"), Item::Bool(false), Item::Bool(true)]);
    t.send(c, vec![n(CREATE_INDEX as f64), n(txn as f64), n(1.0), n(2.0), Item::str("by_mail"), Item::str("mail"), Item::Bool(true), Item::Bool(false)]);
    t.send(c, vec![n(COMMIT as f64), n(txn as f64)]);
    let r = t.recv(c);
    assert_eq!(code(&r[0]), R_COMPLETE, "{r:?}");
}

fn put(t: &mut T, c: Client, txn: u32, req: u32, v: Item) -> Vec<Item> {
    t.send(c, vec![n(PUT as f64), n(txn as f64), n(req as f64), n(1.0), Item::Null, v, Item::Bool(false)]);
    t.recv(c).remove(0)
}

#[test]
fn open_put_get_index_cursor() {
    let mut t = T::new();
    open_with_store(&mut t, A, 1, 1);
    t.send(A, vec![n(BEGIN as f64), n(1.0), n(2.0), n(1.0), Item::List(vec![n(1.0)])]);
    for i in 0..10 {
        let tags = Item::List(vec![Item::str("x"), Item::str(if i % 2 == 0 { "par" } else { "impar" }), Item::str("x")]);
        let r = put(&mut t, A, 2, 10 + i, val(&[("id", n(i as f64)), ("tag", tags), ("mail", Item::str(&format!("{i}@a")))]));
        assert_eq!(code(&r), R_OK, "{r:?}");
    }
    // Unico: otro registro con el mismo correo falla; con `add`, la misma clave tambien.
    let r = put(&mut t, A, 2, 30, val(&[("id", n(99.0)), ("mail", Item::str("3@a"))]));
    assert_eq!((code(&r), r[2].as_str().map(String::from_utf16_lossy)), (R_ERROR, Some("ConstraintError".into())));
    let r = put(&mut t, A, 2, 31, val(&[("id", n(3.0))]));
    assert_eq!(code(&r), R_ERROR);
    // Recuento por indice multiEntry: "par" 5, "x" 10.
    t.send(A, vec![n(COUNT as f64), n(2.0), n(32.0), n(1.0), n(1.0), Range::only(Key::str("par")).to_item()]);
    assert_eq!(t.recv(A)[0][2], n(5.0));
    t.send(A, vec![n(COUNT as f64), n(2.0), n(33.0), n(1.0), n(1.0), Item::Null]);
    assert_eq!(t.recv(A)[0][2], n(20.0));
    // Cursor `prevunique` del indice: "x", "par", "impar", con la clave primaria menor.
    t.send(
        A,
        vec![
            n(CURSOR as f64),
            n(2.0),
            n(34.0),
            n(1.0),
            n(1.0),
            Item::Null,
            n(3.0),
            Item::Bool(true),
            Item::Null,
            Item::Null,
            Item::Null,
            Item::Null,
            n(1.0),
            n(10.0),
        ],
    );
    let r = t.recv(A).remove(0);
    let recs: Vec<(Item, Item)> = r[2].list().unwrap().iter().map(|x| (x.list().unwrap()[0].clone(), x.list().unwrap()[1].clone())).collect();
    assert_eq!(recs, vec![(Item::str("x"), n(0.0)), (Item::str("par"), n(0.0)), (Item::str("impar"), n(1.0))]);
    // continuePrimaryKey: en "par" desde la clave primaria 5.
    t.send(
        A,
        vec![
            n(CURSOR as f64),
            n(2.0),
            n(35.0),
            n(1.0),
            n(1.0),
            Item::Null,
            n(0.0),
            Item::Bool(true),
            Item::str("impar"),
            n(9.0),
            Item::str("par"),
            n(5.0),
            n(1.0),
            n(1.0),
        ],
    );
    let r = t.recv(A).remove(0);
    assert_eq!(r[2].list().unwrap()[0].list().unwrap()[1], n(6.0));
    // getAll de claves en orden inverso, dos.
    t.send(A, vec![n(GET_ALL as f64), n(2.0), n(36.0), n(1.0), n(-1.0), Item::Null, n(2.0), n(1.0), n(2.0)]);
    assert_eq!(t.recv(A)[0][2], Item::List(vec![n(9.0), n(8.0)]));
    t.send(A, vec![n(COMMIT as f64), n(2.0)]);
    assert_eq!(code(&t.recv(A)[0]), R_COMPLETE);
}

use crate::key::Range;

#[test]
fn abort_rolls_back_and_versionchange_blocks() {
    let mut t = T::new();
    open_with_store(&mut t, A, 1, 1);
    t.send(A, vec![n(BEGIN as f64), n(1.0), n(2.0), n(1.0), Item::List(vec![n(1.0)])]);
    put(&mut t, A, 2, 1, val(&[("id", n(1.0))]));
    t.send(A, vec![n(ABORT as f64), n(2.0)]);
    t.send(A, vec![n(BEGIN as f64), n(1.0), n(3.0), n(0.0), Item::List(vec![n(1.0)])]);
    t.send(A, vec![n(COUNT as f64), n(3.0), n(2.0), n(1.0), n(-1.0), Item::Null]);
    assert_eq!(t.recv(A)[0][2], n(0.0), "la escritura abortada no queda");
    t.send(A, vec![n(COMMIT as f64), n(3.0)]);
    t.recv(A);
    // B pide la version 2: A recibe versionchange; tras su acuse sin cerrar, B queda bloqueado.
    t.send(B, vec![n(OPEN as f64), n(1.0), Item::str("db"), n(2.0), n(1.0), n(1.0)]);
    let a = t.recv(A);
    assert_eq!(code(&a[0]), R_VERSIONCHANGE);
    t.send(A, vec![n(VC_ACK as f64), n(1.0)]);
    let b = t.recv(B);
    assert_eq!(code(&b[0]), R_BLOCKED);
    t.send(A, vec![n(CLOSE as f64), n(1.0)]);
    let b = t.recv(B);
    assert_eq!(code(&b[0]), R_UPGRADE);
    // Abortar la actualizacion deja la version 1.
    t.send(B, vec![n(DELETE_STORE as f64), n(1.0), n(1.0)]);
    t.send(B, vec![n(ABORT as f64), n(1.0)]);
    t.send(B, vec![n(DATABASES as f64), n(2.0)]);
    let b = t.recv(B);
    assert_eq!(b[0][2], Item::List(vec![Item::List(vec![Item::str("db"), n(1.0)])]));
    // Version menor: VersionError.
    t.send(B, vec![n(OPEN as f64), n(3.0), Item::str("db"), n(1.0), n(2.0), n(2.0)]);
    assert_eq!(code(&t.recv(B)[0]), R_OPENED);
}

#[test]
fn hostile_messages_are_violations() {
    let mut t = T::new();
    let o = origin();
    assert!(t.b.handle(A, &o, Item::Num(1.0)).is_err());
    assert!(t.b.handle(A, &o, Item::List(vec![n(999.0)])).is_err());
    // Transaccion que nunca existio.
    assert!(t.b.handle(A, &o, Item::List(vec![n(PUT as f64), n(7.0), n(1.0), n(1.0), Item::Null, Item::Bytes(vec![]), Item::Bool(true)])).is_err());
    // El mismo cliente no puede cambiar de origen.
    assert!(t.b.handle(A, &("x".into(), "y".into()), Item::List(vec![n(DATABASES as f64), n(1.0)])).is_err());
    // Identificadores repetidos.
    open_with_store(&mut t, B, 1, 1);
    assert!(t.b.handle(B, &o, Item::List(vec![n(OPEN as f64), n(2.0), Item::str("db"), Item::Null, n(1.0), n(5.0)])).is_err());
    // Escritura en solo lectura.
    t.send(B, vec![n(BEGIN as f64), n(1.0), n(2.0), n(0.0), Item::List(vec![n(1.0)])]);
    assert!(t.b.handle(B, &o, Item::List(vec![n(CLEAR as f64), n(2.0), n(1.0), n(1.0)])).is_err());
}

struct Xor;
impl Cipher for Xor {
    fn seal(&self, p: &[u8]) -> Option<Vec<u8>> {
        Some(p.iter().map(|b| b ^ 0x5a).collect())
    }
    fn open(&self, s: &[u8]) -> Option<Vec<u8>> {
        self.seal(s)
    }
}

#[test]
fn persists_across_restart_and_compacts() {
    let dir = std::env::temp_dir().join(format!("rsm-idb-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    {
        let mut t = T::with(Backend::with_disk(extractor(), Disk::open(&dir, Some(Arc::new(Xor)))));
        open_with_store(&mut t, A, 1, 1);
        for round in 0..3u32 {
            t.send(A, vec![n(BEGIN as f64), n(1.0), n(2.0 + round as f64), n(1.0), Item::List(vec![n(1.0)])]);
            for i in 0..200u32 {
                let v = val(&[("id", n(i as f64)), ("mail", Item::str(&format!("{i}-{round}")))]);
                t.send(A, vec![n(PUT as f64), n(2.0 + round as f64), n(1.0 + i as f64), n(1.0), Item::Null, v, Item::Bool(true)]);
            }
            t.send(A, vec![n(COMMIT as f64), n(2.0 + round as f64)]);
            t.recv(A);
            t.b.flush();
        }
        // Que el archivo no este en claro.
        let f = std::fs::read_dir(&dir).unwrap().next().unwrap().unwrap().path();
        let raw = std::fs::read(f).unwrap();
        assert!(!raw.windows(5).any(|w| w == b"199-2"));
    }
    let mut t = T::with(Backend::with_disk(extractor(), Disk::open(&dir, Some(Arc::new(Xor)))));
    t.send(A, vec![n(OPEN as f64), n(1.0), Item::str("db"), Item::Null, n(1.0), n(1.0)]);
    assert_eq!(code(&t.recv(A)[0]), R_OPENED);
    t.send(A, vec![n(BEGIN as f64), n(1.0), n(2.0), n(0.0), Item::List(vec![n(1.0)])]);
    t.send(A, vec![n(COUNT as f64), n(2.0), n(9.0), n(1.0), n(-1.0), Item::Null]);
    assert_eq!(t.recv(A)[0][2], n(200.0), "registros");
    t.send(A, vec![n(COUNT as f64), n(2.0), n(1.0), n(1.0), n(2.0), Range::only(Key::str("150-2")).to_item()]);
    let r = t.recv(A);
    assert_eq!(r[0][2], n(1.0), "el indice se rehace al cargar: {r:?}");
    // Otro cifrado no lee nada.
    drop(t);
    let mut t = T::with(Backend::with_disk(extractor(), Disk::open(&dir, None)));
    t.send(A, vec![n(DATABASES as f64), n(1.0)]);
    assert_eq!(t.recv(A)[0][2], Item::List(vec![]));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn quota_and_clear() {
    let mut t = T::new();
    t.b.set_quota(Quota { per_origin: 2000, total: 1 << 30 });
    open_with_store(&mut t, A, 1, 1);
    t.send(A, vec![n(BEGIN as f64), n(1.0), n(2.0), n(1.0), Item::List(vec![n(1.0)])]);
    let big = Item::str(&"x".repeat(3000));
    let r = put(&mut t, A, 2, 1, val(&[("id", n(1.0)), ("v", big)]));
    assert_eq!(r[2].as_str().map(String::from_utf16_lossy), Some("QuotaExceededError".into()));
    t.b.clear(|_, o, _| o == "https://a.test");
    let r = t.recv(A);
    assert!(r.iter().any(|m| code(m) == R_ABORTED) && r.iter().any(|m| code(m) == R_FORCE_CLOSE), "{r:?}");
    assert_eq!(t.b.live(), (0, 0));
}

/// Lo que otras APIs (Cache Storage) usan del sitio cuenta en la cuota de IndexedDB.
#[test]
fn la_cuota_se_comparte_con_otras_apis() {
    let mut t = T::new();
    t.b.set_quota(Quota { per_origin: 10_000, total: 1 << 30 });
    t.b.set_other_usage(Box::new(|o| if o.1 == "https://a.test" { 9_000 } else { 0 }));
    open_with_store(&mut t, A, 1, 1);
    t.send(A, vec![n(BEGIN as f64), n(1.0), n(2.0), n(1.0), Item::List(vec![n(1.0)])]);
    let r = put(&mut t, A, 2, 1, val(&[("id", n(1.0)), ("v", Item::str(&"x".repeat(2000)))]));
    assert_eq!(r[2].as_str().map(String::from_utf16_lossy), Some("QuotaExceededError".into()));
    let r = put(&mut t, A, 2, 2, val(&[("id", n(2.0)), ("v", Item::str("poco"))]));
    assert_eq!(code(&r), R_OK, "{r:?}");
}

/// Con demasiada salida sin entregar, las lecturas de un renderer esperan en la cola de su
/// transaccion (y lo que va detras de ellas, en orden); otro renderer no se entera. Al bajar lo
/// pendiente, `resume` sigue y la confirmacion llega al final.
#[test]
fn las_lecturas_esperan_a_que_se_recoja_la_salida() {
    let mut t = T::new();
    open_with_store(&mut t, A, 1, 1);
    t.send(A, vec![n(BEGIN as f64), n(1.0), n(2.0), n(1.0), Item::List(vec![n(1.0)])]);
    put(&mut t, A, 2, 3, val(&[("id", n(1.0)), ("pad", Item::Bytes(vec![7; 1000]))]));
    t.send(A, vec![n(COMMIT as f64), n(2.0)]);
    t.recv(A);
    t.b.set_output_limit(2500);
    let get = |t: &mut T, txn: u32, req: u32| {
        t.send(A, vec![n(GET as f64), n(txn as f64), n(req as f64), n(1.0), n(-1.0), Range::only(Key::Number(1.0)).to_item(), n(0.0)]);
    };
    // Una transaccion bloqueada por otra: al arrancar no vuelca todo de golpe.
    t.send(A, vec![n(BEGIN as f64), n(1.0), n(3.0), n(1.0), Item::List(vec![n(1.0)])]);
    t.send(A, vec![n(BEGIN as f64), n(1.0), n(4.0), n(1.0), Item::List(vec![n(1.0)])]);
    for req in 10..20 {
        get(&mut t, 4, req);
    }
    // Una escritura detras de las lecturas y la confirmacion, ya pedida.
    t.send(A, vec![n(PUT as f64), n(4.0), n(20.0), n(1.0), Item::Null, val(&[("id", n(1.0))]), Item::Bool(true)]);
    get(&mut t, 4, 21);
    t.send(A, vec![n(COMMIT as f64), n(4.0)]);
    assert!(!t.b.has_out(), "la transaccion 4 espera a la 3");
    t.send(A, vec![n(COMMIT as f64), n(3.0)]);
    let out = t.b.take_out();
    let bytes: usize = out.iter().map(|x| x.1.len()).sum();
    assert!(bytes > 2000 && bytes < 2500 + 1200, "una sola transaccion volco {bytes} bytes");
    // El navegador aun no lo ha entregado: nada sigue.
    t.b.set_backlog(A.host, bytes);
    assert!(!t.b.resumable());
    assert!(t.b.resume().is_empty() && !t.b.has_out());
    // Otro renderer lee mientras tanto.
    open_and_read_other(&mut t);
    let mut got: Vec<Vec<Item>> = Vec::new();
    let mut s = Stream::default();
    for (_, b) in out {
        got.extend(s.push(&b).unwrap().into_iter().map(|i| i.into_list().unwrap()));
    }
    let mut rounds = 0;
    while !got.iter().any(|m| code(m) == R_COMPLETE && m[1] == n(4.0)) {
        t.b.set_backlog(A.host, 0);
        assert!(t.b.resumable(), "quedan lecturas y hay margen: {got:?}");
        assert!(t.b.resume().is_empty());
        got.extend(t.recv(A));
        rounds += 1;
        assert!(rounds < 20);
    }
    assert!(rounds >= 3, "once lecturas de 1 KB con 2500 bytes de margen en {rounds} vueltas");
    let results: Vec<&Vec<Item>> = got.iter().filter(|m| code(m) == R_OK).collect();
    let order: Vec<u32> = results.iter().map(|m| m[1].u32().unwrap()).collect();
    assert_eq!(order, (10..=21).collect::<Vec<_>>());
    let size = |i: usize| results[i][2].size();
    assert!(size(9) > 1000 && size(11) < 200, "las lecturas de antes ven lo de antes y la de despues lo nuevo");
    assert!(!t.b.resumable());
}

/// B, otro renderer del mismo origen, lee una base suya sin esperar a A.
fn open_and_read_other(t: &mut T) {
    t.send(B, vec![n(DATABASES as f64), n(1.0)]);
    assert_eq!(code(&t.recv(B)[0]), R_OK);
}

/// Una lectura retenida no hace que se acumule sin limite lo que va detras: pasado el margen se
/// ejecuta, y con ella lo demas, en orden.
#[test]
fn una_lectura_no_retiene_demasiado_detras() {
    let mut t = T::new();
    open_with_store(&mut t, A, 1, 1);
    t.send(A, vec![n(BEGIN as f64), n(1.0), n(2.0), n(1.0), Item::List(vec![n(1.0)])]);
    put(&mut t, A, 2, 3, val(&[("id", n(1.0))]));
    t.send(A, vec![n(COMMIT as f64), n(2.0)]);
    t.recv(A);
    t.b.set_output_limit(2500);
    // El navegador aun no ha entregado lo anterior.
    t.b.set_backlog(A.host, 4000);
    t.send(A, vec![n(BEGIN as f64), n(1.0), n(3.0), n(1.0), Item::List(vec![n(1.0)])]);
    t.send(A, vec![n(GET as f64), n(3.0), n(10.0), n(1.0), n(-1.0), Range::only(Key::Number(1.0)).to_item(), n(0.0)]);
    let big = |t: &mut T, req: u32| {
        let v = val(&[("id", n(f64::from(req))), ("pad", Item::Bytes(vec![7; 8 << 20]))]);
        t.send(A, vec![n(PUT as f64), n(3.0), n(f64::from(req)), n(1.0), Item::Null, v, Item::Bool(false)]);
    };
    for req in 11..18 {
        big(&mut t, req);
    }
    assert!(!t.b.has_out(), "56 MiB detras: la lectura aun espera");
    big(&mut t, 18);
    let got = t.recv(A);
    assert_eq!(got.iter().map(|m| m[1].u32().unwrap()).collect::<Vec<_>>(), (10..=18).collect::<Vec<_>>());
    assert!(!t.b.resumable());
}

/// El tope de lo retenido es del renderer, no de cada transaccion: varias a la vez no lo multiplican.
#[test]
fn lo_retenido_tiene_un_tope_por_renderer() {
    let mut t = T::new();
    for (c, name) in [(A, "db"), (A2, "otra")] {
        open_named(&mut t, c, name, 1, 1);
        t.send(c, vec![n(BEGIN as f64), n(1.0), n(2.0), n(1.0), Item::List(vec![n(1.0)])]);
        put(&mut t, c, 2, 3, val(&[("id", n(1.0))]));
        t.send(c, vec![n(COMMIT as f64), n(2.0)]);
        t.recv(c);
    }
    t.b.set_output_limit(2500);
    t.b.set_backlog(A.host, 4000);
    for c in [A, A2] {
        t.send(c, vec![n(BEGIN as f64), n(1.0), n(3.0), n(1.0), Item::List(vec![n(1.0)])]);
        t.send(c, vec![n(GET as f64), n(3.0), n(10.0), n(1.0), n(-1.0), Range::only(Key::Number(1.0)).to_item(), n(0.0)]);
    }
    let big = |t: &mut T, c: Client, req: u32| {
        let v = val(&[("id", n(f64::from(req))), ("pad", Item::Bytes(vec![7; 8 << 20]))]);
        t.send(c, vec![n(PUT as f64), n(3.0), n(f64::from(req)), n(1.0), Item::Null, v, Item::Bool(false)]);
    };
    for req in 11..15 {
        big(&mut t, A, req);
    }
    for req in 11..14 {
        big(&mut t, A2, req);
    }
    assert!(!t.b.has_out(), "56 MiB detras entre las dos: las lecturas aun esperan");
    big(&mut t, A2, 14);
    // La que recibe el ultimo trozo sigue (su lectura, y con ella lo que esperaba detras); la
    // otra, con el renderer ya por debajo del tope, no.
    assert_eq!(t.recv(A2).iter().map(|m| m[1].u32().unwrap()).collect::<Vec<_>>(), [10, 11, 12, 13, 14]);
    assert!(t.recv(A).is_empty());
    assert!(!t.b.resumable());
}

/// Como lo tiene un programa que no deja borrarlo: se comparte leer y escribir, no borrar.
#[cfg(windows)]
fn hold(path: &std::path::Path) -> std::fs::File {
    use std::os::windows::fs::OpenOptionsExt;
    std::fs::OpenOptions::new().read(true).share_mode(1 | 2).open(path).unwrap()
}

#[cfg(windows)]
fn saved_dir(name: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("rsm-idb-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut t = T::with(Backend::with_disk(extractor(), Disk::open(&dir, Some(Arc::new(Xor)))));
    open_with_store(&mut t, A, 1, 1);
    t.b.flush();
    let file = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|x| x == "idb")).unwrap();
    (dir, file)
}

/// Un borrado que el sistema no deja hacer no vuelve al arrancar, siga o no tomado el archivo.
#[cfg(windows)]
#[test]
fn lo_borrado_no_vuelve_aunque_no_se_deje_borrar() {
    let (dir, file) = saved_dir("tomado");
    let held = hold(&file);
    let mut t = T::with(Backend::with_disk(extractor(), Disk::open(&dir, Some(Arc::new(Xor)))));
    t.b.clear(|_, _, _| true);
    assert!(file.exists(), "no se ha podido borrar");
    drop(t);
    let disk = Disk::open(&dir, Some(Arc::new(Xor)));
    assert!(disk.listing().is_empty(), "vuelve al arrancar: {:?}", disk.listing());
    drop(disk);
    drop(held);
    // Sin quien lo tome, el arranque lo borra y no queda ni la lista.
    let disk = Disk::open(&dir, Some(Arc::new(Xor)));
    assert!(disk.listing().is_empty());
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "queda algo en disco");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Se reintenta al guardar, sin reiniciar; lo que la web escriba mientras no se pierde.
#[cfg(windows)]
#[test]
fn el_borrado_pendiente_se_reintenta_al_guardar() {
    let (dir, file) = saved_dir("reintento");
    let held = hold(&file);
    let mut t = T::with(Backend::with_disk(extractor(), Disk::open(&dir, Some(Arc::new(Xor)))));
    t.b.clear(|_, _, _| true);
    // La misma web vuelve a crear una base mientras tanto.
    open_named(&mut t, B, "nueva", 1, 1);
    t.b.flush();
    assert!(file.exists() && t.b.dirty(), "queda algo por hacer");
    drop(held);
    // La primera espera entre reintentos.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    t.b.flush();
    assert!(!file.exists(), "no se reintento");
    assert!(!t.b.dirty());
    drop(t);
    let mut t = T::with(Backend::with_disk(extractor(), Disk::open(&dir, Some(Arc::new(Xor)))));
    t.send(A, vec![n(DATABASES as f64), n(1.0)]);
    assert_eq!(t.recv(A)[0][2], Item::List(vec![Item::List(vec![Item::str("nueva"), n(1.0)])]));
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Con la lista de borrados tomada no se lee nada de lo que habia, y aun asi «borrar todo» se
/// cumple.
#[cfg(windows)]
#[test]
fn borrar_todo_alcanza_a_lo_que_no_se_puede_leer() {
    let (dir, file) = saved_dir("oculto");
    std::fs::write(dir.join("pendientes"), b"sin leer").unwrap();
    let exclusive = {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new().read(true).share_mode(0).open(dir.join("pendientes")).unwrap()
    };
    let mut t = T::with(Backend::with_disk(extractor(), Disk::open(&dir, Some(Arc::new(Xor)))));
    t.b.clear(|_, origin, _| origin == "https://otro.test");
    assert!(file.exists(), "un borrado de otro sitio no lo toca");
    t.b.clear(|_, origin, _| origin == "https://a.test");
    assert!(!file.exists(), "borrar el sitio");
    drop(t);
    drop(exclusive);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Abre como lo tiene quien no deja ni leerlo.
#[cfg(windows)]
fn hold_all(path: &std::path::Path) -> std::fs::File {
    use std::os::windows::fs::OpenOptionsExt;
    std::fs::OpenOptions::new().read(true).share_mode(0).open(path).unwrap()
}

/// Los archivos de IndexedDB de `dir`.
#[cfg(windows)]
fn databases(dir: &std::path::Path) -> usize {
    std::fs::read_dir(dir).unwrap().flatten().filter(|e| e.path().extension().is_some_and(|x| x == "idb")).count()
}

/// Las bases que ve la web del origen de las pruebas.
#[cfg(windows)]
fn names(t: &mut T) -> Item {
    t.send(A, vec![n(DATABASES as f64), n(9.0)]);
    t.recv(A)[0][2].clone()
}

/// El que ya no se va a descifrar: la web crea otro, y aquel ni se borra ni se toca, hasta que se
/// borra el origen (tambien tras reiniciar).
#[cfg(windows)]
#[test]
fn el_archivo_que_no_se_pudo_leer_queda_hasta_borrar_su_origen() {
    let (dir, good) = saved_dir("sombra");
    let original = std::fs::read(&good).unwrap();
    let open = || T::with(Backend::with_disk(extractor(), Disk::open(&dir, Some(Arc::new(Xor)))));
    // Lo cifrado se estropea para uno de los dos cifrados, no para el otro.
    let mut t = T::with(Backend::with_disk(extractor(), Disk::open(&dir, Some(Arc::new(Sealed(true))))));
    open_named(&mut t, A, "otra", 1, 1);
    t.b.flush();
    drop(t);
    assert_eq!(databases(&dir), 2);
    // Lo escrito sin poder descifrar nada se sella como lo demas.
    for _ in 0..2 {
        let mut t = open();
        assert_eq!(names(&mut t), Item::List(vec![Item::List(vec![Item::str("otra"), n(1.0)])]));
        t.b.flush();
        drop(t);
        assert_eq!(std::fs::read(&good).unwrap(), original, "el bueno sigue en disco");
    }
    let mut t = open();
    t.b.clear(|_, origin, _| origin == "https://otro.test");
    assert_eq!(databases(&dir), 2, "un borrado de otro sitio no los toca");
    t.b.clear(|_, origin, _| origin == "https://a.test");
    assert_eq!(databases(&dir), 0, "borrar el sitio se los lleva a los dos");
    drop(t);
    let _ = std::fs::remove_dir_all(&dir);
}

/// El borrado pedido con el bueno aun tomado tambien se cumple.
#[cfg(windows)]
#[test]
fn borrar_el_sitio_alcanza_al_archivo_tomado() {
    let (dir, good) = saved_dir("tomado-sitio");
    let held = hold_all(&good);
    let open = || T::with(Backend::with_disk(extractor(), Disk::open(&dir, Some(Arc::new(Xor)))));
    let mut t = open();
    unknown_errors(&mut t, 1);
    t.b.flush();
    t.b.clear(|_, origin, _| origin == "https://a.test");
    drop(t);
    drop(held);
    let mut t = open();
    assert_eq!(names(&mut t), Item::List(vec![]));
    assert_eq!(databases(&dir), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

/// «Borrar este sitio» alcanza, por el nombre, al archivo que no se puede ni leer.
#[cfg(windows)]
#[test]
fn olvidar_el_origen_alcanza_a_lo_que_no_se_puede_leer() {
    let (dir, good) = saved_dir("olvidar");
    let held = hold_all(&good);
    let open = || T::with(Backend::with_disk(extractor(), Disk::open(&dir, Some(Arc::new(Xor)))));
    let mut t = open();
    t.b.forget(&("https://otro.test".into(), "https://otro.test".into()));
    t.b.forget(&origin());
    drop(t);
    drop(held);
    let mut t = open();
    assert_eq!(names(&mut t), Item::List(vec![]));
    assert_eq!(databases(&dir), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Lo que la web borra del vigente no hace volver al que estaba detras.
#[cfg(windows)]
#[test]
fn borrar_la_base_vigente_no_resucita_la_anterior() {
    let (dir, good) = saved_dir("vaciada");
    let open = || T::with(Backend::with_disk(extractor(), Disk::open(&dir, Some(Arc::new(Xor)))));
    // Dos archivos del origen, el segundo posterior.
    let aside = dir.join("apartado");
    std::fs::rename(&good, &aside).unwrap();
    let mut t = open();
    open_named(&mut t, A, "otra", 1, 1);
    t.b.flush();
    drop(t);
    std::fs::rename(&aside, good.with_file_name(format!("{}-1.idb", good.file_stem().unwrap().to_str().unwrap()))).unwrap();
    let mut t = open();
    t.send(A, vec![n(DELETE_DB as f64), n(1.0), Item::str("otra")]);
    t.b.flush();
    drop(t);
    let mut t = open();
    assert_eq!(names(&mut t), Item::List(vec![]), "ha vuelto la anterior");
    assert_eq!(databases(&dir), 2);
    drop(t);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Cifrado que deja de abrir tras `left` registros.
#[cfg(windows)]
struct Flaky(std::sync::atomic::AtomicUsize);

#[cfg(windows)]
impl Cipher for Flaky {
    fn seal(&self, p: &[u8]) -> Option<Vec<u8>> {
        Xor.seal(p)
    }
    fn open(&self, s: &[u8]) -> Option<Vec<u8>> {
        use std::sync::atomic::Ordering::Relaxed;
        if self.0.load(Relaxed) == 0 {
            return None;
        }
        self.0.fetch_sub(1, Relaxed);
        Xor.open(s)
    }
}

/// Si el descifrado falla a mitad de la carga, el archivo ni se recorta ni se pisa.
#[cfg(windows)]
#[test]
fn sin_descifrar_un_lote_no_se_recorta_ni_se_pisa() {
    let (dir, good) = saved_dir("descifrado");
    let original = std::fs::read(&good).unwrap();
    // Abre la cabecera al arrancar y al cargar; el primer lote ya no.
    let flaky = Arc::new(Flaky(std::sync::atomic::AtomicUsize::new(2)));
    let mut t = T::with(Backend::with_disk(extractor(), Disk::open(&dir, Some(flaky))));
    unknown_errors(&mut t, 1);
    t.b.flush();
    assert_eq!(std::fs::read(&good).unwrap(), original, "recortado o pisado");
    drop(t);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Lo mismo si al cargar no se puede leer el archivo que al arrancar si se leyo.
#[cfg(windows)]
#[test]
fn sin_poder_cargar_no_se_escribe_encima() {
    let (dir, good) = saved_dir("carga");
    let original = std::fs::read(&good).unwrap();
    let mut t = T::with(Backend::with_disk(extractor(), Disk::open(&dir, Some(Arc::new(Xor)))));
    let held = hold_all(&good);
    unknown_errors(&mut t, 1);
    drop(held);
    t.b.flush();
    drop(t);
    assert_eq!(std::fs::read(&good).unwrap(), original, "pisado");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Lo que pide la web de un origen cuyo archivo no se lee: abrir, listar y borrar.
#[cfg(windows)]
fn unknown_errors(t: &mut T, conn: u32) {
    let asks = [
        vec![n(OPEN as f64), n(1.0), Item::str("db"), n(1.0), n(f64::from(conn)), n(f64::from(conn))],
        vec![n(DATABASES as f64), n(2.0)],
        vec![n(DELETE_DB as f64), n(3.0), Item::str("db")],
    ];
    for ask in asks {
        t.send(A, ask);
        let r = t.recv(A);
        assert_eq!(code(&r[0]), R_ERROR, "{r:?}");
        assert_eq!(r[0][2], Item::str("UnknownError"));
    }
}

/// Lo que esta y ahora no se lee no es una base vacia: da error, no se crea otro archivo y en
/// cuanto se deja leer esta todo, sin reiniciar. Tomado al arrancar y tomado despues.
#[cfg(windows)]
#[test]
fn lo_que_no_se_puede_leer_da_error_y_no_una_base_vacia() {
    let (dir, good) = saved_dir("error");
    let original = std::fs::read(&good).unwrap();
    for at_start in [true, false] {
        let early = at_start.then(|| hold_all(&good));
        let mut t = T::with(Backend::with_disk(extractor(), Disk::open(&dir, Some(Arc::new(Xor)))));
        let held = early.unwrap_or_else(|| hold_all(&good));
        unknown_errors(&mut t, 1);
        t.b.flush();
        assert_eq!(databases(&dir), 1, "se ha creado otro");
        drop(held);
        assert_eq!(names(&mut t), Item::List(vec![Item::List(vec![Item::str("db"), n(1.0)])]), "{at_start}");
        t.b.flush();
        // Cargado y soltado: la vez siguiente puede estar otra vez tomado.
        let held = hold_all(&good);
        unknown_errors(&mut t, 2);
        drop(held);
        drop(t);
        assert_eq!(std::fs::read(&good).unwrap(), original);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Cifrado que no abre nada; con `true`, ademas, ya se da lo cifrado por perdido.
#[cfg(windows)]
struct Sealed(bool);

#[cfg(windows)]
impl Cipher for Sealed {
    fn seal(&self, p: &[u8]) -> Option<Vec<u8>> {
        Xor.seal(p)
    }
    fn open(&self, _: &[u8]) -> Option<Vec<u8>> {
        None
    }
    fn lost(&self, _: &std::path::Path, _: &[u8]) -> bool {
        self.0
    }
}

/// Sin descifrar da error; dado por perdido, el origen empieza de nuevo y el archivo no se toca.
#[cfg(windows)]
#[test]
fn lo_que_ya_no_se_va_a_descifrar_no_deja_al_sitio_sin_bases() {
    let (dir, good) = saved_dir("perdido");
    let original = std::fs::read(&good).unwrap();
    let open = |lost| T::with(Backend::with_disk(extractor(), Disk::open(&dir, Some(Arc::new(Sealed(lost))))));
    let mut t = open(false);
    unknown_errors(&mut t, 1);
    drop(t);
    let mut t = open(true);
    assert_eq!(names(&mut t), Item::List(vec![]));
    drop(t);
    assert_eq!(std::fs::read(&good).unwrap(), original);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Dos archivos de un origen: vale el ultimo y el otro no se toca.
#[test]
fn de_dos_archivos_de_un_origen_vale_el_ultimo() {
    let dir = std::env::temp_dir().join(format!("rsm-idb-dos-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let save = |name: &str| {
        let mut t = T::with(Backend::with_disk(extractor(), Disk::open(&dir, None)));
        open_named(&mut t, A, name, 1, 1);
        t.b.flush();
    };
    save("vieja");
    let first = std::fs::read_dir(&dir).unwrap().next().unwrap().unwrap().path();
    let aside = dir.join("apartado");
    std::fs::rename(&first, &aside).unwrap();
    save("nueva");
    // El viejo vuelve, con el numero siguiente y su fecha.
    let older = first.with_file_name(format!("{}-1.idb", first.file_stem().unwrap().to_str().unwrap()));
    std::fs::rename(&aside, &older).unwrap();
    let mut t = T::with(Backend::with_disk(extractor(), Disk::open(&dir, None)));
    t.send(A, vec![n(DATABASES as f64), n(1.0)]);
    assert_eq!(t.recv(A)[0][2], Item::List(vec![Item::List(vec![Item::str("nueva"), n(1.0)])]));
    assert!(older.exists() && first.exists(), "no se borra ninguno");
    let _ = std::fs::remove_dir_all(&dir);
}
