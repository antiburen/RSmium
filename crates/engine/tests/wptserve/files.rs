//! Los archivos de prueba de una copia de WPT y sus variantes, como los sirve wptserve. Lo comparten el arnes
//! del motor y el corredor del navegador.

use std::path::{Path, PathBuf};

pub fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
        if p.is_dir() {
            if !matches!(name.as_str(), "resources" | "support" | "crashtests") && !name.starts_with('.') {
                collect(&p, out);
            }
            continue;
        }
        let page = (name.ends_with(".html") || name.ends_with(".htm")) && !name.contains("-ref") && !name.contains("_ref") && !name.contains("-manual");
        let js = name.ends_with(".window.js") || name.ends_with(".any.js") || name.ends_with(".worker.js");
        if js || page {
            out.push(p);
        }
    }
}

/// Lineas `// META: clave=valor`.
fn meta(src: &str, key: &str) -> Vec<String> {
    let k = format!("// META: {key}=");
    src.lines().filter_map(|l| l.trim().strip_prefix(&k).map(|v| v.trim().to_string())).collect()
}

/// Variante de un archivo: ruta URL de la pagina (con su `?variante`), HTML generado (`None`: la
/// pagina es el propio archivo, servida como la serviria wptserve) y recursos sinteticos (ruta,
/// cuerpo).
pub type Variant = (String, Option<String>, Vec<(String, String)>);

/// `<meta name="variant" content="?x">` de una pagina.
fn html_variants(src: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = src;
    while let Some(i) = rest.find("<meta") {
        let tag = &rest[i..rest[i..].find('>').map_or(rest.len(), |j| i + j)];
        let attr = |name: &str| -> Option<String> {
            let at = tag.find(&format!("{name}="))? + name.len() + 1;
            let v = &tag[at..];
            let q = v.chars().next()?;
            if q == '"' || q == '\'' {
                v[1..].split(q).next().map(str::to_string)
            } else {
                v.split(|c: char| c.is_whitespace() || c == '>').next().map(str::to_string)
            }
        };
        if attr("name").as_deref() == Some("variant")
            && let Some(v) = attr("content")
        {
            out.push(v);
        }
        rest = &rest[i + 5..];
    }
    out
}

/// La URL de cada variante (sin variantes, la propia).
fn with_variants(url: String, list: Vec<String>) -> Vec<String> {
    if list.is_empty() { vec![url] } else { list.into_iter().map(|v| format!("{url}{v}")).collect() }
}

pub fn variants(root: &Path, path: &Path) -> Vec<Variant> {
    variants_in(root, path, false)
}

/// Como [`variants`]; con `service_worker`, tambien la de service worker, para el corredor que los
/// tiene (y que la sirve por `https`).
pub fn variants_in(root: &Path, path: &Path, service_worker: bool) -> Vec<Variant> {
    let rel = path.strip_prefix(root).unwrap_or(path).to_string_lossy().replace('\\', "/");
    let src = String::from_utf8_lossy(&std::fs::read(path).unwrap_or_default()).into_owned();
    let file = rel.rsplit('/').next().unwrap_or("").to_string();
    let dir = rel.rsplit_once('/').map_or("", |x| x.0).to_string();
    let head =
        "<!DOCTYPE html><meta charset=utf-8><script src=\"/resources/testharness.js\"></script><script src=\"/resources/testharnessreport.js\"></script>";
    if !rel.ends_with(".js") {
        return with_variants(format!("/{rel}"), html_variants(&src)).into_iter().map(|u| (u, None, Vec::new())).collect();
    }
    let list = meta(&src, "variant");
    let each = |url: String, html: String, extra: Vec<(String, String)>| -> Vec<Variant> {
        with_variants(url, list.clone()).into_iter().map(|u| (u, Some(html.clone()), extra.clone())).collect()
    };
    let scripts = meta(&src, "script");
    let page_scripts: String = scripts.iter().map(|s| format!("<script src=\"{s}\"></script>")).collect();
    let mut out = Vec::new();
    if let Some(stem) = file.strip_suffix(".worker.js") {
        let html = format!("{head}<div id=log></div><script>fetch_tests_from_worker(new Worker('{file}' + location.search));</script>");
        out.extend(each(format!("/{dir}/{stem}.worker.html"), html, Vec::new()));
        return out;
    }
    if let Some(stem) = file.strip_suffix(".window.js") {
        let html = format!("{head}{page_scripts}<div id=log></div><script src=\"{file}\"></script>");
        out.extend(each(format!("/{dir}/{stem}.window.html"), html, Vec::new()));
        return out;
    }
    let stem = file.trim_end_matches(".any.js");
    let globals = meta(&src, "global").join(",");
    let globals: Vec<&str> = if globals.is_empty() { vec!["window", "dedicatedworker"] } else { globals.split(',').map(str::trim).collect() };
    if globals.iter().any(|g| *g == "window" || *g == "default") {
        let html = format!("{head}<script>{}</script>{page_scripts}<div id=log></div><script src=\"{file}\"></script>", global_object(true));
        out.extend(each(format!("/{dir}/{stem}.any.html"), html, Vec::new()));
    }
    if globals.iter().any(|g| matches!(*g, "dedicatedworker" | "worker" | "default")) {
        let imports: String = scripts.iter().map(|s| format!("importScripts({s:?});\n")).collect();
        let worker = format!("{}importScripts('/resources/testharness.js');\n{imports}importScripts('{file}');\ndone();\n", global_object(false));
        let html = format!("{head}<div id=log></div><script>fetch_tests_from_worker(new Worker('{stem}.any.worker.js' + location.search));</script>");
        out.extend(each(format!("/{dir}/{stem}.any.worker.html"), html, vec![(format!("/{dir}/{stem}.any.worker.js"), worker)]));
    }
    let classic = globals.iter().any(|g| matches!(*g, "serviceworker" | "worker"));
    let module = globals.contains(&"serviceworker-module");
    if service_worker && (classic || module) {
        let (js, worker, kind) = if module {
            let imports: String = scripts.iter().map(|s| format!("import {s:?};\n")).collect();
            let body = format!("{}import '/resources/testharness.js';\n{imports}import '/{rel}';\ndone();\n", global_object(false));
            (format!("{stem}.any.worker-module.js"), body, ", type: 'module'")
        } else {
            let imports: String = scripts.iter().map(|s| format!("importScripts({s:?});\n")).collect();
            let body = format!("{}importScripts('/resources/testharness.js');\n{imports}importScripts('{file}');\ndone();\n", global_object(false));
            (format!("{stem}.any.worker.js"), body, "")
        };
        // El envoltorio de `wptserve`: registra el worker en un ambito que nadie usa.
        let html = format!(
            "{head}<div id=log></div><script>(async function () {{ const scope = 'does/not/exist'; \
             let reg = await navigator.serviceWorker.getRegistration(scope); if (reg) await reg.unregister(); \
             reg = await navigator.serviceWorker.register('{js}' + location.search, {{ scope{kind} }}); \
             fetch_tests_from_worker(reg.installing); }})();</script>"
        );
        out.extend(each(format!("/{dir}/{stem}.any.serviceworker.html"), html, vec![(format!("/{dir}/{js}"), worker)]));
    }
    out
}

/// El `GLOBAL` con el que `wptserve` dice a un `.any.js` donde corre.
fn global_object(window: bool) -> String {
    format!("self.GLOBAL = {{ isWindow: () => {window}, isWorker: () => {}, isShadowRealm: () => false }};\n", !window)
}
