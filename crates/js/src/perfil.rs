//! Perfil por funcion de JS (diagnostico, apagado por omision): en cada comprobacion de
//! interrupcion (cada `TICKS` saltos hacia atras o llamadas) se reparte el tiempo transcurrido
//! entre la funcion en ejecucion (propio) y las de la pila (inclusivo). El recolector va aparte.
//! Se activa con `RSM_JS_PERFIL` en el entorno o con [`Runtime::set_js_profiling`]; apagado
//! solo cuesta mirar un `Option` en esa comprobacion, en las entradas y en el recolector.

use crate::heap::Code;
use crate::runtime::{HostFn, Runtime};
use crate::value::ObjId;
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::Instant;

/// Funciones distintas como mucho (y entradas de las tablas): lo demas va a una entrada comun.
pub(crate) const MAX_FUNCS: usize = 1 << 16;
/// Marcos de la pila que cuentan para el tiempo inclusivo.
const MAX_STACK: usize = 256;

type HostWeak = Weak<dyn Fn(&mut Runtime, &crate::CallInfo) -> Result<crate::Value, crate::Value>>;

/// Lo que identifica una entrada: se guarda una referencia debil para que la direccion que sirve
/// de clave no se reutilice mientras el perfil la recuerde (un codigo o un cierre liberado y otro
/// nuevo en el mismo sitio se confundirian).
enum Pin {
    Code(#[allow(dead_code)] Weak<Code>),
    Host(#[allow(dead_code)] HostWeak),
    None,
}

struct Func {
    _pin: Pin,
    name: String,
    place: String,
    own: u64,
    incl: u64,
    samples: u64,
}

#[derive(Default)]
pub(crate) struct Profiler {
    last: Option<Instant>,
    index: HashMap<usize, u32>,
    funcs: Vec<Func>,
    gc_ns: u64,
    gc_count: u64,
    /// Funciones del anfitrion en curso (las mas internas al final), con su cierre.
    /// Con la etiqueta de [`Runtime::label_next_host_call`] y cuantos marcos JS habia debajo.
    host: Vec<(ObjId, HostFn, Option<String>, usize)>,
    /// Nombre que tomara la proxima funcion del anfitrion que se llame (vease
    /// [`Runtime::label_next_host_call`]).
    next_label: Option<String>,
    /// Cierre de Rust de cada funcion del anfitrion creada con el perfil activo.
    pub(crate) host_origin: HashMap<u32, &'static str>,
    /// Entradas de lo que no es una funcion (compilar cada fuente), por nombre y lugar.
    named: HashMap<(&'static str, String), u32>,
}

impl Runtime {
    /// Activa o desactiva el perfil por funcion de JS (y borra lo acumulado al activarlo).
    pub fn set_js_profiling(&mut self, on: bool) {
        self.prof = on.then(Box::default);
    }

    /// Informe del perfil (las `top` funciones con mas tiempo propio) y vacia lo acumulado.
    pub fn js_profile_report(&mut self, top: usize) -> String {
        let Some(p) = self.prof.as_mut() else { return String::new() };
        let mut v: Vec<&Func> = p.funcs.iter().collect();
        let total: u64 = v.iter().map(|f| f.own).sum();
        v.sort_by_key(|f| std::cmp::Reverse(f.own));
        let ms = |n: u64| n as f64 / 1e6;
        let mut out = format!(
            "perfil JS: {:.1} ms en JS, {:.1} ms en {} recolecciones\npropio_ms\tincl_ms\tmuestras\tfuncion\tlugar\n",
            ms(total),
            ms(p.gc_ns),
            p.gc_count
        );
        for f in v.into_iter().take(top) {
            out.push_str(&format!("{:.2}\t{:.2}\t{}\t{}\t{}\n", ms(f.own), ms(f.incl), f.samples, f.name, f.place));
        }
        // Lo que sigue en curso (funciones del anfitrion abiertas, como la que pide el informe) se conserva.
        let (origin, host) = (std::mem::take(&mut p.host_origin), std::mem::take(&mut p.host));
        **p = Profiler { host_origin: origin, host, last: Some(Instant::now()), ..Profiler::default() };
        out
    }

    /// Entrada desde el anfitrion: el tiempo de fuera no es de ninguna funcion.
    #[inline]
    pub(crate) fn prof_enter(&mut self) {
        match self.prof.as_mut() {
            // Dentro de una funcion del anfitrion (una tarea que vuelve a entrar en la maquina),
            // el tiempo hasta aqui es suyo.
            Some(p) if !p.host.is_empty() => self.prof_host_charge(),
            Some(p) => p.last = Some(Instant::now()),
            None => {}
        }
    }

    /// Cierra el tramo en curso antes de uno con entrada propia (vease [`Runtime::prof_named`]).
    #[inline]
    pub(crate) fn prof_mark(&mut self) {
        if self.prof.is_some() {
            self.prof_host_charge();
        }
    }
    /// El tiempo desde la ultima marca va a la entrada `name` de `place` (por ejemplo, compilar
    /// un script): sin esto se lo quedaba la funcion del anfitrion que lo pidio y el codigo de
    /// nivel superior de una pagina grande no se distinguia de su cargador.
    #[cold]
    pub(crate) fn prof_named(&mut self, name: &'static str, place: &str) {
        let Some(p) = self.prof.as_mut() else { return };
        let now = Instant::now();
        let dt = p.last.map_or(0, |l| now.duration_since(l).as_nanos() as u64);
        p.last = Some(now);
        p.charge_named(name, place, dt);
    }

    /// Con el perfil activo, la proxima funcion del anfitrion que se llame (un trampolin que
    /// ejecuta tareas de muchas clases) apunta su tiempo a `place` y no a su cierre comun.
    pub fn label_next_host_call(&mut self, place: String) {
        if let Some(p) = self.prof.as_mut() {
            p.next_label = Some(place);
        }
    }
    /// Veces que se ha entrado al interprete (cada llamada desde Rust o desde una funcion nativa
    /// a JS): mide trabajo sin depender del reloj.
    pub fn js_entries(&self) -> u64 {
        self.runs
    }
    /// Si el perfil por funcion esta activo.
    pub fn js_profiling(&self) -> bool {
        self.prof.is_some()
    }
}

impl Profiler {
    fn charge_named(&mut self, name: &'static str, place: &str, dt: u64) {
        let p = self;
        let key = (name, place.chars().take(200).collect::<String>());
        let i = match p.named.get(&key) {
            Some(&i) => i,
            None if p.funcs.len() < MAX_FUNCS - 1 => {
                p.funcs.push(Func { _pin: Pin::None, name: name.into(), place: key.1.clone(), own: 0, incl: 0, samples: 0 });
                let i = p.funcs.len() as u32 - 1;
                p.named.insert(key, i);
                i
            }
            None => MAX_FUNCS as u32 - 1,
        };
        if let Some(e) = p.funcs.get_mut(i as usize) {
            e.own += dt;
            e.incl += dt;
            e.samples += 1;
        }
    }
}

impl Runtime {
    /// Reparte el tiempo desde la ultima muestra entre las funciones de la pila.
    #[cold]
    pub(crate) fn prof_sample(&mut self) {
        self.prof_sample_upto(self.frames.len());
    }
    /// Como [`Runtime::prof_sample`], con solo los `upto` marcos de abajo (los de encima acaban
    /// de entrar y aun no han corrido).
    fn prof_sample_upto(&mut self, upto: usize) {
        let Some(mut p) = self.prof.take() else { return };
        let now = Instant::now();
        let dt = p.last.map_or(0, |l| now.duration_since(l).as_nanos() as u64);
        p.last = Some(now);
        if dt > 0 {
            let mut seen: Vec<u32> = Vec::new();
            for (depth, f) in self.frames[..upto.min(self.frames.len())].iter().rev().take(MAX_STACK).enumerate() {
                let Some(d) = self.heap.func(f.func) else { continue };
                let code = &d.code;
                let key = Rc::as_ptr(code).cast::<()>() as usize;
                let i = match p.index.get(&key) {
                    Some(&i) => i,
                    None => {
                        let i = if p.funcs.len() < MAX_FUNCS { p.funcs.len() as u32 } else { MAX_FUNCS as u32 - 1 };
                        if (i as usize) == p.funcs.len() {
                            let pin = if (i as usize) < MAX_FUNCS - 1 { Pin::Code(Rc::downgrade(code)) } else { Pin::None };
                            let src = &code.consts.source;
                            let (l, c) = src.line_col(code.src.0);
                            let name = match self.heap.str_flat(code.name) {
                                Some(s) if s.len() > 0 => s.to_string(),
                                _ => "<anonima>".into(),
                            };
                            let name = if i as usize == MAX_FUNCS - 1 { "(otras)".into() } else { name };
                            p.funcs.push(Func { _pin: pin, name, place: format!("{}:{l}:{c}", src.name), own: 0, incl: 0, samples: 0 });
                        }
                        // Llena, la tabla no crece: lo nuevo va a "(otras)".
                        if (i as usize) < MAX_FUNCS - 1 {
                            p.index.insert(key, i);
                        }
                        i
                    }
                };
                let e = &mut p.funcs[i as usize];
                if depth == 0 {
                    e.own += dt;
                    e.samples += 1;
                }
                if !seen.contains(&i) {
                    seen.push(i);
                    e.incl += dt;
                }
            }
        }
        self.prof = Some(p);
    }

    /// Entrada en una funcion del anfitrion (el DOM): hasta aqui, de la funcion JS en curso.
    #[cold]
    pub(crate) fn prof_host_enter(&mut self, callee: ObjId, f: &HostFn) {
        self.prof_sample();
        if let Some(p) = self.prof.as_mut() {
            let label = p.next_label.take();
            p.host.push((callee, f.clone(), label, self.frames.len()));
        }
    }
    /// Salida de la funcion del anfitrion: su tiempo (sin el JS que llamo) va a su entrada.
    #[cold]
    pub(crate) fn prof_host_exit(&mut self) {
        self.prof_host_charge();
        if let Some(p) = self.prof.as_mut() {
            p.host.pop();
        }
    }
    /// El tiempo desde la ultima marca es de la funcion del anfitrion en curso, si la hay
    /// (al volver a JS desde ella y al salir).
    #[cold]
    pub(crate) fn prof_host_charge(&mut self) {
        self.prof_host_charge_at(self.frames.len());
    }
    /// Como [`Runtime::prof_host_charge`] cuando los marcos por encima de `below` acaban de
    /// entrar (al empezar a ejecutarlos).
    pub(crate) fn prof_host_charge_at(&mut self, below: usize) {
        // Sin funcion del anfitrion en curso, o con marcos JS que ya corrian por encima de la mas
        // interna (una funcion nativa, como `sort` o `forEach`, que vuelve a llamar a JS), el
        // tiempo es de esos marcos.
        if self.prof.as_ref().is_some_and(|p| p.host.last().is_none_or(|h| below > h.3)) {
            return self.prof_sample_upto(below);
        }
        let Some(mut p) = self.prof.take() else { return };
        let now = Instant::now();
        if let (Some((_, _, Some(label), _)), Some(l)) = (p.host.last(), p.last) {
            let dt = now.duration_since(l).as_nanos() as u64;
            let label = label.clone();
            p.charge_named("(tarea)", &label, dt);
        } else if let (Some((f, clo, None, _)), Some(l)) = (p.host.last().cloned(), p.last) {
            let dt = now.duration_since(l).as_nanos() as u64;
            // La clave es el cierre (no el objeto, cuyo hueco se reutiliza).
            let key = Rc::as_ptr(&clo) as *const () as usize;
            let i = match p.index.get(&key) {
                Some(&i) => i,
                None if p.funcs.len() < MAX_FUNCS - 1 => {
                    let name = self
                        .heap
                        .lookup(self.heap.obj(f).shape, crate::runtime::atom::NAME)
                        .and_then(|(s, _)| self.heap.obj(f).slots.get(s as usize).copied())
                        .and_then(|v| v.as_str())
                        .and_then(|s| self.heap.str_flat(s))
                        .map_or_else(|| "?".into(), |s| s.to_string());
                    // Sin nombre: se identifica por su cierre de Rust o por la funcion JS que la llamo.
                    let place = match self.frames.last().and_then(|f| self.heap.func(f.func)) {
                        _ if name.is_empty() && p.host_origin.contains_key(&f.0) => format!("(anfitrion, {})", p.host_origin[&f.0]),
                        Some(d) if name.is_empty() => {
                            let (l, c) = d.code.consts.source.line_col(d.code.src.0);
                            format!("(anfitrion, desde {}:{l}:{c})", d.code.consts.source.name)
                        }
                        _ => "(anfitrion)".into(),
                    };
                    p.funcs.push(Func { _pin: Pin::Host(Rc::downgrade(&clo)), name, place, own: 0, incl: 0, samples: 0 });
                    p.index.insert(key, p.funcs.len() as u32 - 1);
                    p.funcs.len() as u32 - 1
                }
                None => MAX_FUNCS as u32 - 1,
            };
            if let Some(e) = p.funcs.get_mut(i as usize) {
                e.own += dt;
                e.incl += dt;
                e.samples += 1;
            }
        }
        p.last = Some(now);
        self.prof = Some(p);
    }

    /// Recoleccion: lo anterior va a la funcion en curso y la propia recoleccion, aparte.
    #[cold]
    pub(crate) fn prof_gc(&mut self, start: Instant) {
        if let Some(p) = self.prof.as_mut() {
            let now = Instant::now();
            p.gc_ns += now.duration_since(start).as_nanos() as u64;
            p.gc_count += 1;
            p.last = Some(now);
        }
    }
}
