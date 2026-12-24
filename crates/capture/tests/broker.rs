//! El intermediario con un proceso de captura de verdad, aislado, y su lista inventada: ningun
//! aparato se lee.
#![forbid(unsafe_code)]

use rsm_capture::DeviceKind;
use rsm_capture::broker::{Broker, Deadlines, Reading, Source, Waker};
use rsm_capture::listing::{Listing, Update};
use rsm_protocol::captureproc::{CAPTURE_PROTOCOL_VERSION, FromCapture};
use rsm_sys::ipc::Limits;
use rsm_sys::sandbox;
use std::ffi::OsString;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

#[test]
fn capture_child_entry() {
    rsm_captureproc::child_entry();
}

#[test]
fn silent_child_entry() {
    // Un hijo que muere sin contestar, como con un controlador que tira el proceso.
    if sandbox::is_sandboxed_child() {
        std::process::exit(7);
    }
}

#[test]
fn slow_child_entry() {
    // Un arranque lento pero que avanza, como en un equipo cargado.
    if sandbox::is_sandboxed_child() {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(3) {
            std::hint::black_box(start.elapsed());
        }
        rsm_captureproc::child_entry();
    }
}

#[test]
fn asleep_child_entry() {
    // No llega a saludar ni gasta CPU.
    if sandbox::is_sandboxed_child() {
        std::thread::sleep(Duration::from_secs(600));
    }
}

#[test]
fn mute_child_entry() {
    // Saluda y no contesta, como con un controlador colgado.
    if sandbox::is_sandboxed_child() {
        let Ok(chan) = sandbox::child_channel(Limits { max_message: 1024, max_queued_bytes: 4096, write_timeout: None, read_timeout: None }) else {
            std::process::exit(3);
        };
        let _ = chan.send(&FromCapture::Hello { version: CAPTURE_PROTOCOL_VERSION }.encode());
        std::thread::sleep(Duration::from_secs(600));
    }
}

/// Un freno para el hilo que lanza: (el que se le da al intermediario, con que se suelta, si ya
/// se solto).
fn brake() -> (Waker, mpsc::Sender<()>, Arc<AtomicBool>) {
    let (release, held) = mpsc::channel();
    let held = Mutex::new(held);
    let done = Arc::new(AtomicBool::new(false));
    let passed = done.clone();
    let hook: Waker = Arc::new(move || {
        let _ = held.lock().unwrap().recv_timeout(Duration::from_secs(60));
        passed.store(true, Ordering::SeqCst);
    });
    (hook, release, done)
}

#[test]
fn launching_does_not_hold_the_caller() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let (waker, woken) = waker();
    let (hook, release, passed) = brake();
    let mut broker = Broker::new(Source::Fake, Some(args("capture_child_entry")));
    broker.before_launch(hook);
    broker.read(&waker);
    broker.read(&waker);
    assert!(broker.poll().is_none() && broker.running() && broker.reading());
    assert!(!passed.load(Ordering::SeqCst), "el que llama espero al lanzamiento");
    release.send(()).unwrap();
    assert_eq!(cameras(&next(&mut broker, &woken)), 1);
}

#[test]
fn a_slow_start_is_not_counted_as_the_read() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let (waker, woken) = waker();
    let mut broker = Broker::new(Source::Fake, Some(args("slow_child_entry")));
    // El arranque tarda mas que el plazo de lectura.
    broker.set_deadlines(Deadlines { start_stall: Duration::from_secs(60), start_cpu: Duration::from_secs(600), read: Duration::from_secs(2) });
    broker.read(&waker);
    let started = Instant::now();
    let reading = next(&mut broker, &woken);
    assert!(started.elapsed() > Duration::from_secs(2));
    assert_eq!(cameras(&reading), 1);
}

#[test]
fn a_child_that_never_greets_or_never_answers_is_dropped() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let long = Duration::from_secs(600);
    for (entry, deadlines) in [
        ("asleep_child_entry", Deadlines { start_stall: Duration::from_secs(2), start_cpu: long, read: long }),
        ("mute_child_entry", Deadlines { start_stall: long, start_cpu: long, read: Duration::from_secs(2) }),
    ] {
        let (waker, woken) = waker();
        let mut broker = Broker::new(Source::Fake, Some(args(entry)));
        broker.set_deadlines(deadlines);
        broker.read(&waker);
        assert!(next(&mut broker, &woken).devices.is_none(), "{entry}");
        assert!(!broker.running(), "{entry}");
    }
}

fn args(entry: &str) -> Vec<OsString> {
    [entry, "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect()
}

fn waker() -> (Waker, mpsc::Receiver<()>) {
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let waker: Waker = Arc::new(move || {
        let _ = tx.lock().unwrap().send(());
    });
    (waker, rx)
}

/// La siguiente lectura, esperando lo que tarde un equipo cargado.
fn next(broker: &mut Broker, woken: &mpsc::Receiver<()>) -> Reading {
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(r) = broker.poll() {
            return r;
        }
        assert!(Instant::now() < end, "sin noticias del proceso de captura");
        let _ = woken.recv_timeout(Duration::from_millis(50));
    }
}

fn cameras(r: &Reading) -> usize {
    r.devices.as_ref().map_or(0, |d| d.iter().filter(|d| d.kind == DeviceKind::VideoInput).count())
}

#[test]
fn the_list_comes_from_the_child_one_read_at_a_time() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let (waker, woken) = waker();
    let mut broker = Broker::new(Source::Fake, Some(args("capture_child_entry")));
    assert!(!broker.running() && !broker.reading() && broker.poll().is_none());
    broker.read(&waker);
    broker.read(&waker);
    assert!(broker.running() && broker.reading());
    let first = next(&mut broker, &woken);
    assert_eq!((first.generation, cameras(&first)), (0, 1));
    assert!(!broker.reading() && broker.poll().is_none());
    broker.simulate_cameras(3);
    assert_eq!(broker.generation(), 1);
    broker.read(&waker);
    let second = next(&mut broker, &woken);
    assert_eq!((second.generation, cameras(&second)), (1, 3));
}

#[test]
fn a_child_that_dies_costs_only_the_read() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let (waker, woken) = waker();
    let mut broker = Broker::new(Source::Fake, Some(args("silent_child_entry")));
    broker.read(&waker);
    assert!(next(&mut broker, &woken).devices.is_none());
    assert!(!broker.running());
    // Sin tregua no se lanza otro: la respuesta es inmediata y vacia.
    broker.read(&waker);
    assert!(!broker.running() && broker.reading());
    assert!(broker.poll().is_some_and(|r| r.devices.is_none()));
}

/// Sondea hasta que haya algo que contestar o avisar.
fn update(listing: &mut Listing<u8>, woken: &mpsc::Receiver<()>, seen: (bool, bool)) -> Update<u8> {
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        let u = listing.poll(|_| seen);
        if !u.answers.is_empty() || !u.changed.is_empty() {
            return u;
        }
        assert!(Instant::now() < end, "sin noticias de la lista");
        let _ = woken.recv_timeout(Duration::from_millis(50));
    }
}

#[test]
fn the_list_answers_who_asked_and_tells_who_watches() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let (waker, woken) = waker();
    let mut listing: Listing<u8> = Listing::new(Broker::new(Source::Fake, Some(args("capture_child_entry"))), waker);
    listing.watch(1);
    assert!(listing.enumerate(2, 7).is_none());
    let first = update(&mut listing, &woken, (false, false));
    assert_eq!((first.answers, first.changed.len(), first.devices.len()), (vec![(2, 7)], 0, 3));
    // Recien leida, se contesta sin volver a preguntar.
    assert_eq!(listing.enumerate(3, 8).map(|l| l.len()), Some(3));
    listing.simulate_cameras(2);
    // Lo que se veia al cambiar la lista es lo que cuenta, no lo de cuando llega la nueva.
    let early = listing.poll(|_| (false, true));
    assert!(early.changed.is_empty());
    let second = update(&mut listing, &woken, (false, false));
    assert_eq!(second.changed, [(1, (false, true))]);
    assert_eq!((second.before.len(), second.devices.len()), (3, 4));
    // Quien se va deja de oirlo.
    listing.retain(|who| *who != 1);
    listing.simulate_cameras(0);
    assert!(listing.enumerate(2, 9).is_none());
    let third = update(&mut listing, &woken, (false, false));
    assert_eq!((third.answers, third.changed.len(), third.devices.len()), (vec![(2, 9)], 0, 2));
}

#[test]
fn a_list_that_cannot_be_read_answers_empty() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let (waker, woken) = waker();
    let mut listing: Listing<u8> = Listing::new(Broker::new(Source::Fake, Some(args("silent_child_entry"))), waker);
    assert!(listing.enumerate(1, 1).is_none());
    let u = update(&mut listing, &woken, (true, true));
    assert_eq!((u.answers, u.devices.len()), (vec![(1, 1)], 0));
}
