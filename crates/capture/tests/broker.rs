//! El intermediario con un proceso de captura de verdad, aislado, y su lista inventada: ningun
//! aparato se lee.
#![forbid(unsafe_code)]

use rsm_capture::DeviceKind;
use rsm_capture::broker::{Broker, Deadlines, Reading, Source, StreamEvent, Waker};
use rsm_capture::listing::{Listing, Update};
use rsm_capture::sessions::{Act, Sessions};
use rsm_capture::{CaptureError, Device};
use rsm_media::shared::{LiveReader, SharedBytes};
use rsm_protocol::captureproc::{CAPTURE_PROTOCOL_VERSION, FromCapture, ToCapture};
use rsm_sys::ipc::{Limits, SharedAccess, SharedHandle, SharedMemory};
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
    broker.set_deadlines(Deadlines {
        start_stall: Duration::from_secs(60),
        start_cpu: Duration::from_secs(600),
        read: Duration::from_secs(2),
        close: Duration::from_secs(600),
    });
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
        ("asleep_child_entry", Deadlines { start_stall: Duration::from_secs(2), start_cpu: long, read: long, close: long }),
        ("mute_child_entry", Deadlines { start_stall: long, start_cpu: long, read: Duration::from_secs(2), close: long }),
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

#[test]
fn clinging_child_entry() {
    // Abre lo que le piden y no suelta nada, como con un controlador que no responde al cerrar.
    if sandbox::is_sandboxed_child() {
        let Ok(chan) = sandbox::child_channel(Limits { max_message: 4096, max_queued_bytes: 16 << 10, write_timeout: None, read_timeout: None }) else {
            std::process::exit(3);
        };
        let _ = chan.send(&FromCapture::Hello { version: CAPTURE_PROTOCOL_VERSION }.encode());
        while let Ok(bytes) = chan.recv() {
            if let Ok(ToCapture::Open { stream, .. }) = ToCapture::decode(&bytes) {
                let _ = chan.send(&FromCapture::Started { stream }.encode());
            }
        }
    }
}

/// El anillo como lo ve quien escucha: solo lectura.
struct Ring(SharedMemory);

impl SharedBytes for Ring {
    fn len(&self) -> usize {
        self.0.len()
    }
    fn read(&self, offset: usize, dst: &mut [u8]) -> bool {
        self.0.read(offset, dst).is_ok()
    }
    fn write(&self, _: usize, _: &[u8]) -> bool {
        false
    }
    fn load_u32(&self, offset: usize) -> u32 {
        self.0.load_u32(offset).unwrap_or(0)
    }
    fn load_u64(&self, offset: usize) -> u64 {
        self.0.load_u64(offset).unwrap_or(0)
    }
    fn store_u32(&self, _: usize, _: u32) {}
    fn store_u64(&self, _: usize, _: u64) {}
}

fn listener(broker: &Broker, stream: u32) -> LiveReader<Ring> {
    let (handle, len) = broker.share_here(stream).unwrap();
    LiveReader::new(Ring(SharedMemory::open_received(SharedHandle(handle), len, SharedAccess::ReadOnly).unwrap())).unwrap()
}

/// Las siguientes `n` noticias de los flujos.
fn events(broker: &mut Broker, woken: &mpsc::Receiver<()>, n: usize) -> Vec<(u32, StreamEvent)> {
    let end = Instant::now() + Duration::from_secs(60);
    let mut got = Vec::new();
    while got.len() < n {
        let _ = broker.poll();
        got.extend(broker.take_stream_events());
        assert!(Instant::now() < end, "sin noticias de los flujos: {got:?}");
        let _ = woken.recv_timeout(Duration::from_millis(50));
    }
    got.sort_by_key(|e| e.0);
    got
}

/// Las tramas que lleguen hasta juntar `frames`.
fn hear(reader: &mut LiveReader<Ring>, frames: usize) -> Vec<f32> {
    let end = Instant::now() + Duration::from_secs(60);
    let mut out = Vec::new();
    while out.len() < frames * 2 {
        reader.read(&mut out, frames);
        assert!(Instant::now() < end, "no llega audio");
        std::thread::sleep(Duration::from_millis(5));
    }
    out
}

/// Espera a que dejen de llegar tramas.
fn silence(reader: &mut LiveReader<Ring>) {
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        let mut out = Vec::new();
        reader.read(&mut out, 48_000);
        std::thread::sleep(Duration::from_millis(200));
        out.clear();
        if reader.read(&mut out, 48_000) == 0 {
            return;
        }
        assert!(Instant::now() < end, "sigue capturando");
    }
}

#[test]
fn streams_carry_the_tone_until_closed() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let (waker, woken) = waker();
    let mut broker = Broker::new(Source::Fake, Some(args("capture_child_entry")));
    let first = broker.open("micro-1", &waker).unwrap();
    let missing = broker.open("no-existe", &waker).unwrap();
    let second = broker.open("micro-1", &waker).unwrap();
    assert_eq!(
        events(&mut broker, &woken, 3),
        [(first, StreamEvent::Started), (missing, StreamEvent::Failed { denied: false }), (second, StreamEvent::Started)]
    );
    assert_eq!(broker.streams(), 2);
    let (mut a, mut b) = (listener(&broker, first), listener(&broker, second));
    assert_eq!(a.rate(), 48_000);
    let peak = hear(&mut a, 4800).iter().fold(0.0f32, |p, s| p.max(s.abs()));
    assert!((0.2..0.26).contains(&peak), "{peak}");
    // Cerrar uno no toca al otro.
    broker.close(first);
    assert!(broker.running() && broker.share_here(first).is_none());
    silence(&mut a);
    hear(&mut b, 4800);
    // Con el ultimo se va el proceso, y con el la escritura.
    broker.close(second);
    assert!(!broker.running() && broker.streams() == 0);
    silence(&mut b);
    assert!(broker.poll().is_none() && broker.take_stream_events().is_empty());
}

#[test]
fn a_child_that_does_not_let_go_is_killed() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let (waker, woken) = waker();
    let long = Duration::from_secs(600);
    let mut broker = Broker::new(Source::Fake, Some(args("clinging_child_entry")));
    broker.set_deadlines(Deadlines { start_stall: long, start_cpu: long, read: long, close: Duration::from_secs(1) });
    let first = broker.open("micro-1", &waker).unwrap();
    let second = broker.open("micro-1", &waker).unwrap();
    events(&mut broker, &woken, 2);
    broker.close(first);
    assert_eq!(events(&mut broker, &woken, 1), [(second, StreamEvent::Ended)]);
    assert!(!broker.running());
}

#[test]
fn a_device_that_never_opens_fails() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let (waker, woken) = waker();
    let long = Duration::from_secs(600);
    let mut broker = Broker::new(Source::Fake, Some(args("mute_child_entry")));
    broker.set_deadlines(Deadlines { start_stall: long, start_cpu: long, read: Duration::from_secs(2), close: long });
    let stream = broker.open("micro-1", &waker).unwrap();
    assert_eq!(events(&mut broker, &woken, 1), [(stream, StreamEvent::Failed { denied: false })]);
    assert!(!broker.running() && broker.streams() == 0);
}

#[test]
fn crossing_child_entry() {
    // El aparato se desenchufa justo cuando se le manda cerrar: llegan las dos noticias.
    if sandbox::is_sandboxed_child() {
        let Ok(chan) = sandbox::child_channel(Limits { max_message: 4096, max_queued_bytes: 16 << 10, write_timeout: None, read_timeout: None }) else {
            std::process::exit(3);
        };
        let _ = chan.send(&FromCapture::Hello { version: CAPTURE_PROTOCOL_VERSION }.encode());
        while let Ok(bytes) = chan.recv() {
            match ToCapture::decode(&bytes) {
                Ok(ToCapture::Open { stream, .. }) => {
                    let _ = chan.send(&FromCapture::Started { stream }.encode());
                }
                Ok(ToCapture::Close { stream }) => {
                    let _ = chan.send(&FromCapture::Ended { stream }.encode());
                    let _ = chan.send(&FromCapture::Closed { stream }.encode());
                }
                _ => {}
            }
        }
    }
}

#[test]
fn an_end_that_crosses_a_close_costs_nothing() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let (waker, woken) = waker();
    let mut broker = Broker::new(Source::Fake, Some(args("crossing_child_entry")));
    let first = broker.open("micro-1", &waker).unwrap();
    let second = broker.open("micro-1", &waker).unwrap();
    events(&mut broker, &woken, 2);
    broker.close(first);
    let end = Instant::now() + Duration::from_secs(60);
    while broker.closing() > 0 {
        let _ = broker.poll();
        assert!(broker.running() && Instant::now() < end, "se perdio el proceso o la confirmacion");
        let _ = woken.recv_timeout(Duration::from_millis(50));
    }
    // El otro sigue, y del cerrado no se cuenta nada.
    let _ = broker.poll();
    assert!(broker.running() && broker.streams() == 1 && broker.take_stream_events().is_empty());
    broker.close(second);
    assert!(!broker.running());
}

/// Sesiones y su lista, con los documentos numerados.
struct Asked {
    sessions: Sessions<u8>,
    listing: Listing<u8>,
    woken: mpsc::Receiver<()>,
}

impl Asked {
    fn new() -> Asked {
        let (waker, woken) = waker();
        let listing = Listing::new(Broker::new(Source::Fake, Some(args("capture_child_entry"))), waker);
        Asked { sessions: Sessions::default(), listing, woken }
    }

    fn advance(&mut self) -> Vec<Act<u8>> {
        let _ = self.listing.poll(|_| (false, false));
        let select = |_, devices: &[Device], exact: &str, _: &str| match exact {
            "" => devices.iter().find(|d| d.kind == DeviceKind::AudioInput).cloned().ok_or(CaptureError::NotFound),
            _ => Err(CaptureError::Overconstrained),
        };
        self.sessions.advance(&mut self.listing, select)
    }

    /// Sondea hasta que haya algo que hacer.
    fn next(&mut self) -> Vec<Act<u8>> {
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            let acts = self.advance();
            if !acts.is_empty() {
                return acts;
            }
            assert!(Instant::now() < end, "sin noticias de las sesiones");
            let _ = self.woken.recv_timeout(Duration::from_millis(50));
        }
    }

    /// Lo lleva desde la pregunta hasta capturar: devuelve el flujo.
    fn open(&mut self, who: u8, request: u32) -> u32 {
        let asked = self.sessions.start(who, request, String::new(), String::new());
        let [Act::Ask { token, .. }] = asked[..] else { panic!("{asked:?}") };
        assert!(self.sessions.answer(token, true).is_empty());
        let mut acts = self.next();
        if let [Act::Indicate { token, .. }] = acts[..] {
            // Antes de que el indicador se vea no hay nada abierto.
            let _ = self.advance();
            assert_eq!(self.listing.broker().streams(), self.streams_of_others(who));
            assert!(self.sessions.indicated(token, true, &mut self.listing).is_empty());
            acts = self.next();
        }
        match acts[..] {
            [Act::Opened { stream, .. }] => stream,
            _ => panic!("{acts:?}"),
        }
    }

    fn streams_of_others(&self, who: u8) -> usize {
        (0..=u8::MAX).filter(|w| *w != who).map(|w| self.sessions.live(w).count()).sum()
    }
}

#[test]
fn one_question_and_nothing_opens_before_it_and_the_indicator() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let mut a = Asked::new();
    let asked = a.sessions.start(1, 1, String::new(), String::new());
    let [Act::Ask { token, .. }] = asked[..] else { panic!("{asked:?}") };
    // Las que llegan mientras tanto comparten la pregunta.
    assert!(a.sessions.start(1, 2, String::new(), String::new()).is_empty());
    let _ = a.advance();
    assert!(!a.listing.broker().running(), "sin permiso no se lanza nada");
    let refused = |request| Act::Failed { who: 1, request, error: CaptureError::NotAllowed };
    assert_eq!(a.sessions.answer(token, false), [refused(1), refused(2)]);
    assert!(a.sessions.answer(token, true).is_empty() && !a.listing.broker().running());

    // Indicador que no se puede mostrar: no se abre.
    let asked = a.sessions.start(1, 3, String::new(), String::new());
    let [Act::Ask { token, .. }] = asked[..] else { panic!("{asked:?}") };
    a.sessions.answer(token, true);
    let acts = a.next();
    let [Act::Indicate { token, .. }] = acts[..] else { panic!("{acts:?}") };
    assert_eq!(a.listing.broker().streams(), 0);
    assert_eq!(a.sessions.indicated(token, false, &mut a.listing), [refused(3)]);
    assert!(!a.sessions.indicating(|_| true));
    assert_eq!(a.listing.broker().streams(), 0);
    assert!(a.sessions.indicated(token, true, &mut a.listing).is_empty());

    // Un `deviceId` que no hay.
    let asked = a.sessions.start(1, 4, "otro".into(), String::new());
    let [Act::Ask { token, .. }] = asked[..] else { panic!("{asked:?}") };
    a.sessions.answer(token, true);
    assert_eq!(a.next(), [Act::Failed { who: 1, request: 4, error: CaptureError::Overconstrained }]);
}

#[test]
fn revoking_forgetting_and_stopping_stop_the_ring() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let mut a = Asked::new();
    let (first, second, third) = (a.open(1, 1), a.open(2, 2), a.open(3, 3));
    let mut rings: Vec<_> = [first, second, third].iter().map(|&s| listener(a.listing.broker(), s)).collect();
    for ring in &mut rings {
        hear(ring, 480);
    }
    // Revocar: acaba y se le dice.
    let acts = a.sessions.revoke(|who| who == 1, Some(&mut a.listing));
    assert_eq!(acts, [Act::Ended { who: 1, stream: first }, Act::Idle { who: 1 }]);
    silence(&mut rings[0]);
    hear(&mut rings[1], 480);
    // El documento ya no esta: se cierra sin decirle nada.
    assert_eq!(a.sessions.retain(|who| who != 2, Some(&mut a.listing)), [Act::Idle { who: 2 }]);
    silence(&mut rings[1]);
    hear(&mut rings[2], 480);
    // Otro documento no puede parar un flujo ajeno.
    assert!(a.sessions.stop(1, third, &mut a.listing).is_empty());
    assert_eq!(a.listing.broker().streams(), 1);
    assert_eq!(a.sessions.stop(3, third, &mut a.listing), [Act::Idle { who: 3 }]);
    silence(&mut rings[2]);
    assert!(!a.listing.broker().running());
}
