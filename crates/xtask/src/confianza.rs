//! Lista cerrada de quien puede crear eventos `isTrusted`.
//!
//! La marca solo la pone `rsm-webapi-core` (`events.rs`: el campo es privado), al crear el evento: ninguna
//! funcion marca un objeto que le pasen. Lo que queda es quien llama a las que lo crean: un nativo que diera
//! a un guion una de ellas le dejaria fabricar eventos del navegador, asi que un sitio nuevo se anota aqui.

/// Quien pone la marca.
const COMUN: &str = "crates/webapi-core/src/events.rs";

/// Las funciones que dan o lanzan un evento de confianza sobre un objeto que se les pasa. `events::fire` no
/// esta: solo alcanza nodos y la ventana, con un `Event` sin datos, y ningun nativo da a un guion a la vez el
/// tipo y el destino.
const FUNCIONES: &[&str] = &["new_trusted_event", "new_event_by", "dispatch_trusted", "fire_at"];

/// Los archivos que las usan.
pub const PERMITIDOS: &[&str] = &[
    "crates/webapi-audio/src/audio.rs",
    "crates/webapi-capture/src/lib.rs",
    "crates/webapi-capture/src/stream.rs",
    "crates/webapi-coord/src/lib.rs",
    "crates/webapi-core/src/data.rs",
    "crates/webapi-core/src/eventloop.rs",
    "crates/webapi-core/src/extras.rs",
    "crates/webapi-core/src/focus.rs",
    "crates/webapi-core/src/forms.rs",
    "crates/webapi-core/src/input.rs",
    "crates/webapi-core/src/pointerlock.rs",
    "crates/webapi-core/src/popover.rs",
    "crates/webapi-core/src/window_api.rs",
    "crates/webapi-core/src/worker.rs",
    "crates/webapi-core/src/worker/shared.rs",
    "crates/webapi-devices/src/pads.rs",
    "crates/webapi-dom/src/observers.rs",
    "crates/webapi-dom/src/pointer.rs",
    "crates/webapi-files/src/lib.rs",
    "crates/webapi-frames/src/written.rs",
    "crates/webapi-fullscreen/src/lib.rs",
    "crates/webapi-idb/src/idb.rs",
    "crates/webapi-media/src/mse.rs",
    "crates/webapi-media/src/pip.rs",
    "crates/webapi-media/src/texttracks.rs",
    "crates/webapi-navigation/src/history.rs",
    "crates/webapi-navigation/src/lib.rs",
    "crates/webapi-net/src/fetch.rs",
    "crates/webapi-perf/src/resource.rs",
    "crates/webapi-sw/src/sw.rs",
    "crates/webapi-tasks/src/lib.rs",
    "crates/webapi-webgl/src/webgl.rs",
    "crates/webapi-ws/src/eventsource.rs",
    "crates/webapi-ws/src/websocket.rs",
    "crates/webapi/src/clipboard.rs",
    "crates/webapi/src/editing.rs",
    "crates/webapi/src/permissions.rs",
    "crates/webapi/src/violation.rs",
    "crates/webapi/src/window.rs",
    "crates/webapi/src/worker_thread.rs",
];

/// Las lineas de `codigo` (ver `rust::solo_codigo`) que las nombran sin estar `rel` en la lista.
pub fn comprobar(rel: &str, codigo: &str) -> Vec<(usize, String)> {
    let de_producto = rel.starts_with("crates/") && rel.contains("/src/") && !rel.starts_with("crates/xtask/");
    if !de_producto || rel == COMUN || PERMITIDOS.contains(&rel) {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (i, l) in codigo.lines().enumerate() {
        for palabra in l.split(|c: char| !c.is_alphanumeric() && c != '_') {
            if FUNCIONES.contains(&palabra) {
                out.push((i + 1, format!("`{palabra}` crea eventos `isTrusted`: este archivo no esta en `confianza::PERMITIDOS`")));
            }
        }
    }
    out
}

#[cfg(test)]
mod pruebas {
    use super::*;
    use crate::rust;

    #[test]
    fn un_sitio_nuevo_se_anota() {
        let nuevo = "crates/x/src/a.rs";
        let malo = |texto: &str| comprobar(nuevo, &rust::solo_codigo(texto));
        assert_eq!(malo("fn f() {\n    events::fire_at(cx, rt, v);\n}").first().map(|p| p.0), Some(2));
        assert_eq!(malo("use rsm_webapi_core::events::{dispatch, new_trusted_event};").len(), 1);
        assert!(malo("// fire_at\nlet s = \"new_event_by\"; fire_attr();").is_empty());
        assert!(comprobar(PERMITIDOS[0], "fire_at();").is_empty());
        assert!(comprobar("crates/x/tests/a.rs", "fire_at();").is_empty());
    }

    /// Una entrada que ya no hace falta se quita: si no, dejaria pasar sin mirar lo que vuelva.
    #[test]
    fn la_lista_no_tiene_entradas_de_mas() {
        let raiz = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        for rel in PERMITIDOS {
            let texto = std::fs::read_to_string(raiz.join(rel)).unwrap_or_default();
            let codigo = rust::solo_codigo(&texto);
            assert!(FUNCIONES.iter().any(|f| codigo.contains(f)), "{rel}");
        }
    }
}
