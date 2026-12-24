use super::fake::Fake;
use super::*;
use std::sync::mpsc::Receiver;

type Heard = (u8, u64, Said);

struct Rig {
    sensing: Sensing,
    fake: Fake,
    heard: Receiver<Heard>,
    report: std::sync::Arc<dyn Fn(u8, u64, Said) + Send + Sync>,
}

const PAGE: PageId = 1;
const DOC: DocumentId = 7;
const ACCEL: u8 = 0;

fn rig() -> Rig {
    let (send, heard) = std::sync::mpsc::channel();
    let report = std::sync::Arc::new(move |k, g, s| {
        let _ = send.send((k, g, s));
    });
    Rig { sensing: Sensing::default(), fake: Fake::default(), heard, report }
}

impl Rig {
    fn update(&mut self, visible: bool) {
        let sensors: Arc<dyn Sensors> = Arc::new(self.fake.clone());
        let report = self.report.clone();
        self.sensing.update(&|_| visible, Some(&sensors), move |k, g, s| report(k, g, s));
    }

    /// Lo siguiente que dice el hilo (el tope solo protege de una prueba colgada).
    fn hear(&mut self) {
        let (kind, generation, said) = self.heard.recv_timeout(Duration::from_secs(60)).unwrap();
        self.sensing.sample(kind, generation, said);
    }

    fn told(&mut self) -> Vec<DeviceEvent> {
        self.sensing.take_out().into_iter().map(|o| o.3).collect()
    }
}

#[test]
fn nothing_is_opened_until_someone_on_screen_asks() {
    let mut r = rig();
    r.fake.set(Kind::Accelerometer, Reading { x: 0.04, y: -0.06, z: 9.8123, w: 0.0 });
    r.update(true);
    assert!(r.fake.open().is_empty());
    r.sensing.want(1, PAGE, DOC, ACCEL, 100);
    r.update(false);
    assert!(r.fake.open().is_empty());
    r.update(true);
    r.hear();
    assert_eq!(r.fake.open(), [Kind::Accelerometer]);
    r.update(true);
    // Redondeado a 0,1 antes de salir del navegador.
    let DeviceEvent::Sensed { kind: ACCEL, available: true, x, y, z, .. } = r.told()[0] else { panic!() };
    assert_eq!([x, y], [0.0, -0.1]);
    assert!((z - 9.8).abs() < 1e-9, "{z}");
    // Oculta se cierra; y sin quien lo quiera tambien.
    r.update(false);
    r.sensing.want(1, PAGE, DOC, ACCEL, 0);
    r.update(true);
    assert!(r.sensing.is_empty());
}

#[test]
fn a_missing_sensor_is_told_once() {
    let mut r = rig();
    r.sensing.want(1, PAGE, DOC, 1, 16);
    r.update(true);
    r.hear();
    r.update(true);
    r.update(true);
    let said = r.told();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(matches!(said[0], DeviceEvent::Sensed { kind: 1, available: false, .. }));
    // Quien vuelve a pedirlo vuelve a saberlo.
    r.sensing.want(1, PAGE, DOC, 1, 16);
    r.update(true);
    assert_eq!(r.told().len(), 1);
}

#[test]
fn no_more_readings_than_sixty_a_second() {
    let mut r = rig();
    r.sensing.want(1, PAGE, DOC, ACCEL, 1);
    r.fake.set(Kind::Accelerometer, Reading::default());
    r.update(true);
    r.hear();
    let start = Instant::now();
    let mut sent = 0;
    for ms in 0..1000 {
        r.sensing.tell(&|_| true, start + Duration::from_millis(ms));
        sent += r.told().len();
    }
    assert!((55..=62).contains(&sent), "{sent}");
}

#[test]
fn only_what_its_document_keeps_is_read() {
    let mut r = rig();
    r.sensing.want(1, PAGE, DOC, ACCEL, 100);
    r.sensing.want(2, 2, DOC, ACCEL, 100);
    r.sensing.retain(|host, _| host == 2);
    r.sensing.want(1, PAGE, DOC, 9, 100);
    assert!(!r.sensing.is_empty());
    r.sensing.retain(|_, page| page != 2);
    assert!(r.sensing.is_empty());
}
