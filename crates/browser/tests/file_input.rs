//! `<input type=file>` de principio a fin, con la aplicacion en modo de prueba: lo «elegido» lo
//! inyecta la orden `elegir` (no se muestra ningun dialogo del sistema), la pagina lo lee y lo
//! envia a un servidor en 127.0.0.1, que comprueba cada byte.
#![forbid(unsafe_code)]

use rsm_sys::sandbox;
use rsmium::app::{ChildLaunch, Options};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[test]
fn engine_child_entry() {
    if sandbox::is_sandboxed_child() {
        rsmium::renderer::child_main(rsmium::renderer::ENGINE);
    }
}

#[test]
fn media_child_entry() {
    if sandbox::is_sandboxed_child() {
        rsmium::media::child_entry();
    }
}

#[test]
fn gpu_child_entry() {
    if sandbox::is_sandboxed_child() {
        rsmium::gpu::child_entry();
    }
}

fn args(entry: &str) -> Vec<std::ffi::OsString> {
    [entry, "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect()
}

/// Peticion con cuerpo: ruta, `Content-Type` y cuerpo.
type Posts = Arc<Mutex<Vec<(String, String, Vec<u8>)>>>;

fn serve(mut s: TcpStream, posts: Posts, dir: PathBuf) -> Option<()> {
    let mut buf = Vec::new();
    let mut b = [0u8; 65536];
    let head_end = loop {
        if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
        let n = s.read(&mut b).ok().filter(|&n| n > 0)?;
        buf.extend_from_slice(&b[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let header = |name: &str| head.lines().filter_map(|l| l.split_once(':')).find(|h| h.0.eq_ignore_ascii_case(name)).map(|h| h.1.trim().to_string());
    let length: usize = header("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
    while buf.len() < head_end + length {
        let n = s.read(&mut b).ok().filter(|&n| n > 0)?;
        buf.extend_from_slice(&b[..n]);
    }
    let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
    let body = if head.starts_with("POST ") {
        posts.lock().unwrap().push((path.clone(), header("content-type").unwrap_or_default(), buf[head_end..].to_vec()));
        if path == "/envio" { "<!doctype html><title>enviado</title>" } else { "ok" }
    } else if path == "/mutar" {
        // El archivo ya elegido cambia en el disco: leerlo despues tiene que fallar.
        std::fs::write(dir.join("muta.txt"), "otra cosa mas larga").ok()?;
        "ok"
    } else {
        PAGE
    };
    let out = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
    s.write_all(out.as_bytes()).and_then(|_| s.write_all(body.as_bytes())).ok()
}

fn server(dir: &Path) -> (u16, Posts) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let posts: Posts = Arc::default();
    let (kept, dir) = (posts.clone(), dir.to_path_buf());
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let (posts, dir) = (kept.clone(), dir.clone());
            std::thread::spawn(move || serve(s, posts, dir));
        }
    });
    (port, posts)
}

/// Mas que un bloque de lectura (1 MiB) y que el antiguo tope de un cuerpo (4 MiB).
fn big() -> Vec<u8> {
    (0..5 * 1024 * 1024 + 7).map(|i: usize| (i % 251) as u8).collect()
}

/// Mas de lo que se junta en memoria para enviarlo (63 MiB).
fn huge() -> Vec<u8> {
    (0..70 << 20).map(|i: usize| (i % 241) as u8).collect()
}

const PAGE: &str = r#"<!DOCTYPE html><meta charset=utf-8><title>carga</title><body style="margin:0;height:100vh">
<form id=f method=post enctype=multipart/form-data action=/envio>
<input type=file id=uno name=uno required>
<input type=file id=varios name=varios multiple accept=".txt,image/*">
<input type=file id=carpeta name=carpeta webkitdirectory>
</form>
<script>
const check = (name, got, want) => console.log((JSON.stringify(got) === JSON.stringify(want) ? 'bien ' : 'FALLO ') + name + ' ' + JSON.stringify(got));
let events = [];
for (const el of [uno, varios, carpeta])
  for (const t of ['input', 'change', 'cancel'])
    el.addEventListener(t, e => events.push(el.id + ':' + t + (e.bubbles ? '' : '!')));
let next = null;
document.body.addEventListener('click', () => { const f = next; next = null; if (f) f(); });
// Espera al clic del guion y abre el selector de `el`; se cumple con su `change` o su `cancel`.
const pick = (el, step) => new Promise(done => {
  events = [];
  const end = () => { el.removeEventListener('change', end); el.removeEventListener('cancel', end); done(); };
  el.addEventListener('change', end);
  el.addEventListener('cancel', end);
  next = () => el.click();
  document.title = step;
});
const sum = bytes => bytes.reduce((a, b) => (a * 31 + b) >>> 0, 7);
const reader = (blob, how) => new Promise(done => { const r = new FileReader(); r.onload = () => done(r.result); r.onerror = () => done('error ' + r.error.name); r[how](blob); });
(async () => {
  let thrown = '';
  try { uno.showPicker(); } catch (e) { thrown = e.name; }
  check('showPicker sin gesto', thrown, 'NotAllowedError');
  check('vacio', [uno.files.length, uno.value, uno.validity.valueMissing], [0, '', true]);

  await pick(uno, 'p1-');
  check('cancelar', [events, uno.files.length, uno.value], [['uno:cancel'], 0, '']);

  await pick(uno, 'p2-');
  check('eventos', events, ['uno:input', 'uno:change']);
  const a = uno.files[0];
  check('archivo', [uno.files.length, a.name, a.size, a.type, a instanceof File, a.lastModified > 0, a.webkitRelativePath], [1, 'a.txt', 5, 'text/plain', true, true, '']);
  check('valor', [uno.value, uno.validity.valid], ['C:\\fakepath\\a.txt', true]);
  check('text', await a.text(), 'hola\n');
  check('slice', await a.slice(1, 3).text(), 'ol');
  check('arrayBuffer', Array.from(new Uint8Array(await a.arrayBuffer())), [104, 111, 108, 97, 10]);
  check('FileReader', await reader(a, 'readAsDataURL'), 'data:text/plain;base64,aG9sYQo=');
  const url = URL.createObjectURL(a);
  check('blob url', await (await fetch(url)).text(), 'hola\n');
  URL.revokeObjectURL(url);
  check('mezcla', await new Blob(['<', a, '>']).text(), '<hola\n>');
  const copy = structuredClone(a);
  check('clon', [copy.name, await copy.text()], ['a.txt', 'hola\n']);
  varios.files = uno.files;
  check('asignar', [varios.files === uno.files, varios.value], [true, 'C:\\fakepath\\a.txt']);
  let typed = '';
  try { uno.value = 'x'; } catch (e) { typed = e.name; }
  check('escribir valor', typed, 'InvalidStateError');

  await pick(varios, 'p3-');
  check('dos', [varios.files.length, Array.from(varios.files, f => f.name + '/' + f.type)], [2, ['grande.bin/', 'b.png/image/png']]);
  const big = varios.files[0];
  const whole = new Uint8Array(await big.arrayBuffer());
  check('grande', [whole.length, sum(whole)], [big.size, sum(whole.map((_, i) => i % 251))]);
  let streamed = 0;
  for (const r = big.stream().getReader(); ;) {
    const { done, value } = await r.read();
    if (done) break;
    streamed += value.length;
  }
  check('stream', streamed, big.size);
  const sync = await new Promise(done => {
    const code = "postMessage('lista'); onmessage = e => { try { console.log('en el trabajador ' + e.data.name + ' ' + e.data.size); postMessage(new FileReaderSync().readAsText(e.data)); } catch (x) { postMessage('error ' + x); } };";
    const w = new Worker(URL.createObjectURL(new Blob([code])));
    w.onerror = e => done('error ' + e.message);
    w.onmessage = e => { if (e.data === 'lista') console.log('trabajador listo'); else done(e.data); };
    w.postMessage(a);
  });
  check('worker', sync, 'hola\n');

  // La pregunta parte de Cancelar: un Intro no da la carpeta.
  await pick(carpeta, 'p8-');
  check('carpeta con Intro', [events, carpeta.files.length], [['carpeta:cancel'], 0]);

  await pick(carpeta, 'p4-');
  const tree = Array.from(carpeta.files, f => f.webkitRelativePath + ' ' + f.name).sort();
  check('carpeta', tree, ['arbol/sub/y.txt y.txt', 'arbol/x.txt x.txt']);
  check('carpeta valor', carpeta.value.startsWith('C:\\fakepath\\'), true);

  // Muchas lecturas a la vez, mas de lo que el navegador tiene de golpe: esperan y salen todas.
  const many = await Promise.all(Array.from({ length: 40 }, (_, i) => big.slice(i, i + (1 << 20)).arrayBuffer()));
  check('muchas', [many.length, many.every((b, i) => b.byteLength === 1 << 20 && new Uint8Array(b)[0] === i % 251)], [40, true]);

  await pick(uno, 'p5-');
  const m = uno.files[0];
  await fetch('/mutar');
  check('cambiado', await m.text().then(() => 'leido', e => e.name), 'NotReadableError');
  check('cambiado FileReader', await reader(m, 'readAsText'), 'error NotReadableError');
  check('cambiado envio', await fetch('/nunca', { method: 'POST', body: m }).then(() => 'enviado', e => e.name), 'TypeError');

  // El de un `DataTransfer`, como hacen las paginas que preparan el archivo antes de enviarlo.
  const dt = new DataTransfer();
  dt.items.add(new File(['hecho'], 'gen.txt', { type: 'text/plain' }));
  const bag = document.createElement('input');
  bag.type = 'file';
  bag.files = dt.files;
  check('DataTransfer', [dt.files instanceof FileList, bag.files.length, bag.files[0] === dt.files[0], bag.value, await bag.files[0].text()], [true, 1, true, 'C:\\fakepath\\gen.txt', 'hecho']);

  await pick(uno, 'p6-');
  await fetch('/fetch', { method: 'POST', body: uno.files[0] });
  // Con mas de 1 MiB del script delante del archivo, lo suyo llega en trozos.
  const head = Uint8Array.from({ length: 2 << 20 }, (_, i) => i % 249);
  await fetch('/mezcla', { method: 'POST', body: new Blob([head, uno.files[0]]) });
  await new Promise(done => { const x = new XMLHttpRequest(); x.open('POST', '/xhr'); x.onload = done; x.onerror = done; x.send(big); });
  await fetch('/datos', { method: 'POST', body: new FormData(f) });
  // Demasiado grande para juntarlo en memoria: se lee del disco mientras sale.
  await pick(uno, 'p9-');
  const seen = await new Promise(done => {
    const x = new XMLHttpRequest(), form = new FormData();
    let last = [0, 0];
    x.upload.onprogress = e => { last = [e.loaded, e.total]; };
    x.open('POST', '/enorme');
    x.onload = () => done([x.status, last[0] === last[1], last[1] > uno.files[0].size]);
    x.onerror = () => done(['error']);
    form.append('f', uno.files[0]);
    x.send(form);
  });
  check('enorme', seen, [200, true, true]);
  await pick(uno, 'p0-');
  next = () => f.requestSubmit();
  document.title = 'p7-';
})().catch(e => console.log('FALLO excepcion ' + e + ' ' + e.stack));
</script>"#;

/// Las partes de un cuerpo `multipart/form-data`: cabeceras y contenido.
fn parts(content_type: &str, body: &[u8]) -> Vec<(String, Vec<u8>)> {
    let boundary = content_type.strip_prefix("multipart/form-data; boundary=").unwrap_or_else(|| panic!("tipo: {content_type}"));
    let mark = format!("\r\n--{boundary}").into_bytes();
    let mut whole = b"\r\n".to_vec();
    whole.extend_from_slice(body);
    let cuts: Vec<usize> = (0..whole.len()).filter(|&i| whole[i..].starts_with(&mark)).collect();
    cuts.windows(2)
        .map(|w| {
            let part = &whole[w[0] + mark.len() + 2..w[1]];
            let split = part.windows(4).position(|x| x == b"\r\n\r\n").expect("cabeceras");
            (String::from_utf8_lossy(&part[..split]).into_owned(), part[split + 4..].to_vec())
        })
        .collect()
}

fn check_form(what: &str, content_type: &str, body: &[u8]) {
    let got = parts(content_type, body);
    let want: [(&str, &str, &str, Vec<u8>); 3] = [
        ("uno", "a.txt", "text/plain", b"hola\n".to_vec()),
        ("varios", "grande.bin", "application/octet-stream", big()),
        ("varios", "b.png", "image/png", vec![137, 80, 78, 71]),
    ];
    // La carpeta da sus dos archivos, con la ruta relativa por nombre.
    assert_eq!(got.len(), 5, "{what}: {:?}", got.iter().map(|p| &p.0).collect::<Vec<_>>());
    for ((name, file, ty, bytes), (head, content)) in want.iter().zip(&got) {
        let expected = format!("Content-Disposition: form-data; name=\"{name}\"; filename=\"{file}\"\r\nContent-Type: {ty}");
        assert_eq!(head, &expected, "{what}");
        assert!(content == bytes, "{what}: {file} llego con {} bytes y eran {}", content.len(), bytes.len());
    }
    let mut tree: Vec<(&str, &[u8])> = got[3..].iter().map(|(h, c)| (h.as_str(), c.as_slice())).collect();
    tree.sort();
    for ((head, content), (file, text)) in tree.iter().zip([("arbol/sub/y.txt", "igriega"), ("arbol/x.txt", "equis")]) {
        let expected = format!("Content-Disposition: form-data; name=\"carpeta\"; filename=\"{file}\"\r\nContent-Type: text/plain");
        assert_eq!(*head, expected, "{what}");
        assert_eq!(*content, text.as_bytes(), "{what}: {file}");
    }
}

#[test]
fn chosen_files_are_read_and_sent_byte_for_byte() {
    let dir = std::env::temp_dir().join(format!("rsmium-archivos-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("arbol").join("sub")).unwrap();
    for (name, bytes) in [("a.txt", &b"hola\n"[..]), ("b.png", &[137, 80, 78, 71][..]), ("muta.txt", &b"antes"[..])] {
        std::fs::write(dir.join(name), bytes).unwrap();
    }
    std::fs::write(dir.join("grande.bin"), big()).unwrap();
    std::fs::write(dir.join("enorme.bin"), huge()).unwrap();
    std::fs::write(dir.join("arbol").join("x.txt"), "equis").unwrap();
    std::fs::write(dir.join("arbol").join("sub").join("y.txt"), "igriega").unwrap();
    let (port, posts) = server(&dir);
    let script = format!(
        "navegar http://127.0.0.1:{port}/\nesperar_carga\n\
         esperar_titulo p1- 120\nclic 450 400\n\
         esperar_titulo p2- 120\nelegir a.txt\nclic 450 400\n\
         esperar_titulo p3- 120\nelegir grande.bin|b.png\nclic 450 400\n\
         esperar_titulo p8- 240\nelegir arbol\nclic 450 400\nesperar_dialogo 120\nreloj 500\ntecla enter\n\
         esperar_titulo p4- 240\nelegir arbol\nclic 450 400\nesperar_dialogo 120\nreloj 500\ninforme informe.txt\nclic_pregunta permitir\n\
         esperar_titulo p5- 120\nelegir muta.txt\nclic 450 400\n\
         esperar_titulo p6- 120\nelegir a.txt\nclic 450 400\n\
         esperar_titulo p9- 240\nelegir enorme.bin\nclic 450 400\n\
         esperar_titulo p0- 240\nelegir a.txt\nclic 450 400\n\
         esperar_titulo p7- 240\nconsola consola.txt\nclic 450 400\nesperar_titulo enviado 240\nsalir\n"
    );
    std::fs::write(dir.join("guion.txt"), script).unwrap();
    let opts = Options {
        profile_dir: Some(dir.join("perfil")),
        custom_profile: true,
        test_script: Some(dir.join("guion.txt")),
        window_size: Some((900, 600)),
        child_launch: Some(ChildLaunch { renderer: args("engine_child_entry"), media: args("media_child_entry"), gpu: args("gpu_child_entry") }),
        no_gpu: true,
        urls: vec!["rsm://ajustes/".into()],
        ..Options::default()
    };
    let code = rsmium::app::run(opts, std::time::Instant::now());
    let text = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap_or_default();
    let (console, report, log) = (text("consola.txt"), text("informe.txt"), text("prueba.log"));
    let _ = std::fs::remove_dir_all(&dir);
    let all = format!("{console}\n{report}\n{log}");
    assert_eq!(code, 0, "{all}");
    assert!(!console.contains("FALLO"), "{all}");
    assert!(console.matches("bien ").count() >= 26, "{all}");
    // La pregunta antes de dar la carpeta cuenta los archivos.
    assert!(report.lines().any(|l| l.contains("dialogo=true") && l.contains("2 ")), "{report}");

    let posts = posts.lock().unwrap();
    let post = |path: &str| posts.iter().find(|p| p.0 == path).unwrap_or_else(|| panic!("{path} no llego: {all}"));
    assert_eq!(post("/fetch").1, "text/plain");
    assert_eq!(post("/fetch").2, b"hola\n");
    let mixed: Vec<u8> = (0..2 << 20).map(|i: usize| (i % 249) as u8).chain(*b"hola\n").collect();
    assert!(post("/mezcla").2 == mixed, "mezcla: {} bytes", post("/mezcla").2.len());
    assert!(post("/xhr").2 == big(), "XHR: {} bytes", post("/xhr").2.len());
    let (_, content_type, body) = post("/enorme");
    let sent = parts(content_type, body);
    assert!(sent.len() == 1 && sent[0].1 == huge(), "enorme: {} bytes", body.len());
    for path in ["/datos", "/envio"] {
        let (_, content_type, body) = post(path);
        check_form(path, content_type, body);
    }
    assert!(!posts.iter().any(|p| p.0 == "/nunca"), "un archivo cambiado no se envia");
}
