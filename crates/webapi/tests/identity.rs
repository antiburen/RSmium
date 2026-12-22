//! Identidad fijada por el proceso (`set_identity`): el agente de usuario de `navigator` y el
//! `window.chrome` vacio. Binario aparte porque cambia un valor global del proceso.
#![forbid(unsafe_code)]

mod common;
use common::*;

#[test]
fn identidad_del_proceso() {
    rsm_webapi::set_identity(Some("RSmium/9.9.9"), Some(true));
    // Lo que no es ASCII imprimible no se acepta, y el primero que se fijo se queda.
    rsm_webapi::set_identity(Some("Otro/1\r\nX: y"), None);
    assert_eq!(rsm_webapi::user_agent(), "RSmium/9.9.9");
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        eq(navigator.userAgent, 'RSmium/9.9.9'); eq(navigator.appVersion, 'RSmium/9.9.9'); eq(clientInformation.userAgent, 'RSmium/9.9.9');
        eq('userAgentData' in navigator, false); eq(navigator.vendor, '');
        // Existe, es un objeto vacio y no da datos ni capacidades.
        eq(typeof window.chrome, 'object'); eq(chrome === null, false); eq(Object.getPrototypeOf(chrome), Object.prototype);
        eq(Object.getOwnPropertyNames(chrome).length, 0); eq(Object.getOwnPropertySymbols(chrome).length, 0);
        eq(typeof chrome.runtime, 'undefined'); eq(typeof chrome.loadTimes, 'undefined'); eq(typeof chrome.csi, 'undefined'); eq(typeof chrome.app, 'undefined');
        eq(JSON.stringify(chrome), '{}');
        // Como en Chrome: una propiedad de datos de la ventana que la pagina puede sustituir.
        const d = Object.getOwnPropertyDescriptor(window, 'chrome'); eq(d.writable, true); eq(d.enumerable, true);
        window.chrome = 5; eq(window.chrome, 5);
        "#,
    );
}

/// `navigator.deviceMemory`: con la memoria del equipo, redondeada como Chrome y solo en contextos
/// seguros (en los demas no existe).
#[test]
fn memoria_del_equipo() {
    rsm_webapi::set_physical_memory_mb(16_236);
    let (mut w, _) = window();
    check(&mut w, "eq(navigator.deviceMemory, 8); eq('deviceMemory' in navigator, true); eq(isSecureContext, true);");
    let (mut w, _) = window_with("<!DOCTYPE html>", rsm_webapi::WindowOptions { url: "http://example.test/".into(), ..Default::default() });
    check(&mut w, "eq(isSecureContext, false); eq('deviceMemory' in navigator, false); eq(navigator.deviceMemory, undefined);");
}
