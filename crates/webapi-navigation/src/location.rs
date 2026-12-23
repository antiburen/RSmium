//! Donde dice `navigateerror` que fallo, como Chrome: un `Error`, donde se creo; el abandono de
//! una navegacion, la linea que se estaba ejecutando; lo demas, el documento sin linea.

use rsm_js::{Runtime, Value};
use rsm_webapi_core::cx::Cx;
use rsm_webapi_core::page;

/// Mensaje, fichero, linea y columna. `own`: el error lo pone el navegador.
pub fn describe(cx: &Cx, rt: &mut Runtime, error: Value, own: bool) -> (String, String, u32, u32) {
    // Un `DOMException` es del anfitrion: Chrome no saca de el ningun texto.
    let host_object = cx.obj_data(rt, error).is_some();
    let mut at = None;
    let message = if host_object {
        String::new()
    } else {
        let e = rt.to_js_error(error);
        if !e.source.is_empty() {
            at = Some((e.source, e.line, e.column));
        }
        match (e.name.is_empty(), e.message.is_empty()) {
            (false, false) => format!("{}: {}", e.name, e.message),
            (false, true) => e.name,
            _ if error.is_object() => "#<Object>".to_string(),
            _ => e.message,
        }
    };
    if own {
        at = running(&rt.stack_trace());
    }
    let (source, line, column) = at.unwrap_or_else(|| (page::doc_url(cx).as_str().to_string(), 0, 0));
    (format!("Uncaught {message}"), source, line, column)
}

/// El marco mas interno de la pila que es de la pagina y no del navegador.
fn running(trace: &str) -> Option<(String, u32, u32)> {
    trace.lines().find_map(|line| {
        let t = line.trim().trim_start_matches("at ").trim_end_matches(')');
        let t = t.rsplit_once('(').map_or(t, |x| x.1);
        let mut parts = t.rsplitn(3, ':');
        let column = parts.next()?.parse().ok()?;
        let line = parts.next()?.parse().ok()?;
        let source = parts.next()?;
        (!source.starts_with("rsm:")).then(|| (source.to_string(), line, column))
    })
}
