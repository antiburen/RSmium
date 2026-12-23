//! El hilo de un service worker, visto desde la pagina oculta que lo crea: lo arranca y le pasa la
//! corriente del navegador. Su global y su API son del area (`rsm-webapi-sw`, por `areas`).

use super::*;

/// Numero del hilo en su pagina: es el unico que crea, asi que el navegador ya lo sabe.
pub const SERVICE_WORKER_ID: u32 = 1;

/// Arranca el hilo del service worker con el script `url` en este documento, con su mensaje
/// `START`. Falso si no se pudo (sin servicios de hilos, o ya hay uno).
#[doc(hidden)] // interno de rsm-webapi
pub fn start_service_worker(cx: &Cx, rt: &mut Runtime, url: &str, module: bool, start: Vec<u8>) -> bool {
    let Some(services) = cx.host().thread_services() else { return false };
    let id = SERVICE_WORKER_ID;
    let now = cx.host().now();
    let mut slot = cx.wk.parent.borrow_mut();
    let p = slot.get_or_insert_with(|| new_parent(cx, services));
    if p.workers.contains_key(&id) {
        return false;
    }
    p.next = p.next.max(id);
    p.service = Some(id);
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
    let heap = WORKER_HEAP_BYTES;
    let init = Init {
        id,
        url: url.to_string(),
        name: String::new(),
        module,
        credentials: "same-origin".into(),
        languages: page.languages.clone(),
        time_origin: page.time_origin + now,
        cross_origin_isolated: false,
        data_blocked: page.data_blocked,
        time_zone: cx.wk.time_zone.borrow().clone(),
        origin: None,
        csp: page.scripts.policies.clone(),
        source: None,
        service: Some(start),
        heap,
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
    p.budget.heap.fetch_add(heap, Ordering::SeqCst);
    let budget = p.budget.clone();
    let spawned =
        std::thread::Builder::new().name("rsm-service-worker".into()).stack_size(WORKER_STACK_BYTES).spawn(move || (crate::areas::areas().worker_main)(init));
    if spawned.is_err() {
        budget.live.fetch_sub(1, Ordering::SeqCst);
        budget.heap.fetch_sub(heap, Ordering::SeqCst);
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

/// Excepcion sin capturar mientras el hilo de un service worker ejecuta su script principal: la
/// version no se instala.
pub(crate) fn note_uncaught(cx: &Cx) {
    if let Some(c) = child(cx).filter(|c| c.service && !c.started.get()) {
        c.failed.set(true);
    }
}
