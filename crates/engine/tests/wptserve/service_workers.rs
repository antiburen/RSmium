//! Manejadores en Python de `service-workers/`, escritos en Rust. Sus esperas y sus cuerpos a
//! trozos mal formados los pone quien sirve (ver [`delay`] y [`RAW_CHUNKED`]).

use super::{Reply, Request, Server, basic_auth, json_string};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Cabecera que dice a quien escribe la respuesta que el cuerpo sale tal cual, anunciado como
/// `Transfer-Encoding: chunked`.
pub const RAW_CHUNKED: &str = "x-wpt-raw-chunked";

const JS: &str = "application/javascript";
/// Un PNG de 1x1.
const PIXEL: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=";
/// El PNG de 16x16 de `fetch-access-control.py`.
const SQUARE: &str = "iVBORw0KGgoAAAANSUhEUgAAABAAAAAQCAYAAAAf8/9hAAAAAXNSR0IArs4c6QAAAARnQU1BAACxjwv8YQUAAAAJcEhZcwAADsQAAA7EAZUrDhsAAAAhSURBVDhPY3wro/KfgQLABKXJBqMGjBoAAqMGDLwBDAwAEsoCTFWunmQAAAAASUVORK5CYII=";

/// Lo que tarda en contestar un manejador que espera antes de hacerlo. El arnes del motor sirve
/// sin esperas.
#[allow(dead_code)]
pub fn delay(path: &str, query: &str) -> Duration {
    let name = path.rsplit('/').next().unwrap_or("");
    let param = |k: &str| query.split('&').find_map(|p| p.split_once('=').filter(|x| x.0 == k)).and_then(|x| x.1.parse::<u64>().ok());
    Duration::from_millis(match name {
        "direct.py" | "static-router-race-network-no-response.py" if query.contains("server_slow") => 200,
        "import-scripts-version.py" => 100,
        "invalid-chunked-encoding-with-flush.py" => 1000,
        // Sale entero de una vez al acabar, no a trozos.
        "trickle.py" => (param("ms").unwrap_or(500) * (param("count").unwrap_or(50) + 2)).min(20_000),
        _ => 0,
    })
}

fn seconds() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

fn cookie(req: &Request, name: &str) -> Option<String> {
    req.header("Cookie")?.split(';').filter_map(|p| p.trim().split_once('=')).find(|x| x.0 == name).map(|x| x.1.to_string())
}

/// Las cabeceras como las ve `wptserve`: en minusculas y con las repetidas juntas.
fn headers_of(req: &Request) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for (n, v) in &req.headers {
        let n = n.to_ascii_lowercase();
        match out.iter_mut().find(|h| h.0 == n) {
            Some(h) => h.1 = format!("{}, {v}", h.1),
            None => out.push((n, v.clone())),
        }
    }
    out
}

fn object(pairs: &[(String, String)]) -> String {
    let fields: Vec<String> = pairs.iter().map(|(n, v)| format!("{}: {}", json_string(n), json_string(v))).collect();
    format!("{{{}}}", fields.join(", "))
}

fn js(body: impl Into<Vec<u8>>) -> Reply {
    with(&[("Content-Type", JS)], body)
}

fn with(headers: &[(&str, &str)], body: impl Into<Vec<u8>>) -> Reply {
    let mut r = Reply::ok(body);
    for (n, v) in headers {
        r.add(n, *v);
    }
    r
}

/// Script que el navegador no debe dar por igual al anterior ni guardar.
fn fresh(body: impl Into<Vec<u8>>) -> Reply {
    with(&[("Cache-Control", "no-cache, must-revalidate"), ("Pragma", "no-cache"), ("Content-Type", JS)], body)
}

fn status(code: u16, headers: &[(&str, &str)], body: impl Into<Vec<u8>>) -> Reply {
    let mut r = with(headers, body);
    r.status = code;
    r.text = match code {
        200 => "OK",
        204 => "No Content",
        301 => "Moved Permanently",
        302 => "Found",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        _ => "",
    }
    .into();
    r
}

fn zlib_stored(data: &[u8]) -> Vec<u8> {
    let (mut a, mut b) = (1u32, 0u32);
    for x in data {
        a = (a + u32::from(*x)) % 65521;
        b = (b + a) % 65521;
    }
    let mut out = vec![0x78, 0x01];
    out.extend(stored(data));
    out.extend(((b << 16) | a).to_be_bytes());
    out
}

/// Un solo bloque de DEFLATE sin comprimir (hasta 64 KiB).
fn stored(data: &[u8]) -> Vec<u8> {
    let n = data.len() as u16;
    let mut out = vec![1];
    out.extend(n.to_le_bytes());
    out.extend((!n).to_le_bytes());
    out.extend(data);
    out
}

fn gzip_stored(data: &[u8]) -> Vec<u8> {
    let mut crc = !0u32;
    for x in data {
        crc ^= u32::from(*x);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
        }
    }
    let mut out = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 255];
    out.extend(stored(data));
    out.extend((!crc).to_le_bytes());
    out.extend((data.len() as u32).to_le_bytes());
    out
}

impl Server {
    /// Cuenta una visita a `key` en el almacen: cuantas van con esta.
    fn visit(&self, key: String) -> u32 {
        let n = self.stash.borrow().get(&key).and_then(|v| v.parse::<u32>().ok()).unwrap_or(0) + 1;
        self.stash.borrow_mut().insert(key, n.to_string());
        n
    }

    fn file(&self, rel: &str) -> Vec<u8> {
        std::fs::read(self.root.join(rel)).unwrap_or_default()
    }

    pub(super) fn service_worker_handler(&self, path: &str, req: &Request) -> Option<Reply> {
        let rest = path.strip_prefix("/service-workers/")?;
        let (dir, name) = rest.rsplit_once('/')?;
        let q = |n: &str| req.get(n);
        let param = |n: &str| req.get(n).unwrap_or_default();
        let here = |file: &str| self.file(&format!("service-workers/{dir}/{file}"));
        let header = |n: &str| req.header(n).map(str::to_string);
        Some(match (dir, name) {
            ("service-worker/ServiceWorkerGlobalScope/resources", "update-worker.py") => {
                let mut body = format!("// {}\n", seconds()).into_bytes();
                body.extend(here("update-worker.js"));
                with(&[("Cache-Control", "max-age: 0"), ("Content-Type", JS)], body)
            }
            ("service-worker/navigation-preload/resources", _) => return self.preload_handler(name, req),
            (_, "404.py") => status(404, &[("Content-Type", "text/plain")], "Page not found"),
            (_, "about-blank-replacement-frame.py" | "about-blank-replacement-ping-frame.py" | "about-blank-replacement-popup-frame.py") => {
                let html = [("Content-Type", "text/html")];
                if req.has("nested") {
                    return Some(with(&html, "failed: nested frame was not intercepted by the service worker"));
                }
                // El documento va entre comillas triples en el propio manejador.
                let source = String::from_utf8_lossy(&here(name)).into_owned();
                with(&html, source.split("\"\"\"").nth(1).unwrap_or("").to_string())
            }
            (_, "bytecheck-worker.py") => {
                let time = |k: &str, d: &str| if param(k) == "time" { seconds().to_string() } else { d.to_string() };
                let (main, path) = (time("main", "default"), param("path"));
                let imported = if param("imported") == "time" { "?imported=time" } else { "" };
                let import = if param("type") == "module" {
                    format!("import '{path}bytecheck-worker-imported-script.py{imported}';")
                } else {
                    format!("importScripts('{path}bytecheck-worker-imported-script.py{imported}');")
                };
                with(&[("Content-Type", JS), ("Cache-Control", "max-age=0")], format!("// {main}\n{import}\n"))
            }
            (_, "bytecheck-worker-imported-script.py") => {
                let content = if param("imported") == "time" { seconds().to_string() } else { "default".into() };
                with(&[("Content-Type", JS), ("Cache-Control", "max-age=0"), ("Access-Control-Allow-Origin", "*")], format!("// {content}\n"))
            }
            (_, "direct.py") => {
                let plain = [("Content-Type", "text/plain")];
                if req.has("server_no_content") {
                    status(204, &plain, "")
                } else if req.has("server_not_found") {
                    status(404, &plain, "Not Found")
                } else {
                    with(&plain, format!("Network with {} request", req.method))
                }
            }
            (_, "echo-content.py") => with(
                &[
                    ("X-Request-Method", req.method),
                    ("X-Request-Content-Length", &header("Content-Length").unwrap_or_else(|| "NO".into())),
                    ("X-Request-Content-Type", &header("Content-Type").unwrap_or_else(|| "NO".into())),
                    ("Content-Type", "text/plain"),
                ],
                req.body.to_vec(),
            ),
            (_, "echo-cookie-worker.py") => {
                let count = self.visit(format!("cookie-worker:{}", param("key")));
                let cookies: Vec<String> = header("Cookie")
                    .unwrap_or_default()
                    .split(';')
                    .filter_map(|p| p.trim().split_once('='))
                    .map(|(n, v)| format!("{}: {}", json_string(n), json_string(v)))
                    .collect();
                let cookies = cookies.join(",");
                with(
                    &[("Content-Type", "text/javascript")],
                    format!("\n// {count}\nself.addEventListener('message', e => {{\n  e.source.postMessage({{{cookies}}})\n}});"),
                )
            }
            (_, "fetch-access-control.py") => self.access_control(req),
            (_, "fetch-request-no-freshness-headers-script.py") => with(&[("ETag", "abc123"), ("Content-Type", "text/javascript")], "/* empty script */"),
            (_, "fetch-with-body-worker.py") => {
                if req.body.is_empty() {
                    status(400, &[], "NO BODY")
                } else {
                    with(&[], "BODY")
                }
            }
            (_, "import-echo-cookie-worker-module.py") => {
                with(&[("Content-Type", "text/javascript")], format!("import './echo-cookie-worker.py?key={}'", param("key")))
            }
            (_, "import-mime-type-worker.py") => {
                let mime = q("mime").map_or(String::new(), |m| format!("?mime={m}"));
                js(format!("importScripts('./mime-type-worker.py{mime}');"))
            }
            (_, "mime-type-worker.py") => {
                let mut r = with(&[], "");
                if let Some(m) = q("mime") {
                    r.add("Content-Type", m);
                }
                r
            }
            (d, "import-scripts-echo.py") => {
                let suffix = match d.rsplit('/').next() {
                    Some("resources") => String::new(),
                    Some(sub) => format!(" ({sub}/)"),
                    None => String::new(),
                };
                fresh(format!("echo_output = \"{}{suffix}\";\n", param("msg")))
            }
            (_, "import-scripts-get.py") => fresh(format!("{} = \"{}\";\n", param("output"), param("msg"))),
            (_, "import-scripts-version.py") => fresh(format!("version = \"{}\";\n", seconds())),
            (_, "invalid-chunked-encoding.py" | "invalid-chunked-encoding-with-flush.py") => with(&[("Content-Type", JS), (RAW_CHUNKED, "1")], "XX\r\n\r\n"),
            (_, "malformed-worker.py") => js(match req.url.query().unwrap_or("") {
                "parse-error" => "var foo = function() {;",
                "undefined-error" => "foo.bar = 42;",
                "uncaught-exception" => "throw new DOMException(\"AbortError\");",
                "caught-exception" => "try { throw new Error; } catch(e) {}",
                "import-malformed-script" => "importScripts(\"malformed-worker.py?parse-error\");",
                "import-no-such-script" => "importScripts(\"no-such-script.js\");",
                "top-level-await" => "await Promise.resolve(1);",
                "instantiation-error" => "import nonexistent from \"./imported-module-script.js\";",
                _ => "import nonexistent from \"./imported-module-script.js\"; await Promise.resolve(1);",
            }),
            (_, "mint-new-worker.py") => {
                *self.uuids.borrow_mut() += 1;
                let skip = if req.has("skip-waiting") { "skipWaiting();" } else { "" };
                fresh(format!(
                    "/* {} {} */ {skip} \nonactivate = (e) => e.waitUntil(clients.claim());\nvar resolve_wait_until;\nvar wait_until = new Promise(resolve => {{\n    resolve_wait_until = resolve;\n  }});\nonmessage = (e) => {{\n    if (e.data == 'wait')\n      e.waitUntil(wait_until);\n    if (e.data == 'go')\n      resolve_wait_until();\n  }};",
                    seconds(),
                    self.uuids.borrow()
                ))
            }
            (_, "multipart-image.py") => {
                let mut r = with(&[("Content-Type", "multipart/x-mixed-replace; boundary=cutHere")], "");
                if req.has("approvecors") {
                    r.add("Access-Control-Allow-Origin", "*");
                }
                for image in ["red.png", "red-16x16.png"] {
                    r.body.extend(b"Content-Type: image/png\r\n\r\n");
                    r.body.extend(self.file(&format!("images/{image}")));
                    r.body.extend(b"--cutHere");
                }
                r
            }
            (_, "navigation-headers-server.py") => {
                let get = |n: &str| header(n).unwrap_or_else(|| "not set".into());
                with(
                    &[("Content-Type", "text/html")],
                    format!(
                        "<script>self.addEventListener('load', evt => {{ self.parent.postMessage({{ origin: '{}', referer: '{}', 'sec-fetch-site': '{}', 'sec-fetch-mode': '{}', 'sec-fetch-dest': '{}' }}); }});</script>",
                        get("origin"),
                        get("referer"),
                        get("sec-fetch-site"),
                        get("sec-fetch-mode"),
                        get("sec-fetch-dest")
                    ),
                )
            }
            (_, "navigation-redirect-body.py") => {
                if req.method == "POST" {
                    status(302, &[("Location", "./navigation-redirect-body.py?redirect")], "")
                } else {
                    with(&[("Content-Type", "text/plain")], req.url.path())
                }
            }
            (_, "navigation-redirect-out-scope.py" | "navigation-redirect-scope1.py" | "navigation-redirect-scope2.py") => {
                if let Some(to) = q("url") {
                    return Some(status(302, &[("Location", &to)], ""));
                }
                let page = "\n<!DOCTYPE html>\n<script>\nonmessage = event => {\n  window.parent.postMessage({ id: event.data.id, result: location.href }, '*');\n};\n</script>\n";
                status(if req.has("noLocationRedirect") { 302 } else { 200 }, &[("content-type", "text/html")], page)
            }
            (_, "notification_icon.py") => {
                let mut r = with(&[], "not really an icon");
                if let Some(v) = q("set-cookie-notification") {
                    r.add("Set-Cookie", format!("notification={v}; Path=/"));
                }
                r
            }
            (_, "redirect.py") => {
                let code = q("Status").and_then(|c| c.parse().ok()).unwrap_or(302);
                let mut r = status(code, &[("Location", &param("Redirect"))], "");
                for item in q("ACAOrigin").iter().flat_map(|v| v.split(',')) {
                    r.add("Access-Control-Allow-Origin", item);
                }
                for suffix in ["Headers", "Methods", "Credentials"] {
                    if let Some(v) = q(&format!("ACA{suffix}")) {
                        r.add(&format!("Access-Control-Allow-{suffix}"), v);
                    }
                }
                if let Some(v) = q("ACEHeaders") {
                    r.add("Access-Control-Expose-Headers", v);
                }
                r
            }
            (_, "request-headers.py") => with(&[("Content-Type", "application/json")], object(&headers_of(req))),
            (_, "sandboxed-iframe-fetch-event-iframe.py") => {
                let mut r =
                    with(&[("Content-Type", "text/html")], here(if req.has("test") { "sample.js" } else { "sandboxed-iframe-fetch-event-iframe.html" }));
                if let Some(s) = q("sandbox").filter(|_| !req.has("test")) {
                    r.add("Content-Security-Policy", format!("sandbox {s}"));
                }
                r
            }
            (_, "server-timing.py") => {
                let mut r = with(
                    &[("Content-Type", "image/png"), ("Server-Timing", "metric;dur=123.4;desc=\"description\"")],
                    super::unbase64(PIXEL).unwrap_or_default(),
                );
                if req.has("tao") {
                    r.add("Timing-Allow-Origin", "*");
                }
                if req.has("cors") {
                    r.add("Access-Control-Allow-Origin", "*");
                    r.add("Access-Control-Expose-Headers", "Server-Timing, Timing-Allow-Origin");
                }
                if let Some(to) = q("redirect") {
                    r.add("Location", to);
                    r.status = 302;
                    r.body.clear();
                }
                r
            }
            (_, "service-worker-csp-worker.py") => {
                let directive = param("directive");
                let source = String::from_utf8_lossy(&here(name)).into_owned();
                let variable = match directive.as_str() {
                    "default" => "bodyDefault = b'''",
                    "script" => "bodyScript = b'''",
                    _ => "bodyConnect = b'''",
                };
                let body = source.split_once(variable).and_then(|x| x.1.split_once("'''")).map_or("", |x| x.0);
                let mut r = js(body.to_string());
                r.add("Content-Security-Policy", format!("{directive}-src 'self'"));
                r
            }
            (_, "service-worker-header.py") => {
                let script = header("service-worker").as_deref() == Some("script");
                if req.has("header") && !script || req.has("no-header") && script {
                    return Some(status(400, &[("Content-Type", "text/plain")], "Bad Request"));
                }
                let import = q("import").map_or(String::new(), |i| format!("importScripts('{i}');"));
                fresh(format!("/* This is a service worker script */\n{import}"))
            }
            (_, "soft-update-fetch-metadata.py") => {
                let key = format!("soft-update:{}", param("token"));
                let mut records = self.stash.borrow().get(&key).cloned().unwrap_or_default();
                let store = [("Cache-Control", "no-store")];
                if req.has("get_records") {
                    let mut r = with(&store, format!("[{records}]"));
                    r.add("Content-Type", "application/json");
                    return Some(r);
                }
                let value = |n: &str| header(n).map_or_else(|| "null".into(), |v| json_string(&v));
                let record = format!(
                    "{{\"url\": {}, \"service-worker\": {}, \"sec-fetch-dest\": {}, \"sec-fetch-mode\": {}, \"sec-fetch-site\": {}}}",
                    json_string(req.url.as_str()),
                    value("Service-Worker"),
                    value("Sec-Fetch-Dest"),
                    value("Sec-Fetch-Mode"),
                    value("Sec-Fetch-Site")
                );
                if !records.is_empty() {
                    records.push(',');
                }
                records.push_str(&record);
                self.stash.borrow_mut().insert(key, records);
                let imported = format!("./soft-update-fetch-metadata.py?token={}&kind=imported", param("importtoken"));
                let body = match q("kind").as_deref() {
                    Some("imported") => "// Imported script.\n".to_string(),
                    Some("classic-with-import") => format!("importScripts('{imported}');\nonfetch = e => {{ e.request; }};\n"),
                    Some("module-with-import") => format!("import '{imported}';\nonfetch = e => {{ e.request; }};\n"),
                    _ => "onfetch = e => { e.request; };\n".to_string(),
                };
                with(&[("Content-Type", "text/javascript"), ("Cache-Control", "no-store")], body)
            }
            (_, "static-router-race-network-no-response.py") => {
                let key = format!("race:{}", param("token"));
                let mut count = self.stash.borrow().get(&key).and_then(|v| v.parse::<u32>().ok()).unwrap_or(0);
                if !req.has("count") {
                    count += 1;
                }
                self.stash.borrow_mut().insert(key, count.to_string());
                let store = ("Cache-Control", "no-store");
                if req.has("count") {
                    with(&[store, ("Content-Type", "text/plain")], count.to_string())
                } else if req.has("redirect") {
                    status(302, &[store, ("Location", "/common/text-plain.txt")], "")
                } else {
                    status(404, &[store, ("Content-Type", "text/plain")], "Not found")
                }
            }
            (_, "success.py") => {
                let mut r = with(&[], "{ \"result\": \"success\" }");
                for item in q("ACAOrigin").iter().flat_map(|v| v.split(',')) {
                    r.add("Access-Control-Allow-Origin", item);
                }
                r
            }
            (_, "test-request-headers-worker.py" | "test-request-mode-worker.py") => {
                *self.uuids.borrow_mut() += 1;
                let script = String::from_utf8_lossy(&here(&name.replace(".py", ".js"))).into_owned();
                let script = script.replace("%HEADERS%", &object(&headers_of(req))).replace("%UUID%", &format!("{}-{}", seconds(), self.uuids.borrow()));
                with(&[("ETag", "etag"), ("Content-Type", "text/javascript")], script)
            }
            (_, "trickle.py") => {
                let count = q("count").and_then(|v| v.parse().ok()).unwrap_or(50usize).min(1000);
                with(&[("Content-type", "text/plain")], "TEST_TRICKLE\n".repeat(count))
            }
            (_, "update-claim-worker.py") => js(format!(
                "// {}\naddEventListener('fetch', event => {{ return; }});\naddEventListener('install', event => {{ event.waitUntil(self.skipWaiting()); }});\naddEventListener('activate', event => {{ event.waitUntil(self.clients.claim()); }});",
                seconds()
            )),
            (_, "update-during-installation-worker.py") => with(
                &[("Content-Type", JS), ("Cache-Control", "max-age=0")],
                format!("// {}\nimportScripts('update-during-installation-worker.js');", seconds()),
            ),
            (_, "update-fetch-worker.py") => fresh(format!("/* {} */ self.onfetch = (event) => {{ event.respondWith(fetch(event.request)); }};", seconds())),
            (_, "update-max-aged-worker.py" | "update-max-aged-worker-imported-script.py") => {
                let body = if name == "update-max-aged-worker.py" {
                    let test = json_string(&param("test"));
                    format!(
                        "const mainTime = {:.6};\nconst testName = {test};\nimportScripts('update-max-aged-worker-imported-script.py');\naddEventListener('message', event => {{\n  event.source.postMessage({{ mainTime, importTime, test: {test} }});\n}});\n",
                        seconds()
                    )
                } else {
                    format!("const importTime = {:.6};\n", seconds())
                };
                with(&[("Content-Type", JS), ("Cache-Control", "max-age=86400"), ("Last-Modified", "Thu, 01 Jan 2026 00:00:00 GMT")], body)
            }
            (_, "update-missing-import-scripts-imported-worker.py") => {
                if self.visit(format!("missing-imported:{}", param("key"))) == 1 {
                    js("// initial script")
                } else {
                    status(404, &[], "")
                }
            }
            (_, "update-missing-import-scripts-main-worker.py") => {
                let key = param("key");
                if self.visit(format!("missing-main:{key}")) == 1 {
                    js(format!("importScripts(\"./update-missing-import-scripts-imported-worker.py?key={key}\")"))
                } else {
                    js("// removed importScripts()")
                }
            }
            (_, "update-nocookie-worker.py") => fresh(format!("// {}", seconds())),
            (_, "update-recovery-worker.py") => {
                let mode = cookie(req, "update-recovery-mode").unwrap_or_else(|| "init".into());
                let mut r = fresh("");
                if mode == "init" {
                    r.add("Set-Cookie", "update-recovery-mode=bad; Path=/");
                    r.body = b"addEventListener('fetch', function(e) { e.respondWith(Promise.reject()); });".to_vec();
                } else if mode == "bad" {
                    r.add("Set-Cookie", "update-recovery-mode=; Path=/; Max-Age=0");
                }
                r
            }
            (_, "update-registration-with-type.py") => {
                let classic = "importScripts('./imported-classic-script.js');\nself.onmessage = e => { e.source.postMessage(imported); };\n";
                let module = "import * as module from './imported-module-script.js';\nself.onmessage = e => { e.source.postMessage(module.imported); };\n";
                let first = self.visit(format!("with-type:{}", param("key"))) == 1;
                let body = if first == (param("classic_first") == "1") { classic } else { module };
                with(&[("Content-Type", JS), ("Pragma", "no-store"), ("Cache-Control", "no-store")], body)
            }
            (_, "update-worker-from-file.py") => {
                let visit = self.visit(format!("from-file:{}", param("Key")));
                fresh(here(&param(if visit == 1 { "First" } else { "Second" })))
            }
            (_, "update-worker.py") => {
                let count = self.visit(format!("update:{}", param("Key")));
                let body = format!("/* {count} */ ");
                match (count, param("Mode").as_str()) {
                    (2, "bad_mime_type") => {
                        let mut r = fresh(body);
                        r.set("Content-Type", "text/html");
                        r
                    }
                    (2, "not_found") => status(404, &[("Content-Type", "text/plain")], "Page not found"),
                    (2, "redirect") => {
                        let mut r = fresh(body);
                        r.add("Location", q("Redirect").unwrap_or_else(|| "empty.js".into()));
                        r.status = 301;
                        r
                    }
                    (2, "syntax_error") => fresh(format!("{body}badsyntax(isbad;")),
                    (2, "throw_install") => fresh(format!("{body}addEventListener('install', function(e) {{ throw new Error('boom'); }});")),
                    _ => fresh(body),
                }
            }
            (_, "update_shell.py") => {
                let mut body = format!("// {}\n", seconds()).into_bytes();
                if let Some(file) = q("filename") {
                    body.extend(here(&file));
                }
                fresh(body)
            }
            (d, "worker_interception_redirect_webworker.py") => {
                let base = d.split("/resources").next().unwrap_or("");
                let script =
                    String::from_utf8_lossy(&self.file(&format!("service-workers/{base}/resources/worker-interception-redirect-webworker.js"))).into_owned();
                with(&[("Content-Type", "text/javascript")], script.replace("%GREETING_TEXT%", &param("greeting")))
            }
            _ => return None,
        })
    }

    fn preload_handler(&self, name: &str, req: &Request) -> Option<Reply> {
        let q = |n: &str| req.get(n);
        let html = [("Content-Type", "text/html")];
        Some(match name {
            "chunked-encoding-scope.py" => {
                let broken = req.has("use_broken_body");
                let mut body = String::new();
                for i in 0..10 {
                    body += &if broken { format!("1\n{i}\n") } else { format!("1\r\n{i}\r\n") };
                }
                body += "0\r\n\r\n";
                with(&[("Content-type", "text/html; charset=UTF-8"), (RAW_CHUNKED, "1")], body)
            }
            "content-encoding-scope.py" => with(&[("Content-Type", "text/html; charset=UTF-8"), ("Content-Encoding", "gzip")], gzip_stored(b"Hello World")),
            "cookie.py" => {
                let (site, cookie_name, drop) = (q("same-site").unwrap_or_default(), q("cookie-name").unwrap_or_default(), q("drop").unwrap_or_default());
                let age = if drop == "1" { "; Max-Age=0" } else { "" };
                let body = cookie(req, &cookie_name).unwrap_or_else(|| "0".into());
                with(&[("Content-Type", "text/html"), ("Set-Cookie", &format!("{cookie_name}=1; Secure; SameSite={site}{age}"))], body)
            }
            "redirect-scope.py" => {
                if req.has("base") {
                    return Some(with(&html, "OK"));
                }
                let custom = [("Content-Type", "text/html"), ("Custom-Header", "hello")];
                match q("type").as_deref() {
                    Some("normal") => status(302, &[("Location", "redirect-redirected.html"), ("Custom-Header", "hello")], ""),
                    Some("no-location") => status(302, &custom, ""),
                    Some("no-location-with-body") => status(302, &custom, "<body>BODY</body>"),
                    Some("redirect-to-scope") => status(302, &[("Location", "redirect-scope.py?type=redirect-to-scope2")], ""),
                    Some("redirect-to-scope2") => status(302, &[("Location", "redirect-scope.py?type=redirect-to-scope3")], ""),
                    Some("redirect-to-scope3") => status(302, &[("Location", "redirect-redirected.html"), ("Custom-Header", "hello")], ""),
                    _ => return None,
                }
            }
            "request-headers-scope.py" => {
                // Cada cabecera, en mayusculas y con la lista de sus valores.
                let fields: Vec<String> =
                    headers_of(req).iter().map(|(n, v)| format!("{}: [{}]", json_string(&n.to_ascii_uppercase()), json_string(v))).collect();
                with(&html, format!("{{{}}}", fields.join(", ")))
            }
            "resource-timing-scope.py" => match q("type").as_deref() {
                Some("redirect") => status(302, &[("Location", "redirect-redirected.html")], ""),
                _ => {
                    let content = b"This is Navigation Preload Resource Timing test.";
                    let out = zlib_stored(content);
                    let (decoded, encoded) = (content.len().to_string(), out.len().to_string());
                    with(
                        &[
                            ("Content-type", "text/plain"),
                            ("Content-Encoding", "deflate"),
                            ("X-Decoded-Body-Size", &decoded),
                            ("X-Encoded-Body-Size", &encoded),
                        ],
                        out,
                    )
                }
            },
            _ => return None,
        })
    }

    /// `fetch-access-control.py`.
    fn access_control(&self, req: &Request) -> Reply {
        let q = |n: &str| req.get(n);
        let mut r = with(&[("X-ServiceWorker-ServerHeader", "SetInTheServer")], "");
        for item in q("ACAOrigin").iter().flat_map(|v| v.split(',')) {
            r.add("Access-Control-Allow-Origin", item);
        }
        for suffix in ["Headers", "Methods", "Credentials"] {
            if let Some(v) = q(&format!("ACA{suffix}")) {
                r.add(&format!("Access-Control-Allow-{suffix}"), v);
            }
        }
        if let Some(v) = q("ACEHeaders") {
            r.add("Access-Control-Expose-Headers", v);
        }
        let auth = basic_auth(req).filter(|a| !a.0.is_empty());
        if req.has("Auth") && auth.is_none() || req.has("AuthFail") {
            r.status = 401;
            r.text = "Unauthorized".into();
            r.add("WWW-Authenticate", "Basic realm=\"Restricted\"");
            r.body = b"Authentication canceled".to_vec();
            return r;
        }
        if req.has("PNGIMAGE") {
            r.add("Content-Type", "image/png");
            r.body = super::unbase64(SQUARE).unwrap_or_default();
            return r;
        }
        if req.has("VIDEO") {
            let kind = if req.has("mp4") { "mp4" } else { "webm" };
            r.add("Content-Type", format!("video/{kind}"));
            let video = self.file(&format!("media/movie_5.{kind}"));
            if !req.has("PartialContent") || video.is_empty() {
                r.body = video;
                return r;
            }
            let length = video.len();
            let (mut start, mut end) = (0, 0);
            if let Some(range) = req.header("Range").and_then(|v| v.strip_prefix("bytes=")) {
                let (a, b) = range.split_once('-').unwrap_or((range, ""));
                end = if a == "0" && b.is_empty() { 0 } else { length - 1 };
                start = a.parse().unwrap_or(0);
                end = b.parse().unwrap_or(end);
            }
            let end = end.min(length - 1);
            let start = start.min(end);
            r.add("Accept-Ranges", "bytes");
            r.add("Content-Range", format!("bytes {start}-{end}/{length}"));
            r.status = 206;
            r.text = "Partial Content".into();
            r.body = video[start..=end].to_vec();
            return r;
        }
        let (username, password) = auth.unwrap_or_else(|| ("undefined".into(), "undefined".into()));
        let get: Vec<(String, String)> = req.url.search_params().iter().map(|(n, v)| (n.to_string(), v.to_string())).collect();
        let (post, files) = form(req);
        let method = json_string(req.method);
        let data = format!(
            "{{\"jsonpResult\": \"success\", \"method\": {method}, \"headers\": {}, \"body\": {}, \"files\": [{}], \"GET\": {}, \"POST\": {}, \"username\": {}, \"password\": {}, \"cookie\": {}}}",
            object(&headers_of(req)),
            json_string(&String::from_utf8_lossy(req.body)),
            files.join(", "),
            object(&get),
            object(&post),
            json_string(&username),
            json_string(&password),
            json_string(&cookie(req, "cookie").unwrap_or_else(|| "undefined".into()))
        );
        r.body = format!("report( {data} )").into_bytes();
        r
    }
}

/// Los campos de un formulario (`urlencoded` o `multipart`) y sus archivos, ya en JSON.
fn form(req: &Request) -> (Vec<(String, String)>, Vec<String>) {
    let ty = req.header("Content-Type").unwrap_or("");
    let body = String::from_utf8_lossy(req.body);
    let (mut fields, mut files) = (Vec::new(), Vec::new());
    if ty.starts_with("application/x-www-form-urlencoded") {
        for (n, v) in rsm_url::Url::parse(&format!("http://x/?{body}"))
            .ok()
            .iter()
            .flat_map(|u| u.search_params().iter().map(|(n, v)| (n.to_string(), v.to_string())).collect::<Vec<_>>())
        {
            fields.push((n, v));
        }
    } else if let Some(boundary) = ty.split_once("boundary=").map(|x| format!("--{}", x.1)) {
        for part in body.split(&boundary) {
            let Some((head, data)) = part.trim_start_matches("\r\n").split_once("\r\n\r\n") else { continue };
            let data = data.strip_suffix("\r\n").unwrap_or(data);
            let attr = |a: &str| head.split_once(&format!("{a}=\"")).and_then(|x| x.1.split_once('"')).map(|x| x.0.to_string());
            let name = attr("name").unwrap_or_default();
            match attr("filename") {
                Some(file) => {
                    let kind = head.split_once("Content-Type: ").map_or("", |x| x.1.lines().next().unwrap_or(""));
                    files.push(format!(
                        "{{\"key\": {}, \"name\": {}, \"type\": {}, \"error\": 0, \"size\": {}, \"content\": {}}}",
                        json_string(&name),
                        json_string(&file),
                        json_string(kind),
                        data.len(),
                        json_string(data)
                    ));
                }
                None => fields.push((name, data.to_string())),
            }
        }
    }
    (fields, files)
}
