//! Ritmo de lo que los `MediaSource` de un renderer mandan a sus reproductores.
//!
//! Cada peticion es un mensaje al navegador, que cierra a los renderers que lo inundan: los que
//! mandan mas de lo que admite, o dejan miles sin leer. Una pagina que anade y quita sin pausa es
//! legitima y no debe acabar cerrada: gastado el cupo, el siguiente `appendBuffer` o `remove`
//! espera (`updating` sigue en `true`) hasta que haya hueco. Sus temporizadores y fotogramas siguen.
//!
//! El cupo es del proceso, como el del navegador: lo comparten sus documentos y sus workers. Un
//! `appendBuffer` cuesta un mensaje por pista con lo que sustituye y dos con lo que anade (uno por
//! cada 256 KiB de datos, y otro mas con un segmento de inicializacion), traiga los fragmentos que
//! traiga; mas si cambia de grupo o
//! pasa del tope de una tanda. Solo una pagina que anade sin pausa cientos de veces por segundo
//! llega a esperar.

use crate::cx::{Cx, Res, UNDEF};
use crate::host::{MseRequest, SendBudget};
use rsm_js::Runtime;
use std::cell::RefCell;
use std::sync::PoisonError;

/// Lo que se encola.
type Task = Box<dyn FnOnce(&Cx, &mut Runtime) -> Res<()>>;

/// Mensajes de golpe y por segundo. El navegador admite de un renderer 20000 de golpe y 2000 por
/// segundo, y hasta 4096 sin leer: la rafaga queda por debajo de lo ultimo, y el ritmo deja sitio a
/// los demas mensajes de la pagina.
const BURST: f64 = 3000.0;
const RATE: f64 = 1000.0;
/// Bytes de golpe y por segundo.
const BYTE_BURST: f64 = (256u64 << 20) as f64;
const BYTE_RATE: f64 = (64u64 << 20) as f64;
/// Lo mas que lleva un mensaje: los trozos en que el renderer parte los datos y las muestras.
const CHUNK_BYTES: usize = 256 << 10;
const CHUNK_SAMPLES: usize = 4096;

/// Los mensajes y los bytes que cuesta `r`; `None` si no sale de la pagina.
pub(crate) fn cost(r: &MseRequest) -> Option<(usize, usize)> {
    match r {
        MseRequest::Samples { samples, data, .. } => {
            Some((data.len().div_ceil(CHUNK_BYTES) + samples.len().div_ceil(CHUNK_SAMPLES), data.len() + samples.len() * 40))
        }
        MseRequest::Tracks(t) => Some((1, t.iter().map(|t| t.config.len() + 64).sum())),
        MseRequest::Remove { .. } => Some((1, 64)),
        // El "fin del medio" no cuesta: el renderer junta los que se siguen.
        _ => None,
    }
}

fn refill(b: Option<SendBudget>, now: f64) -> SendBudget {
    let Some(b) = b else { return SendBudget { at: now, messages: BURST, bytes: BYTE_BURST } };
    let seconds = ((now - b.at) / 1000.0).max(0.0);
    SendBudget { at: now, messages: (b.messages + seconds * RATE).min(BURST), bytes: (b.bytes + seconds * BYTE_RATE).min(BYTE_BURST) }
}

/// Milisegundos hasta que no se deba nada; `0` si ya.
fn wait(b: SendBudget) -> f64 {
    let messages = -b.messages / RATE;
    let bytes = -b.bytes / BYTE_RATE;
    (messages.max(bytes).max(0.0) * 1000.0).ceil()
}

/// Anota lo que cuesta mandar `r`.
pub(crate) fn spend(cx: &Cx, r: &MseRequest) {
    let Some((messages, bytes)) = cost(r) else { return };
    let (budget, now) = cx.with_host(|h, _| h.media_budget());
    let mut budget = budget.lock().unwrap_or_else(PoisonError::into_inner);
    let mut b = refill(*budget, now);
    b.messages -= messages as f64;
    b.bytes -= bytes as f64;
    *budget = Some(b);
}

/// Encola `task`, que va a mandar algo: a su turno si queda cupo, y si no, cuando lo haya.
pub(crate) fn queue(cx: &Cx, rt: &mut Runtime, task: Task) -> Res<()> {
    let (budget, now) = cx.with_host(|h, _| h.media_budget());
    let left = *budget.lock().unwrap_or_else(PoisonError::into_inner);
    let ms = left.map_or(0.0, |b| wait(refill(Some(b), now)));
    if ms <= 0.0 {
        crate::eventloop::queue_task(cx, task);
        return Ok(());
    }
    // Un temporizador interno (no es de la pagina), que vuelve a mirar el cupo.
    let task = RefCell::new(Some(task));
    let c = cx.self_rc();
    let f = rt.new_function("", 0, move |rt, _| {
        let task = task.borrow_mut().take();
        if let Some(t) = task {
            queue(&c, rt, t)?;
        }
        UNDEF
    });
    let cb = rt.root(f);
    let args = rt.array(&[])?;
    let args = rt.root(args);
    let now = cx.now();
    cx.page.borrow_mut().ev.add_timer(now, now + ms, None, 0, cb, args);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_burst_goes_at_once_and_the_rest_at_the_rate() {
        let mut b = refill(None, 1000.0);
        b.messages -= BURST;
        assert_eq!(wait(b), 0.0);
        b.messages -= 10.0;
        assert_eq!(wait(b), 10.0);
        assert_eq!(wait(refill(Some(b), 1005.0)), 5.0);
        assert_eq!(wait(refill(Some(b), 1010.0)), 0.0);
        // En reposo no se acumula mas que una rafaga.
        assert_eq!(refill(Some(b), 1.0e9).messages, BURST);
        // El reloj que retrocede no quita ni da.
        assert_eq!(refill(Some(b), 0.0).messages, b.messages);
    }

    #[test]
    fn bytes_are_paced_too_and_only_what_leaves_the_page_costs() {
        let mut b = refill(None, 0.0);
        b.bytes -= BYTE_BURST + BYTE_RATE;
        assert_eq!(wait(b), 1000.0);
        assert_eq!(cost(&MseRequest::Duration(1.0)), None);
        assert_eq!(cost(&MseRequest::Buffered(Vec::new())), None);
        assert_eq!(cost(&MseRequest::Ended(true)), None);
        assert_eq!(cost(&MseRequest::Remove { track: 1, start: 0, end: 1 }), Some((1, 64)));
        // Lo que se parte en trozos cuenta cada trozo, mas el de las muestras.
        let sample = crate::host::MseSample { pts: 0, dts: 0, duration: 1, size: 1, key: true, discard: 0 };
        let r = MseRequest::Samples { track: 1, samples: vec![sample], data: vec![0; CHUNK_BYTES + 1] };
        assert_eq!(cost(&r), Some((3, CHUNK_BYTES + 41)));
    }
}
