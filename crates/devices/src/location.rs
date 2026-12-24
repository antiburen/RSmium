//! `navigator.geolocation`: las comprobaciones de quien pide ([`allowed`]), las peticiones sin
//! acabar y la suscripcion al proveedor ([`Location`]). El proveedor solo esta en marcha mientras
//! alguna peticion concedida este a la vista.

#[cfg(any(test, feature = "pruebas"))]
pub mod fake;
#[cfg(test)]
mod tests;

use rsm_protocol::devices::{DeviceEvent, Fix, LocationError};
use rsm_protocol::{DocumentId, PageId, RequestId};
use rsm_sys::location::{Failure, Provider, Subscription};
use rsm_url::Origin;
use std::time::{Duration, Instant};

/// Peticiones sin acabar de un documento (la API web admite las mismas) y de todos a la vez.
pub const MAX_PER_PAGE: usize = 64;
pub const MAX_TOTAL: usize = 1024;

/// Una peticion que acaba de llegar.
#[derive(Clone, Copy)]
pub struct New {
    pub host: u32,
    pub page: PageId,
    /// Su pestana.
    pub top: PageId,
    pub doc: DocumentId,
    pub id: u32,
    pub watch: bool,
    pub high_accuracy: bool,
    pub max_age: Duration,
}

struct Request {
    new: New,
    /// Esperando el permiso, la pregunta que lo decidira; `None`, concedida.
    asking: Option<RequestId>,
    /// Ya se le dijo que esta concedida (con la pestana a la vista).
    announced: bool,
}

struct Watching {
    high_accuracy: bool,
    generation: u64,
    _subscription: Box<dyn Subscription>,
}

/// Lo que hay que mandar a un renderer: su proceso, su pagina, su documento y la novedad.
pub type Out = (u32, PageId, DocumentId, DeviceEvent);

#[derive(Default)]
pub struct Location {
    requests: Vec<Request>,
    last_token: RequestId,
    watching: Option<Watching>,
    /// Cuantas veces se ha arrancado el proveedor: distingue las posiciones de una suscripcion
    /// anterior.
    generation: u64,
    /// La ultima posicion, cuando llego y de que suscripcion.
    last: Option<(Fix, Instant, u64)>,
    /// Pestanas de las que se dijo a la interfaz que estan usando la ubicacion.
    in_use: Vec<PageId>,
    out: Vec<Out>,
}

/// Si un documento de `origin`, contenido en los de `ancestors`, puede pedir la ubicacion. Lo del
/// permiso viene despues.
pub fn allowed(origin: &Origin, ancestors: &[Origin], in_policy: bool) -> Result<(), LocationError> {
    // Contexto seguro: el documento y todo lo que lo contiene.
    if ancestors.iter().any(|o| !o.is_opaque() && !o.is_potentially_trustworthy()) {
        return Err(LocationError::Insecure);
    }
    // Uno opaco (aislado) no tiene permisos.
    if origin.is_opaque() || ancestors.iter().any(Origin::is_opaque) {
        return Err(LocationError::Denied);
    }
    if !in_policy {
        return Err(LocationError::Policy);
    }
    Ok(())
}

fn fix(f: rsm_sys::location::Fix) -> Fix {
    Fix {
        latitude: f.latitude,
        longitude: f.longitude,
        accuracy: f.accuracy,
        altitude: f.altitude,
        altitude_accuracy: f.altitude_accuracy,
        heading: f.heading,
        speed: f.speed,
        timestamp_ms: f.timestamp_ms,
    }
}

impl Location {
    pub fn is_empty(&self) -> bool {
        self.requests.is_empty()
    }

    pub fn watching(&self) -> bool {
        self.watching.is_some()
    }

    pub fn take_out(&mut self) -> Vec<Out> {
        std::mem::take(&mut self.out)
    }

    fn tell(&mut self, to: &New, event: DeviceEvent) {
        self.out.push((to.host, to.page, to.doc, event));
    }

    pub fn refuse(&mut self, request: &New, error: LocationError) {
        self.tell(request, DeviceEvent::LocationFailed { id: request.id, error });
    }

    fn known(&self, page: PageId, doc: DocumentId, id: u32) -> bool {
        self.requests.iter().any(|r| r.new.page == page && r.new.doc == doc && r.new.id == id)
    }

    /// Apunta una peticion de un documento que puede pedir. Si hace falta preguntar a la interfaz
    /// (no hay ya una pregunta de su pestana), da el numero de la pregunta.
    pub fn add(&mut self, new: New) -> Option<RequestId> {
        if self.known(new.page, new.doc, new.id) {
            return None;
        }
        let of_page = self.requests.iter().filter(|r| r.new.page == new.page).count();
        if of_page >= MAX_PER_PAGE || self.requests.len() >= MAX_TOTAL {
            self.refuse(&new, LocationError::Unavailable);
            return None;
        }
        let open = self.requests.iter().find(|r| r.asking.is_some() && r.new.top == new.top).and_then(|r| r.asking);
        let token = open.unwrap_or_else(|| {
            self.last_token = self.last_token.wrapping_add(1);
            self.last_token
        });
        self.requests.push(Request { new, asking: Some(token), announced: false });
        open.is_none().then_some(token)
    }

    /// El documento ya no quiere la peticion `id`.
    pub fn stop(&mut self, page: PageId, doc: DocumentId, id: u32) {
        self.requests.retain(|r| !(r.new.page == page && r.new.doc == doc && r.new.id == id));
    }

    pub fn decide(&mut self, token: RequestId, granted: bool) {
        let mut refused = Vec::new();
        self.requests.retain_mut(|r| {
            if r.asking != Some(token) {
                return true;
            }
            r.asking = None;
            if !granted {
                refused.push(r.new);
            }
            granted
        });
        for r in refused {
            self.refuse(&r, LocationError::Denied);
        }
    }

    /// Las concedidas de las paginas que cumplan `revoked` se quedan sin permiso.
    pub fn revoke(&mut self, revoked: &dyn Fn(PageId) -> bool) {
        let mut gone = Vec::new();
        self.requests.retain(|r| {
            let out = r.asking.is_none() && revoked(r.new.page);
            if out {
                gone.push(r.new);
            }
            !out
        });
        for r in gone {
            self.refuse(&r, LocationError::Denied);
        }
    }

    /// Deja las peticiones cuyo proceso y pagina cumplan `keep`.
    pub fn retain(&mut self, keep: impl Fn(u32, PageId) -> bool) {
        self.requests.retain(|r| keep(r.new.host, r.new.page));
    }

    /// Atiende a las concedidas que ya se ven (`visible`) y pone el proveedor en marcha o lo para.
    /// `report` recibe, desde el hilo del proveedor, el numero de la suscripcion y lo que diga.
    pub fn update(
        &mut self,
        visible: &dyn Fn(PageId) -> bool,
        provider: Option<&dyn Provider>,
        report: impl Fn(u64, Result<rsm_sys::location::Fix, Failure>) + Send + Sync + 'static,
    ) {
        let now = Instant::now();
        let current = self.watching.as_ref().map(|w| w.generation);
        let last = self.last.as_ref();
        let out = &mut self.out;
        self.requests.retain_mut(|r| {
            if r.asking.is_some() || r.announced || !visible(r.new.page) {
                return true;
            }
            r.announced = true;
            let New { host, page, doc, id, watch, max_age, .. } = r.new;
            out.push((host, page, doc, DeviceEvent::Locating { id }));
            // Vale la que ya se tiene si el proveedor sigue en marcha (es la de ahora) o si no es
            // mas vieja de lo que pide la pagina.
            let known = last.filter(|&&(_, at, generation)| current == Some(generation) || now.duration_since(at) < max_age);
            let Some((fix, ..)) = known else { return true };
            out.push((host, page, doc, DeviceEvent::Position { id, fix: fix.clone() }));
            watch
        });
        let mut wanted = None;
        for r in &self.requests {
            if r.asking.is_none() && visible(r.new.page) {
                wanted = Some(wanted.unwrap_or(false) || r.new.high_accuracy);
            }
        }
        let Some((high_accuracy, provider)) = wanted.zip(provider) else {
            self.watching = None;
            return;
        };
        if self.watching.as_ref().is_some_and(|w| w.high_accuracy == high_accuracy) {
            return;
        }
        self.watching = None;
        self.generation += 1;
        let generation = self.generation;
        let subscription = provider.watch(high_accuracy, Box::new(move |result| report(generation, result)));
        self.watching = Some(Watching { high_accuracy, generation, _subscription: subscription });
    }

    /// Lo que dice el proveedor de la suscripcion `generation`.
    pub fn report(&mut self, generation: u64, result: Result<rsm_sys::location::Fix, Failure>, visible: &dyn Fn(PageId) -> bool) {
        if self.watching.as_ref().is_none_or(|w| w.generation != generation) {
            return;
        }
        let result = result.map(fix).map_err(|e| match e {
            Failure::Denied => LocationError::Denied,
            Failure::Unavailable => LocationError::Unavailable,
        });
        if let Ok(fix) = &result {
            self.last = Some((fix.clone(), Instant::now(), generation));
        }
        let out = &mut self.out;
        self.requests.retain(|r| {
            if r.asking.is_some() || !r.announced || !visible(r.new.page) {
                return true;
            }
            let New { host, page, doc, id, watch, .. } = r.new;
            let (event, stays) = match &result {
                Ok(fix) => (DeviceEvent::Position { id, fix: fix.clone() }, watch),
                // Sin permiso del sistema se acaban tambien las que vigilan.
                Err(error) => (DeviceEvent::LocationFailed { id, error: *error }, watch && *error != LocationError::Denied),
            };
            out.push((host, page, doc, event));
            stays
        });
    }

    /// Las pestanas que empiezan (`true`) o dejan (`false`) de usar la ubicacion desde la ultima
    /// vez.
    pub fn changed_users(&mut self) -> Vec<(PageId, bool)> {
        let mut now: Vec<PageId> = Vec::new();
        for r in &self.requests {
            if r.asking.is_none() && !now.contains(&r.new.top) {
                now.push(r.new.top);
            }
        }
        let mut changes: Vec<(PageId, bool)> = self.in_use.iter().filter(|p| !now.contains(p)).map(|&p| (p, false)).collect();
        changes.extend(now.iter().filter(|p| !self.in_use.contains(p)).map(|&p| (p, true)));
        self.in_use = now;
        changes
    }
}
