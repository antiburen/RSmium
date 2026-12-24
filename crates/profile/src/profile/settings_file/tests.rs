//! La copia de los ajustes: cuando vale, cuando no, y que todo lo que borra la alcanza.

use super::*;
use std::fs::File;
use std::os::windows::fs::OpenOptionsExt;

const SITE: &str = "https://a.example";

fn folder(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("rsm-ajustes-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn hold(path: &Path, share: u32) -> File {
    std::fs::OpenOptions::new().read(true).share_mode(share).open(path).unwrap()
}

/// Un perfil guardado con tema oscuro y un permiso denegado en [`SITE`].
fn saved_profile(name: &str) -> (PathBuf, PathBuf, PathBuf) {
    let d = folder(name);
    let mut p = Profile::open(&d);
    p.settings.theme = THEME_DARK;
    p.settings.set_permission(SITE, 1, Some(false));
    p.dirty_settings = true;
    assert!(p.save());
    let (main, copy) = (d.join(F_SETTINGS), d.join(F_SETTINGS_COPY));
    (d, main, copy)
}

fn denied() -> (String, u32) {
    (SITE.to_string(), 2)
}

fn contents(path: &Path) -> Option<Settings> {
    load_file(path, None).and_then(|data| decode_settings(&data)).map(|s| s.0)
}

fn change(dir: &Path, edit: impl Fn(&mut Settings)) {
    let mut p = Profile::open(dir);
    edit(&mut p.settings);
    p.dirty_settings = true;
    assert!(p.save());
}

#[test]
fn con_el_principal_tomado_valen_los_de_la_copia_y_luego_se_junta() {
    let (d, main, _) = saved_profile("tomado");
    let original = std::fs::read(&main).unwrap();
    let held = hold(&main, 0);
    let mut p = Profile::open(&d);
    assert!(!p.settings_unread(), "con la copia se sabe lo restringido");
    assert_eq!((p.settings.theme, p.settings.permissions.clone()), (THEME_DARK, vec![denied()]));
    p.settings.show_home_button = true;
    p.settings.theme = THEME_SYSTEM;
    p.dirty_settings = true;
    assert!(!p.save(), "el principal no se pisa sin leerlo");
    drop(held);
    assert_eq!(std::fs::read(&main).unwrap(), original);
    assert!(p.reread(true).settings);
    assert_eq!((p.settings.theme, p.settings.show_home_button, p.settings.permissions.clone()), (THEME_SYSTEM, true, vec![denied()]));
    assert!(p.save());
    assert_eq!(contents(&main), Some(p.settings.clone()));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn una_copia_vieja_no_gana_a_un_principal_legible_y_una_nueva_si() {
    let (d, main, copy) = saved_profile("numeros");
    let old = std::fs::read(&copy).unwrap();
    change(&d, |s| s.theme = THEME_LIGHT);
    let new = std::fs::read(&main).unwrap();
    std::fs::write(&copy, &old).unwrap();
    let mut p = Profile::open(&d);
    assert_eq!(p.settings.theme, THEME_LIGHT);
    assert!(p.save(), "y se pone al dia");
    assert_eq!(contents(&copy).map(|s| s.theme), Some(THEME_LIGHT));
    // Un corte entre las dos escrituras: la copia es la ultima.
    std::fs::write(&copy, &new).unwrap();
    std::fs::write(&main, &old).unwrap();
    let mut p = Profile::open(&d);
    assert_eq!(p.settings.theme, THEME_LIGHT);
    assert_eq!(saved_settings(&d).theme, THEME_LIGHT);
    assert!(p.save());
    assert_eq!(contents(&main).map(|s| s.theme), Some(THEME_LIGHT));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn con_el_principal_danado_o_perdido_vale_la_copia() {
    for lost in [false, true] {
        let (d, main, _) = saved_profile(&format!("danado-{lost}"));
        if lost {
            std::fs::remove_file(&main).unwrap()
        } else {
            std::fs::write(&main, b"basura").unwrap()
        }
        let mut p = Profile::open(&d);
        assert_eq!((p.settings.theme, p.settings.permissions.clone()), (THEME_DARK, vec![denied()]));
        assert!(p.save());
        assert_eq!(contents(&main).map(|s| s.theme), Some(THEME_DARK), "se reescribe");
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[test]
fn sin_ninguno_de_los_dos_no_se_sabe_hasta_que_se_lee_alguno() {
    let (d, main, copy) = saved_profile("ninguno");
    let (held_main, held_copy) = (hold(&main, 0), hold(&copy, 0));
    let mut p = Profile::open(&d);
    assert!(p.settings_unread() && p.settings.permissions.is_empty());
    assert!(!p.reread(true).settings);
    drop(held_copy);
    assert!(p.reread(true).settings && !p.settings_unread());
    assert_eq!(p.settings.permissions, [denied()]);
    p.settings.show_home_button = true;
    drop(held_main);
    assert!(p.reread(true).settings);
    assert_eq!((p.settings.theme, p.settings.show_home_button, p.settings.permissions.clone()), (THEME_DARK, true, vec![denied()]));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn una_copia_que_no_se_puede_escribir_se_quita_y_se_rehace() {
    let (d, main, copy) = saved_profile("copia-tomada");
    let mut p = Profile::open(&d);
    // Ni leerla, ni sustituirla, ni quitarla.
    let held = hold(&copy, 0);
    p.settings.set_permission(SITE, 1, None);
    p.dirty_settings = true;
    assert!(!p.save(), "queda pendiente");
    assert_eq!(contents(&main).map(|s| s.permissions), Some(Vec::new()), "el principal se guarda");
    drop(held);
    // La de antes ya no cuenta: ni con el principal tomado.
    assert_eq!(contents(&copy), None);
    let held = hold(&main, 0);
    assert!(Profile::open(&d).settings_unread());
    drop(held);
    assert!(p.save());
    assert_eq!(contents(&copy).map(|s| s.permissions), Some(Vec::new()));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn lo_que_se_borra_llega_a_la_copia_en_el_acto() {
    fn reset(p: &mut Vec<(String, u32)>) {
        p.retain(|(k, _)| k != SITE);
    }
    for (name, everything, main_held) in [("sitio", false, false), ("todo", true, false), ("sitio-tomado", false, true)] {
        let (d, main, copy) = saved_profile(&format!("borrar-{name}"));
        change(&d, |s| s.set_permission("https://b.example", 1, Some(true)));
        let held = main_held.then(|| hold(&main, 0));
        let mut p = Profile::open_with(&d, Some(reset));
        if everything {
            p.reset_site_settings(reset)
        } else {
            p.remove_permissions(SITE)
        }
        // Antes de ningun guardado, y aunque el principal este tomado.
        assert_eq!(contents(&copy).map(|s| s.permissions), Some(vec![("https://b.example".to_string(), 3)]), "{name}");
        // Volver a decidir lo mismo que habia cuenta como nuevo.
        p.settings.set_permission(SITE, 1, Some(false));
        drop(held);
        p.reread(true);
        assert!(p.settings.permissions.contains(&denied()), "{name}: {:?}", p.settings.permissions);
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[test]
fn lo_borrado_no_vuelve_si_se_corta_antes_de_guardar() {
    fn reset(p: &mut Vec<(String, u32)>) {
        p.retain(|(k, _)| k != SITE);
    }
    for everything in [false, true] {
        let (d, main, copy) = saved_profile(&format!("corte-{everything}"));
        let mut p = Profile::open(&d);
        if everything {
            p.reset_site_settings(reset)
        } else {
            p.remove_permissions(SITE)
        }
        // Sin guardar: el proceso muere aqui.
        drop(p);
        for file in [&main, &copy] {
            assert_eq!(contents(file).map(|s| s.permissions), Some(Vec::new()), "{everything}");
        }
        assert!(Profile::open(&d).settings.permissions.is_empty(), "{everything}");
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[test]
fn un_valor_cambiado_sin_leer_sustituye_al_guardado() {
    use crate::locale::{UI_LANGUAGE_EN, UI_LANGUAGE_ES, set_ui_language, ui_language};
    let (d, main, copy) = saved_profile("valor");
    change(&d, |s| set_ui_language(&mut s.permissions, UI_LANGUAGE_EN));
    let (held_main, held_copy) = (hold(&main, 0), hold(&copy, 0));
    let mut p = Profile::open(&d);
    set_ui_language(&mut p.settings.permissions, UI_LANGUAGE_ES);
    drop((held_main, held_copy));
    p.reread(true);
    assert_eq!(ui_language(&p.settings.permissions), UI_LANGUAGE_ES);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn unos_ajustes_sin_numero_se_leen_y_el_numero_no_se_ve() {
    let d = folder("sin-numero");
    std::fs::create_dir_all(&d).unwrap();
    let old = Settings { theme: THEME_LIGHT, ..Settings::default() };
    save_file(&d.join(F_SETTINGS), None, &encode(&old)).unwrap();
    let mut p = Profile::open(&d);
    assert_eq!(p.settings, old);
    assert!(p.save());
    assert_eq!(contents(&d.join(F_SETTINGS_COPY)), Some(old.clone()), "se hace la copia");
    change(&d, |s| s.theme = THEME_DARK);
    let p = Profile::open(&d);
    assert!(p.settings.permissions.is_empty());
    let _ = std::fs::remove_dir_all(&d);
}
