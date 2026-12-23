use super::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Barrier;

/// Plazo que solo vence si se pierde un aviso: ninguna carga retrasa un hilo tanto.
const NEVER: Duration = Duration::from_secs(60);

thread_local! {
    static SIGNALS: Cell<u32> = const { Cell::new(0) };
    static TIMER_WAKES: Cell<u32> = const { Cell::new(0) };
    static EVENT_WAKES: Cell<u32> = const { Cell::new(0) };
    static DENIED: Cell<bool> = const { Cell::new(false) };
    static BEFORE_WAIT: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
}

pub(super) fn signalled() {
    SIGNALS.set(SIGNALS.get() + 1);
}

pub(super) fn woken(by_timer: bool) {
    let count = if by_timer { &TIMER_WAKES } else { &EVENT_WAKES };
    count.set(count.get() + 1);
}

pub(super) fn denied() -> bool {
    DENIED.get()
}

/// Con el temporizador ya armado y el canal visto vacio, justo antes de dormir.
pub(super) fn before_wait() {
    if let Some(run) = BEFORE_WAIT.with(RefCell::take) {
        run();
    }
}

fn once_before_wait(run: impl FnOnce() + 'static) {
    BEFORE_WAIT.with(|h| *h.borrow_mut() = Some(Box::new(run)));
}

#[test]
fn entrega_en_orden_y_ve_el_cierre() {
    for precise in [false, true] {
        let (tx, rx) = channel();
        let other = tx.clone();
        tx.send(1).unwrap();
        other.send(2).unwrap();
        assert_eq!(rx.recv_timeout(NEVER, precise), Ok(1));
        assert_eq!(rx.try_recv(), Ok(2));
        assert_eq!(rx.try_recv(), Err(TryRecvError::Empty));
        drop(tx);
        other.send(3).unwrap();
        drop(other);
        assert_eq!(rx.recv(), Ok(3));
        assert_eq!(rx.recv_timeout(NEVER, precise), Err(RecvTimeoutError::Disconnected));
    }
    let (tx, rx) = channel();
    drop(rx);
    assert_eq!(tx.send(7), Err(SendError(7)));
}

#[test]
fn el_plazo_nunca_vence_antes_de_tiempo() {
    let (_tx, rx) = channel::<()>();
    for precise in [true, false] {
        for micros in [1, 900, 1_000, 2_500, 4_000, 16_000] {
            let wait = Duration::from_micros(micros);
            let start = Instant::now();
            assert_eq!(rx.recv_timeout(wait, precise), Err(RecvTimeoutError::Timeout));
            assert!(start.elapsed() >= wait, "{micros} us, precise={precise}");
        }
    }
    // Las precisas acaban por el temporizador (con carga, alguna ni llega a dormir).
    while TIMER_WAKES.get() == 0 {
        assert_eq!(rx.recv_timeout(Duration::from_millis(16), true), Err(RecvTimeoutError::Timeout));
    }
}

#[test]
fn un_mensaje_entre_la_mirada_y_la_espera_despierta_al_receptor() {
    let (tx, rx) = channel();
    let other = tx.clone();
    once_before_wait(move || other.send(5).unwrap());
    assert_eq!(rx.recv_timeout(NEVER, true), Ok(5));
    assert_eq!((EVENT_WAKES.get(), TIMER_WAKES.get()), (1, 0));
    // Desde otro hilo, igual.
    let other = tx.clone();
    once_before_wait(move || std::thread::spawn(move || other.send(6).unwrap()).join().unwrap());
    assert_eq!(rx.recv_timeout(NEVER, true), Ok(6));
    assert_eq!((EVENT_WAKES.get(), TIMER_WAKES.get()), (2, 0));
}

#[test]
fn soltar_el_ultimo_emisor_despierta_al_receptor() {
    let (tx, rx) = channel::<()>();
    let other = tx.clone();
    once_before_wait(move || {
        drop(tx);
        // Aun queda uno: el receptor se despierta, ve el canal vacio y sigue esperando.
        once_before_wait(move || drop(other));
    });
    assert_eq!(rx.recv_timeout(NEVER, true), Err(RecvTimeoutError::Disconnected));
    assert_eq!((EVENT_WAKES.get(), TIMER_WAKES.get()), (2, 0));
}

#[test]
fn con_el_plazo_vencido_y_un_mensaje_a_la_vez_no_se_pierde_nada() {
    let (tx, rx) = channel();
    // Con carga el plazo puede pasar antes de armar el temporizador: se repite hasta que la
    // espera llega a dormir.
    loop {
        let ran = Rc::new(Cell::new(false));
        let (other, note) = (tx.clone(), ran.clone());
        once_before_wait(move || {
            note.set(true);
            std::thread::sleep(Duration::from_millis(30));
            other.send(1).unwrap();
        });
        let got = rx.recv_timeout(Duration::from_millis(5), true);
        if ran.get() {
            assert_eq!(got, Ok(1));
            break;
        }
        BEFORE_WAIT.with(RefCell::take);
    }
    // El temporizador de la espera anterior no vence la siguiente.
    let wait = Duration::from_millis(20);
    let start = Instant::now();
    assert_eq!(rx.recv_timeout(wait, true), Err(RecvTimeoutError::Timeout));
    assert!(start.elapsed() >= wait);
    // Ni su evento, si quedo senalado: despierta, no ve nada y sigue esperando.
    tx.send(2).unwrap();
    assert_eq!(rx.try_recv(), Ok(2));
    let start = Instant::now();
    assert_eq!(rx.recv_timeout(wait, true), Err(RecvTimeoutError::Timeout));
    assert!(start.elapsed() >= wait);
}

#[test]
fn enviar_solo_llama_al_sistema_si_el_receptor_espera() {
    let (tx, rx) = channel();
    for i in 0..1000 {
        tx.send(i).unwrap();
    }
    while rx.try_recv().is_ok() {}
    assert_eq!(rx.recv_timeout(Duration::from_millis(1), true), Err(RecvTimeoutError::Timeout));
    tx.send(0).unwrap();
    assert_eq!(rx.recv_timeout(Duration::from_millis(1), false), Ok(0));
    assert_eq!(SIGNALS.get(), 0);
    let other = tx.clone();
    once_before_wait(move || (0..1000).for_each(|i| other.send(i).unwrap()));
    assert_eq!(rx.recv_timeout(NEVER, true), Ok(0));
    assert_eq!(SIGNALS.get(), 1);
}

#[test]
fn sin_temporizador_ni_evento_espera_como_siempre() {
    DENIED.set(true);
    let (tx, rx) = channel();
    let wait = Duration::from_millis(2);
    let start = Instant::now();
    assert_eq!(rx.recv_timeout(wait, true), Err(RecvTimeoutError::Timeout));
    assert!(start.elapsed() >= wait);
    tx.send(1).unwrap();
    assert_eq!(rx.recv_timeout(NEVER, true), Ok(1));
    std::thread::scope(|s| {
        s.spawn(|| tx.send(2).unwrap());
        assert_eq!(rx.recv_timeout(NEVER, true), Ok(2));
    });
    assert_eq!((SIGNALS.get(), EVENT_WAKES.get(), TIMER_WAKES.get()), (0, 0, 0));
}

/// Cada ronda acaba con un ultimo mensaje: un aviso perdido dejaria al receptor dormido con el
/// hasta que venciera el plazo.
#[test]
fn varios_emisores_no_pierden_avisos() {
    const SENDERS: usize = 3;
    const ROUNDS: usize = 3000;
    let (tx, rx) = channel();
    let start = Barrier::new(SENDERS + 1);
    std::thread::scope(|s| {
        for n in 0..SENDERS {
            let (tx, start) = (tx.clone(), &start);
            s.spawn(move || {
                for round in 0..ROUNDS {
                    start.wait();
                    for _ in 0..(round + n) % 7 {
                        std::hint::spin_loop();
                    }
                    tx.send(round).unwrap();
                    if round % 5 == n {
                        tx.send(round).unwrap();
                    }
                }
            });
        }
        for round in 0..ROUNDS {
            start.wait();
            let extra = usize::from(round % 5 < SENDERS);
            for _ in 0..SENDERS + extra {
                assert_eq!(rx.recv_timeout(NEVER, true), Ok(round));
            }
        }
    });
    assert_eq!(TIMER_WAKES.get(), 0);
}

#[test]
fn el_cierre_desde_otro_hilo_no_se_pierde() {
    for round in 0..500 {
        let (tx, rx) = channel::<()>();
        std::thread::scope(|s| {
            s.spawn(move || {
                for _ in 0..round % 50 {
                    std::hint::spin_loop();
                }
                drop(tx);
            });
            assert_eq!(rx.recv_timeout(NEVER, true), Err(RecvTimeoutError::Disconnected));
        });
    }
    assert_eq!(TIMER_WAKES.get(), 0);
}
