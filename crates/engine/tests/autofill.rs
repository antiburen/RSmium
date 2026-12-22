//! Autorrelleno: anuncio del campo con el foco, envio de formularios con contrasena y relleno,
//! con y sin scripts.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_engine::autofill::{FormKind, Role};

const LOGIN: &str = "<!DOCTYPE html><form id=f action=/entrar method=post><input id=u name=u autocomplete=username><input id=p type=password name=p><input id=x name=x readonly><button id=b>Entrar</button></form><input id=fuera>";

fn last_role(t: &Test) -> Option<Role> {
    t.host.autofill.last().and_then(|f| f.as_ref().map(|f| f.role))
}

fn run(mut t: Test) {
    t.load(LOGIN);
    t.click_on("u");
    assert_eq!(last_role(&t), Some(Role::Username));
    let f = t.host.autofill.last().cloned().flatten().unwrap();
    assert!(f.rect.w > 0 && f.form == FormKind::Login);
    t.click_on("p");
    assert_eq!(last_role(&t), Some(Role::CurrentPassword));
    let id = t.host.autofill.last().cloned().flatten().unwrap().id;
    // Un campo sin papel y fuera del formulario: no hay nada que rellenar.
    t.click_on("fuera");
    assert_eq!(t.host.autofill.last(), Some(&None));
    // El identificador del campo anterior ya no vale.
    let values = vec![(Role::Username, "ana".to_string()), (Role::CurrentPassword, "Secreta-1".to_string())];
    assert_eq!(t.page.autofill(&mut t.host, id, &values), 0);
    assert_eq!(t.value("u"), "");
    t.click_on("p");
    let id = t.host.autofill.last().cloned().flatten().unwrap().id;
    assert_eq!(t.page.autofill(&mut t.host, id, &values), 2);
    t.settle();
    assert_eq!((t.value("u").as_str(), t.value("p").as_str(), t.value("x").as_str()), ("ana", "Secreta-1", ""));
    // Al enviar, el anfitrion recibe lo enviado.
    t.click_on("b");
    t.settle();
    let s = t.host.submitted.last().expect("envio anunciado");
    assert_eq!((s.kind, s.username.as_str(), s.password.as_str()), (FormKind::Login, "ana", "Secreta-1"));
    assert!(t.host.navigations.last().is_some_and(|n| n.url.ends_with("/entrar")));
}

#[test]
fn without_scripts() {
    run(Test::new());
}

#[test]
fn with_scripts() {
    run(Test::scripted());
}

#[test]
fn scripts_see_the_fill_and_script_submissions_are_reported() {
    let mut t = Test::scripted();
    t.load("<!DOCTYPE html><form id=f action=/r method=post><input id=u name=u><input id=p type=password name=p autocomplete=new-password><input id=q type=password name=q autocomplete=new-password></form><script>var seen='';document.getElementById('p').addEventListener('input',e=>seen=e.target.value.length);</script>");
    t.click_on("p");
    let f = t.host.autofill.last().cloned().flatten().unwrap();
    assert_eq!((f.role, f.form), (Role::NewPassword, FormKind::Signup));
    t.page.autofill(&mut t.host, f.id, &[(Role::NewPassword, "Nueva-Clave-2".to_string())]);
    t.settle();
    assert_eq!(t.js("seen"), "13");
    assert_eq!(t.js("document.getElementById('q').value"), "Nueva-Clave-2");
    t.js("document.getElementById('u').value='luis'; document.getElementById('f').submit()");
    t.settle();
    let s = t.host.submitted.last().expect("envio por script");
    assert_eq!((s.kind, s.username.as_str(), s.password.as_str()), (FormKind::Signup, "luis", "Nueva-Clave-2"));
}
