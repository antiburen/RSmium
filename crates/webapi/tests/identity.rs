//! Identidad fijada por el proceso (`set_identity`): el agente de usuario de `navigator` y el
//! `window.chrome` de Chrome. Binario aparte porque cambia un valor global del proceso.
#![forbid(unsafe_code)]

mod common;
use common::*;

#[test]
fn identidad_del_proceso() {
    rsm_webapi::set_identity(Some("RSmium/9.9.9"), Some(true));
    // Lo que no es ASCII imprimible no se acepta, y el primero que se fijo se queda.
    rsm_webapi::set_identity(Some("Otro/1\r\nX: y"), None);
    assert_eq!(rsm_webapi::user_agent(), "RSmium/9.9.9");
    // Un documento que llego por HTTP/1.1: `loadTimes` dice el protocolo de su peticion.
    let mut navigation = rsm_webapi::NavigationTiming::default();
    navigation.response.next_hop_protocol = "http/1.1".into();
    let (mut w, _) = window_with(
        "<!DOCTYPE html><title>prueba</title>",
        rsm_webapi::WindowOptions { url: "https://example.test/".into(), navigation, ..Default::default() },
    );
    check(
        &mut w,
        r#"
        eq(navigator.userAgent, 'RSmium/9.9.9'); eq(navigator.appVersion, 'RSmium/9.9.9'); eq(clientInformation.userAgent, 'RSmium/9.9.9');
        eq('userAgentData' in navigator, false); eq(navigator.vendor, '');
        // El de Chrome en una pagina normal: `loadTimes`, `csi` y `app`, sin `runtime` (solo lo
        // tienen las extensiones) y sin capacidades.
        eq(typeof window.chrome, 'object'); eq(chrome === null, false); eq(Object.getPrototypeOf(chrome), Object.prototype);
        eq(Object.keys(chrome).join(), 'loadTimes,csi,app'); eq(Object.getOwnPropertySymbols(chrome).length, 0);
        eq(typeof chrome.runtime, 'undefined');
        eq(String(chrome.loadTimes), 'function () { [native code] }'); eq(chrome.loadTimes.name, '');
        const lt = chrome.loadTimes();
        eq(Object.keys(lt).join(), 'requestTime,startLoadTime,commitLoadTime,finishDocumentLoadTime,finishLoadTime,firstPaintTime,firstPaintAfterLoadTime,navigationType,wasFetchedViaSpdy,wasNpnNegotiated,npnNegotiatedProtocol,wasAlternateProtocolAvailable,connectionInfo');
        eq(lt.navigationType, 'Other'); eq(lt.npnNegotiatedProtocol, 'unknown'); eq(lt.connectionInfo, 'http/1.1'); eq(lt.wasFetchedViaSpdy, false);
        // En segundos, en la linea de tiempo de `performance.timing`.
        eq(lt.requestTime, performance.timing.navigationStart / 1000); eq(lt.firstPaintAfterLoadTime, 0);
        assert(lt !== chrome.loadTimes(), 'objeto nuevo');
        const c = chrome.csi();
        eq(Object.keys(c).join(), 'startE,onloadT,pageT,tran'); eq(c.startE, performance.timing.navigationStart); eq(c.tran, 15);
        assert(c.pageT >= 0);
        eq(chrome.app.isInstalled, false); eq(chrome.app.getDetails(), null); eq(chrome.app.getIsInstalled(), false);
        eq(chrome.app.runningState(), 'cannot_run'); eq(chrome.app.InstallState.NOT_INSTALLED, 'not_installed');
        eq(chrome.app.RunningState.READY_TO_RUN, 'ready_to_run');
        throws(() => chrome.app.installState(), 'TypeError');
        globalThis.estado = []; chrome.app.installState(s => estado.push(s)); eq(estado.length, 0, 'en otra tarea');
        eq(JSON.stringify(chrome), '{"app":{"isInstalled":false,"InstallState":{"DISABLED":"disabled","INSTALLED":"installed","NOT_INSTALLED":"not_installed"},"RunningState":{"CANNOT_RUN":"cannot_run","READY_TO_RUN":"ready_to_run","RUNNING":"running"}}}');
        // Como en Chrome: una propiedad de datos de la ventana que la pagina puede sustituir.
        const d = Object.getOwnPropertyDescriptor(window, 'chrome'); eq(d.writable, true); eq(d.enumerable, true);
        window.chrome = 5; eq(window.chrome, 5);
        "#,
    );
    w.run_tasks(100);
    assert_eq!(js(&mut w, "estado.join()"), "not_installed");

    // Por HTTP/2 y tras recargar, o desde el historial.
    for (kind, name) in [(1, "Reload"), (2, "BackForward")] {
        let mut navigation = rsm_webapi::NavigationTiming { kind, ..Default::default() };
        navigation.response.next_hop_protocol = "h2".into();
        let (mut w, _) = window_with("<!DOCTYPE html>", rsm_webapi::WindowOptions { url: "https://example.test/".into(), navigation, ..Default::default() });
        let got = js(
            &mut w,
            "const t = chrome.loadTimes(); [t.navigationType, t.connectionInfo, t.npnNegotiatedProtocol, t.wasNpnNegotiated, t.wasFetchedViaSpdy, t.firstPaintTime].join()",
        );
        assert_eq!(got, format!("{name},h2,h2,true,true,0"));
    }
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
