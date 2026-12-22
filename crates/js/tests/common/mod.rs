//! Utilidades compartidas por las pruebas de integracion.
#![allow(dead_code)]

use rsm_js::{Limits, Runtime, Value};

pub fn runtime() -> Runtime {
    let mut rt = Runtime::new(Limits::default());
    rt.set_time_budget(Some(std::time::Duration::from_secs(20)));
    // El presupuesto cuenta CPU del hilo, como en el renderer: lo que la prueba pasa sin turno con
    // el equipo cargado no cuenta (regla 9).
    rt.set_budget_clock(|| rsm_sys::process::current_thread_cpu_time().ok());
    // `RSM_JS_ESTRES=1`: todas las pruebas con el recolector en estres (y su verificacion).
    // Recolectar en cada punto seguro multiplica el coste por el tamano del monton: el
    // presupuesto crece en proporcion para que un fallo en estres sea un fallo de verdad.
    if std::env::var_os("RSM_JS_ESTRES").is_some() {
        rt.set_time_budget(Some(std::time::Duration::from_secs(20 * 90)));
        rt.set_gc_stress(true);
    }
    rt
}

/// Evalua y devuelve el resultado como texto, o `Nombre: mensaje` si lanza.
pub fn ev_in(rt: &mut Runtime, src: &str) -> String {
    match rt.eval(src, "test.js") {
        Ok(v) => show(rt, v),
        Err(e) => {
            if e.name.is_empty() {
                format!("Uncaught {}", e.message)
            } else {
                format!("{}: {}", e.name, e.message)
            }
        }
    }
}

pub fn show(rt: &mut Runtime, v: Value) -> String {
    match rt.value_to_string(v) {
        Ok(s) => s,
        Err(e) => format!("{}: {}", e.name, e.message),
    }
}

pub fn ev(src: &str) -> String {
    ev_in(&mut runtime(), src)
}

/// Comprueba una lista de pares (codigo, resultado esperado).
pub fn check(cases: &[(&str, &str)]) {
    let mut bad = Vec::new();
    for (src, want) in cases {
        let got = ev(src);
        if got != *want {
            bad.push(format!("  {src}\n    esperado: {want}\n    obtenido: {got}"));
        }
    }
    assert!(bad.is_empty(), "{} casos fallidos:\n{}", bad.len(), bad.join("\n"));
}
