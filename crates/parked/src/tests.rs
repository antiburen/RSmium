use super::*;
use crate::body::{PIECE, Piece, WINDOW};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::channel;

const MB: u64 = 1 << 20;

/// Una carpeta de temporales solo para una prueba.
fn dir() -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!("rsm-aparcadas-prueba-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

impl Parked {
    /// Espera a que el hilo haya hecho lo pedido hasta ahora.
    fn flush(&self) {
        let (to, ran) = channel();
        self.0.room.send(Job::Barrier(to));
        ran.recv().unwrap();
    }
}

fn files(d: &Path) -> usize {
    std::fs::read_dir(d).map_or(0, |e| e.count())
}

/// Con `total` y `site` de presupuesto en los dos perfiles.
fn parked(total: u64, site: u64, ram: usize) -> (Parked, PathBuf) {
    let d = dir();
    (Parked::new(d.clone(), [Limits { total, site }; 2], ram), d)
}

fn roomy() -> Parked {
    Parked::new(dir(), LIMITS, RAM_BYTES)
}

fn client(page: PageId, doc: DocumentId) -> Client {
    Client { host: 1, page, doc, ctx: 0 }
}

fn key(site: &str) -> OriginKey {
    ("https://top.example".into(), format!("https://{site}.example"))
}

fn pattern(bytes: usize) -> Vec<u8> {
    (0..bytes).map(|i| (i % 251) as u8).collect()
}

fn opaque(bytes: usize, padding: u64) -> Opaque {
    Opaque {
        status: 200,
        status_text: String::new(),
        headers: Vec::new(),
        url_list: vec!["https://b.example/x".into()],
        embeddable: false,
        credentials: true,
        identity: 3,
        padding,
        body: pattern(bytes),
    }
}

fn hold(p: &Parked, page: PageId, site: &str, bytes: usize, padding: u64) -> u64 {
    p.profile(false).hold(client(page, 1), &key(site), opaque(bytes, padding)).unwrap()
}

fn there(p: &Parked, page: PageId, doc: DocumentId, token: u64) -> bool {
    matches!(p.profile(false).held(client(page, doc), token), Held::Yes(_))
}

/// Lee una respuesta hasta su fin: bytes del cuerpo y si ha acabado bien.
fn read(f: &mut Fetch) -> (usize, Option<bool>) {
    let mut bytes = 0;
    loop {
        match f.recv() {
            Some(Event::Data(d)) => bytes += d.len(),
            Some(Event::Done { .. }) => return (bytes, Some(true)),
            Some(Event::Error(_)) => return (bytes, Some(false)),
            Some(_) => {}
            None => return (bytes, None),
        }
    }
}

fn reader(p: &Parked, token: u64) -> Option<Fetch> {
    let (feeder, fetch) = Fetch::fed(|_| {});
    let request = Request::get(Url::parse("https://b.example/x").unwrap());
    p.deliver((1, 1), token, feeder, &request).ok().map(|()| fetch)
}

/// Una que empieza a llegar, con lo que la va a llenar.
fn open(p: &Parked) -> (u64, Filling, Feeder, Fetch) {
    let url = Url::parse("https://b.example/x").unwrap();
    let head = ResponseHead::supplied(url, None, 200, String::new(), Headers::new(), ResponseType::Opaque);
    let (network, fetch) = Fetch::fed(|_| {});
    let place = Place { incognito: false, key: key("a") };
    let (token, filling) = p.open((1, 1), &place, Box::new(head));
    (token, filling, network, fetch)
}

#[test]
fn parked_answers_are_bounded_and_only_for_their_document() {
    let p = roomy();
    let first = hold(&p, 1, "a", 1, 0);
    let other = hold(&p, 2, "a", 1, 0);
    assert!(!there(&p, 2, 1, first), "la de otra pagina no se saca");
    assert!(!there(&p, 1, 2, first), "la de otro documento tampoco");
    assert!(there(&p, 1, 1, first) && there(&p, 1, 1, first), "se saca las veces que haga falta");
    let more: Vec<u64> = (0..PER_DOCUMENT).map(|_| hold(&p, 1, "a", 1, 0)).collect();
    assert!(!there(&p, 1, 1, first), "la mas vieja del documento se fue");
    assert!(there(&p, 1, 1, more[0]) && there(&p, 2, 1, other));
    p.drop_page(1);
    assert!(!there(&p, 1, 1, more[0]) && there(&p, 2, 1, other));
    // El numero va en una marca que entienden los dos que la leen.
    assert_eq!(rsm_sw::answer::PARKED_MARK, rsm_cache_wire::MARK_PARKED);
}

/// El relleno sale de la particion y de la respuesta de la red, no de lo que trae.
#[test]
fn padding_is_one_per_partition_and_network_response() {
    let p = roomy();
    let head = |identity| {
        let url = Url::parse("https://b.example/x").unwrap();
        let mut h = ResponseHead::supplied(url, None, 200, String::new(), Headers::new(), ResponseType::Opaque);
        h.identity = identity;
        h
    };
    let a = p.padding(&key("a"), &head(1));
    assert!(a < PADDING_RANGE);
    assert_eq!(p.padding(&key("a"), &head(1)), a, "la misma, el mismo");
    assert_ne!(p.padding(&key("a"), &head(2)), a, "otra respuesta");
    assert_ne!(p.padding(&key("b"), &head(1)), a, "otra particion");
}

/// Dos recursos de 100 KB y 5 MB que con su relleno cuentan lo mismo desalojan lo mismo.
#[test]
fn what_is_evicted_depends_only_on_padded_sizes() {
    let script = |bytes: usize| {
        let (p, _) = parked(64 * MB, 20 * MB, RAM_BYTES);
        let a = hold(&p, 1, "a", MB as usize, 6 * MB);
        let x = hold(&p, 1, "a", bytes, 8 * MB - bytes as u64);
        let b = hold(&p, 1, "a", 0, 5 * MB);
        let mut seen = vec![[a, x, b].map(|t| there(&p, 1, 1, t))];
        for padding in [2 * MB, 8 * MB] {
            hold(&p, 1, "a", 0, padding);
            seen.push([a, x, b].map(|t| there(&p, 1, 1, t)));
        }
        seen
    };
    let small = script(100 << 10);
    assert_eq!(small, [[true, true, true], [false, true, true], [false, false, true]]);
    assert_eq!(script(5 << 20), small);
}

#[test]
fn a_site_only_evicts_another_when_it_has_nothing_left() {
    let (p, _) = parked(30 * MB, 20 * MB, RAM_BYTES);
    let a = [hold(&p, 1, "a", 0, 10 * MB), hold(&p, 1, "a", 0, 8 * MB)];
    let b = hold(&p, 2, "b", 0, 10 * MB);
    // Pasa del total: se va la de su sitio aunque la de otro sea mas vieja.
    let b2 = hold(&p, 2, "b", 0, 5 * MB);
    assert!(there(&p, 1, 1, a[0]) && there(&p, 1, 1, a[1]) && !there(&p, 2, 1, b) && there(&p, 2, 1, b2));
    // Pasa de lo de su sitio: solo de lo suyo.
    let a3 = hold(&p, 1, "a", 0, 15 * MB);
    assert!(!there(&p, 1, 1, a[0]) && !there(&p, 1, 1, a[1]) && there(&p, 2, 1, b2) && there(&p, 1, 1, a3));
    // Un sitio sin nada suyo que dar se hace hueco en los demas.
    let c = hold(&p, 3, "c", 0, 20 * MB);
    assert!(!there(&p, 2, 1, b2) && !there(&p, 1, 1, a3) && there(&p, 3, 1, c));
}

#[test]
fn nobody_loses_what_someone_is_reading() {
    let (p, _) = parked(64 * MB, 10 * MB, RAM_BYTES);
    let a = hold(&p, 1, "a", MB as usize, 6 * MB);
    let mut reading = reader(&p, a).unwrap();
    let b = hold(&p, 1, "a", 0, 6 * MB);
    assert!(there(&p, 1, 1, a) && !there(&p, 1, 1, b), "no cabe la nueva");
    p.drop_page(1);
    assert_eq!(read(&mut reading), (MB as usize, Some(true)), "aunque se vaya su pagina");
    p.flush();
    let c = hold(&p, 1, "a", 0, 6 * MB);
    assert!(there(&p, 1, 1, c));
    assert_eq!(lock(&p.0.items).items.len(), 1, "leida y sin dueno, se barre");
}

#[test]
fn what_does_not_fit_in_memory_goes_to_sealed_files() {
    let (p, d) = parked(64 * MB, 64 * MB, 100_000);
    let n = MB as usize;
    let tokens = [hold(&p, 1, "a", n, 0), hold(&p, 1, "a", n, 0)];
    assert_eq!(files(&d), 2);
    assert!(p.0.room.ram.load(Ordering::Relaxed) <= 100_000);
    for t in tokens {
        assert!(matches!(p.profile(false).held(client(1, 1), t), Held::Yes(o) if o.body == pattern(n)));
    }
    let mut r = reader(&p, tokens[1]).unwrap();
    assert_eq!(read(&mut r), (n, Some(true)));
    p.flush();
    // En el archivo no esta en claro.
    {
        let (body, _) = p.find((1, 1), tokens[1]).unwrap();
        let body = lock(&body);
        let mut raw = vec![0; 1000];
        let at = body.pieces.iter().find_map(|x| match x {
            Piece::Disk { at, .. } => Some(*at),
            Piece::Ram(_) => None,
        });
        body.file.as_ref().unwrap().read_at(&mut raw, at.unwrap()).unwrap();
        assert!(!pattern(n).windows(64).any(|w| w == &raw[..64]));
    }
    // En incognito, nada a disco.
    let private = p.profile(true).hold(client(2, 1), &key("a"), opaque(n, 0)).unwrap();
    assert_eq!(files(&d), 2);
    assert!(matches!(p.profile(true).held(client(2, 1), private), Held::Yes(o) if o.body == pattern(n)));
    p.drop_page(1);
    p.drop_page(2);
    p.flush();
    assert_eq!((files(&d), p.0.room.ram.load(Ordering::Relaxed)), (0, 0));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn leftovers_of_a_browser_that_died_are_swept_on_start() {
    let d = dir();
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("0123.tmp"), b"resto").unwrap();
    let p = Parked::new(d.clone(), LIMITS, RAM_BYTES);
    p.flush();
    assert_eq!(files(&d), 0);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_document_does_not_keep_more_than_its_share_even_if_all_are_read() {
    // Sin tope de bytes, para llegar al de cuantas. Llegando: quien las lee aun las espera.
    let (p, _) = parked(u64::MAX, u64::MAX, RAM_BYTES);
    let reading: Vec<_> = (0..PER_DOCUMENT)
        .map(|_| {
            let x = open(&p);
            let r = reader(&p, x.0).expect("llegando");
            (x, r)
        })
        .collect();
    let more = hold(&p, 1, "a", 1, 0);
    assert!(!there(&p, 1, 1, more));
    assert_eq!(lock(&p.0.items).items.len(), reading.len());
    assert!(reader(&p, reading[0].0.0).is_some(), "ninguna de las leidas se fue");
}

/// Una que llega con `sizes`, sin acabar todavia si no cabe; con `early`, con un lector desde
/// antes.
fn arriving(p: &Parked, sizes: &[usize], early: bool) -> (u64, Option<Fetch>, Filled, Feeder) {
    let (token, filling, network, fetch) = open(p);
    let first = early.then(|| reader(p, token).expect("llegando"));
    assert!(matches!(p.profile(false).held(client(1, 1), token), Held::Gone), "aun no esta entera");
    for n in sizes {
        network.send(Event::Data(vec![0; *n]));
    }
    if sizes.iter().sum::<usize>() <= MAX_BODY {
        network.send(done(0, Instant::now()));
    }
    let filled = filling.fill(fetch, || false).expect("querida");
    (token, first, filled, network)
}

#[test]
fn a_parked_answer_reaches_who_asks_while_it_arrives_and_after() {
    let p = roomy();
    let (token, first, filled, _network) = arriving(&p, &[10, 20], true);
    assert!(matches!(filled, Filled::Whole(_)));
    assert_eq!(read(&mut first.unwrap()), (30, Some(true)));
    assert_eq!(read(&mut reader(&p, token).unwrap()), (30, Some(true)));
    assert!(matches!(p.profile(false).held(client(1, 1), token), Held::Yes(o) if o.body.len() == 30));
}

/// Una que no cabe no se guarda entera: quien ya la lee sigue de la red, y sin lector espera a
/// uno, que es el unico.
#[test]
fn a_parked_answer_that_does_not_fit_is_given_once() {
    for early in [true, false] {
        let p = roomy();
        let (token, first, filled, network) = arriving(&p, &[MAX_BODY, 1], early);
        assert!(matches!(filled, Filled::Over));
        assert!(matches!(p.profile(false).held(client(1, 1), token), Held::TooLarge { .. }));
        let mut only = match first {
            Some(f) => f,
            None => reader(&p, token).expect("el primero"),
        };
        assert!(reader(&p, token).is_none(), "solo uno");
        // Si ese la suelta antes de llegar al resto, se sueltan sus trozos y la descarga.
        if !early {
            drop(only);
            p.flush();
            assert!(!network.send(Event::Data(vec![0; 5])));
            assert!(lock(&p.find((1, 1), token).unwrap().0).pieces.is_empty());
            assert!(matches!(p.profile(false).held(client(1, 1), token), Held::TooLarge { .. }));
            continue;
        }
        network.send(Event::Data(vec![0; 5]));
        network.send(done(0, Instant::now()));
        assert_eq!(read(&mut only), (MAX_BODY + 6, Some(true)), "{early}");
    }
}

/// Muchos que la piden y no leen no la multiplican: cada uno tiene una ventana pendiente.
#[test]
fn a_parked_answer_given_to_many_who_do_not_read_is_held_once() {
    let p = roomy();
    let token = hold(&p, 1, "a", MAX_BODY, 0);
    let mut waiting: Vec<Fetch> = (0..64).map(|_| reader(&p, token).unwrap()).collect();
    p.flush();
    let body = p.find((1, 1), token).unwrap().0;
    let pending = |n: usize| {
        let b = lock(&body);
        assert_eq!(b.readers.len(), n);
        assert_eq!(b.in_ram, MAX_BODY);
        b.readers.iter().map(|r| r.unread).max().unwrap_or(0)
    };
    assert!(pending(64) < WINDOW + PIECE);
    assert_eq!(read(&mut waiting.pop().unwrap()), (MAX_BODY, Some(true)), "quien lee la tiene entera");
    p.flush();
    assert!(pending(63) < WINDOW + PIECE);
    waiting.clear();
    assert_eq!(pending(0), 0, "quien la suelta deja de contar");
}

/// Una que se desaloja mientras llega, o que deja de caber, corta su descarga.
#[test]
fn a_download_that_no_longer_fits_is_cut() {
    for early in [false, true] {
        let p = roomy();
        let (token, filling, network, fetch) = open(&p);
        let mut first = early.then(|| reader(&p, token).expect("llegando"));
        lock(&filling.body).download = Some(fetch.canceller());
        body::feed(&filling.body, &[0; 10]);
        p.grow(token, 10);
        p.flush();
        // Sin lector se va para dejar sitio a otra; con lector no, y solo se corta si es ella la
        // que al crecer deja de caber.
        let budget = if early { 1 } else { 30 * MB };
        lock(&p.0.items).limits = [Limits { total: budget, site: budget }; 2];
        if early {
            p.grow(token, 11);
        } else {
            hold(&p, 1, "a", 0, 30 * MB);
        }
        assert!(reader(&p, token).is_none() && lock(&filling.body).pieces.is_empty(), "{early}");
        p.flush();
        assert!(!network.send(Event::Data(vec![0; 5])), "{early}: cortada");
        assert!(matches!(filling.fill(fetch, || false), Some(Filled::Over)));
        assert_eq!(first.as_mut().map(read), early.then_some((10, Some(false))));
    }
    // Una que no cabe ni al empezar no llega a leerse.
    let (p, _) = parked(1, 1, RAM_BYTES);
    let (token, filling, _network, fetch) = open(&p);
    assert!(reader(&p, token).is_none());
    assert!(matches!(filling.fill(fetch, || false), Some(Filled::Over)));
}

/// Con el disco parado, la interfaz entrega y suelta sin esperarlo.
#[test]
fn the_interface_never_waits_for_the_disk() {
    let (p, _) = parked(64 * MB, 64 * MB, 0);
    let a = hold(&p, 1, "a", 100, 0);
    // Cada lectura o escritura avisa y no sigue hasta que se suelta `go`.
    let (entered, stuck) = channel();
    let (go, wait) = channel::<()>();
    let wait = Mutex::new(wait);
    *lock(&p.0.room.stall) = Some(Arc::new(move || {
        let _ = entered.send(());
        let _ = lock(&wait).recv();
    }));
    let other = p.clone();
    let writer = std::thread::spawn(move || hold(&other, 1, "a", 100, 0));
    stuck.recv().unwrap();
    // Entregar no lee: lo hace el hilo del almacen, que tambien se queda.
    let mut reading = reader(&p, a).expect("esta entera");
    stuck.recv().unwrap();
    let bodies: Vec<_> = lock(&p.0.items).items.iter().map(|x| x.body.clone()).collect();
    assert_eq!(bodies.len(), 2);
    assert!(bodies.iter().all(|b| b.try_lock().is_ok()), "ningun cerrojo cogido mientras tanto");
    p.drop_page(1);
    assert!(p.0.items.try_lock().is_ok());
    drop(go);
    writer.join().unwrap();
    assert_eq!(read(&mut reading), (100, Some(true)));
}
