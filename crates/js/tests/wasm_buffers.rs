//! Buffers de memoria de WebAssembly: sin copia, prestados mientras corre WebAssembly (JS los ve
//! separados), siempre devueltos, no separables por JS y fuera del montón de JS; y `poll_interrupt`.
#![forbid(unsafe_code)]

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
    let (_, back) = rt
        .with_wasm_buffer_lent(b, |rt, loan| {
            let bytes = &mut loan.bytes;
            assert_eq!(bytes[..], [1, 2, 3, 4]);
            // Mientras esta prestado, ningun camino de JS ve sus bytes.
            assert_eq!(ev_in(rt, "mem.byteLength + ':' + v.length + ':' + v[0]"), "0:0:undefined");
            assert_eq!(ev_in(rt, "try { mem.slice(0); 'si' } catch (e) { e.name }"), "TypeError");
            assert_eq!(ev_in(rt, "try { new Uint8Array(mem); 'si' } catch (e) { e.name }"), "TypeError");
            assert!(rt.buffer_bytes(b).is_none());
            assert!(rt.buffer_bytes_mut(b).is_none());
            // Ni se puede volver a prestar ni separar.
            assert!(rt.with_wasm_buffer_lent(b, |_, _| ()).is_none());
            assert!(rt.wasm_buffer_detach(b).is_none());
            assert!(rt.detach_array_buffer(b).is_none());
            bytes[0] = 40;
        })
        .expect("prestamo");
    assert!(back.is_ok());
    assert_eq!(ev_in(&mut rt, "v[0] + v[3] + mem.byteLength"), "48");
}

#[test]
fn se_devuelve_aunque_falle() {
    let mut rt = runtime();
    let b = global_buffer(&mut rt, vec![9; 8]);
    // El integrador sale con error a mitad (como un `?` dentro del cierre): los bytes vuelven igual.
    let (r, back) = rt
        .with_wasm_buffer_lent(b, |_, loan| -> Result<(), &str> {
            let bytes = &mut loan.bytes;
            bytes[1] = 1;
            Err("trampa")
        })
        .expect("prestamo");
    assert_eq!(r, Err("trampa"));
    assert!(back.is_ok());
    assert_eq!(ev_in(&mut rt, "new Uint8Array(mem)[1] + mem.byteLength"), "9");
    // Y se puede volver a prestar.
    assert!(rt.with_wasm_buffer_lent(b, |_, _| ()).is_some());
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
    assert!(rt.with_wasm_buffer_lent(n, |_, _| ()).is_none());
}

#[test]
fn al_crecer_el_buffer_viejo_queda_separado() {
    let mut rt = runtime();
    let b = global_buffer(&mut rt, vec![0; 8]);
    // La memoria crece mientras esta prestada: vuelve con otra longitud, el buffer queda separado para
    // siempre y los bytes se devuelven al integrador.
    let (_, back) = rt.with_wasm_buffer_lent(b, |_, loan| loan.bytes.resize(16, 0)).expect("prestamo");
    let bytes = back.expect_err("crecio");
    assert_eq!(bytes.len(), 16);
    assert_eq!(ev_in(&mut rt, "mem.byteLength"), "0");
    assert!(rt.with_wasm_buffer_lent(b, |_, _| ()).is_none());
    let nb = global_buffer(&mut rt, bytes);
    assert_eq!(ev_in(&mut rt, "mem.byteLength"), "16");
    // Crecer desde JS, sin prestamo: se separa y devuelve los bytes.
    assert_eq!(rt.wasm_buffer_detach(nb).map(|x| x.len()), Some(16));
    assert_eq!(ev_in(&mut rt, "mem.byteLength"), "0");
    assert!(rt.wasm_buffer_detach(nb).is_none());
}

#[test]
fn no_cuenta_en_el_monton_de_js_y_sobrevive_al_recolector() {
    let mut rt = runtime();
    rt.collect_garbage();
    let antes = rt.memory_usage();
    let b = global_buffer(&mut rt, vec![5; 64 << 20]);
    rt.with_wasm_buffer_lent(b, |rt, _| rt.collect_garbage()).expect("prestamo").1.expect("devuelto");
    // Tras una recoleccion completa con el buffer devuelto (la que recalcula lo vivo objeto a objeto),
    // los 64 MiB de memoria de wasm siguen sin contar en el montón de JS.
    rt.collect_garbage();
    assert!(rt.memory_usage() < antes + (1 << 20), "64 MiB de memoria de wasm no cuentan en el montón de JS: {} -> {}", antes, rt.memory_usage());
    assert_eq!(ev_in(&mut rt, "new Uint8Array(mem)[12345]"), "5");
}

#[test]
fn poll_interrupt_termina_el_script() {
    let mut rt = runtime();
    // En la pasada con estres (`RSM_JS_ESTRES`) la recoleccion completa hace que el primer paso
    // ya mire la interrupcion, antes de llegar al anfitrion, que es quien la consulta aqui.
    rt.set_gc_stress(false);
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

#[test]
fn durante_una_importacion_js_ve_la_memoria_entera() {
    let mut rt = runtime();
    let b = global_buffer(&mut rt, vec![3; 8]);
    let (_, back) = rt
        .with_wasm_buffer_lent(b, |rt, loan| {
            loan.bytes[0] = 7;
            // Llamada a una importacion de JS: ve los bytes (con el cambio) y puede escribir.
            let r = rt.show_wasm_loan(loan, |rt, nuevo| {
                assert!(nuevo.is_none());
                let r = ev_in(rt, "const u = new Uint8Array(mem); u[1] = 9; u[0] + ':' + mem.byteLength");
                (r, b)
            });
            assert_eq!(r, "7:8");
            // De vuelta en WebAssembly: prestada otra vez, con lo que escribio JS.
            assert_eq!(loan.bytes[1], 9);
            assert_eq!(ev_in(rt, "mem.byteLength"), "0");
        })
        .expect("prestamo");
    assert!(back.is_ok());
    assert_eq!(ev_in(&mut rt, "new Uint8Array(mem)[0] + new Uint8Array(mem)[1]"), "16");
}

#[test]
fn crecer_desde_wasm_antes_de_la_importacion() {
    let mut rt = runtime();
    let b = global_buffer(&mut rt, vec![1; 8]);
    let g = rt.global_object();
    let (_, back) = rt
        .with_wasm_buffer_lent(b, |rt, loan| {
            loan.bytes.resize(16, 2);
            rt.show_wasm_loan(loan, |rt, nuevo| {
                let nb = nuevo.expect("buffer nuevo");
                rt.set_property(g, "mem2", nb).expect("global");
                // El viejo quedo separado; el nuevo tiene los 16 bytes.
                assert_eq!(ev_in(rt, "mem.byteLength + ':' + mem2.byteLength + ':' + new Uint8Array(mem2)[15]"), "0:16:2");
                ((), nb)
            });
            assert_eq!(loan.bytes.len(), 16);
        })
        .expect("prestamo");
    assert!(back.is_ok());
    assert_eq!(ev_in(&mut rt, "mem2.byteLength"), "16");
}

#[test]
fn crecer_desde_js_durante_la_importacion() {
    let mut rt = runtime();
    let b = global_buffer(&mut rt, vec![4; 8]);
    let g = rt.global_object();
    let (_, back) = rt
        .with_wasm_buffer_lent(b, |rt, loan| {
            rt.show_wasm_loan(loan, |rt, _| {
                // `Memory.prototype.grow` desde la importacion: separa el buffer y crea otro mayor.
                let mut bytes = rt.wasm_buffer_detach(b).expect("separar");
                bytes.resize(24, 5);
                let nb = rt.wasm_memory_buffer(bytes).expect("nuevo");
                rt.set_property(g, "mem", nb).expect("global");
                ((), nb)
            });
            // WebAssembly sigue con la memoria nueva.
            assert_eq!(loan.bytes.len(), 24);
            assert_eq!(loan.bytes[23], 5);
            assert_eq!(ev_in(rt, "mem.byteLength"), "0");
        })
        .expect("prestamo");
    assert!(back.is_ok());
    assert_eq!(ev_in(&mut rt, "mem.byteLength + ':' + new Uint8Array(mem)[0]"), "24:4");
}

#[test]
fn varios_buffers_a_la_vez() {
    let mut rt = runtime();
    let a = rt.wasm_memory_buffer(vec![1; 4]).expect("a");
    let b = rt.wasm_memory_buffer(vec![2; 8]).expect("b");
    let g = rt.global_object();
    rt.set_property(g, "a", a).expect("a");
    rt.set_property(g, "b", b).expect("b");
    // Si uno no se puede prestar, los ya prestados vuelven y no corre nada.
    let n = rt.array_buffer(&[0]).expect("normal");
    assert!(rt.with_wasm_buffers_lent(&[a, n], |_, _| ()).is_none());
    assert_eq!(ev_in(&mut rt, "a.byteLength"), "4");
    let (_, backs) = rt
        .with_wasm_buffers_lent(&[a, b], |rt, loans| {
            assert_eq!(ev_in(rt, "a.byteLength + b.byteLength"), "0");
            loans[0].bytes[0] = 10;
            loans[1].bytes.resize(16, 3);
            rt.show_wasm_loans(loans, |rt, nuevos| {
                assert!(nuevos[0].is_none());
                let nb = nuevos[1].expect("b crecio");
                rt.set_property(g, "b", nb).expect("b");
                assert_eq!(ev_in(rt, "new Uint8Array(a)[0] + ':' + b.byteLength"), "10:16");
                ((), vec![a, nb])
            });
            assert_eq!(loans[1].bytes.len(), 16);
        })
        .expect("prestamo");
    assert!(backs.iter().all(|r| r.is_ok()));
    assert_eq!(ev_in(&mut rt, "a.byteLength + ':' + b.byteLength"), "4:16");
}

#[test]
fn prestamos_que_crecen_dentro_de_una_importacion() {
    let mut rt = runtime();
    let a = rt.wasm_memory_buffer(vec![1; 4]).expect("a");
    let g = rt.global_object();
    rt.set_property(g, "a", a).expect("a");
    let (_, backs) = rt.with_wasm_loans(|rt, loans| {
        assert_eq!(rt.lend_more(loans, a), Some(0));
        // Dentro de una importacion aparece otra memoria con su buffer: se presta tambien.
        let b = rt.show_wasm_loans(loans.loans(), |rt, _| {
            let b = rt.wasm_memory_buffer(vec![2; 8]).expect("b");
            rt.set_property(g, "b", b).expect("b");
            (b, vec![a])
        });
        assert_eq!(rt.lend_more(loans, b), Some(1));
        assert!(rt.lend_more(loans, b).is_none(), "no se presta dos veces");
        assert_eq!(ev_in(rt, "a.byteLength + b.byteLength"), "0");
        loans.loans()[1].bytes[0] = 9;
    });
    assert_eq!(backs.len(), 2);
    assert!(backs.iter().all(|r| r.is_ok()));
    assert_eq!(ev_in(&mut rt, "a.byteLength + ':' + new Uint8Array(b)[0]"), "4:9");
}
