//! Hilo de un worker dedicado: crea su ventana (`Window`) y atiende su bucle de eventos. Lo
//! arranca `worker` por el enganche `worker_main` (ver `areas`).

use crate::host::Destination;
use crate::worker::*;
use rsm_js::Value;
use rsm_url::Url;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

pub(crate) fn thread_main(init: Init) {
    let _guard = ExitGuard {
        id: init.id,
        heap: init.heap,
        budget: init.budget.clone(),
        pending: init.pending.clone(),
        up: init.up.clone(),
        services: init.services.clone(),
    };
    let child = Rc::new(Child {
        id: init.id,
        up: init.up,
        down: init.down,
        shared: init.shared,
        pending: init.pending,
        services: init.services,
        next_req: Cell::new(0),
        deferred: RefCell::default(),
        module: init.module,
        name: init.name,
        closing: Cell::new(false),
        started: Cell::new(false),
        canvas_budget: init.canvas_budget,
    });
    if child.closing() {
        return;
    }
    let host = WorkerHost { child: child.clone(), start: Instant::now() };
    let options = crate::WindowOptions {
        url: init.url.clone(),
        referrer: String::new(),
        content_type: "text/html".into(),
        charset: "UTF-8".into(),
        languages: init.languages,
        limits: rsm_js::Limits { heap_bytes: init.heap, ..rsm_js::Limits::default() },
        task_time_limit: WORKER_TASK_TIME,
        csp: Vec::new(),
        cookies_allowed: false,
        time_origin: init.time_origin,
        origin: init.origin,
        canvas_noise: init.canvas_noise,
        ..crate::WindowOptions::default()
    };
    // Las redirecciones del script principal cumplen el `worker-src` de quien lo creo.
    let worker_lists = crate::csp::policy_lists(&init.csp, crate::csp::WORKER);
    let mut w = match crate::Window::new_worker(Box::new(host), options, child.clone(), init.csp) {
        Ok(w) => w,
        Err(e) => {
            child.send(Up::LoadError(format!("The worker could not be started: {e}")));
            return;
        }
    };
    w.runtime().set_timezone(&init.time_zone);
    if let Ok(mut g) = child.shared.interrupt.lock() {
        *g = Some(w.runtime().interrupt_handle());
    }
    if child.closing() {
        return;
    }
    // Script principal.
    let url = Url::parse(&init.url).ok();
    let credentials = init.credentials;
    if child.module {
        let src = init.source.map(|b| crate::scripts::decode(&b, None, None));
        w.run(move |cx, rt| match (src, url) {
            (Some(s), Some(u)) => crate::modules::start_worker_inline(cx, rt, &s, u),
            (None, Some(u)) => crate::modules::start_worker(cx, rt, &u, credentials == "include"),
            _ => load_failed(cx, "The worker script URL is invalid."),
        });
    } else {
        let src = match init.source {
            Some(b) => Ok(crate::scripts::decode(&b, None, None)),
            None => fetch_sync(&child, &init.url, Destination::Script, ("same-origin", &credentials), true, worker_lists),
        };
        match src {
            Ok(s) => {
                let name = init.url.clone();
                w.run(move |cx, rt| {
                    let _ = crate::scripts::run_source(cx, rt, &s, &name);
                });
                child.started.set(true);
            }
            Err(Some(msg)) => {
                child.send(Up::LoadError(msg));
                return;
            }
            Err(None) => return,
        }
    }
    event_loop(&mut w, &child);
}

/// Bucle de eventos del worker.
fn event_loop(w: &mut crate::Window, child: &Rc<Child>) {
    let mut held: VecDeque<Down> = VecDeque::new();
    loop {
        if child.closing() {
            return;
        }
        // Lo que llego: primero lo aplazado, luego el canal.
        let mut inbox: Vec<Down> = child.deferred.borrow_mut().drain(..).collect();
        if child.started.get() {
            inbox.extend(held.drain(..));
        }
        while let Ok(m) = child.down.try_recv() {
            inbox.push(m);
            if inbox.len() >= 256 {
                break;
            }
        }
        for m in inbox {
            if child.closing() {
                return;
            }
            match m {
                Down::Terminate => return,
                Down::Message(items, size) => {
                    if !child.started.get() {
                        held.push_back(Down::Message(items, size));
                        continue;
                    }
                    child.shared.down_bytes.fetch_sub(size, Ordering::SeqCst);
                    child.shared.down_count.fetch_sub(1, Ordering::SeqCst);
                    w.run(move |cx, rt| {
                        let g = rt.global_object();
                        let r = match deserialize_ports(cx, rt, items) {
                            Ok((v, ports)) => crate::eventloop::deliver_message_ports(cx, rt, g, v, "", Value::NULL, &ports),
                            Err(e) if cx.is_term(e) => Err(e),
                            Err(_) => crate::events::fire_at(cx, rt, g, "messageerror", false, false).map(|_| ()),
                        };
                        let _ = r;
                    });
                }
                Down::Port(target, items, size) => {
                    if !child.started.get() {
                        held.push_back(Down::Port(target, items, size));
                        continue;
                    }
                    child.shared.down_bytes.fetch_sub(size, Ordering::SeqCst);
                    child.shared.down_count.fetch_sub(1, Ordering::SeqCst);
                    w.run(move |cx, rt| {
                        let _ = port_incoming(cx, rt, target, items);
                    });
                }
                Down::Head(id, head) => w.fetch_response(id, &head),
                Down::Timing(id, t) => w.resource_timing(id, &t),
                Down::Body(id, b) => w.body_timing(id, &b),
                Down::Data(id, data) => w.fetch_data(id, &data),
                Down::Done(id, ok) => w.fetch_finished(id, ok),
                Down::Idb(data) => w.idb_message(0, &data),
                Down::Cache(data) => w.cache_message(0, &data),
                Down::Ws(id, n) => w.ws_notice(id, n),
            }
        }
        if child.closing() {
            return;
        }
        if child.module && !child.started.get() {
            let ran = w.run(|cx, rt| crate::modules::run_worker_main(cx, rt).unwrap_or(true)).unwrap_or(true);
            if ran {
                child.started.set(true);
                continue;
            }
        }
        w.run_tasks(16);
        if child.closing() {
            return;
        }
        // Espera hasta el proximo temporizador o mensaje.
        let wait = match w.next_wakeup() {
            Some(t) => {
                let now = w.now_ms();
                Duration::from_secs_f64(((t - now).max(0.0) / 1000.0).min(3600.0))
            }
            None => Duration::from_secs(3600),
        };
        if wait.is_zero() || !child.deferred.borrow().is_empty() {
            continue;
        }
        if !held.is_empty() && child.started.get() {
            continue;
        }
        match child.down.recv_timeout(wait) {
            Ok(m) => child.deferred.borrow_mut().push_back(m),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}
