//! Bucle de eventos: tareas, temporizadores, `requestAnimationFrame`,
//! `requestIdleCallback`, `queueMicrotask`, `MessageChannel`, `postMessage`,
//! `structuredClone` y `AbortController`/`AbortSignal`.

use crate::bind::*;
use crate::cx::{Cx, Res, UNDEF};
use crate::events::{self, Tgt};
use crate::exc::dom_err;
use crate::limits::*;
use crate::obj::ObjData;
use rsm_dom::NodeId;
use rsm_js::{CallInfo, HostResult, Rooted, Runtime, Value, ValueType};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::rc::Rc;

/// Encoladas hasta las que se juntan los mensajes pendientes de un puerto.
const MAX_FOLLOW_SCAN: usize = 4096;

pub(crate) type TaskFn = Box<dyn FnOnce(&Cx, &mut Runtime) -> Res<()>>;

struct Timer {
    interval: Option<f64>,
    nesting: u32,
    cb: Rooted,
    args: Rooted,
    at: When,
}

/// Donde espera un temporizador: a que llegue su instante (los bits del `f64`, que para los no
/// negativos ordenan como el numero) o ya a su turno, con las demas tareas.
#[derive(Clone, Copy)]
enum When {
    Due(u64),
    Ready(Turn),
}

// Orden entre tareas. Como el planificador de Chrome, las de igual prioridad se sirven por el
// orden en que quedaron listas, sea cual sea su origen:
// - una tarea corriente (evento, mensaje, `setTimeout` de 0 ms, aviso de un worker), al
//   encolarla;
// - un temporizador con espera, al verlo vencido el bucle, entre dos tareas: detras de lo que se
//   encolo mientras tanto y delante de lo que se encole despues;
// - un mensaje al puerto cuyo mensaje se esta entregando, al acabar esa tarea (Chrome entrega los
//   de un puerto de uno en uno): en una cadena de mensajes, el `setTimeout(f, 0)` que se pida al
//   atender uno corre antes que el siguiente;
// - los demas mensajes que ya esperaban para ese puerto, igual: al entregar el primero pasan al
//   final de esa tarea y salen seguidos (como Chrome, que vacia el puerto de una vez).
// El turno es `(tanda, al acabar, orden)`: la tanda avanza al acabar cada tarea ([`task_ended`]).
type Turn = (u64, bool, u64);

thread_local! {
    // Los contadores son del hilo: una ventana y los documentos en blanco de sus marcos comparten
    // bucle, y sus tareas se ordenan entre si.
    // Empieza en 1: la tanda 0 es la de lo que va delante de todo ([`Lane::First`]).
    static BATCH: Cell<u64> = const { Cell::new(1) };
    static ORDER: Cell<u64> = const { Cell::new(0) };
    /// El puerto cuyo mensaje se esta entregando, con la tanda en la que se entrega.
    static DELIVERING: Cell<(u64, u64)> = const { Cell::new((u64::MAX, 0)) };
}

fn turn(after_task: bool) -> Turn {
    let n = ORDER.with(|c| {
        c.set(c.get() + 1);
        c.get()
    });
    (BATCH.with(Cell::get), after_task, n)
}

/// Acabo una tarea: lo que dejo para su final ya esta listo, por delante de lo que se encole a
/// partir de ahora.
#[doc(hidden)] // interno de rsm-webapi
pub fn task_ended() {
    BATCH.with(|c| c.set(c.get() + 1));
}

/// Numero de la tarea en curso: cambia cada vez que acaba una.
#[doc(hidden)] // para los crates de las areas
pub fn task_serial() -> u64 {
    BATCH.with(Cell::get)
}

#[derive(Default)]
#[doc(hidden)] // interno de rsm-webapi
pub struct LoopState {
    pub live_ranges: Vec<u64>,
    pub iterators: Vec<u64>,
    pub selection_range: Option<u64>,
    pub selection_backward: bool,
    /// `<img>` separados del documento que estan cargando: no se liberan hasta que acaben.
    pub held_images: HashMap<NodeId, Rooted>,
    /// Las encoladas, con el puerto si entregan un mensaje a uno.
    pub tasks: VecDeque<(Turn, Option<u64>, TaskFn)>,
    /// Cuantas de `tasks` son de cada puerto.
    port_tasks: HashMap<u64, u32>,
    /// Mensajes al puerto cuyo mensaje se entregaba al mandarlos (su turno llega al acabar esa
    /// tarea).
    after_task: VecDeque<(Turn, TaskFn)>,
    /// Las de [`Lane::Last`]: solo cuando no queda otra cosa.
    last: VecDeque<(Turn, TaskFn)>,
    timers: BTreeMap<u32, Timer>,
    /// Los que esperan su instante, por instante y numero.
    delayed: BTreeSet<(u64, u32)>,
    /// Los que esperan turno.
    ready: BTreeSet<(Turn, u32)>,
    next_timer: u32,
    pub nesting: u32,
    pub frames: Vec<(u32, Rooted)>,
    /// Instante del fotograma de animacion en curso, mientras corren sus callbacks: la linea de
    /// tiempo del documento no avanza dentro de un fotograma.
    pub frame_time: Option<f64>,
    /// Paso "actualizar animaciones y enviar eventos" de Web Animations: corre al empezar cada
    /// fotograma, antes de los callbacks de `requestAnimationFrame`.
    pub anim_hook: Option<Rooted>,
    /// Pone al dia las transiciones y animaciones CSS que la pagina tiene en la mano, antes de
    /// que lleguen sus eventos. Solo si pidio alguna.
    pub css_anim_hook: Option<Rooted>,
    pub next_frame: u32,
    pub idle: Vec<(u32, Rooted, Option<f64>)>,
    pub next_idle: u32,
    /// Hay objetivos de observadores que aun no recibieron su primer aviso.
    pub observing: bool,
    pub decode_waiters: Vec<(NodeId, Rooted)>,
    pub dropped_tasks: u64,
}

impl LoopState {
    fn room(&mut self) -> bool {
        let room = self.tasks.len() + self.after_task.len() + self.last.len() < MAX_TASKS;
        if !room {
            self.dropped_tasks += 1;
        }
        room
    }

    /// Temporizador que llama a `cb` en `due` (con `due` igual a `now`, a su turno ya).
    #[doc(hidden)] // interno de rsm-webapi
    pub fn add_timer(&mut self, now: f64, due: f64, interval: Option<f64>, nesting: u32, cb: Rooted, args: Rooted) -> u32 {
        self.next_timer = self.next_timer.wrapping_add(1).max(1);
        let id = self.next_timer;
        self.remove_timer(id);
        let at = self.wait(id, now, due);
        self.timers.insert(id, Timer { interval, nesting, cb, args, at });
        id
    }

    fn wait(&mut self, id: u32, now: f64, due: f64) -> When {
        if due <= now {
            let t = turn(false);
            self.ready.insert((t, id));
            When::Ready(t)
        } else {
            let due = due.to_bits();
            self.delayed.insert((due, id));
            When::Due(due)
        }
    }

    fn unqueue(&mut self, id: u32, at: When) {
        match at {
            When::Due(d) => self.delayed.remove(&(d, id)),
            When::Ready(t) => self.ready.remove(&(t, id)),
        };
    }

    fn remove_timer(&mut self, id: u32) {
        if let Some(t) = self.timers.remove(&id) {
            self.unqueue(id, t.at);
        }
    }

    /// Los temporizadores vencidos en `now` pasan a esperar turno.
    fn ripen(&mut self, now: f64) {
        while let Some(&(due, id)) = self.delayed.first() {
            if f64::from_bits(due) > now {
                break;
            }
            self.delayed.remove(&(due, id));
            let t = turn(false);
            self.ready.insert((t, id));
            if let Some(timer) = self.timers.get_mut(&id) {
                timer.at = When::Ready(t);
            }
        }
    }

    /// Saca la primera de `tasks`.
    fn pop_task(&mut self) -> Option<TaskFn> {
        let (_, port, f) = self.tasks.pop_front()?;
        if let Some(port) = port
            && let Some(n) = self.port_tasks.get_mut(&port)
        {
            *n -= 1;
            if *n == 0 {
                self.port_tasks.remove(&port);
            }
        }
        Some(f)
    }

    /// Lo que aun esperaba para `port` pasa al final de la tarea en curso.
    fn follow(&mut self, port: u64) {
        // Una pasada por la cola y solo si queda algo suyo. Con muchisimas encoladas no se hace:
        // con miles de puertos serian miles de pasadas.
        if self.tasks.len() > MAX_FOLLOW_SCAN || self.port_tasks.remove(&port).is_none() {
            return;
        }
        for (t, p, f) in std::mem::take(&mut self.tasks) {
            if p == Some(port) {
                self.after_task.push_back((turn(true), f));
            } else {
                self.tasks.push_back((t, p, f));
            }
        }
    }

    fn first_turn(&self) -> Option<Turn> {
        let queued = self.tasks.front().map(|t| t.0).into_iter().chain(self.after_task.front().map(|t| t.0));
        let queued = queued.chain(self.last.front().map(|t| t.0));
        queued.chain(self.ready.first().map(|t| t.0)).min()
    }
}

/// Encola una tarea (se descarta si la cola esta llena).
#[doc(hidden)] // interno de rsm-webapi
pub fn queue_task(cx: &Cx, f: TaskFn) {
    let mut p = cx.page.borrow_mut();
    if p.ev.room() {
        p.ev.tasks.push_back((turn(false), None, f));
    }
}

/// Sitio de una tarea entre las demas (las prioridades de `scheduler.postTask`).
#[doc(hidden)] // para los crates de las areas
#[derive(Clone, Copy)]
pub enum Lane {
    /// Antes que las corrientes que ya esperan, detras de las que van asi.
    First,
    Normal,
    /// Cuando no queda ninguna corriente ni temporizador vencido.
    Last,
}

/// Como [`queue_task`], en el sitio `lane`.
#[doc(hidden)] // para los crates de las areas
pub fn queue_ranked(cx: &Cx, lane: Lane, f: TaskFn) {
    if matches!(lane, Lane::Normal) {
        return queue_task(cx, f);
    }
    let ev = &mut cx.page.borrow_mut().ev;
    if !ev.room() {
        return;
    }
    let (_, _, order) = turn(false);
    if matches!(lane, Lane::First) {
        let at = ev.tasks.partition_point(|t| t.0.0 == 0);
        ev.tasks.insert(at, ((0, false, order), None, f));
    } else {
        ev.last.push_back(((u64::MAX, false, order), f));
    }
}

/// Encola la entrega de un mensaje al puerto `port`.
fn queue_delivery(cx: &Cx, port: u64, f: TaskFn) {
    let ev = &mut cx.page.borrow_mut().ev;
    if ev.room() {
        ev.tasks.push_back((turn(false), Some(port), f));
        *ev.port_tasks.entry(port).or_default() += 1;
    }
}

/// Tarea que entrega `msg` en `port`, un puerto de este hilo.
fn delivery(port: Rooted, data: Rooted, ports: Vec<Rooted>) -> TaskFn {
    Box::new(move |cx, rt| {
        let p = port.get(rt);
        if let Some(d) = port_of(cx, rt, p) {
            DELIVERING.with(|c| c.set((BATCH.with(Cell::get), d)));
            cx.page.borrow_mut().ev.follow(d);
        }
        let data = data.get(rt);
        let ports: Vec<Value> = ports.iter().map(|r| r.get(rt)).collect();
        deliver_message_ports(cx, rt, p, data, "", Value::NULL, &ports)
    })
}

/// Encola el disparo de un evento simple.
#[doc(hidden)] // interno de rsm-webapi
pub fn queue_fire(cx: &Cx, rt: &mut Runtime, t: Tgt, ty: &str, bubbles: bool, cancelable: bool) -> Res<()> {
    let ty = ty.to_string();
    match t {
        Tgt::Node(n) => {
            let w = cx.wrap(rt, n)?;
            let r = rt.root(w);
            queue_task(
                cx,
                Box::new(move |cx, rt| {
                    let w = r.get(rt);
                    if let Some(n) = cx.node_of(rt, w) {
                        events::fire(cx, rt, Tgt::Node(n), &ty, bubbles, cancelable, true)?;
                    }
                    Ok(())
                }),
            );
        }
        Tgt::Window => queue_task(
            cx,
            Box::new(move |cx, rt| {
                events::fire(cx, rt, Tgt::Window, &ty, bubbles, cancelable, true)?;
                Ok(())
            }),
        ),
        Tgt::Obj(_) => {}
    }
    Ok(())
}

/// `toggle` de `<details>` (los cambios seguidos se funden en uno).
pub(crate) fn queue_toggle(cx: &Cx, rt: &mut Runtime, el: NodeId, old: &str, new: &str) -> Res<()> {
    let w = cx.wrap(rt, el)?;
    let r = rt.root(w);
    let (old, new) = (old.to_string(), new.to_string());
    queue_task(
        cx,
        Box::new(move |cx, rt| {
            let w = r.get(rt);
            let Some(n) = cx.node_of(rt, w) else { return Ok(()) };
            let (ev, d) = events::new_event(cx, rt, "ToggleEvent", "toggle", false, false)?;
            events::with_event(cx, d, |e| {
                e.trusted = true;
                e.set_str("oldState", Some(old.as_str().into()));
                e.set_str("newState", Some(new.as_str().into()));
            });
            events::dispatch(cx, rt, Tgt::Node(n), w, ev, d)?;
            Ok(())
        }),
    );
    Ok(())
}

// ---- temporizadores ----

fn set_timer(cx: &Cx, rt: &mut Runtime, call: &CallInfo, repeat: bool) -> HostResult {
    let handler = call.arg(0);
    let cb = if rt.type_of(handler) == ValueType::Function {
        handler
    } else {
        // Cadena de codigo: pasa por Trusted Types y se evalua como script si la CSP lo permite.
        let sink = match (crate::worker::is_worker(cx), repeat) {
            (false, false) => "Window setTimeout",
            (false, true) => "Window setInterval",
            (true, false) => "WorkerGlobalScope setTimeout",
            (true, true) => "WorkerGlobalScope setInterval",
        };
        let src = crate::csp::trusted_text(cx, rt, handler, crate::csp::Trusted::Script, sink)?;
        if crate::csp::check_eval(cx, || src.clone()).is_some() {
            return num(0.0);
        }
        let s = rt.string(&src)?;
        let f = cx.misc(rt, "evalTimer");
        call_fn(cx, rt, f, &[s])?
    };
    let timeout = if call.arg(1).is_undefined() { 0.0 } else { to_num(cx, rt, call.arg(1))? };
    let mut timeout = if timeout.is_finite() && timeout > 0.0 { timeout.min(2_147_483_647.0) } else { 0.0 };
    let extra: Vec<Value> = call.args.iter().skip(2).copied().collect();
    let args = array(rt, &extra)?;
    let (nesting, hidden, count) = {
        let p = cx.page.borrow();
        (p.ev.nesting, p.hidden, p.ev.timers.len())
    };
    if count >= MAX_TIMERS {
        return Err(dom_err(cx, rt, "QuotaExceededError", "Too many timers."));
    }
    if nesting >= TIMER_NESTING && timeout < 4.0 {
        timeout = 4.0;
    }
    if hidden {
        timeout = timeout.max(1000.0);
    }
    let now = cx.now();
    let cb = rt.root(cb);
    let args = rt.root(args);
    let id = cx.page.borrow_mut().ev.add_timer(now, now + timeout, repeat.then_some(timeout), nesting + 1, cb, args);
    num(id as f64)
}
fn clear_timer(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let id = to_u32(cx, rt, call.arg(0))?;
    // Los de anidamiento 0 son del navegador (`AbortSignal.timeout`, plazos internos): la pagina
    // no los conoce y no puede quitarlos adivinando su numero.
    let ev = &mut cx.page.borrow_mut().ev;
    if ev.timers.get(&id).is_some_and(|t| t.nesting > 0) {
        ev.remove_timer(id);
    }
    UNDEF
}
fn call_fn(cx: &Cx, rt: &mut Runtime, f: Value, args: &[Value]) -> HostResult {
    crate::bind::call(cx, rt, f, Value::UNDEFINED, args)
}

/// Proximo instante (reloj del `Host`) en el que hay trabajo.
#[doc(hidden)] // interno de rsm-webapi
pub fn next_wakeup(cx: &Cx) -> Option<f64> {
    let p = cx.page.borrow();
    if p.ev.first_turn().is_some() {
        return Some(0.0);
    }
    p.ev.delayed.first().map(|&(due, _)| f64::from_bits(due))
}

/// El turno de la siguiente tarea lista de esta ventana en `now`, para elegir entre las ventanas
/// que comparten bucle.
#[doc(hidden)] // interno de rsm-webapi
pub fn next_turn(cx: &Cx, now: f64) -> Option<(u64, bool, u64)> {
    let mut p = cx.page.borrow_mut();
    p.ev.ripen(now);
    p.ev.first_turn()
}

/// Saca la siguiente tarea lista (ver el orden entre tareas, arriba).
#[doc(hidden)] // interno de rsm-webapi
pub fn take_task(cx: &Cx, now: f64) -> Option<TaskFn> {
    let next = next_turn(cx, now)?;
    let mut p = cx.page.borrow_mut();
    if p.ev.tasks.front().is_some_and(|t| t.0 == next) {
        return p.ev.pop_task();
    }
    if p.ev.after_task.front().is_some_and(|t| t.0 == next) {
        return p.ev.after_task.pop_front().map(|t| t.1);
    }
    if p.ev.last.front().is_some_and(|t| t.0 == next) {
        return p.ev.last.pop_front().map(|t| t.1);
    }
    // Deja de esperar turno al sacarlo: `run_timer` lo vuelve a poner si repite.
    let (_, id) = p.ev.ready.pop_first()?;
    Some(Box::new(move |cx, rt| run_timer(cx, rt, id)))
}

fn run_timer(cx: &Cx, rt: &mut Runtime, id: u32) -> Res<()> {
    let (cb, args, nesting, repeat) = {
        let p = cx.page.borrow();
        let Some(t) = p.ev.timers.get(&id) else { return Ok(()) };
        (t.cb.get(rt), t.args.get(rt), t.nesting, t.interval)
    };
    match repeat {
        Some(iv) => {
            let now = cx.now();
            let hidden = cx.page.borrow().hidden;
            let mut iv = if nesting >= TIMER_NESTING { iv.max(4.0) } else { iv };
            if hidden {
                iv = iv.max(1000.0);
            }
            let ev = &mut cx.page.borrow_mut().ev;
            let at = ev.wait(id, now, now + iv);
            if let Some(t) = ev.timers.get_mut(&id) {
                t.at = at;
                t.nesting = nesting + 1;
            }
        }
        None => {
            // Se retira antes de llamar (clearTimeout dentro no importa).
            cx.page.borrow_mut().ev.remove_timer(id);
        }
    }
    let n = crate::bind::get(cx, rt, args, "length")?.as_number().unwrap_or(0.0) as u32;
    let mut list = Vec::new();
    for i in 0..n.min(1 << 16) {
        list.push(rt.get_index(args, i).map_err(|e| cx.jerr(e))?);
    }
    let prev = cx.page.borrow().ev.nesting;
    cx.page.borrow_mut().ev.nesting = nesting;
    let g = rt.global_object();
    let r = cx.invoke(rt, cb, g, &list);
    cx.page.borrow_mut().ev.nesting = prev;
    r?;
    Ok(())
}

// ---- animacion y reposo ----

fn request_frame(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    if rt.type_of(call.arg(0)) != ValueType::Function {
        return Err(cx.type_error(rt, "Failed to execute 'requestAnimationFrame' on 'Window': The callback provided as parameter 1 is not a function."));
    }
    if cx.page.borrow().ev.frames.len() >= MAX_FRAME_CALLBACKS {
        return Err(dom_err(cx, rt, "QuotaExceededError", "Too many animation frame callbacks."));
    }
    let r = rt.root(call.arg(0));
    let id = {
        let mut p = cx.page.borrow_mut();
        p.ev.next_frame = p.ev.next_frame.wrapping_add(1).max(1);
        let id = p.ev.next_frame;
        p.ev.frames.push((id, r));
        id
    };
    cx.host().request_animation_frame();
    num(id as f64)
}
fn cancel_frame(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let id = to_u32(cx, rt, call.arg(0))?;
    cx.page.borrow_mut().ev.frames.retain(|f| f.0 != id);
    UNDEF
}
/// Ejecuta los callbacks de `requestAnimationFrame` pendientes.
#[doc(hidden)] // interno de rsm-webapi
pub fn run_frames(cx: &Cx, rt: &mut Runtime, now: f64) -> Res<()> {
    // Los eventos de pantalla completa van antes que los callbacks, que incluyen los que pidan.
    let _ = (crate::areas::areas().fullscreen_run_events)(cx, rt);
    let list = std::mem::take(&mut cx.page.borrow_mut().ev.frames);
    let ms = crate::window_api::coarse(now);
    let t = Value::number(ms);
    let g = rt.global_object();
    cx.page.borrow_mut().ev.frame_time = Some(ms);
    let hook = cx.page.borrow().ev.anim_hook.as_ref().map(|h| h.get(rt));
    if let Some(h) = hook {
        // Un fallo aqui no deja sin fotograma a los demas callbacks.
        let _ = cx.invoke(rt, h, g, &[t]);
    }
    let mut r = Ok(());
    for (id, cb) in list {
        // Un callback cancelado por otro anterior del mismo fotograma no corre.
        let _ = id;
        let f = cb.get(rt);
        if let Err(e) = cx.invoke(rt, f, g, &[t]) {
            r = Err(e);
            break;
        }
    }
    cx.page.borrow_mut().ev.frame_time = None;
    r
}

fn request_idle(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    if rt.type_of(call.arg(0)) != ValueType::Function {
        return Err(cx.type_error(rt, "Failed to execute 'requestIdleCallback' on 'Window': The callback provided as parameter 1 is not a function."));
    }
    let timeout = dict_num(cx, rt, call.arg(1), "timeout")?.filter(|t| *t > 0.0);
    let now = cx.now();
    let r = rt.root(call.arg(0));
    let mut p = cx.page.borrow_mut();
    if p.ev.idle.len() >= MAX_FRAME_CALLBACKS {
        drop(p);
        return Err(dom_err(cx, rt, "QuotaExceededError", "Too many idle callbacks."));
    }
    p.ev.next_idle = p.ev.next_idle.wrapping_add(1).max(1);
    let id = p.ev.next_idle;
    p.ev.idle.push((id, r, timeout.map(|t| now + t)));
    num(id as f64)
}
fn cancel_idle(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let id = to_u32(cx, rt, call.arg(0))?;
    cx.page.borrow_mut().ev.idle.retain(|f| f.0 != id);
    UNDEF
}
/// Ejecuta callbacks de reposo hasta `deadline` (o los vencidos si `timed_out`).
#[doc(hidden)] // interno de rsm-webapi
pub fn run_idle(cx: &Cx, rt: &mut Runtime, deadline: f64) -> Res<()> {
    let list = std::mem::take(&mut cx.page.borrow_mut().ev.idle);
    let mut rest = Vec::new();
    let g = rt.global_object();
    for (id, cb, timeout) in list {
        let now = cx.now();
        let timed_out = timeout.is_some_and(|t| now >= t);
        if now >= deadline && !timed_out {
            rest.push((id, cb, timeout));
            continue;
        }
        let c = cx.c().get("IdleDeadline");
        let dl = cx.new_obj(rt, c, ObjData::Plain)?;
        cx.slot_set(rt, dl, "deadline", Value::number(if timed_out { now } else { deadline }))?;
        cx.slot_set(rt, dl, "timeout", Value::boolean(timed_out))?;
        let f = cb.get(rt);
        cx.invoke(rt, f, g, &[dl])?;
    }
    let mut p = cx.page.borrow_mut();
    rest.append(&mut p.ev.idle);
    p.ev.idle = rest;
    Ok(())
}

// ---- microtareas ----

fn queue_microtask(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    if rt.type_of(call.arg(0)) != ValueType::Function {
        return Err(cx.type_error(rt, "Failed to execute 'queueMicrotask' on 'Window': The callback provided as parameter 1 is not a function."));
    }
    let f = wrap_reporting(cx, rt, call.arg(0));
    rt.enqueue_microtask(f);
    UNDEF
}
/// Funcion que llama a `f` e informa de sus excepciones (sin rechazar nada).
fn wrap_reporting(cx: &Cx, rt: &mut Runtime, f: Value) -> Value {
    let r = rt.root(f);
    let cx2 = cx.self_rc();
    rt.new_function("", 0, move |rt, _| {
        let f = r.get(rt);
        let g = rt.global_object();
        cx2.invoke(rt, f, g, &[])?;
        UNDEF
    })
}

// ---- mensajes ----

#[doc(hidden)] // interno de rsm-webapi
pub struct PortData {
    pub started: bool,
    pub closed: bool,
    /// Mensajes a la espera de `start`, con los puertos que llevan.
    pub queue: Vec<(Rooted, Vec<Rooted>)>,
    /// Puerto del otro extremo cuando esta en otro hilo (ver `worker`), por su identificador.
    pub remote: Option<u64>,
    /// Identificador de este puerto si alguna vez salio de su hilo (0 si no).
    pub id: u64,
}

fn port_of(cx: &Cx, rt: &Runtime, v: Value) -> Option<u64> {
    let d = cx.obj_data(rt, v)?;
    matches!(cx.s.borrow().objs.get(d), Some(ObjData::Port(_))).then_some(d)
}

/// Clona un valor con el algoritmo de clonado estructurado.
pub fn structured_clone(cx: &Cx, rt: &mut Runtime, v: Value, transfer: Value) -> HostResult {
    let f = cx.misc(rt, "clone");
    call_fn(cx, rt, f, &[v, transfer])
}

/// Igual, para guardar (`history.pushState`, `Notification.data`): sin `SharedArrayBuffer` ni objetos
/// de WebAssembly.
#[doc(hidden)] // interno de rsm-webapi
pub fn structured_clone_for_storage(cx: &Cx, rt: &mut Runtime, v: Value) -> HostResult {
    let f = cx.misc(rt, "clone");
    call_fn(cx, rt, f, &[v, Value::UNDEFINED, Value::TRUE])
}

/// Despacha un evento `message` en `target`, con los puertos transferidos (`event.ports`).
#[doc(hidden)] // interno de rsm-webapi
pub fn deliver_message_ports(cx: &Cx, rt: &mut Runtime, target: Value, data: Value, origin: &str, source: Value, ports: &[Value]) -> Res<()> {
    deliver_event_ports(cx, rt, target, ("message", data), origin, source, ports)
}

/// Como [`deliver_message_ports`], con el nombre del `MessageEvent` (`connect` de un `SharedWorker`).
pub(crate) fn deliver_event_ports(
    cx: &Cx,
    rt: &mut Runtime,
    target: Value,
    (ty, data): (&str, Value),
    origin: &str,
    source: Value,
    ports: &[Value],
) -> Res<()> {
    let t = events::target_of(cx, rt, target)?;
    let (ev, d) = events::new_event(cx, rt, "MessageEvent", ty, false, false)?;
    events::with_event(cx, d, |e| {
        e.trusted = true;
        e.set_str("origin", Some(origin.into()));
        e.set_str("lastEventId", Some("".into()));
    });
    cx.slot_set(rt, ev, "data", data)?;
    cx.slot_set(rt, ev, "source", source)?;
    // De un puerto no se sabe quien escribe; de una ventana, su origen (ver `Origin.from`).
    if !origin.is_empty() {
        let sender = sv(rt, origin)?;
        cx.slot_set(rt, ev, crate::origin_api::SENDER, sender)?;
    }
    let ports = array(rt, ports)?;
    let f = cx.misc(rt, "freeze");
    let ports = call_fn(cx, rt, f, &[ports])?;
    cx.slot_set(rt, ev, "ports", ports)?;
    events::dispatch(cx, rt, t, target, ev, d)?;
    Ok(())
}

fn port_post(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let Some(me) = port_of(cx, rt, call.this) else { return Err(cx.type_error(rt, "Illegal invocation")) };
    let transfer = if call.arg(1).is_object() && !rt.is_array_value(call.arg(1)) { dict_get(cx, rt, call.arg(1), "transfer")? } else { call.arg(1) };
    let remote = match cx.s.borrow().objs.get(me) {
        Some(ObjData::Port(p)) if p.closed => return UNDEF,
        Some(ObjData::Port(p)) => p.remote,
        _ => None,
    };
    if let Some(target) = remote {
        return crate::worker::port_send(cx, rt, target, call.arg(0), transfer);
    }
    let peer = cx.slot_get(rt, call.this, "peer")?;
    // Sin transferencias basta con clonar; con ellas, el mismo camino que entre hilos.
    let (data, ports) = if transfer.is_object() {
        let items = crate::worker::serialize(cx, rt, call.arg(0), transfer)?;
        crate::worker::deserialize_ports(cx, rt, items)?
    } else {
        (structured_clone(cx, rt, call.arg(0), transfer)?, Vec::new())
    };
    let Some(pd) = port_of(cx, rt, peer) else { return UNDEF };
    let msg = (rt.root(data), ports.iter().map(|p| rt.root(*p)).collect::<Vec<_>>());
    let started = match cx.s.borrow_mut().objs.get_mut(pd) {
        Some(ObjData::Port(p)) if !p.closed => {
            if !p.started {
                p.queue.push(msg);
                return UNDEF;
            }
            true
        }
        _ => false,
    };
    if started {
        let f = delivery(rt.root(peer), msg.0, msg.1);
        if DELIVERING.with(Cell::get) == (BATCH.with(Cell::get), pd) {
            let mut p = cx.page.borrow_mut();
            if p.ev.room() {
                p.ev.after_task.push_back((turn(true), f));
            }
        } else {
            queue_delivery(cx, pd, f);
        }
    }
    UNDEF
}
pub(crate) fn port_start(cx: &Cx, rt: &mut Runtime, port: Value) -> Res<()> {
    let Some(d) = port_of(cx, rt, port) else { return Ok(()) };
    let pending = match cx.s.borrow_mut().objs.get_mut(d) {
        Some(ObjData::Port(p)) if !p.started => {
            p.started = true;
            std::mem::take(&mut p.queue)
        }
        _ => return Ok(()),
    };
    for msg in pending {
        queue_delivery(cx, d, delivery(rt.root(port), msg.0, msg.1));
    }
    Ok(())
}

fn window_post_message(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    need(cx, rt, call, 1, "postMessage")?;
    let (target_origin, transfer) = if call.arg(1).is_object() {
        (dict_str(cx, rt, call.arg(1), "targetOrigin")?.unwrap_or_else(|| "/".into()), dict_get(cx, rt, call.arg(1), "transfer")?)
    } else {
        (opt_str(cx, rt, call.arg(1))?.unwrap_or_else(|| "/".into()), call.arg(2))
    };
    let origin = cx.page.borrow().origin();
    let exact = if target_origin != "*" && target_origin != "/" {
        match rsm_url::Url::parse(&target_origin) {
            Ok(u) => Some(u.origin()),
            Err(_) => return Err(dom_err(cx, rt, "SyntaxError", "Invalid target origin in the call to 'postMessage'.")),
        }
    } else {
        None
    };
    // Quien escribe puede ser otra ventana del mismo runtime (un documento en blanco de un marco,
    // o quien lo contiene): esa es la fuente. Todas son del mismo origen.
    let caller = rt.caller_realm();
    let other = Some(caller) != cx.realm.get();
    // El documento inicial de un marco que aun carga: lo que le manden llega a lo que cargue, y
    // el origen exigido lo comprueba el navegador contra eso.
    let forward = cx.page.borrow().frame.forward.filter(|_| other);
    if forward.is_none() && exact.as_ref().is_some_and(|o| !o.same_origin(&origin)) {
        return UNDEF;
    }
    let wanted = match &exact {
        Some(o) => o.serialize(),
        None if target_origin == "*" => "*".to_string(),
        None => origin.serialize(),
    };
    if other && let Some((registry, mine)) = crate::agent::of(cx) {
        // El codigo de un documento retirado no manda nada.
        if registry.is_retired(caller) {
            return UNDEF;
        }
        // Entre documentos del agente el mensaje sigue yendo por el navegador, desde quien llama.
        if let Some((_, sender)) = registry.window(caller).filter(|s| s.0 != mine) {
            return relay(&sender, rt, crate::host::WindowRef::Member(mine), &wanted, call.arg(0), transfer);
        }
    }
    if let Some(key) = forward
        && let Some((parent, _)) = crate::blank::up(cx)
    {
        return relay(&parent, rt, crate::host::WindowRef::Child(key), &wanted, call.arg(0), transfer);
    }
    let items = crate::worker::serialize(cx, rt, call.arg(0), transfer)?;
    let origin_s = origin.serialize();
    let source = if Some(caller) == cx.realm.get() { None } else { rt.realm_global(caller).map(|g| rt.root(g)) };
    let cell = std::cell::RefCell::new(Some(items));
    queue_task(
        cx,
        Box::new(move |cx, rt| {
            let items = cell.borrow_mut().take().unwrap_or_default();
            let g = rt.global_object();
            let src = source.as_ref().map_or(g, |s| s.get(rt));
            let (d, ports) = match crate::worker::deserialize_ports(cx, rt, items) {
                Ok(x) => x,
                Err(e) if cx.is_term(e) => return Err(e),
                Err(_) => return crate::events::fire(cx, rt, crate::events::Tgt::Window, "messageerror", false, false, true).map(|_| ()),
            };
            deliver_message_ports(cx, rt, g, d, &origin_s, src, &ports)
        }),
    );
    UNDEF
}

/// `postMessage` que sale por el integrador de la ventana `from` hacia `target`.
fn relay(from: &Cx, rt: &mut Runtime, target: crate::host::WindowRef, origin: &str, message: Value, transfer: Value) -> HostResult {
    let items = crate::worker::serialize(from, rt, message, transfer)?;
    let (data, ports) = match crate::worker::export(from, 0, &items, MAX_WINDOW_MESSAGE) {
        Ok(x) => x,
        Err(why) => return Err(dom_err(from, rt, "DataCloneError", why)),
    };
    from.host().post_message(target, origin, data, ports);
    UNDEF
}

// ---- AbortSignal ----

#[doc(hidden)] // interno de rsm-webapi
pub enum Algo {
    Listener(u64, u64),
    Dependent(Rooted),
    Callback(Box<dyn FnOnce(&Cx, &mut Runtime) -> Res<()>>),
}
#[doc(hidden)] // interno de rsm-webapi
pub struct AbortData {
    pub aborted: bool,
    pub algos: Vec<Algo>,
}

#[doc(hidden)] // interno de rsm-webapi
pub fn is_signal(cx: &Cx, rt: &Runtime, v: Value) -> bool {
    cx.obj_data(rt, v).is_some_and(|d| matches!(cx.s.borrow().objs.get(d), Some(ObjData::Abort(_))))
}
#[doc(hidden)] // interno de rsm-webapi
pub fn signal_aborted(cx: &Cx, rt: &Runtime, v: Value) -> bool {
    cx.obj_data(rt, v).is_some_and(|d| matches!(cx.s.borrow().objs.get(d), Some(ObjData::Abort(a)) if a.aborted))
}
pub(crate) fn signal_add_listener_removal(cx: &Cx, rt: &mut Runtime, signal: Value, key: u64, id: u64) -> Res<()> {
    add_algo(cx, rt, signal, Algo::Listener(key, id));
    Ok(())
}
#[doc(hidden)] // interno de rsm-webapi
pub fn add_algo(cx: &Cx, rt: &Runtime, signal: Value, a: Algo) {
    if let Some(d) = cx.obj_data(rt, signal)
        && let Some(ObjData::Abort(x)) = cx.s.borrow_mut().objs.get_mut(d)
        && !x.aborted
    {
        x.algos.push(a);
    }
}

/// Una `AbortSignal` sin abortar.
#[doc(hidden)] // para los crates de las areas
pub fn new_signal(cx: &Cx, rt: &mut Runtime) -> HostResult {
    let c = cx.c().get("AbortSignal");
    cx.new_obj(rt, c, ObjData::Abort(Box::new(AbortData { aborted: false, algos: Vec::new() })))
}
/// "signal abort".
#[doc(hidden)] // interno de rsm-webapi
pub fn signal_abort(cx: &Cx, rt: &mut Runtime, signal: Value, reason: Value) -> Res<()> {
    let Some(d) = cx.obj_data(rt, signal) else { return Ok(()) };
    let algos = match cx.s.borrow_mut().objs.get_mut(d) {
        Some(ObjData::Abort(a)) if !a.aborted => {
            a.aborted = true;
            std::mem::take(&mut a.algos)
        }
        _ => return Ok(()),
    };
    let reason = if reason.is_undefined() { dom_err(cx, rt, "AbortError", "signal is aborted without reason") } else { reason };
    cx.slot_set(rt, signal, "reason", reason)?;
    let mut dependents = Vec::new();
    for a in algos {
        match a {
            Algo::Listener(k, id) => events::remove_listener_id(cx, k, id),
            Algo::Dependent(r) => dependents.push(r),
            Algo::Callback(f) => f(cx, rt)?,
        }
    }
    events::fire_at(cx, rt, signal, "abort", false, false)?;
    for r in dependents {
        let s = r.get(rt);
        signal_abort(cx, rt, s, reason)?;
    }
    Ok(())
}
fn this_signal(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<u64> {
    match cx.obj_data(rt, call.this) {
        Some(d) if matches!(cx.s.borrow().objs.get(d), Some(ObjData::Abort(_))) => Ok(d),
        _ => Err(cx.type_error(rt, "Illegal invocation")),
    }
}

// ---- img.decode ----

pub(crate) fn image_decode(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = crate::element::this_element(cx, rt, call)?;
    let p = rt.create_promise();
    if crate::forms::image_source(&cx.doc(), n) {
        let state = cx.with_host(|h, d| h.image_state(d, n));
        if !state.complete {
            let r = rt.root(p);
            cx.page.borrow_mut().ev.decode_waiters.push((n, r));
            return Ok(p);
        }
        if state.natural.is_some() {
            rt.fulfill_promise(p, Value::UNDEFINED).map_err(|e| cx.jerr(e))?;
            return Ok(p);
        }
    }
    let e = dom_err(cx, rt, "EncodingError", "The source image cannot be decoded.");
    rt.reject_promise_with(p, e).map_err(|e| cx.jerr(e))?;
    Ok(p)
}

/// Resuelve o rechaza los `decode()` pendientes de una imagen.
#[doc(hidden)] // interno de rsm-webapi
pub fn settle_decodes(cx: &Cx, rt: &mut Runtime, node: NodeId, ok: bool) {
    let waiters: Vec<Rooted> = {
        let mut p = cx.page.borrow_mut();
        if p.ev.decode_waiters.is_empty() {
            return;
        }
        let (mine, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut p.ev.decode_waiters).into_iter().partition(|w| w.0 == node);
        p.ev.decode_waiters = rest;
        mine.into_iter().map(|w| w.1).collect()
    };
    for w in waiters {
        let p = w.get(rt);
        if ok {
            let _ = rt.fulfill_promise(p, Value::UNDEFINED);
        } else {
            let e = dom_err(cx, rt, "EncodingError", "The source image cannot be decoded.");
            let _ = rt.reject_promise_with(p, e);
        }
    }
}

pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    let et = reg.get("EventTarget");
    let port = Cls::new(cx, "MessagePort")
        .parent(et)
        .method("postMessage", 1, port_post)
        .method("start", 0, |cx, rt, call| {
            port_start(cx, rt, call.this)?;
            UNDEF
        })
        .method("close", 0, |cx, rt, call| {
            let (mut id, mut peer) = (0, None);
            if let Some(d) = port_of(cx, rt, call.this)
                && let Some(ObjData::Port(p)) = cx.s.borrow_mut().objs.get_mut(d)
            {
                p.closed = true;
                p.queue.clear();
                (id, peer) = (p.id, p.remote);
            }
            if let Some(peer) = peer {
                crate::worker::port_closed(cx, peer);
            }
            if id != 0 {
                let r = cx.wk.ports.borrow_mut().remove(&id);
                drop(r);
            }
            UNDEF
        })
        .accessor(
            "onmessage",
            |cx, rt, call| {
                let v = cx.slot_get(rt, call.this, "h")?;
                if !v.is_object() {
                    return Ok(Value::NULL);
                }
                let f = crate::bind::get(cx, rt, v, "message")?;
                Ok(if f.is_undefined() { Value::NULL } else { f })
            },
            |cx, rt, call| {
                let f = if call.arg(0).is_object() { call.arg(0) } else { Value::NULL };
                events::set_handler(cx, rt, call.this, "message", f)?;
                port_start(cx, rt, call.this)?;
                UNDEF
            },
        )
        .obj(rt, reg);
    let _ = port;
    Cls::new(cx, "MessageChannel")
        .ctor(|cx, rt, call| {
            let c = cx.c().get("MessageChannel");
            let ch = cx.new_obj_for(rt, call, c, ObjData::Plain)?;
            let pc = cx.c().get("MessagePort");
            let a = cx.new_obj(rt, pc, ObjData::Port(Box::new(PortData { started: false, closed: false, queue: Vec::new(), remote: None, id: 0 })))?;
            let b = cx.new_obj(rt, pc, ObjData::Port(Box::new(PortData { started: false, closed: false, queue: Vec::new(), remote: None, id: 0 })))?;
            cx.slot_set(rt, a, "peer", b)?;
            cx.slot_set(rt, b, "peer", a)?;
            cx.slot_set(rt, ch, "port1", a)?;
            cx.slot_set(rt, ch, "port2", b)?;
            Ok(ch)
        })
        .getter("port1", |cx, rt, call| cx.slot_get(rt, call.this, "port1"))
        .getter("port2", |cx, rt, call| cx.slot_get(rt, call.this, "port2"))
        .obj(rt, reg);
    Cls::new(cx, "IdleDeadline")
        .method("timeRemaining", 0, |cx, rt, call| {
            let dl = cx.slot_get(rt, call.this, "deadline")?.as_number().unwrap_or(0.0);
            // Entre dos instantes ya redondeados como `performance.now()`: la resta de los
            // exactos cambiaria de valor en instantes mas finos.
            let res = crate::window_api::timer_resolution(cx);
            let left = crate::window_api::clamp_time(dl, res) - crate::window_api::coarse_now(cx);
            num((left.max(0.0) / res).round() * res)
        })
        .getter("didTimeout", |cx, rt, call| {
            let v = cx.slot_get(rt, call.this, "timeout")?;
            boolean(v == Value::TRUE)
        })
        .obj(rt, reg);
    let sig = Cls::new(cx, "AbortSignal")
        .parent(et)
        .getter("aborted", |cx, rt, call| {
            this_signal(cx, rt, call)?;
            boolean(signal_aborted(cx, rt, call.this))
        })
        .getter("reason", |cx, rt, call| {
            this_signal(cx, rt, call)?;
            cx.slot_get(rt, call.this, "reason")
        })
        .method("throwIfAborted", 0, |cx, rt, call| {
            this_signal(cx, rt, call)?;
            if signal_aborted(cx, rt, call.this) {
                let r = cx.slot_get(rt, call.this, "reason")?;
                return Err(r);
            }
            UNDEF
        })
        .static_method("abort", 0, |cx, rt, call| {
            let s = new_signal(cx, rt)?;
            signal_abort(cx, rt, s, call.arg(0))?;
            Ok(s)
        })
        .static_method("timeout", 1, |cx, rt, call| {
            let ms = to_num(cx, rt, call.arg(0))?;
            if !ms.is_finite() || ms < 0.0 {
                return Err(cx.type_error(rt, "Value is outside the 'unsigned long long' value range."));
            }
            let s = new_signal(cx, rt)?;
            let r = rt.root(s);
            let c2 = cx.self_rc();
            let f = rt.new_function("", 0, move |rt, _| {
                let s = r.get(rt);
                let e = dom_err(&c2, rt, "TimeoutError", "signal timed out");
                signal_abort(&c2, rt, s, e)?;
                UNDEF
            });
            let cb = rt.root(f);
            let args = array(rt, &[])?;
            let args = rt.root(args);
            let now = cx.now();
            cx.page.borrow_mut().ev.add_timer(now, now + ms, None, 0, cb, args);
            Ok(s)
        })
        .static_method("any", 1, |cx, rt, call| {
            let list = list_from(cx, rt, call.arg(0), 1 << 16)?;
            let s = new_signal(cx, rt)?;
            for v in &list {
                if !is_signal(cx, rt, *v) {
                    return Err(cx.type_error(rt, "Failed to execute 'any' on 'AbortSignal': Failed to convert value to 'AbortSignal'."));
                }
            }
            for v in list {
                if signal_aborted(cx, rt, v) {
                    let r = cx.slot_get(rt, v, "reason")?;
                    signal_abort(cx, rt, s, r)?;
                    return Ok(s);
                }
            }
            let list = list_from(cx, rt, call.arg(0), 1 << 16)?;
            for v in list {
                let r = rt.root(s);
                add_algo(cx, rt, v, Algo::Dependent(r));
            }
            Ok(s)
        });
    let sig = events::handler_props(sig, &["abort"]).obj(rt, reg);
    let _ = sig;
    Cls::new(cx, "AbortController")
        .ctor(|cx, rt, call| {
            let c = cx.c().get("AbortController");
            let ac = cx.new_obj_for(rt, call, c, ObjData::Plain)?;
            let s = new_signal(cx, rt)?;
            cx.slot_set(rt, ac, "signal", s)?;
            Ok(ac)
        })
        .getter("signal", |cx, rt, call| cx.slot_get(rt, call.this, "signal"))
        .method("abort", 0, |cx, rt, call| {
            let s = cx.slot_get(rt, call.this, "signal")?;
            signal_abort(cx, rt, s, call.arg(0))?;
            UNDEF
        })
        .obj(rt, reg);
    Ok(())
}

/// Funciones globales de esta parte.
pub(crate) fn install(cx: &Rc<Cx>, rt: &mut Runtime) {
    let reg = |rt: &mut Runtime, name: &str, n: u32, f: fn(&Cx, &mut Runtime, &CallInfo) -> HostResult| {
        let c = cx.clone();
        rt.register_function(name, n, move |rt, call| f(&c, rt, call));
    };
    reg(rt, "setTimeout", 1, |cx, rt, call| set_timer(cx, rt, call, false));
    reg(rt, "setInterval", 1, |cx, rt, call| set_timer(cx, rt, call, true));
    reg(rt, "clearTimeout", 0, clear_timer);
    reg(rt, "clearInterval", 0, clear_timer);
    reg(rt, "requestAnimationFrame", 1, request_frame);
    reg(rt, "cancelAnimationFrame", 1, cancel_frame);
    // Los nombres de antes: mismas funciones, con su propio `name`.
    reg(rt, "webkitRequestAnimationFrame", 1, request_frame);
    reg(rt, "webkitCancelAnimationFrame", 1, cancel_frame);
    reg(rt, "requestIdleCallback", 1, request_idle);
    reg(rt, "cancelIdleCallback", 1, cancel_idle);
    reg(rt, "queueMicrotask", 1, queue_microtask);
    reg(rt, "postMessage", 1, window_post_message);
    reg(rt, "structuredClone", 1, |cx, rt, call| {
        need(cx, rt, call, 1, "structuredClone")?;
        let t = dict_get(cx, rt, call.arg(1), "transfer")?;
        structured_clone(cx, rt, call.arg(0), t)
    });
}
