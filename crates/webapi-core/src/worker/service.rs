//! El hilo de una pagina oculta, visto desde ella: el de un service worker o el de un
//! `SharedWorker`. Lo arranca y le pasa lo que manda el navegador. El global y la API de un service
//! worker son del area (`rsm-webapi-sw`, por `areas`).

use super::*;

/// Numero del hilo en su pagina: es el unico que crea, asi que el navegador ya lo sabe.
pub const SERVICE_WORKER_ID: u32 = 1;

/// Arranca el hilo del service worker con el script `url` en este documento, con su mensaje
/// `START`. Falso si no se pudo (sin servicios de hilos, o ya hay uno).
#[doc(hidden)] // interno de rsm-webapi
pub fn start_service_worker(cx: &Cx, rt: &mut Runtime, url: &str, module: bool, start: Vec<u8>) -> bool {
    start_hidden(cx, rt, Start { url, name: "", module, credentials: "same-origin", service: Some(start), source: None })
}

/// Arranca el hilo del `SharedWorker` de esta pagina oculta. Falso si no se pudo.
#[doc(hidden)] // interno de rsm-webapi
pub fn start_shared_worker(cx: &Cx, rt: &mut Runtime, url: &str, name: &str, module: bool, credentials: &str, source: Option<Vec<u8>>) -> bool {
    // Uno `data:` se decodifica aqui; de un `blob:` llegan sus bytes, que viven en quien lo creo.
    let source = match source {
        None if url.starts_with("data:") => {
            let decoded = rsm_url::Url::parse(url).ok().and_then(|u| crate::net::local_response(cx, rt, &u).ok().flatten());
            let Some((bytes, _)) = decoded else { return false };
            Some(bytes)
        }
        None if url.starts_with("blob:") => return false,
        s => s,
    };
    start_hidden(cx, rt, Start { url, name, module, credentials, service: None, source })
}

/// Otro documento se conecta al `SharedWorker` de esta pagina oculta, por el puerto `port` (su
/// par, `peer`, esta en el).
#[doc(hidden)] // interno de rsm-webapi
pub fn shared_connect(cx: &Cx, port: u64, peer: u64) {
    let mut slot = cx.wk.parent.borrow_mut();
    let Some(p) = slot.as_mut() else { return };
    let Some(id) = p.shared_thread else { return };
    let Some(h) = p.workers.get(&id) else { return };
    let _ = h.down.send(Down::Connect(port, peer));
    p.owners.insert(port, id);
    cx.wk.outside.borrow_mut().insert(peer);
}

/// El unico hilo de una pagina oculta: el de un service worker (con su `service`) o el de un
/// `SharedWorker`.
struct Start<'a> {
    url: &'a str,
    name: &'a str,
    module: bool,
    credentials: &'a str,
    service: Option<Vec<u8>>,
    /// El script ya obtenido (`blob:` y `data:`).
    source: Option<Vec<u8>>,
}

fn start_hidden(cx: &Cx, rt: &mut Runtime, start: Start) -> bool {
    let Some(services) = cx.host().thread_services() else { return false };
    let id = SERVICE_WORKER_ID;
    let now = cx.host().now();
    let mut slot = cx.wk.parent.borrow_mut();
    let p = slot.get_or_insert_with(|| new_parent(cx, services));
    if p.workers.contains_key(&id) {
        return false;
    }
    p.next = p.next.max(id);
    let shared_worker = start.service.is_none();
    if shared_worker {
        p.shared_thread = Some(id);
    } else {
        p.service = Some(id);
    }
    let (dtx, drx) = wait::channel();
    let shared = Arc::new(Shared {
        closing: AtomicBool::new(false),
        interrupt: Mutex::new(None),
        up_bytes: AtomicUsize::new(0),
        up_count: AtomicUsize::new(0),
        media_times: AtomicUsize::new(0),
        busy: AtomicBool::new(true),
    });
    let page = cx.page.borrow();
    let init = Init {
        id,
        url: start.url.to_string(),
        name: start.name.to_string(),
        module: start.module,
        credentials: start.credentials.to_string(),
        languages: page.languages.clone(),
        time_origin: page.time_origin + now,
        cross_origin_isolated: false,
        data_blocked: page.data_blocked,
        time_zone: cx.wk.time_zone.borrow().clone(),
        origin: None,
        csp: page.scripts.policies.clone(),
        source: start.source,
        service: start.service,
        shared_worker,
        up: p.tx.clone(),
        down: drx,
        wake: dtx.clone(),
        shared: shared.clone(),
        budget: p.budget.clone(),
        on_screen: cx.wk.on_screen.clone(),
        pending: p.pending.clone(),
        services: p.services.clone(),
        canvas_budget: cx.cv.budget(),
        canvas_noise: !cx.cv.no_noise.get(),
        budget_clock: rt.budget_clock(),
    };
    drop(page);
    p.budget.live.fetch_add(1, Ordering::SeqCst);
    let budget = p.budget.clone();
    let spawned =
        std::thread::Builder::new().name("rsm-hidden-worker".into()).stack_size(WORKER_STACK_BYTES).spawn(move || (crate::areas::areas().worker_main)(init));
    if spawned.is_err() {
        budget.live.fetch_sub(1, Ordering::SeqCst);
        return false;
    }
    // Sin objeto `Worker`: nada de lo suyo se entrega a un script de la pagina ni lo recoge el GC.
    p.workers.insert(id, Handle { down: dtx, shared, obj: None, val: Value::UNDEFINED, data: u64::MAX });
    true
}

/// Corriente del navegador para el hilo `id`.
#[doc(hidden)] // interno de rsm-webapi
pub fn sw_to_worker(cx: &Cx, id: u32, data: &[u8]) {
    if let Some(h) = cx.wk.parent.borrow().as_ref().and_then(|p| p.workers.get(&id)) {
        let _ = h.down.send(Down::Sw(data.to_vec()));
    }
}

/// Los bytes de un mensaje de service worker y los puertos que lleva, que dejan de estar aqui.
#[doc(hidden)] // interno de rsm-webapi
pub fn sw_export(cx: &Cx, mut items: Vec<Item>, max: usize) -> Result<(Vec<u8>, Vec<(u64, u64)>), &'static str> {
    let Some(c) = child(cx) else { return export(cx, 0, items, max) };
    crate::message::materialize(cx, &mut items)?;
    let (data, ports) = crate::message::encode(&items, max)?;
    if !ports.is_empty() {
        // La ventana lleva la cuenta; va delante del mensaje.
        c.send(Up::Exported(ports.clone()));
    }
    Ok((data, ports))
}

/// Antes de un mensaje de service worker que trae los puertos `ports` al contexto `ctx` (0, esta
/// ventana).
#[doc(hidden)] // interno de rsm-webapi
pub fn sw_ports_arrive(cx: &Cx, ctx: u32, ports: &[(u64, u64)]) {
    let mut slot = cx.wk.parent.borrow_mut();
    for &(id, peer) in ports {
        cx.wk.outside.borrow_mut().insert(peer);
        if let Some(p) = slot.as_mut() {
            p.owners.insert(id, ctx);
        }
    }
    let ids = ports.iter().map(|p| p.0);
    if ctx == 0 {
        for id in ids {
            cx.wk.transit.borrow_mut().entry(id).or_default();
        }
    } else if let Some(h) = slot.as_ref().and_then(|p| p.workers.get(&ctx)) {
        let _ = h.down.send(Down::Expect(ids.collect()));
    }
}

/// En un hilo: los puertos `ids` vienen dentro de un mensaje que aun no se leyo.
#[doc(hidden)] // interno de rsm-webapi
pub fn expect_ports(cx: &Cx, ids: &[u64]) {
    for &id in ids {
        cx.wk.transit.borrow_mut().entry(id).or_default();
    }
}

/// Excepcion sin capturar mientras el hilo de un service worker ejecuta su script principal: la
/// version no se instala.
pub(crate) fn note_uncaught(cx: &Cx) {
    if let Some(c) = child(cx).filter(|c| c.service && !c.started.get()) {
        c.failed.set(true);
    }
}
