use super::fake::Fake;
use super::*;
use std::sync::{Mutex, mpsc};

const A: u16 = 0x1000;

fn with_buttons(buttons: u16) -> Snapshot {
    [Some(Pad { buttons, ..Pad::default() }), None, None, None]
}

fn told(out: &[Out]) -> Vec<(PageId, Vec<(u8, u16)>)> {
    out.iter()
        .filter_map(|(_, page, _, e)| if let DeviceEvent::Pads { pads } = e { Some((*page, pads.iter().map(|p| (p.slot, p.buttons)).collect())) } else { None })
        .collect()
}

#[test]
fn nothing_is_told_until_a_button_is_pressed_with_the_page_on_screen() {
    let mut g = Gamepads::default();
    g.watch(7, 1, 1);
    let all = |_| true;
    let none = |_| false;
    // Conectado, con las palancas movidas: nada.
    let mut moved = with_buttons(0);
    moved[0].as_mut().unwrap().left_x = i16::MAX;
    g.latest = moved;
    assert!(g.tell(&all) && g.take_out().is_empty());
    // Pulsado con la pagina oculta: tampoco, ni despues al verse.
    g.latest = with_buttons(A);
    assert!(!g.tell(&none) && g.take_out().is_empty());
    assert!(g.tell(&all) && g.take_out().is_empty());
    g.latest = with_buttons(A);
    g.tell(&all);
    assert_eq!(told(&g.take_out()), [(1, vec![(0, A)])]);
    // Desde entonces, cada cambio, tambien que se desconecte; sin cambios, nada.
    g.tell(&all);
    assert!(g.take_out().is_empty());
    g.latest = with_buttons(0);
    g.tell(&all);
    g.latest = Snapshot::default();
    g.tell(&all);
    assert_eq!(told(&g.take_out()), [(1, vec![(0, 0)]), (1, vec![])]);
}

#[test]
fn each_document_needs_its_own_press() {
    let mut g = Gamepads::default();
    let all = |_| true;
    g.watch(7, 1, 1);
    g.latest = with_buttons(A);
    g.tell(&all);
    g.take_out();
    g.latest = with_buttons(0);
    // Otro documento de la misma pagina, y otra pagina: empiezan sin saber nada.
    g.watch(7, 1, 2);
    g.watch(7, 2, 1);
    g.tell(&all);
    assert!(g.take_out().is_empty());
    g.latest = with_buttons(A);
    g.tell(&all);
    assert_eq!(told(&g.take_out()).len(), 2);
    g.retain(|_, page| page != 1);
    assert!(!g.is_empty());
    g.retain(|_, _| false);
    assert!(g.is_empty());
}

/// Se lee solo mientras alguno que los quiera este a la vista, y lo leido antes no vale.
#[test]
fn the_pads_are_read_only_for_what_is_seen() {
    let fake: Arc<dyn Pads> = Arc::new(Fake::default());
    let mut g = Gamepads::default();
    let (tx, rx) = mpsc::channel();
    let report = move |generation, snapshot| {
        let _ = tx.send((generation, snapshot));
    };
    g.update(&|_| true, Some(&fake), report.clone());
    assert!(!g.polling());
    g.watch(7, 1, 1);
    g.update(&|_| false, Some(&fake), report.clone());
    assert!(!g.polling());
    g.update(&|_| true, Some(&fake), report.clone());
    assert!(g.polling());
    let (first, _) = rx.recv_timeout(Duration::from_secs(60)).unwrap();
    // Ni un motor se mueve sin haber visto pulsar.
    g.rumble(1, 1, Order { slot: 0, delay_ms: 0, duration_ms: 100, strong: 1, weak: 1 }, &|_| true);
    g.update(&|_| false, Some(&fake), report.clone());
    assert!(!g.polling());
    g.update(&|_| true, Some(&fake), report);
    // Lo que llegue tarde del hilo anterior no cuenta.
    g.sample(first, with_buttons(A));
    assert!(g.latest == Snapshot::default());
}

/// El hilo lee, avisa de los cambios, mueve los motores lo pedido y los para al soltarlo.
#[test]
fn the_poller_reads_rumbles_and_stops() {
    let fake = Arc::new(Fake::default());
    let (tx, rx) = mpsc::channel();
    let poller = Poller::start(fake.clone(), None, move |s| {
        let _ = tx.send(s);
    });
    let wait = Duration::from_secs(60);
    assert_eq!(rx.recv_timeout(wait).unwrap(), Snapshot::default());
    fake.set(0, Some(Pad { buttons: A, ..Pad::default() }));
    assert_eq!(rx.recv_timeout(wait).unwrap(), with_buttons(A));
    let until = |n: usize| {
        let start = Instant::now();
        while fake.rumbles().len() < n && start.elapsed() < wait {
            std::thread::sleep(TICK);
        }
    };
    poller.rumble(1, Order { slot: 0, delay_ms: 0, duration_ms: MAX_RUMBLE_MS, strong: 100, weak: 200 });
    until(1);
    drop(poller);
    until(2);
    assert_eq!(fake.rumbles(), [(0, 100, 200), (0, 0, 0)]);
}

/// Lo de una pagina que deja de verse se calla, y ninguna orden dura mas que el tope.
#[test]
fn hidden_pages_are_silenced() {
    let poller = Poller::start(Arc::new(Fake::default()), None, |_| {});
    let order = |slot, delay_ms| Order { slot, delay_ms, duration_ms: u32::MAX, strong: 1, weak: 1 };
    poller.rumble(1, order(0, 0));
    poller.rumble(2, order(1, u32::MAX));
    let motors = *poller.motors.lock().unwrap();
    assert!(motors[0].is_some_and(|r| r.until - r.from == Duration::from_millis(u64::from(MAX_RUMBLE_MS))));
    assert!(motors[1].is_none());
    poller.silence(&|page| page != 1);
    assert!(poller.motors.lock().unwrap()[0].is_none());
}

/// Unos mandos cuya parada de motores no vuelve hasta que la prueba quiera.
#[derive(Debug)]
struct SlowToStop {
    fake: Fake,
    release: Mutex<mpsc::Receiver<()>>,
}

impl Pads for SlowToStop {
    fn read(&self, slot: usize) -> Option<Pad> {
        self.fake.read(slot)
    }

    fn rumble(&self, slot: usize, strong: u16, weak: u16) {
        if (strong, weak) == (0, 0) {
            let _ = self.release.lock().unwrap_or_else(PoisonError::into_inner).recv();
        }
        self.fake.rumble(slot, strong, weak);
    }
}

/// El hilo que deja de leer para los motores; el que lo releva no manda nada antes, o esa parada
/// apagaria su primera orden.
#[test]
fn a_new_poller_waits_for_the_old_one_to_stop_the_motors() {
    let (release, gate) = mpsc::channel();
    let pads = Arc::new(SlowToStop { fake: Fake::default(), release: Mutex::new(gate) });
    let wait = Duration::from_secs(60);
    let until = |n: usize| {
        let start = Instant::now();
        while pads.fake.rumbles().len() < n && start.elapsed() < wait {
            std::thread::sleep(TICK);
        }
    };
    let order = |strong| Order { slot: 0, delay_ms: 0, duration_ms: MAX_RUMBLE_MS, strong, weak: strong };
    let old = Poller::start(pads.clone(), None, |_| {});
    old.rumble(1, order(1));
    until(1);
    let new = Poller::start(pads.clone(), old.stop(), |_| {});
    new.rumble(2, order(2));
    // Solo da tiempo a que llegue lo que no debe llegar.
    std::thread::sleep(TICK * 10);
    assert_eq!(pads.fake.rumbles(), [(0, 1, 1)]);
    release.send(()).unwrap();
    until(3);
    assert_eq!(pads.fake.rumbles(), [(0, 1, 1), (0, 0, 0), (0, 2, 2)]);
    drop(release);
}
