//! Buffers de memoria de WebAssembly: sin copia, prestados mientras corre WebAssembly (JS los ve
//! separados), no separables por JS y fuera del montón de JS; y `poll_interrupt`.

mod common;
use common::{ev_in, runtime};
use rsm_js::{ErrorKind, Value};
use std::cell::RefCell;
use std::rc::Rc;

fn global_buffer(rt: &mut rsm_js::Runtime, data: Vec<u8>) -> Value {
    let b = rt.wasm_memory_buffer(data).expect("buffer");
    let g = rt.global_object();
    rt.set_property(g, "mem", b).expect("global");
    b
}

#[test]
fn prestado_se_ve_separado_y_vuelve_con_los_cambios() {
    let mut rt = runtime();
    let b = global_buffer(&mut rt, vec![1, 2, 3, 4]);
    assert!(rt.is_wasm_memory_buffer(b));
    assert_eq!(ev_in(&mut rt, "globalThis.v = new Uint8Array(mem); v[0] + v[3] + mem.byteLength"), "9");
    let mut bytes = rt.wasm_buffer_lend(b).expect("prestamo");
    assert_eq!(bytes, [1, 2, 3, 4]);
    // Mientras esta prestado, ningun camino de JS ve sus bytes.
    assert_eq!(ev_in(&mut rt, "mem.byteLength + ':' + v.length + ':' + v[0]"), "0:0:undefined");
    assert_eq!(ev_in(&mut rt, "try { mem.slice(0); 'si' } catch (e) { e.name }"), "TypeError");
    assert_eq!(ev_in(&mut rt, "try { new Uint8Array(mem); 'si' } catch (e) { e.name }"), "TypeError");
    assert!(rt.buffer_bytes(b).is_none());
    assert!(rt.buffer_bytes_mut(b).is_none());
    // Ni se puede volver a prestar ni separar.
    assert!(rt.wasm_buffer_lend(b).is_none());
    assert!(rt.wasm_buffer_detach(b).is_none());
    assert!(rt.detach_array_buffer(b).is_none());
    bytes[0] = 40;
    rt.wasm_buffer_return(b, bytes).expect("devolucion");
    assert_eq!(ev_in(&mut rt, "v[0] + v[3] + mem.byteLength"), "48");
}

#[test]
fn js_no_puede_separarlo() {
    let mut rt = runtime();
    let b = global_buffer(&mut rt, vec![7; 16]);
    assert!(rt.detach_array_buffer(b).is_none());
    assert_eq!(rt.buffer_bytes(b).map(|x| x.len()), Some(16));
    // Un ArrayBuffer corriente si se separa.
    let n = rt.array_buffer(&[1, 2]).expect("buffer");
    assert!(!rt.is_wasm_memory_buffer(n));
    assert_eq!(rt.detach_array_buffer(n), Some(vec![1, 2]));
}

#[test]
fn al_crecer_el_buffer_viejo_queda_separado() {
    let mut rt = runtime();
    let b = global_buffer(&mut rt, vec![0; 8]);
    let mut bytes = rt.wasm_buffer_lend(b).expect("prestamo");
    bytes.resize(16, 0);
    // Volvio con otra longitud: se rechaza y el buffer queda separado para siempre.
    let bytes = rt.wasm_buffer_return(b, bytes).expect_err("crecio");
    assert_eq!(bytes.len(), 16);
    assert_eq!(ev_in(&mut rt, "mem.byteLength"), "0");
    assert!(rt.wasm_buffer_lend(b).is_none());
    let nb = global_buffer(&mut rt, bytes);
    assert_eq!(ev_in(&mut rt, "mem.byteLength"), "16");
    // Crecer desde JS, sin prestamo: se separa y devuelve los bytes.
    assert_eq!(rt.wasm_buffer_detach(nb).map(|x| x.len()), Some(16));
    assert_eq!(ev_in(&mut rt, "mem.byteLength"), "0");
    // Devolver a un buffer que no esta prestado no hace nada.
    assert!(rt.wasm_buffer_return(nb, vec![0; 16]).is_err());
}

#[test]
fn no_cuenta_en_el_monton_de_js_y_sobrevive_al_recolector() {
    let mut rt = runtime();
    let antes = rt.memory_usage();
    let b = global_buffer(&mut rt, vec![5; 64 << 20]);
    assert!(rt.memory_usage() < antes + (1 << 20), "64 MiB de memoria de wasm no cuentan en el montón de JS");
    let bytes = rt.wasm_buffer_lend(b).expect("prestamo");
    rt.collect_garbage();
    rt.wasm_buffer_return(b, bytes).expect("devolucion");
    rt.collect_garbage();
    assert_eq!(ev_in(&mut rt, "new Uint8Array(mem)[12345]"), "5");
}

#[test]
fn poll_interrupt_termina_el_script() {
    let mut rt = runtime();
    let polls = Rc::new(RefCell::new(0u32));
    let p = polls.clone();
    // Una funcion del anfitrion que trabaja mucho (como WebAssembly) y consulta la interrupcion.
    rt.register_function("trabaja", 0, move |rt, _| {
        loop {
            *p.borrow_mut() += 1;
            rt.poll_interrupt()?;
        }
    });
    rt.interrupt_handle().interrupt();
    let e = rt.eval("trabaja()", "t.js").expect_err("interrumpido");
    assert_eq!(e.kind, ErrorKind::Interrupted);
    assert!(*polls.borrow() >= 1);
    // La interrupcion se consumio: el runtime sigue usable.
    assert_eq!(ev_in(&mut rt, "1 + 1"), "2");
    // Presupuesto de tiempo agotado dentro del anfitrion: el script termina por tiempo.
    rt.set_time_budget(Some(std::time::Duration::from_millis(50)));
    let e = rt.eval("trabaja()", "t.js").expect_err("tiempo");
    assert_eq!(e.kind, ErrorKind::Timeout);
    rt.set_time_budget(Some(std::time::Duration::from_secs(20)));
    assert_eq!(ev_in(&mut rt, "2 + 2"), "4");
}
