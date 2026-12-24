//! Con el archivo tomado por otro (sin dejar ni leerlo) al arrancar.

use super::*;
use crate::cookies::{CookieContext, CookieJar, SameSiteContext, SiteRule};
use crate::hsts::HstsStore;
use crate::{Client, Config};
use rsm_url::{Site, Url};
use std::fs::File;
use std::os::windows::fs::OpenOptionsExt;

const E: &[u8] = b"prueba-retenidas";

fn folder(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("rsm-net-retenidas-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn hold(path: &Path) -> File {
    std::fs::OpenOptions::new().read(true).share_mode(0).open(path).unwrap()
}

fn set(jar: &CookieJar, host: &str, line: &str) {
    let url = Url::parse(&format!("https://{host}/")).unwrap();
    let top = Site::from_url(&url);
    let ctx = CookieContext { url: &url, top_level_site: &top, same_site: SameSiteContext::SameSite, http_api: true, storage_access: false };
    assert_eq!(jar.store_response(&ctx, std::iter::once(line)), 1);
}

fn names(jar: &CookieJar) -> Vec<String> {
    let mut v: Vec<String> = jar.all().into_iter().map(|c| format!("{}={}@{}", c.name, c.value, c.domain)).collect();
    v.sort();
    v
}

/// Un archivo con una cookie persistente de cada host.
fn cookie_file(path: &Path, hosts: &[&str]) {
    let jar = CookieJar::new(false);
    for h in hosts {
        set(&jar, h, "k=disco; Max-Age=3600; Secure");
    }
    store::save(path, E, &jar.take_dirty_snapshot().unwrap()).unwrap();
}

fn on_disk(path: &Path) -> Vec<String> {
    let jar = CookieJar::new(false);
    open(&jar, path, E);
    names(&jar)
}

#[test]
fn las_cookies_tomadas_se_juntan_sin_las_borradas() {
    let d = folder("juntar");
    let file = d.join("cookies.bin");
    cookie_file(&file, &["a.test", "b.test", "c.test"]);
    let original = std::fs::read(&file).unwrap();
    let held = hold(&file);
    let jar = CookieJar::new(false);
    open(&jar, &file, E);
    assert!(jar.is_empty() && jar.gone().is_some());
    set(&jar, "a.test", "k=nueva; Max-Age=3600; Secure");
    set(&jar, "b.test", "k=; Max-Age=0; Secure");
    jar.clear_site("c.test");
    settle(&jar, &file, E, false, false);
    assert!(jar.gone().is_some(), "sigue sin poder leerse");
    drop(held);
    assert_eq!(std::fs::read(&file).unwrap(), original, "pisado");
    settle(&jar, &file, E, false, false);
    assert!(jar.gone().is_none());
    assert_eq!(names(&jar), ["k=nueva@a.test"]);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn lo_borrado_sin_leer_se_cumple_en_el_siguiente_arranque() {
    let d = folder("apuntado");
    let file = d.join("cookies.bin");
    cookie_file(&file, &["a.test", "b.test"]);
    let held = hold(&file);
    let jar = CookieJar::new(false);
    open(&jar, &file, E);
    jar.clear_site("b.test");
    settle(&jar, &file, E, false, false);
    drop(jar);
    drop(held);
    assert_eq!(on_disk(&file), ["k=disco@a.test"]);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn borrar_todo_que_no_se_deja_se_cumple_despues() {
    for reinicia in [false, true] {
        let d = folder(&format!("todo-{reinicia}"));
        let file = d.join("cookies.bin");
        cookie_file(&file, &["a.test"]);
        let held = hold(&file);
        let mut jar = CookieJar::new(false);
        open(&jar, &file, E);
        // Con una carpeta donde iria la marca de borrado, tampoco se puede dejar.
        let aside = d.join("cookies.bin.nuevo");
        std::fs::create_dir(&aside).unwrap();
        jar.clear();
        settle(&jar, &file, E, false, false);
        drop(held);
        std::fs::remove_dir(&aside).unwrap();
        if reinicia {
            jar = CookieJar::new(false);
            open(&jar, &file, E);
        } else {
            settle(&jar, &file, E, false, false);
        }
        assert!(jar.is_empty() && jar.gone().is_none(), "han vuelto (reinicia: {reinicia})");
        assert!(!file.exists() && on_disk(&file).is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[test]
fn sin_saber_las_reglas_se_cumplen_los_borrados_y_no_se_anade_nada() {
    let d = folder("reglas");
    let file = d.join("cookies.bin");
    cookie_file(&file, &["a.test", "b.test", "sale.test"]);
    let jar = CookieJar::new(false);
    open(&jar, &file, E);
    jar.hold();
    set(&jar, "c.test", "k=ahora; Max-Age=3600; Secure");
    set(&jar, "b.test", "k=; Max-Age=0; Secure");
    settle(&jar, &file, E, false, true);
    assert!(jar.gone().is_some());
    assert_eq!(on_disk(&file), ["k=disco@a.test", "k=disco@sale.test"]);
    // Ya con los ajustes: lo de un sitio que se borra al cerrar no llega a esta sesion.
    jar.set_site_rule("sale.test", Some(SiteRule::ClearOnExit));
    settle(&jar, &file, E, false, false);
    assert!(jar.gone().is_none());
    assert_eq!(names(&jar), ["k=ahora@c.test", "k=disco@a.test"]);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn hsts_tomado_se_une_con_lo_nuevo() {
    let d = folder("hsts");
    let file = d.join("hsts.bin");
    let old = HstsStore::new();
    old.observe("a.test", "max-age=3600");
    old.observe("b.test", "max-age=3600");
    store::save(&file, E, &old.take_dirty_snapshot().unwrap()).unwrap();
    let held = hold(&file);
    let now = HstsStore::new();
    open(&now, &file, E);
    now.observe("c.test", "max-age=3600");
    now.observe("b.test", "max-age=0");
    drop(held);
    settle(&now, &file, E, false, false);
    assert!(now.gone().is_none());
    assert!(now.is_known("a.test") && now.is_known("c.test") && !now.is_known("b.test"));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn el_cliente_no_pisa_las_cookies_que_no_ha_leido() {
    let d = folder("cliente");
    let config = || Config { profile_dir: Some(d.clone()), disk_cache_bytes: 0, ..Config::default() };
    let client = Client::new(config()).unwrap();
    set(client.cookies(), "a.test", "k=disco; Max-Age=3600; Secure");
    client.flush().unwrap();
    let file = d.join("cookies.bin");
    let original = std::fs::read(&file).unwrap();
    let held = hold(&file);
    let client = Client::new(config()).unwrap();
    set(client.cookies(), "b.test", "k=nueva; Max-Age=3600; Secure");
    let _ = client.flush();
    drop(held);
    assert_eq!(std::fs::read(&file).unwrap(), original, "pisado");
    client.close().unwrap();
    drop(client);
    assert_eq!(names(Client::new(config()).unwrap().cookies()), ["k=disco@a.test", "k=nueva@b.test"]);
    let _ = std::fs::remove_dir_all(&d);
}
