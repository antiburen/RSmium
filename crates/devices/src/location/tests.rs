use super::fake::{FIX, Fake};
use super::*;
use rsm_url::Url;
use std::sync::{Arc, Mutex};

fn origin(url: &str) -> Origin {
    Url::parse(url).unwrap().origin()
}

#[test]
fn only_a_secure_document_inside_the_policy_may_ask() {
    let secure = origin("https://a.example/");
    let plain = origin("http://a.example/");
    let local = origin("http://127.0.0.1:8000/");
    assert_eq!(allowed(&secure, std::slice::from_ref(&secure), true), Ok(()));
    assert_eq!(allowed(&local, std::slice::from_ref(&local), true), Ok(()));
    assert_eq!(allowed(&plain, std::slice::from_ref(&plain), true), Err(LocationError::Insecure));
    // Un marco seguro dentro de una pagina que no lo es tampoco puede.
    assert_eq!(allowed(&secure, &[secure.clone(), plain.clone()], true), Err(LocationError::Insecure));
    assert_eq!(allowed(&secure, std::slice::from_ref(&secure), false), Err(LocationError::Policy));
    let opaque = Origin::new_opaque();
    assert_eq!(allowed(&opaque, std::slice::from_ref(&opaque), true), Err(LocationError::Denied));
    assert_eq!(allowed(&secure, &[secure.clone(), opaque], true), Err(LocationError::Denied));
}

type Reports = Arc<Mutex<Vec<(u64, Result<rsm_sys::location::Fix, Failure>)>>>;

/// La cuenta de peticiones con un proveedor manual; `reports` recoge lo que este dice.
struct Bench {
    location: Location,
    provider: Fake,
    reports: Reports,
    hidden: Vec<PageId>,
}

impl Bench {
    fn new() -> Bench {
        Bench { location: Location::default(), provider: Fake::manual(), reports: Arc::default(), hidden: Vec::new() }
    }

    fn update(&mut self) -> Vec<Out> {
        let reports = self.reports.clone();
        let hidden = self.hidden.clone();
        self.location.update(&|p| !hidden.contains(&p), Some(&self.provider as &dyn Provider), move |g, r| reports.lock().unwrap().push((g, r)));
        self.location.take_out()
    }

    /// El proveedor dice `result` por su suscripcion `watch`.
    fn say(&mut self, watch: usize, result: Result<rsm_sys::location::Fix, Failure>) -> Vec<Out> {
        self.provider.watches()[watch].report(result);
        let said = std::mem::take(&mut *self.reports.lock().unwrap());
        let hidden = self.hidden.clone();
        for (generation, result) in said {
            self.location.report(generation, result, &|p| !hidden.contains(&p));
        }
        self.update()
    }

    fn running(&self) -> bool {
        self.provider.watches().iter().any(|w| w.alive())
    }
}

fn request(page: PageId, id: u32, watch: bool) -> New {
    New { host: 7, page, top: page, doc: 1, id, watch, high_accuracy: false, max_age: Duration::ZERO }
}

fn events(out: &[Out]) -> Vec<(PageId, DeviceEvent)> {
    out.iter().map(|&(_, page, _, ref event)| (page, event.clone())).collect()
}

fn positions(out: &[Out]) -> Vec<(PageId, u32)> {
    out.iter().filter_map(|(_, page, _, e)| if let DeviceEvent::Position { id, .. } = e { Some((*page, *id)) } else { None }).collect()
}

fn failures(out: &[Out]) -> Vec<(u32, LocationError)> {
    out.iter().filter_map(|(_, _, _, e)| if let DeviceEvent::LocationFailed { id, error } = e { Some((*id, *error)) } else { None }).collect()
}

/// Sin contestar a la pregunta no se arranca el proveedor ni se dice nada; una sola pregunta por
/// pestana.
#[test]
fn nothing_happens_before_the_permission() {
    let mut b = Bench::new();
    let token = b.location.add(request(1, 1, false)).unwrap();
    assert_eq!(b.location.add(request(1, 2, true)), None);
    assert_ne!(b.location.add(request(2, 1, false)), Some(token));
    // Un numero repetido no es otra peticion.
    assert_eq!(b.location.add(request(1, 1, false)), None);
    assert!(b.update().is_empty() && !b.running() && b.location.changed_users().is_empty());
    // Una respuesta a una pregunta que nadie hizo no concede nada.
    b.location.decide(token + 100, true);
    assert!(b.update().is_empty() && !b.running());
}

#[test]
fn a_refusal_answers_every_request_of_the_question() {
    let mut b = Bench::new();
    let token = b.location.add(request(1, 1, false)).unwrap();
    b.location.add(request(1, 2, true));
    b.location.decide(token, false);
    let out = b.update();
    assert_eq!(failures(&out), [(1, LocationError::Denied), (2, LocationError::Denied)]);
    assert!(b.location.is_empty() && !b.running());
}

#[test]
fn one_shots_end_with_their_position_and_watches_go_on() {
    let mut b = Bench::new();
    let token = b.location.add(request(1, 1, false)).unwrap();
    b.location.add(request(1, 2, true));
    b.location.decide(token, true);
    let out = b.update();
    assert_eq!(events(&out), [(1, DeviceEvent::Locating { id: 1 }), (1, DeviceEvent::Locating { id: 2 })]);
    assert_eq!(b.location.changed_users(), [(1, true)]);
    assert_eq!(positions(&b.say(0, Ok(FIX))), [(1, 1), (1, 2)]);
    assert_eq!(positions(&b.say(0, Ok(FIX))), [(1, 2)]);
    // Con el proveedor en marcha, una nueva recibe la que ya hay.
    let token = b.location.add(request(1, 3, false)).unwrap();
    b.location.decide(token, true);
    assert_eq!(positions(&b.update()), [(1, 3)]);
    // Otra pagina no puede parar la de esta.
    b.location.stop(2, 1, 2);
    b.location.stop(1, 2, 2);
    b.update();
    assert!(b.running());
    b.location.stop(1, 1, 2);
    assert!(b.update().is_empty() && !b.running());
    assert_eq!(b.location.changed_users(), [(1, false)]);
}

/// El proveedor solo esta en marcha para lo que se ve, y lo oculto no recibe nada.
#[test]
fn hidden_tabs_get_nothing_until_they_are_seen() {
    let mut b = Bench::new();
    b.hidden = vec![1];
    let token = b.location.add(request(1, 1, true)).unwrap();
    b.location.decide(token, true);
    assert!(b.update().is_empty() && !b.running());
    b.hidden.clear();
    assert_eq!(events(&b.update()), [(1, DeviceEvent::Locating { id: 1 })]);
    assert!(b.running());
    b.hidden = vec![1];
    assert!(b.update().is_empty() && !b.running());
    // Lo que la suscripcion soltada diga tarde no llega a nadie.
    b.hidden.clear();
    b.update();
    assert!(positions(&b.say(0, Ok(FIX))).is_empty());
    assert_eq!(positions(&b.say(1, Ok(FIX))), [(1, 1)]);
}

/// `maximumAge`: con el proveedor parado solo vale una posicion no mas vieja de lo pedido.
#[test]
fn a_known_position_is_reused_only_if_young_enough() {
    let mut b = Bench::new();
    let token = b.location.add(request(1, 1, false)).unwrap();
    b.location.decide(token, true);
    b.update();
    assert_eq!(positions(&b.say(0, Ok(FIX))), [(1, 1)]);
    assert!(!b.running());
    for (id, max_age, known) in [(2, Duration::ZERO, false), (3, Duration::from_secs(3600), true)] {
        let token = b.location.add(New { max_age, ..request(1, id, false) }).unwrap();
        b.location.decide(token, true);
        assert_eq!(!positions(&b.update()).is_empty(), known, "{id}");
    }
}

#[test]
fn high_accuracy_restarts_the_provider() {
    let mut b = Bench::new();
    let token = b.location.add(request(1, 1, true)).unwrap();
    b.location.decide(token, true);
    b.update();
    let token = b.location.add(New { high_accuracy: true, ..request(1, 2, true) }).unwrap();
    b.location.decide(token, true);
    b.update();
    let watches = b.provider.watches();
    assert_eq!(watches.iter().map(|w| (w.high_accuracy, w.alive())).collect::<Vec<_>>(), [(false, false), (true, true)]);
}

#[test]
fn a_failing_provider_ends_one_shots_and_a_denial_ends_everything() {
    let mut b = Bench::new();
    let token = b.location.add(request(1, 1, false)).unwrap();
    b.location.add(request(1, 2, true));
    b.location.decide(token, true);
    b.update();
    assert_eq!(failures(&b.say(0, Err(Failure::Unavailable))), [(1, LocationError::Unavailable), (2, LocationError::Unavailable)]);
    assert!(!b.location.is_empty() && b.running());
    assert_eq!(failures(&b.say(0, Err(Failure::Denied))), [(2, LocationError::Denied)]);
    assert!(b.location.is_empty() && !b.running());
}

#[test]
fn revoking_and_closing_stop_the_provider() {
    let mut b = Bench::new();
    for page in [1, 2] {
        let token = b.location.add(request(page, 1, true)).unwrap();
        b.location.decide(token, true);
    }
    b.update();
    b.location.revoke(&|page| page == 1);
    assert_eq!(failures(&b.update()), [(1, LocationError::Denied)]);
    assert!(b.running());
    b.location.retain(|_, page| page != 2);
    assert!(b.update().is_empty() && !b.running() && b.location.is_empty());
}

/// Un renderer que no respeta sus topes solo consigue fallos.
#[test]
fn requests_per_page_are_limited() {
    let mut b = Bench::new();
    for id in 0..MAX_PER_PAGE as u32 {
        b.location.add(request(1, id, true));
    }
    assert!(b.update().is_empty());
    assert_eq!(b.location.add(request(1, 1000, true)), None);
    assert_eq!(failures(&b.update()), [(1000, LocationError::Unavailable)]);
    assert!(b.location.add(request(2, 1, true)).is_some());
}
