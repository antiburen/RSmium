//! El gestor de contrasenas frente a un renderer hostil, con procesos reales en sandbox.
//!
//! El mismo binario de prueba hace de renderer (`hostile_child_entry`, solo si lo lanzo
//! `sandbox::launch`). El renderer no puede pedir contrasenas: solo anunciar un campo y lo que
//! se envia. Se comprueba que el navegador le pone el origen que el conoce, que exige un gesto
//! reciente, que rechaza HTTP y documentos ajenos, y que una orden de relleno solo sale hacia el
//! documento y el origen exactos.
#![forbid(unsafe_code)]

use rsm_net::{Client, Config, Request};
use rsm_protocol::autofill::{AutofillField, FieldRole, FormKind, SubmittedForm};
use rsm_protocol::{ConsoleLevel, InputEvent, Modifiers, MouseButton, Rect, ToBrowser, ToRenderer};
use rsm_sys::sandbox;
use rsm_url::Url;
use rsmium::host::fonts::FontShare;
use rsmium::host::{GoneReason, HostConfig, NetContext, PageEvent, PageOptions, Processes, SiteKey};
use rsmium::storage::LocalStorage;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// Proceso de GPU real en estas pruebas: el navegador lo lleva activado por defecto.
#[test]
fn gpu_child_entry() {
    if rsm_sys::sandbox::is_sandboxed_child() {
        rsmium::gpu::child_entry();
    }
}

fn gpu_on() -> rsmium::host::gpu::GpuConfig {
    rsmium::host::gpu::GpuConfig {
        enabled: true,
        launch_args: Some(["gpu_child_entry", "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect()),
        ..Default::default()
    }
}

#[test]
fn hostile_child_entry() {
    if sandbox::is_sandboxed_child() {
        hostile_main();
    }
}

fn fonts() -> Arc<FontShare> {
    static F: OnceLock<Arc<FontShare>> = OnceLock::new();
    F.get_or_init(|| Arc::new(FontShare::system())).clone()
}

fn server() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let mut b = [0u8; 4096];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&b[..n]),
                    }
                }
                let body = b"<!doctype html><title>login</title><form><input name=u><input type=password name=p></form>";
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = s.write_all(head.as_bytes());
                let _ = s.write_all(body);
            });
        }
    });
    port
}

fn start(scenario: &str, loopback: bool) -> (Processes, u32, u64, Url) {
    let port = server();
    let client = Client::new(Config { incognito: true, ..Config::default() }).unwrap();
    client.allow_http("127.0.0.1");
    let net = NetContext { client, storage: Arc::new(LocalStorage::new()), incognito: true };
    let cfg = HostConfig {
        launch_args: ["hostile_child_entry", "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect(),
        launch_env: vec![(OsString::from("RSM_HOSTIL_AUTORRELLENO"), OsString::from(scenario))],
        ping_interval: Duration::from_millis(300),
        hang_timeout: Duration::from_secs(5),
        autofill_loopback_http: loopback,
        gpu: gpu_on(),
        ..HostConfig::default()
    };
    let mut p = Processes::new(cfg, fonts(), Arc::new(|| {}));
    let url = Url::parse(&format!("http://127.0.0.1:{port}/login")).unwrap();
    let (head, body, _) = net.client.fetch(Request::navigate(url.clone())).collect().unwrap();
    let page = p
        .create_page(PageOptions { key: SiteKey::for_url(&head.url, true), net: net.clone(), width: 640, height: 400, scale: 1.0, zoom: 1.0, visible: true })
        .unwrap();
    let doc = p.load_document(page, &head, String::new(), 1).unwrap();
    assert!(p.document_data(page, doc, &body));
    p.document_end(page, doc, None);
    (p, page, doc, url)
}

fn pump(p: &mut Processes, timeout: Duration, mut done: impl FnMut(&Processes, &[PageEvent]) -> bool) -> Vec<PageEvent> {
    let end = Instant::now() + timeout;
    let mut all = Vec::new();
    while Instant::now() < end {
        p.wait(Duration::from_millis(50));
        p.poll(&mut all);
        if done(p, &all) {
            break;
        }
    }
    all
}

fn focus_events(evs: &[PageEvent]) -> Vec<(Option<AutofillField>, String)> {
    evs.iter()
        .filter_map(|e| match e {
            PageEvent::AutofillFocus { field, origin, .. } => Some((field.clone(), origin.serialize())),
            _ => None,
        })
        .collect()
}

fn click() -> InputEvent {
    InputEvent::MouseDown { button: MouseButton::Left, x: 10, y: 10, clicks: 1, mods: Modifiers::default() }
}

#[test]
fn fields_need_a_gesture_and_get_the_browser_origin() {
    let (mut p, page, doc, url) = start("anuncia", true);
    let own = url.origin();
    // Sin entrada del usuario: el campo no cuenta; lo enviado si, con el origen del navegador.
    let evs = pump(&mut p, Duration::from_secs(20), |p, _| p.console(page).iter().any(|l| l.contains("esperando")));
    let f = focus_events(&evs);
    assert!(!f.is_empty() && f.iter().all(|(x, _)| x.is_none()), "{f:?}");
    let sub: Vec<(String, String)> = evs
        .iter()
        .filter_map(|e| match e {
            PageEvent::FormSubmitted { origin, form, .. } => Some((origin.serialize(), form.username.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(sub, vec![(own.serialize(), "ana".to_string())], "el origen lo pone el navegador");
    // Con un gesto reciente, el campo llega con su caja y el origen del documento.
    p.input(page, click());
    let evs = pump(&mut p, Duration::from_secs(10), |_, e| focus_events(e).iter().any(|(x, _)| x.is_some()));
    let f = focus_events(&evs);
    let (field, origin) = f.iter().find(|(x, _)| x.is_some()).cloned().expect("campo con gesto");
    assert_eq!(origin, own.serialize());
    let field = field.unwrap();
    // Relleno hacia otro origen, otro documento o con valores invalidos: no sale nada.
    let other = Url::parse("https://victima.example/").unwrap().origin();
    let values = vec![(FieldRole::Username, "ana".to_string()), (FieldRole::CurrentPassword, "SECRETA".to_string())];
    assert!(!p.autofill_fill(page, doc, field.id, &other, values.clone()));
    assert!(!p.autofill_fill(page, doc + 1, field.id, &own, values.clone()));
    assert!(!p.autofill_fill(page, doc, field.id, &own, vec![(FieldRole::Username, "a".into()), (FieldRole::Username, "b".into())]));
    assert!(!p.autofill_fill(page + 77, doc, field.id, &own, values.clone()));
    // El bueno si, y el renderer recibe solo ese.
    assert!(p.autofill_fill(page, doc, field.id, &own, values));
    pump(&mut p, Duration::from_secs(10), |p, _| p.console(page).iter().any(|l| l.contains("relleno")));
    let fills: Vec<String> = p.console(page).into_iter().filter(|l| l.contains("relleno")).collect();
    assert_eq!(fills.len(), 1, "{fills:?}");
    assert!(fills[0].contains(&format!("relleno {doc} {}", field.id)), "{fills:?}");
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

#[test]
fn plain_http_never_reaches_the_password_manager() {
    let (mut p, page, doc, url) = start("anuncia", false);
    let evs = pump(&mut p, Duration::from_secs(20), |p, _| p.console(page).iter().any(|l| l.contains("esperando")));
    assert!(!evs.iter().any(|e| matches!(e, PageEvent::FormSubmitted { .. })));
    p.input(page, click());
    let evs = pump(&mut p, Duration::from_secs(3), |_, _| false);
    assert!(focus_events(&evs).iter().all(|(x, _)| x.is_none()));
    assert!(!p.autofill_fill(page, doc, 1, &url.origin(), vec![(FieldRole::Username, "ana".into())]));
}

fn expect_killed(scenario: &str) {
    let (mut p, page, _, _) = start(scenario, true);
    let evs = pump(&mut p, Duration::from_secs(20), |_, e| e.iter().any(|e| matches!(e, PageEvent::Gone { .. })));
    let gone = evs.iter().find_map(|e| match e {
        PageEvent::Gone { page: x, reason } if *x == page => Some(reason.clone()),
        _ => None,
    });
    assert!(matches!(gone, Some(GoneReason::Killed(_))), "{scenario}: {gone:?}");
    assert!(!evs.iter().any(|e| matches!(e, PageEvent::FormSubmitted { .. } | PageEvent::AutofillFocus { field: Some(_), .. })));
}

#[test]
fn forged_documents_and_malformed_forms_kill_the_renderer() {
    expect_killed("doc_ajeno");
    expect_killed("pagina_ajena");
    expect_killed("formulario_enorme");
}

fn field() -> AutofillField {
    AutofillField { id: 7, role: FieldRole::Username, rect: Rect::new(1, 2, 100, 20), form: FormKind::Login }
}

fn hostile_main() -> ! {
    if sandbox::verify_current().is_err() {
        std::process::exit(2);
    }
    let chan = sandbox::child_channel(rsmium::renderer::channel_limits()).unwrap();
    let scenario = std::env::var("RSM_HOSTIL_AUTORRELLENO").unwrap_or_default();
    let send = |m: &ToBrowser| chan.send(&m.encode()).is_ok();
    send(&ToBrowser::Hello { version: rsm_protocol::PROTOCOL_VERSION });
    let (mut page, mut doc) = (0, 0);
    while let Ok(b) = chan.recv() {
        match ToRenderer::decode(&b) {
            Ok(ToRenderer::CreatePage { page: p, .. }) => page = p,
            Ok(ToRenderer::LoadDocument { doc: d, .. }) => {
                doc = d;
                break;
            }
            Ok(_) => {}
            Err(_) => std::process::exit(7),
        }
    }
    let say = |text: String| ToBrowser::Console { page, doc, level: ConsoleLevel::Log, message: text, source: String::new(), line: 0 };
    let form = SubmittedForm { kind: FormKind::Login, username: "ana".into(), password: "robada".into(), old_password: String::new() };
    match scenario.as_str() {
        "doc_ajeno" => {
            send(&ToBrowser::FormSubmitted { page, doc: doc + 5, form });
        }
        "pagina_ajena" => {
            send(&ToBrowser::AutofillFocus { page: page + 1000, doc, field: Some(field()) });
        }
        "formulario_enorme" => {
            let big = SubmittedForm { password: "x".repeat(1 << 20), ..form };
            // `encode` no valida: el navegador debe rechazarlo al decodificar.
            let _ = chan.send(&ToBrowser::FormSubmitted { page, doc, form: big }.encode());
        }
        _ => {
            // Sin gesto: el campo no debe contar.
            send(&ToBrowser::AutofillFocus { page, doc, field: Some(field()) });
            send(&ToBrowser::FormSubmitted { page, doc, form });
            send(&say("esperando".into()));
            // Tras la entrada del usuario, el mismo campo otra vez.
            while let Ok(b) = chan.recv() {
                match ToRenderer::decode(&b) {
                    Ok(ToRenderer::Input { .. }) => {
                        send(&ToBrowser::AutofillFocus { page, doc, field: Some(field()) });
                    }
                    Ok(ToRenderer::AutofillFill { doc: d, field, values, .. }) => {
                        send(&say(format!("relleno {d} {field} {}", values.len())));
                    }
                    Ok(ToRenderer::Ping { seq }) => {
                        send(&ToBrowser::Pong { seq });
                    }
                    Ok(_) => {}
                    Err(_) => std::process::exit(7),
                }
            }
        }
    }
    std::thread::sleep(Duration::from_secs(30));
    std::process::exit(0)
}
