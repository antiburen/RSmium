use super::*;

fn setup(html: &str) -> (Document, Forms) {
    let doc = rsm_html::parse_document(html, rsm_html::ParserOptions::default());
    let mut f = Forms::default();
    for n in doc.descendants(doc.root()) {
        f.register(&doc, n);
    }
    (doc, f)
}

fn base() -> Url {
    Url::parse("https://e.org/a/pagina?x=1").unwrap()
}

fn named(doc: &Document, name: &str) -> NodeId {
    doc.descendants(doc.root()).find(|&n| doc.attr(n, "name") == Some(name)).unwrap()
}

/// Escribe como lo hace el usuario.
fn type_into(doc: &Document, f: &mut Forms, name: &str, text: &str) {
    let n = named(doc, name);
    f.get_mut(n).unwrap().edit.set(text.to_string());
    f.edited(doc, n);
}

fn names(saved: &[SavedControl]) -> Vec<&str> {
    saved.iter().map(|c| c.name.as_str()).collect()
}

#[test]
fn keeps_what_differs_from_the_page() {
    let (doc, mut f) = setup(
        "<form action='/enviar?t=1'><input name=a value=antes><input name=b><textarea name=t>uno</textarea>
         <input type=checkbox name=c><input type=checkbox name=d checked><input type=radio name=r value=1 checked><input type=radio name=r value=2>
         <select name=s><option value=x>x<option value=y>y</select><select name=m multiple><option selected>p<option>q</select></form>",
    );
    assert!(save(&doc, &f, &base()).is_empty());
    type_into(&doc, &mut f, "a", "despues");
    type_into(&doc, &mut f, "t", "uno\ndos");
    f.check(&doc, named(&doc, "c"), true);
    f.check(&doc, named(&doc, "d"), false);
    let second = doc.descendants(doc.root()).filter(|&n| doc.attr(n, "name") == Some("r")).nth(1).unwrap();
    f.check(&doc, second, true);
    f.choose(&doc, named(&doc, "s"), vec![1]);
    f.choose(&doc, named(&doc, "m"), vec![0, 1]);
    let saved = save(&doc, &f, &base());
    let got: Vec<(&str, u32, Vec<&str>)> = saved.iter().map(|c| (c.name.as_str(), c.nth, c.values.iter().map(String::as_str).collect())).collect();
    assert_eq!(
        got,
        [
            ("a", 0, vec!["despues"]),
            ("t", 0, vec!["uno\ndos"]),
            ("c", 0, vec!["on"]),
            ("d", 0, vec!["off"]),
            ("r", 0, vec!["off"]),
            ("r", 1, vec!["on"]),
            ("s", 0, vec!["y", "1"]),
            ("m", 0, vec!["p", "0", "q", "1"]),
        ]
    );
    assert!(saved.iter().all(|c| c.form == "https://e.org/enviar [a b ] #0"), "{saved:?}");
}

#[test]
fn never_keeps_passwords_secrets_or_what_cannot_be_typed() {
    let (mut doc, mut f) = setup(
        "<form><input type=password name=clave><input type=password name=vista><input type=hidden name=oculto value=v>
         <input type=file name=archivo><input autocomplete=off name=apagado><input autocomplete='billing CC-Number' name=tarjeta>
         <input autocomplete=cc-csc name=cvc><input autocomplete=one-time-code name=codigo><input autocomplete='section-a current-password' name=actual>
         <input autocomplete=new-password name=nueva><input disabled name=desactivado><input readonly name=fijo><textarea readonly name=nota></textarea>
         <input type=submit name=enviar><input name=bien></form>
         <form autocomplete=OFF><input name=en_apagado><select name=lista><option>1<option>2</select></form>",
    );
    // La pagina ensena la contrasena: el campo sigue sin guardarse.
    let shown = named(&doc, "vista");
    doc.set_attr(shown, "type", "text");
    f.refresh(&doc, shown);
    assert_eq!(f.kind(shown), Some(Kind::Text));
    for name in ["clave", "vista", "oculto", "apagado", "tarjeta", "cvc", "codigo", "actual", "nueva", "desactivado", "fijo", "nota", "bien", "en_apagado"] {
        type_into(&doc, &mut f, name, "secreto");
    }
    f.choose(&doc, named(&doc, "lista"), vec![1]);
    assert_eq!(names(&save(&doc, &f, &base())), ["bien"]);
}

#[test]
fn fills_the_same_controls_and_leaves_the_changed_ones() {
    let html = "<input name=suelto><form action=/f><input name=a><input name=a><input type=checkbox name=c>
        <select name=s><option value=x>x<option value=y>y</select></form><form action=/f><input name=a></form>";
    let (doc, mut f) = setup(html);
    let a: Vec<NodeId> = doc.descendants(doc.root()).filter(|&n| doc.attr(n, "name") == Some("a")).collect();
    for (i, &n) in a.iter().enumerate() {
        f.get_mut(n).unwrap().edit.set(format!("v{i}"));
        f.edited(&doc, n);
    }
    type_into(&doc, &mut f, "suelto", "s");
    f.check(&doc, named(&doc, "c"), true);
    f.choose(&doc, named(&doc, "s"), vec![1]);
    let saved = save(&doc, &f, &base());

    // La misma pagina vuelta a cargar, con algo ya escrito en uno.
    let (doc, mut f) = setup(html);
    type_into(&doc, &mut f, "suelto", "escrito");
    let (restore, left) = matches(&doc, &f, &base(), saved.clone());
    assert!(left.is_empty());
    let a: Vec<NodeId> = doc.descendants(doc.root()).filter(|&n| doc.attr(n, "name") == Some("a")).collect();
    let expected = [
        (a[0], Restore::Value("v0".into())),
        (a[1], Restore::Value("v1".into())),
        (named(&doc, "c"), Restore::Checked(true)),
        (named(&doc, "s"), Restore::Selected(vec![1])),
        (a[2], Restore::Value("v2".into())),
    ];
    assert_eq!(restore, expected);

    // Con otro formulario (otra direccion u otros campos) no se rellena.
    for other in ["<form action=/otra><input name=a><input name=a></form>", "<form action=/f><input name=a><input name=b></form>"] {
        let (doc, f) = setup(other);
        assert!(matches(&doc, &f, &base(), saved.clone()).0.is_empty(), "{other}");
    }
}

#[test]
fn oversized_values_are_dropped_and_the_rest_kept() {
    let (doc, mut f) = setup(
        "<textarea name=grande></textarea><input name=ok><textarea name=a></textarea><textarea name=b></textarea><textarea name=c></textarea><textarea name=d></textarea><textarea name=e></textarea><input name=fin>",
    );
    type_into(&doc, &mut f, "grande", &"x".repeat(MAX_VALUE + 1));
    type_into(&doc, &mut f, "ok", "si");
    for n in ["a", "b", "c", "d", "e"] {
        type_into(&doc, &mut f, n, &"y".repeat(MAX_VALUE));
    }
    type_into(&doc, &mut f, "fin", "cabe");
    let saved = save(&doc, &f, &base());
    assert_eq!(names(&saved), ["ok", "a", "b", "c", "fin"]);
}
