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

/// Como `setup`, con los controles de los arboles en sombra.
fn setup_shadow(html: &str) -> (Document, Forms) {
    let doc = rsm_html::parse_document(html, rsm_html::ParserOptions::default());
    let mut f = Forms::default();
    for n in doc.shadow_including_inclusive_descendants(doc.root()) {
        f.register(&doc, n);
    }
    (doc, f)
}

/// Los elementos con ese `name`, tambien los de dentro de arboles en sombra.
fn all_named(doc: &Document, name: &str) -> Vec<NodeId> {
    doc.shadow_including_inclusive_descendants(doc.root()).filter(|&n| doc.attr(n, "name") == Some(name)).collect()
}

#[test]
fn controls_in_shadow_trees_are_kept_and_told_apart() {
    let html = "<input name=q><x-a><template shadowrootmode=open><input name=q><form action=/f><input name=r></form></template></x-a>
        <x-b><template shadowrootmode=closed><x-c><template shadowrootmode=open><input name=q><input name=s form=g><form id=g action=/g></form>
        </template></x-c></template></x-b><form id=g action=/luz></form>";
    let (doc, mut f) = setup_shadow(html);
    let q = all_named(&doc, "q");
    assert_eq!(q.len(), 3);
    for (i, &n) in q.iter().chain(&all_named(&doc, "r")).chain(&all_named(&doc, "s")).enumerate() {
        f.get_mut(n).unwrap().edit.set(format!("v{i}"));
        f.edited(&doc, n);
    }
    let saved = save(&doc, &f, &base());
    let got: Vec<(&str, &str, &str)> = saved.iter().map(|c| (c.form.as_str(), c.name.as_str(), c.values[0].as_str())).collect();
    assert_eq!(
        got,
        [
            ("No owner", "q", "v0"),
            ("<x-a> No owner", "q", "v1"),
            ("<x-a> https://e.org/f [r ] #0", "r", "v3"),
            ("<x-b><x-c> No owner", "q", "v2"),
            // El atributo `form` busca en su propio arbol.
            ("<x-b><x-c> https://e.org/g [s ] #0", "s", "v4"),
        ]
    );
    let (doc, f) = setup_shadow(html);
    let (restore, left) = matches(&doc, &f, &base(), saved);
    assert!(left.is_empty());
    let mut got: Vec<(NodeId, Restore)> = restore;
    let q = all_named(&doc, "q");
    let want = [(q[0], "v0"), (q[1], "v1"), (all_named(&doc, "r")[0], "v3"), (q[2], "v2"), (all_named(&doc, "s")[0], "v4")];
    assert_eq!(got.len(), want.len());
    for ((n, value), (node, restored)) in want.into_iter().zip(got.drain(..)) {
        assert_eq!((node, restored), (n, Restore::Value(value.into())));
    }
}

#[test]
fn shadow_controls_follow_the_privacy_of_what_holds_them() {
    let (doc, mut f) = setup_shadow(
        "<x-a autocomplete=cc-number><template shadowrootmode=open><input name=tarjeta></template></x-a>
         <form autocomplete=off><x-b><template shadowrootmode=open><input name=apagado></template></x-b></form>
         <x-c autocomplete=off><template shadowrootmode=open><x-d><template shadowrootmode=open><input name=hondo></template></x-d></template></x-c>
         <x-e><template shadowrootmode=open><input type=password name=clave><input autocomplete=one-time-code name=codigo><input name=bien></template></x-e>
         <x-f name=cvc><template shadowrootmode=open><input name=valor></template></x-f>",
    );
    for name in ["tarjeta", "apagado", "hondo", "clave", "codigo", "bien", "valor"] {
        let n = all_named(&doc, name)[0];
        f.get_mut(n).unwrap().edit.set("secreto".into());
        f.edited(&doc, n);
    }
    let saved = save(&doc, &f, &base());
    let got: Vec<(&str, bool)> = saved.iter().map(|c| (c.name.as_str(), c.card_code)).collect();
    assert_eq!(got, [("bien", false), ("valor", true)]);
}
