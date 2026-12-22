//! Almacen oculto del anfitrion en los objetos (nombre privado por ventana): invisible y no
//! falsificable desde la pagina, por ninguna via.
#![forbid(unsafe_code)]

mod common;
use common::*;

#[test]
fn el_almacen_oculto_no_se_ve_desde_la_pagina() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const objs = [document.body, document, window, new Event('x'), new Blob(['a']), new AbortController().signal, document.createElement('div').classList];
        for (const o of objs) {
            eq(Object.getOwnPropertySymbols(o).length, 0, 'simbolos de ' + o);
            assert(!Reflect.ownKeys(o).some(k => typeof k === 'symbol'), 'ownKeys de ' + o);
            for (const k in o) assert(typeof k === 'string');
        }
        // Un Proxy no hereda el almacen de su objetivo (como `#x in proxy`) ni lo ve su trampa.
        let vistas = [];
        const p = new Proxy(document.body, { ownKeys(t) { const k = Reflect.ownKeys(t); vistas.push(...k); return k }, getOwnPropertyDescriptor: (t, k) => Reflect.getOwnPropertyDescriptor(t, k) });
        Object.getOwnPropertySymbols(p);
        assert(!vistas.some(k => typeof k === 'symbol'));
        throws(() => Node.prototype.appendChild.call(p, document.createElement('i')), 'TypeError');
        throws(() => Object.getOwnPropertyDescriptor(Node.prototype, 'nodeName').get.call(p), 'TypeError');
        // Copias: lo clonado es un objeto nuevo con su propio almacen; nada se filtra.
        throws(() => structuredClone(new Event('q')), 'DataCloneError');
        const ev = new Event('y'), copia = Object.assign({}, ev);
        eq(Object.getOwnPropertySymbols(copia).length, 0);
        eq(Object.getOwnPropertySymbols(structuredClone(copia)).length, 0);
        throws(() => Event.prototype.stopPropagation.call(copia), 'TypeError');
        // Desde otra ventana tampoco.
        const f = document.createElement('iframe'); document.body.append(f);
        const cw = f.contentWindow;
        eq(cw.Object.getOwnPropertySymbols(document.body).length, 0);
        eq(cw.Reflect.ownKeys(new Event('z')).filter(k => typeof k === 'symbol').length, 0);
        // El perfilador de diagnostico no existe sin RSM_JS_PERFIL.
        eq(typeof __rsmPerfilJs, 'undefined');
        eq('__rsmPerfilJs' in window, false);
        "#,
    );
}
