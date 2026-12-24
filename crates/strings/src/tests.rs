use super::*;
use std::sync::Mutex;

/// El idioma es global: las pruebas que lo cambian van de una en una.
static LOCK: Mutex<()> = Mutex::new(());

/// Letras y signos que solo aparecen en espanol: no pueden quedar en el texto en ingles.
const SPANISH_ONLY: &[char] = &['á', 'é', 'í', 'ó', 'ú', 'ñ', 'Á', 'É', 'Í', 'Ó', 'Ú', 'Ñ', '¿', '¡', '«', '»'];

/// Palabras espanolas frecuentes que delatan un texto sin traducir.
const SPANISH_WORDS: &[&str] = &[" de ", " la ", " el ", " los ", " las ", " una ", " con ", " para ", " que ", " no se ", " este ", " esta "];

/// Textos que son iguales en los dos idiomas a proposito.
const SAME_IN_BOTH: &[&str] = &["ZOOM", "JAVASCRIPT", "PW_REAUTH_CAPTION", "LANGUAGE_ENGLISH", "LANGUAGE_SPANISH"];

fn looks_spanish(s: &str) -> bool {
    let padded = format!(" {} ", s.to_lowercase());
    s.chars().any(|c| SPANISH_ONLY.contains(&c)) || SPANISH_WORDS.iter().any(|w| padded.contains(w))
}

fn with_lang<R>(l: Lang, f: impl FnOnce() -> R) -> R {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let prev = lang();
    set_lang(l);
    let r = f();
    set_lang(prev);
    r
}

#[test]
fn every_text_has_both_languages() {
    assert!(ALL.len() > 200, "faltan textos en la lista: {}", ALL.len());
    for (name, t) in ALL {
        assert!(!t.es.trim().is_empty(), "{name}: falta el espanol");
        assert!(!t.en.trim().is_empty(), "{name}: falta el ingles");
        if *name != "LANGUAGE_SPANISH" {
            assert!(!looks_spanish(t.en), "{name}: el ingles parece espanol: {:?}", t.en);
        }
        if !SAME_IN_BOTH.contains(name) {
            assert_ne!(t.es, t.en, "{name}: sin traducir");
        }
    }
}

/// Ningun texto se queda fuera de `ALL` (y por tanto de las pruebas de traduccion).
#[test]
fn all_lists_every_text() {
    let src = include_str!("lib.rs");
    let declared: Vec<&str> = src.lines().filter_map(|l| l.strip_prefix("pub const ")?.split_once(": &Text =").map(|(n, _)| n)).collect();
    let listed: Vec<&str> = ALL.iter().map(|(n, _)| *n).collect();
    assert_eq!(declared, listed);
    for (name, t) in ALL {
        let decl = src.lines().find(|l| l.starts_with(&format!("pub const {name}: &Text"))).unwrap();
        assert!(decl.contains(&format!("{:?}", t.es)) || src.contains(&format!("{:?}", t.es)), "{name}");
    }
}

#[test]
fn names_are_unique() {
    let mut names: Vec<&str> = ALL.iter().map(|(n, _)| *n).collect();
    names.sort_unstable();
    let before = names.len();
    names.dedup();
    assert_eq!(before, names.len());
}

#[test]
fn deref_follows_the_language() {
    with_lang(Lang::En, || {
        let s: &str = NEW_TAB;
        assert_eq!(s, "New tab");
        assert_eq!(NEW_TAB.to_string(), "New tab");
        assert_eq!(String::from(CLOSE), "Close");
        assert_eq!(CLEAR_RANGES[4].get(), "All time");
    });
    with_lang(Lang::Es, || {
        let s: &str = NEW_TAB;
        assert_eq!(s, "Nueva pestaña");
        assert_eq!(ADDR_FIELDS[0].get(), "Nombre y apellidos");
    });
}

/// Todas las funciones que componen textos, con los dos idiomas.
fn composed() -> Vec<String> {
    let hosts: Vec<String> = ["a.example", "b.example", "c.example", "d.example"].iter().map(|s| s.to_string()).collect();
    let mut v = vec![
        omnibox_placeholder("DuckDuckGo"),
        search_with("DuckDuckGo"),
        search_for("rust", "DuckDuckGo"),
        waiting_for("a.example"),
        cookies_in_use(0),
        cookies_in_use(1),
        cookies_in_use(5),
        tp_sites(&hosts[..2]),
        tp_sites(&hosts),
        tp_exception("a.example"),
        tp_access("a.example", "b.example", true),
        tp_access("a.example", "b.example", false),
        storage_access_prompt("a.example"),
        page_says("https://a.example"),
        fullscreen_by("https://a.example"),
        pointer_locked_by("https://a.example"),
        embedded_page_says("https://a.example"),
        chooser_title("https://a.example", false, false, false),
        chooser_title("null", true, true, false),
        chooser_title("null", false, false, true),
        file_count(1),
        file_count(3),
        upload_folder_title(1),
        upload_folder_title(3),
        upload_folder_text("https://a.example", true),
        wants("https://a.example"),
        dl_progress(1500, 3_000_000),
        about("0.1.0"),
        err_dns("a.example"),
        err_refused("a.example"),
        err_connect("a.example"),
        err_timeout("a.example"),
        err_closed("a.example"),
        err_tls("a.example", 0x80090325),
        err_redirects("a.example"),
        err_blocked("Mixed"),
        err_invalid("a.example"),
        cert_text("a.example"),
        cert_hsts("a.example"),
        cert_no_bypass("a.example"),
        http_text("a.example"),
        unsupported_text("mailto"),
        pw_imported(3, 1),
        form_too_short(5, 2),
        form_too_long(5, 9),
        form_under_min("3"),
        form_over_max("7"),
        shortcut("Ctrl+Shift+Del"),
        shortcut("Alt+Left"),
    ];
    v.extend((0..9).map(permission_short));
    v
}

#[test]
fn composed_texts_are_translated() {
    let es = with_lang(Lang::Es, composed);
    let en = with_lang(Lang::En, composed);
    assert_eq!(es.len(), en.len());
    for (e, i) in es.iter().zip(&en) {
        assert!(!i.is_empty() && !e.is_empty());
        assert!(!looks_spanish(i), "el ingles parece espanol: {i:?} (espanol: {e:?})");
    }
    // Solo los nombres propios coinciden.
    let same: Vec<_> = es.iter().zip(&en).filter(|(a, b)| a == b).map(|(a, _)| a.clone()).collect();
    assert_eq!(same, vec!["MIDI".to_string()]);
}

#[test]
fn shortcuts_and_numbers() {
    with_lang(Lang::Es, || {
        assert_eq!(shortcut("Ctrl+Shift+N"), "Ctrl+Mayús+N");
        assert_eq!(shortcut("Alt+Right"), "Alt+Derecha");
        assert_eq!(bytes(1536), "1,5 KB");
    });
    with_lang(Lang::En, || {
        assert_eq!(shortcut("Ctrl+Shift+Del"), "Ctrl+Shift+Del");
        assert_eq!(bytes(1536), "1.5 KB");
        assert_eq!(bytes(12), "12 B");
    });
}

#[test]
fn language_choice() {
    let v = |t: &[&str]| t.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(Lang::from_ui_languages(&v(&["es-ES", "en-US"])), Lang::Es);
    assert_eq!(Lang::from_ui_languages(&v(&["es-MX"])), Lang::Es);
    assert_eq!(Lang::from_ui_languages(&v(&["en-GB", "es-ES"])), Lang::En);
    // Cualquier otro idioma de Windows, como en Chrome sin esa traduccion: ingles.
    assert_eq!(Lang::from_ui_languages(&v(&["de-DE", "es-ES"])), Lang::En);
    assert_eq!(Lang::from_ui_languages(&[]), Lang::En);
    assert_eq!(Lang::parse("EN"), Some(Lang::En));
    assert_eq!(Lang::parse("es_419"), Some(Lang::Es));
    assert_eq!(Lang::parse("fr"), None);
    assert_eq!(Lang::parse(""), None);
}
