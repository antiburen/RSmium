//! `navigator.userAgentData` nativo con los datos del proceso (`set_ua_data`). Binario aparte
//! porque fija un valor global del proceso.
#![forbid(unsafe_code)]

mod common;
use common::*;

fn data() -> rsm_webapi::UaData {
    rsm_webapi::UaData {
        brands: vec![("RSmium".into(), "0".into(), "0.1.0".into()), ("Not A(Brand".into(), "24".into(), "24.0.0.0".into())],
        platform_version: "19.0.0".into(),
        full_version: "143.0.0.0".into(),
    }
}

#[test]
fn datos_de_agente_nativos() {
    // Datos no validos no se aceptan; los buenos, una vez.
    let mut bad = data();
    bad.brands[0].0 = "Mala\nmarca".into();
    assert!(!rsm_webapi::set_ua_data(bad));
    assert!(rsm_webapi::set_ua_data(data()));
    assert!(!rsm_webapi::set_ua_data(data()));
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const u = navigator.userAgentData;
        eq(u === navigator.userAgentData, true); eq(u instanceof NavigatorUAData, true); eq(Object.prototype.toString.call(u), '[object NavigatorUAData]');
        eq(JSON.stringify(u), '{"brands":[{"brand":"RSmium","version":"0"},{"brand":"Not A(Brand","version":"24"}],"mobile":false,"platform":"Windows"}');
        eq(Object.isFrozen(u.brands), true); eq(Object.isFrozen(u.brands[0]), true); eq(u.mobile, false); eq(u.platform, 'Windows');
        // Nativo: un detector no ve codigo JS.
        const d = Object.getOwnPropertyDescriptor(Navigator.prototype, 'userAgentData');
        eq(/\[native code\]/.test(Function.prototype.toString.call(d.get)), true);
        eq(/\[native code\]/.test(Function.prototype.toString.call(u.getHighEntropyValues)), true);
        throws(() => new NavigatorUAData(), 'TypeError');
        window.alta = null; window.malo = null;
        u.getHighEntropyValues(['platformVersion', 'fullVersionList', 'architecture', 'bitness', 'model', 'wow64', 'uaFullVersion', 'formFactors', 'inventada']).then(v => { alta = JSON.stringify(v); });
        u.getHighEntropyValues(5).catch(e => { malo = e.name; });
        "#,
    );
    w.run_tasks(10);
    assert_eq!(
        js(&mut w, "alta"),
        "{\"brands\":[{\"brand\":\"RSmium\",\"version\":\"0\"},{\"brand\":\"Not A(Brand\",\"version\":\"24\"}],\"mobile\":false,\"platform\":\"Windows\",\"platformVersion\":\"19.0.0\",\"fullVersionList\":[{\"brand\":\"RSmium\",\"version\":\"0.1.0\"},{\"brand\":\"Not A(Brand\",\"version\":\"24.0.0.0\"}],\"architecture\":\"x86\",\"bitness\":\"64\",\"model\":\"\",\"wow64\":false,\"uaFullVersion\":\"143.0.0.0\",\"formFactors\":[\"Desktop\"]}"
    );
    assert_eq!(js(&mut w, "malo"), "TypeError");
    // Fuera de un contexto seguro no existe, ni su interfaz.
    let (mut w, _) = window_with("<!DOCTYPE html>", rsm_webapi::WindowOptions { url: "http://example.test/".into(), ..Default::default() });
    check(&mut w, "eq('userAgentData' in navigator, false); eq(typeof NavigatorUAData, 'undefined');");
}
