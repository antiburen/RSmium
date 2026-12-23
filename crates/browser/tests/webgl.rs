//! WebGL de extremo a extremo: el navegador entero, con el renderer y el proceso de GPU reales
//! en su sandbox, dibuja una pagina servida desde 127.0.0.1 y la pagina deja su resultado en el
//! titulo. Casos: GPU normal (y en incognito, con su propio proceso de GPU), GPU desactivada
//! (WebGL no existe) y proceso de GPU que cae en mitad del dibujo (contexto perdido, nada se
//! cuelga). Las pruebas que necesitan una GPU de hardware se omiten (y lo dicen) si no la hay.
#![forbid(unsafe_code)]

use rsm_sys::sandbox;
use rsmium::app::{ChildLaunch, Options};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Dice que la prueba (o parte de ella) se omite. Por `stderr` directo: lo de `println!` y
/// `eprintln!` lo retiene el arnes y una omitida pasaria por verde. `cargo x probar` las lista.
fn omitida(motivo: impl std::fmt::Display) {
    let prueba = std::thread::current().name().unwrap_or("?").to_string();
    let _ = std::io::Write::write_all(&mut std::io::stderr(), format!("OMITIDA {prueba}: {motivo}\n").as_bytes());
}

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

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn args(entry: &str) -> Vec<std::ffi::OsString> {
    [entry, "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect()
}

fn hardware() -> bool {
    rsm_sys::gpu::Device::create(rsm_sys::gpu::Driver::Hardware, false).ok().and_then(|d| d.adapter().ok()).is_some_and(|a| !a.software)
}

/// Pagina que dibuja un triangulo rojo que cubre el lienzo, lee el centro y deja en el titulo
/// `webgl:rojo`, `webgl:perdido`, `webgl:sin-interfaz`, `webgl:sin-contexto` o lo leido. Con `#v2`
/// solo dice si hay WebGL 2: `webgl:v2-<typeof WebGL2RenderingContext>-<hay contexto>`. Con
/// `#recuperar`, tras perder el contexto lo recupera y deja `webgl:recuperado-rojo`.
const PAGE: &str = r#"<!doctype html><body style="margin:0;background:#fff"><canvas id=c width=200 height=200></canvas><script>
const out = s => { document.title = 'webgl:' + s; };
const c = document.getElementById('c');
// Con `#recuperar` la pagina pide recuperar el contexto perdido y, al volver, dibuja de nuevo.
const recover = location.hash === '#recuperar';
c.addEventListener('webglcontextlost', e => { if (recover) e.preventDefault(); out('perdido'); });
c.addEventListener('webglcontextrestored', () => out('recuperado-' + draw()));
let gl = null;
function draw() {
  const sh = (t, s) => { const x = gl.createShader(t); gl.shaderSource(x, s); gl.compileShader(x); return x; };
  const p = gl.createProgram();
  gl.attachShader(p, sh(gl.VERTEX_SHADER, 'attribute vec2 a; void main(){ gl_Position = vec4(a, 0.0, 1.0); }'));
  gl.attachShader(p, sh(gl.FRAGMENT_SHADER, 'precision mediump float; void main(){ gl_FragColor = vec4(1.0, 0.0, 0.0, 1.0); }'));
  gl.linkProgram(p); gl.useProgram(p);
  gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
  gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 3, -1, -1, 3]), gl.STATIC_DRAW);
  gl.enableVertexAttribArray(0); gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);
  gl.clearColor(0, 0, 1, 1); gl.clear(gl.COLOR_BUFFER_BIT); gl.drawArrays(gl.TRIANGLES, 0, 3);
  const px = new Uint8Array(4); gl.readPixels(100, 100, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, px);
  return gl.isContextLost() ? 'perdido' : px[0] >= 254 && px[1] <= 1 && px[2] <= 1 ? 'rojo' : 'leido-' + Array.from(px).join('-');
}
if (location.hash === '#v2') { out('v2-' + typeof WebGL2RenderingContext + '-' + !!document.createElement('canvas').getContext('webgl2')); }
else if (typeof WebGLRenderingContext === 'undefined') { out('sin-interfaz'); } else {
  gl = c.getContext('webgl');
  if (!gl) { out('sin-contexto'); } else {
    const res = draw();
    // El titulo, tras dos fotogramas: para entonces el lienzo ya esta compuesto en la ventana.
    requestAnimationFrame(() => requestAnimationFrame(() => { if (!document.title.startsWith('webgl:')) out(res); }));
    // `#bucle`: sigue dibujando y leyendo en cada fotograma (siempre hay una orden en camino).
    if (location.hash === '#bucle') { const loop = () => { draw(); requestAnimationFrame(loop); }; requestAnimationFrame(loop); }
  }
}
</script></body>"#;

/// Lienzo opaco (`alpha: false`) de 200x200 que se dibuja de rojo en cada fotograma: va como
/// capa del proceso de GPU. Deja `capa:rojo` al tercer fotograma; `copy()` lo copia a un lienzo
/// 2D entre fotogramas y deja `capa:copia-r-g-b` (el centro); `grow()` lo pasa a 500x300 y deja
/// `capa:grande`; `lose()` pierde el contexto (`capa:perdido`).
const LAYER_PAGE: &str = r#"<!doctype html><body style="margin:0;background:#fff"><canvas id=c width=200 height=200></canvas><script>
const out = s => { document.title = 'capa:' + s; };
const c = document.getElementById('c');
c.addEventListener('webglcontextlost', () => out('perdido'));
const gl = c.getContext('webgl', { alpha: false });
const sh = (t, s) => { const x = gl.createShader(t); gl.shaderSource(x, s); gl.compileShader(x); return x; };
const p = gl.createProgram();
gl.attachShader(p, sh(gl.VERTEX_SHADER, 'attribute vec2 a; void main(){ gl_Position = vec4(a, 0.0, 1.0); }'));
gl.attachShader(p, sh(gl.FRAGMENT_SHADER, 'precision mediump float; void main(){ gl_FragColor = vec4(1.0, 0.0, 0.0, 1.0); }'));
gl.linkProgram(p); gl.useProgram(p);
gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 3, -1, -1, 3]), gl.STATIC_DRAW);
gl.enableVertexAttribArray(0); gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);
let n = 0, label = 'rojo';
const loop = () => {
  if (gl.isContextLost()) return;
  gl.viewport(0, 0, c.width, c.height); gl.clearColor(0, 0, 1, 1); gl.clear(gl.COLOR_BUFFER_BIT); gl.drawArrays(gl.TRIANGLES, 0, 3);
  if (++n === 3) out(label);
  requestAnimationFrame(loop);
};
requestAnimationFrame(loop);
window.copy = () => setTimeout(() => {
  const k = document.createElement('canvas'); k.width = k.height = 8;
  const x = k.getContext('2d'); x.drawImage(c, -c.width / 2, -c.height / 2);
  const d = x.getImageData(0, 0, 1, 1).data; out('copia-' + d[0] + '-' + d[1] + '-' + d[2]);
}, 0);
window.grow = () => { c.width = 500; c.height = 300; n = 0; label = 'grande'; };
window.lose = () => gl.getExtension('WEBGL_lose_context').loseContext();
</script></body>"#;

/// Seis contextos WebGL vivos a la vez: deja `varios?<consulta>:<n>` con cuantos borran y leen bien (sin
/// perderse).
const MANY_PAGE: &str = r#"<!doctype html><body><script>
const live = [];
let ok = 0;
for (let i = 0; i < 6; i++) {
  const c = document.createElement('canvas'); c.width = c.height = 4;
  const gl = c.getContext('webgl'); if (!gl) continue;
  live.push(gl);
  gl.clearColor(0, 1, 0, 1); gl.clear(gl.COLOR_BUFFER_BIT);
  const px = new Uint8Array(4); gl.readPixels(0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, px);
  // Verde, con la perturbacion de huella de +-1 de `readPixels`.
  if (!gl.isContextLost() && px[0] <= 1 && px[1] >= 254 && px[2] <= 1) ok++;
}
document.title = 'varios' + location.search + ':' + ok;
</script></body>"#;

/// Lienzo con alfa de 200x200 sobre el fondo azul de la pagina: la mitad izquierda, rojo al
/// 50 % (premultiplicado, o sin premultiplicar con `#recta`), la derecha transparente; una caja
/// verde de 50x50 encima de su esquina de abajo a la derecha. Deja `alfa:listo` al tercer
/// fotograma; `under()` pone debajo un degradado (del mismo azul: no es un color liso, la capa
/// no cabe y el lienzo se pinta en la pagina) y deja `alfa:degradado`.
const ALPHA_PAGE: &str = r#"<!doctype html><body style="margin:0;background:#00f"><canvas id=c width=200 height=200></canvas>
<div style="position:absolute;left:150px;top:150px;width:50px;height:50px;background:#0f0"></div><script>
const out = s => { document.title = 'alfa:' + s; };
const c = document.getElementById('c');
const straight = location.hash === '#recta';
const gl = c.getContext('webgl', { premultipliedAlpha: !straight });
const sh = (t, s) => { const x = gl.createShader(t); gl.shaderSource(x, s); gl.compileShader(x); return x; };
const p = gl.createProgram();
gl.attachShader(p, sh(gl.VERTEX_SHADER, 'attribute vec2 a; void main(){ gl_Position = vec4(a, 0.0, 1.0); }'));
gl.attachShader(p, sh(gl.FRAGMENT_SHADER, 'precision mediump float; uniform vec4 k; void main(){ gl_FragColor = k; }'));
gl.linkProgram(p); gl.useProgram(p);
gl.uniform4fv(gl.getUniformLocation(p, 'k'), straight ? [1, 0, 0, 0.5] : [0.5, 0, 0, 0.5]);
gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 0, -1, -1, 1, 0, -1, 0, 1, -1, 1]), gl.STATIC_DRAW);
gl.enableVertexAttribArray(0); gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);
let n = 0, label = 'listo';
const loop = () => {
  gl.viewport(0, 0, c.width, c.height); gl.clearColor(0, 0, 0, 0); gl.clear(gl.COLOR_BUFFER_BIT); gl.drawArrays(gl.TRIANGLES, 0, 6);
  if (++n === 3) out(label);
  requestAnimationFrame(loop);
};
requestAnimationFrame(loop);
window.under = () => { c.style.background = 'linear-gradient(#00f, #00f)'; n = 0; label = 'degradado'; };
</script></body>"#;

fn server() -> u16 {
    use std::io::{Read, Write};
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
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
                let page = if buf.starts_with(b"GET /varios") {
                    MANY_PAGE
                } else if buf.starts_with(b"GET /alfa") {
                    ALPHA_PAGE
                } else if buf.starts_with(b"GET /capa") {
                    LAYER_PAGE
                } else {
                    PAGE
                };
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", page.len());
                let _ = s.write_all(head.as_bytes()).and_then(|_| s.write_all(page.as_bytes()));
            });
        }
    });
    port
}

struct Outcome {
    dir: PathBuf,
    code: i32,
    elapsed: Duration,
}

impl Outcome {
    /// Pixeles rojos puros de una captura (el lienzo WebGL compuesto en la pagina).
    fn red_pixels(&self, name: &str) -> usize {
        self.pixels(name, |p| p[0] > 240 && p[1] < 16 && p[2] < 16)
    }

    /// Pixeles de una captura (RGBA) que cumplen `f`.
    fn pixels(&self, name: &str, f: impl Fn(&[u8; 4]) -> bool) -> usize {
        let Ok(data) = std::fs::read(self.dir.join(name)) else { return 0 };
        let limits = rsm_image::Limits { max_pixels: 1 << 26, max_bytes: 1 << 28, max_dimension: 1 << 14 };
        let Ok(img) = rsm_image::decode(&data, &limits) else { return 0 };
        img.rgba.as_chunks::<4>().0.iter().filter(|p| f(p)).count()
    }

    /// Lo que dejo el guion para diagnosticar un fallo: consola, informe y registro de la prueba.
    fn diagnosis(&self) -> String {
        ["informe.txt", "consola.txt", "prueba.log"]
            .iter()
            .map(|f| format!("== {f}\n{}", std::fs::read_to_string(self.dir.join(f)).unwrap_or_default()))
            .collect()
    }

    fn titles(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.join("titulos.txt")).unwrap_or_default().lines().map(str::to_string).collect()
    }
}

impl Drop for Outcome {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

fn run(tag: &str, script: &str, gpu_test: Option<&str>, no_gpu: bool) -> Outcome {
    run_env(tag, script, gpu_test, no_gpu, Vec::new())
}

fn run_env(tag: &str, script: &str, gpu_test: Option<&str>, no_gpu: bool, renderer_env: Vec<(std::ffi::OsString, std::ffi::OsString)>) -> Outcome {
    let dir = std::env::temp_dir().join(format!("rsmium-webgl-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::create_dir_all(&dir);
    std::fs::write(dir.join("guion.txt"), script).unwrap();
    let opts = Options {
        profile_dir: Some(dir.join("perfil")),
        custom_profile: true,
        // Las pruebas esperan los titulos en espanol, tambien con Windows en otro idioma.
        lang: rsm_strings::Lang::parse("es"),
        test_script: Some(dir.join("guion.txt")),
        window_size: Some((900, 600)),
        child_launch: Some(ChildLaunch { renderer: args("engine_child_entry"), media: args("media_child_entry"), gpu: args("gpu_child_entry") }),
        gpu_test: gpu_test.map(Into::into),
        no_gpu,
        no_webgl2: tag == "sin-webgl2" || (tag == "three" && std::env::var_os("WEBGL_THREE_WEBGL1").is_some()),
        incognito: tag.contains("incognito"),
        renderer_env,
        // `fallo-lanzamiento-<n>`: los primeros n lanzamientos de renderer fallan.
        renderer_launch_failures: tag.strip_prefix("fallo-lanzamiento-").and_then(|n| n.parse().ok()).unwrap_or(0),
        urls: vec!["rsm://ajustes/".into()],
        ..Options::default()
    };
    let _g = ONE_AT_A_TIME.lock().unwrap_or_else(|p| p.into_inner());
    let t = Instant::now();
    let code = rsmium::app::run(opts, Instant::now());
    Outcome { dir, code, elapsed: t.elapsed() }
}

fn script(port: u16, incognito: bool) -> String {
    // Se espera al titulo que pone la pagina (no un tiempo fijo, que depende de la carga; el
    // plazo solo es un tope contra cuelgues de la prueba).
    let mut s = format!("esperar_gpu\nnavegar http://127.0.0.1:{port}/\nesperar_carga\nesperar_titulo webgl: 180\ntitulo titulos.txt\ncapturar normal.png\n");
    if incognito {
        s += &format!(
            "tecla ctrl+shift+n\nesperar 1000\nventana 1\nnavegar http://127.0.0.1:{port}/\nesperar_carga\nesperar_titulo webgl: 180\ntitulo titulos.txt\ncapturar incognito.png\n"
        );
    }
    s += "salir\n";
    s
}

/// Un contexto pedido mientras el proceso de GPU arranca espera lo que tarde: con el equipo
/// cargado arrancar lleva mas de 15 s, y antes el contexto se daba por perdido a los 15 s de
/// reloj. `lento` tarda 20 s en saludar, avanzando (no es un arranque atascado).
#[test]
fn a_context_waits_for_a_slow_gpu_start() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    if !hardware() {
        omitida("sin GPU de hardware");
        return;
    }
    let port = server();
    let s = format!("navegar http://127.0.0.1:{port}/\nesperar_carga\nesperar_titulo webgl: 180\ntitulo titulos.txt\nsalir\n");
    let o = run("lento", &s, Some("lento"), false);
    assert_eq!(o.code, 0);
    assert_eq!(o.titles(), vec!["webgl:rojo".to_string()], "el contexto debe esperar al proceso de GPU");
}

/// Servidor de [`closing_a_waiting_page_frees_its_renderer`]: `/` pide un contexto WebGL en
/// cuanto dice que va a pedirlo; `/vivo`, del mismo sitio (el mismo renderer), con `dibuja()`
/// pinta verde con WebGL y pone en el titulo el pixel que lee.
fn waiting_server() -> u16 {
    use std::io::{Read, Write};
    const WAITS: &str = "<!doctype html><title>cargando</title><canvas id=c></canvas><script>
document.title = 'pidiendo';
setTimeout(() => { const gl = document.getElementById('c').getContext('webgl'); if (gl) { gl.clearColor(1, 0, 0, 1); gl.clear(gl.COLOR_BUFFER_BIT); gl.readPixels(0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, new Uint8Array(4)); } }, 50);
</script>";
    const ALIVE: &str = "<!doctype html><title>listo</title><canvas id=c></canvas><script>
function dibuja() {
  const gl = document.getElementById('c').getContext('webgl');
  const px = new Uint8Array(4);
  if (gl) { gl.clearColor(0, 1, 0, 1); gl.clear(gl.COLOR_BUFFER_BIT); gl.readPixels(0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, px); }
  document.title = 'vivo ' + (px[0] < 16 && px[1] > 240 && px[2] < 16 ? 'verde' : px.join());
}
</script>";
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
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
                let req = String::from_utf8_lossy(&buf);
                let body = if req.starts_with("GET /vivo ") { ALIVE } else { WAITS };
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = s.write_all(head.as_bytes()).and_then(|_| s.write_all(body.as_bytes()));
            });
        }
    });
    port
}

/// Una pagina que espera a WebGL mientras el proceso de GPU arranca (`lento`: 20 s) y se cierra
/// no deja sin WebGL a su renderer: otra pestana del mismo sitio dibuja. Las peticiones de WebGL
/// del proceso van de una en una, y antes el navegador descartaba en silencio la que esperaba la
/// pagina cerrada: el renderer seguia esperandola, con el turno tomado, el plazo entero (10
/// minutos), y con el todo el WebGL de sus paginas. Ahora el navegador contesta "contexto perdido"
/// y, ademas, el renderer deja de esperar en cuanto sabe que la pagina se cerro.
#[test]
fn closing_a_waiting_page_frees_its_renderer() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    if !hardware() {
        omitida("sin GPU de hardware");
        return;
    }
    let port = waiting_server();
    // La otra pagina se carga antes, para que el renderer no se cierre con la que espera. Los
    // plazos solo son topes contra cuelgues de la prueba.
    let s = format!(
        "navegar http://127.0.0.1:{port}/vivo\nesperar_titulo listo 60\n\
         tecla ctrl+t\nnavegar http://127.0.0.1:{port}/\nesperar_titulo pidiendo 60\ntecla ctrl+w\n\
         js dibuja()\nesperar_titulo vivo 150\ntitulo titulos.txt\nsalir\n"
    );
    let o = run("cerrar-esperando", &s, Some("lento"), false);
    assert_eq!(o.code, 0);
    assert_eq!(o.titles(), vec!["vivo verde".to_string()], "el WebGL de las otras paginas del renderer debe seguir");
}

#[test]
fn draws_through_the_gpu_process_in_both_profiles() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    if !hardware() {
        omitida("sin GPU de hardware");
        return;
    }
    let port = server();
    let s = script(port, true);
    let o = run("normal", &s, None, false);
    assert_eq!(o.code, 0);
    let t = o.titles();
    println!("{t:?} en {:?}", o.elapsed);
    assert_eq!(t, vec!["webgl:rojo".to_string(), "webgl:rojo".to_string()], "dibujo por el proceso de GPU (normal e incognito)");
    // El lienzo (200x200 CSS) se ve en la ventana: por lo menos esa superficie de rojo.
    for shot in ["normal.png", "incognito.png"] {
        let red = o.red_pixels(shot);
        assert!(red >= 30_000, "{shot}: {red} pixeles rojos");
    }
}

/// Regresion: la respuesta de una orden de WebGL que llega despues de cerrar su contexto (se
/// cierra la pestana con una lectura en camino y otra pagina usa WebGL, que barre los contextos
/// de paginas cerradas) se descarta; antes el navegador la tomaba por una mentira del proceso de
/// GPU y lo mataba. Con `gl-lento` cada `readPixels` tarda 5 s en contestarse: al
/// cerrar la pestana hay uno en camino, y sigue en camino cuando la otra pagina ya usa WebGL.
#[test]
fn late_replies_of_closed_contexts_do_not_kill_the_gpu() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    if !hardware() {
        omitida("sin GPU de hardware");
        return;
    }
    let port = server();
    let mut s = String::from("esperar_gpu\n");
    for i in 0..2 {
        s += &format!(
            "tecla ctrl+t\nnavegar http://127.0.0.1:{port}/?{i}#bucle\nesperar_carga\nesperar_titulo webgl: 180\ntitulo titulos.txt\ntecla ctrl+w\nnavegar http://127.0.0.1:{port}/?fin{i}\nesperar_carga\nesperar_titulo webgl: 180\ntitulo titulos.txt\n"
        );
    }
    s += "gpu gpu.txt\nsalir\n";
    let o = run("gl-tarde", &s, Some("gl-lento"), false);
    assert_eq!(o.code, 0);
    assert_eq!(o.titles(), vec!["webgl:rojo".to_string(); 4]);
    let gpu = std::fs::read_to_string(o.dir.join("gpu.txt")).unwrap_or_default();
    assert!(gpu.lines().any(|l| l == "caidas []"), "{gpu}");
}

/// Un lienzo opaco va como capa: el proceso de GPU compone su ultima imagen presentada debajo de
/// la pagina, sin leerla en cada fotograma. Se ve (rojo en la captura), se puede copiar a otro
/// lienzo entre fotogramas, sigue al cambiar de tamano y, al perder el contexto, la capa se va y
/// el lienzo queda en blanco (como en Chrome), sin cuelgues.
#[test]
fn opaque_canvas_is_a_gpu_layer() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    if !hardware() {
        omitida("sin GPU de hardware");
        return;
    }
    let port = server();
    let s = format!(
        "esperar_gpu\nnavegar http://127.0.0.1:{port}/capa\nesperar_carga\nesperar_titulo capa:rojo 180\nesperar_lienzos_gpu 1\ngpu gpu.txt\ncapturar a.png\n\
         js copy()\nesperar_titulo capa:copia 180\ntitulo titulos.txt\n\
         js grow()\nesperar_titulo capa:grande 180\ncapturar b.png\n\
         js lose()\nesperar_titulo capa:perdido 180\nesperar_lienzos_gpu 0\ncapturar c.png\ngpu gpu.txt\nsalir\n"
    );
    let o = run("capa", &s, None, false);
    assert_eq!(o.code, 0);
    let gpu = std::fs::read_to_string(o.dir.join("gpu.txt")).unwrap_or_default();
    let layers: Vec<&str> = gpu.lines().filter(|l| l.starts_with("lienzos_gpu ")).collect();
    assert_eq!(layers, ["lienzos_gpu 1", "lienzos_gpu 0"], "{gpu}");
    // Cada presentacion del lienzo, aunque la pagina no cambie, vuelve a presentar la ventana.
    let frames = gpu.lines().find_map(|l| l.strip_prefix("presentaciones_lienzo ")).and_then(|n| n.parse::<u64>().ok());
    assert!(frames.is_some_and(|n| n >= 1), "{gpu}");
    // Rojo, con la perturbacion de huella de +-1 de `getImageData`.
    let titles = o.titles();
    let copied: Vec<i32> = titles[0].strip_prefix("capa:copia-").into_iter().flat_map(|t| t.split('-')).filter_map(|n| n.parse().ok()).collect();
    let red = copied.len() == 3 && copied.iter().zip([255, 0, 0]).all(|(a, b)| (a - b).abs() <= 1);
    assert!(titles.len() == 1 && red, "drawImage del lienzo entre fotogramas: lo presentado: {titles:?}");
    let (a, b, c) = (o.red_pixels("a.png"), o.red_pixels("b.png"), o.red_pixels("c.png"));
    // 200x200 CSS, luego 500x300 (con la escala de la pantalla, por lo menos eso).
    assert!(a >= 30_000, "a.png: {a} pixeles rojos");
    assert!(b >= 120_000, "b.png, tras crecer: {b} pixeles rojos");
    assert!(c < 1_000, "c.png, perdido: {c} pixeles rojos");
}

/// Al cambiar de documento en la misma pagina (`location.replace`: sin cache de ida y vuelta, la
/// pagina y su renderer se reutilizan), sus contextos WebGL se cierran en el proceso de GPU: no
/// siguen contando para el tope de la pagina (16). Cuatro documentos de seis contextos cada uno
/// tienen los seis, y al final el proceso de GPU solo tiene abiertos los seis del ultimo.
#[test]
fn contexts_of_previous_documents_are_closed() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    if !hardware() {
        omitida("sin GPU de hardware");
        return;
    }
    let port = server();
    let mut s = format!("esperar_gpu\nnavegar http://127.0.0.1:{port}/varios?0\nesperar_carga\nesperar_titulo varios?0: 180\ntitulo titulos.txt\n");
    for i in 1..4 {
        s.push_str(&format!("js location.replace('/varios?{i}')\nesperar_titulo varios?{i}: 180\ntitulo titulos.txt\n"));
    }
    s.push_str("gpu gpu.txt\nsalir\n");
    let o = run("varios", &s, None, false);
    assert_eq!(o.code, 0);
    assert_eq!(o.titles(), (0..4).map(|i| format!("varios?{i}:6")).collect::<Vec<_>>());
    let gpu = std::fs::read_to_string(o.dir.join("gpu.txt")).unwrap_or_default();
    let open = gpu.lines().find_map(|l| l.strip_prefix("contextos_gl ")).and_then(|n| n.parse::<usize>().ok());
    assert_eq!(open, Some(6), "{gpu}");
}

/// Un lienzo con alfa va como capa sobre el color liso que tiene debajo (el fondo de la
/// pagina): lo semitransparente se mezcla con el, lo transparente deja verlo y lo que la pagina
/// pinta encima sigue encima. Premultiplicado o no, igual. Con algo debajo que no es un color
/// liso la capa se va y la pagina pinta el lienzo, con el mismo resultado.
#[test]
fn alpha_canvas_is_a_gpu_layer_over_a_solid_backdrop() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    if !hardware() {
        omitida("sin GPU de hardware");
        return;
    }
    let port = server();
    for hash in ["", "#recta"] {
        let s = format!(
            "esperar_gpu\nnavegar http://127.0.0.1:{port}/alfa{hash}\nesperar_carga\nesperar_titulo alfa:listo 180\nesperar_lienzos_gpu 1\ngpu gpu.txt\ncapturar a.png\n\
             js under()\nesperar_titulo alfa:degradado 180\nesperar_lienzos_gpu 0\ncapturar b.png\ngpu gpu.txt\nsalir\n"
        );
        let o = run("alfa", &s, None, false);
        assert_eq!(o.code, 0);
        let gpu = std::fs::read_to_string(o.dir.join("gpu.txt")).unwrap_or_default();
        let layers: Vec<&str> = gpu.lines().filter(|l| l.starts_with("lienzos_gpu ")).collect();
        assert_eq!(layers, ["lienzos_gpu 1", "lienzos_gpu 0"], "{hash}: {gpu}");
        let purple = |p: &[u8; 4]| (100..156).contains(&p[0]) && p[1] < 24 && (100..156).contains(&p[2]);
        let blue = |p: &[u8; 4]| p[0] < 16 && p[1] < 16 && p[2] > 240;
        let green = |p: &[u8; 4]| p[0] < 16 && p[1] > 240 && p[2] < 16;
        for shot in ["a.png", "b.png"] {
            // 100x200 CSS de mezcla (con la escala de la pantalla, por lo menos eso); la caja
            // verde, 50x50, entera; nada de rojo puro (sin mezclar) ni de negro (sin fondo).
            let (mixed, boxed) = (o.pixels(shot, purple), o.pixels(shot, green));
            assert!(mixed >= 18_000, "{hash} {shot}: {mixed} pixeles de rojo sobre azul");
            assert!(boxed >= 2_400, "{hash} {shot}: {boxed} pixeles verdes");
            assert!(o.pixels(shot, blue) >= 20_000, "{hash} {shot}: falta el azul que deja ver lo transparente");
            assert_eq!(o.red_pixels(shot), 0, "{hash} {shot}");
            assert!(o.pixels(shot, |p| p[0] < 16 && p[1] < 16 && p[2] < 16) < 200, "{hash} {shot}: negro donde deberia verse el fondo");
        }
    }
}

/// Sin GPU las interfaces estan (como en Chrome) y `getContext` da null.
#[test]
fn without_gpu_get_context_returns_null() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let port = server();
    // Si la pagina no deja su titulo, el informe dice en que estado quedo cada pestana.
    let s = format!(
        "navegar http://127.0.0.1:{port}/\nesperar_carga\nesperar_titulo webgl: 60\ntitulo titulos.txt\nconsola consola.txt\ninforme informe.txt\nsalir\n"
    );
    let o = run("sin-gpu", &s, None, true);
    assert_eq!(o.code, 0);
    assert_eq!(o.titles(), vec!["webgl:sin-contexto".to_string()], "en {:?}\n{}", o.elapsed, o.diagnosis());
    // Proceso de GPU sin dispositivo (o en la lista de bloqueo): tampoco.
    let o = run("sin-dispositivo", &format!("esperar_gpu\n{s}"), Some("sin-gpu"), false);
    assert_eq!(o.code, 0);
    assert_eq!(o.titles(), vec!["webgl:sin-contexto".to_string()], "en {:?}\n{}", o.elapsed, o.diagnosis());
}

/// WebGL 2 esta activo por defecto; `--sin-webgl2` lo quita (contexto e interfaces).
#[test]
fn webgl2_is_on_by_default_and_can_be_disabled() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    if !hardware() {
        omitida("sin GPU de hardware");
        return;
    }
    let port = server();
    let s = format!("esperar_gpu\nnavegar http://127.0.0.1:{port}/#v2\nesperar_carga\nesperar_titulo webgl: 180\ntitulo titulos.txt\nsalir\n");
    let o = run("webgl2", &s, None, false);
    assert_eq!(o.code, 0);
    assert_eq!(o.titles(), vec!["webgl:v2-function-true".to_string()]);
    let o = run("sin-webgl2", &s, None, false);
    assert_eq!(o.code, 0);
    assert_eq!(o.titles(), vec!["webgl:v2-undefined-false".to_string()]);
}

#[test]
fn gpu_crash_in_the_middle_of_a_draw_loses_the_context() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    if !hardware() {
        omitida("sin GPU de hardware");
        return;
    }
    let port = server();
    let s = script(port, false).replace("salir\n", "gpu gpu.txt\nsalir\n");
    let o = run("caida", &s, Some("caida-gl"), false);
    assert_eq!(o.code, 0);
    let t = o.titles();
    println!("{t:?} en {:?}", o.elapsed);
    assert_eq!(t, vec!["webgl:perdido".to_string()], "contexto perdido, no colgado");
    // Regla 9: sin plazo de reloj (con el equipo saturado arrancar ya lleva decenas de segundos).
    // Que no se colgo lo dice el titulo; que el navegador vio caer el proceso, su registro.
    let gpu = std::fs::read_to_string(o.dir.join("gpu.txt")).unwrap_or_default();
    assert!(gpu.lines().any(|l| l.starts_with("caidas [\"")), "{gpu}");
    // Y se recupera: el proceso de GPU cae con un contexto abierto (en modo normal) y, cuando el
    // relanzado ya esta en marcha, la pagina vuelve a dibujar: pierde el contexto, pide recuperarlo
    // y dibuja otra vez en rojo. Todo por eventos, sin plazos de reloj.
    let s = format!(
        "esperar_gpu\nnavegar http://127.0.0.1:{port}/#recuperar\nesperar_carga\nesperar_titulo webgl:rojo 180\ngpu_matar\nesperar_gpu\njs draw()\nesperar_titulo webgl:recuperado 180\ntitulo titulos.txt\ngpu gpu.txt\nsalir\n"
    );
    let o = run("caida-recuperar", &s, None, false);
    assert_eq!(o.code, 0);
    let gpu = std::fs::read_to_string(o.dir.join("gpu.txt")).unwrap_or_default();
    assert_eq!(o.titles(), vec!["webgl:recuperado-rojo".to_string()], "{gpu}");
    assert!(gpu.lines().any(|l| l.starts_with("caidas [\"")), "{gpu}");
}

/// Escena de three.js (lo carga la pagina desde `/three.min.js`): luces, materiales estandar,
/// Phong y Lambert, textura con mipmaps e indices. Deja en el titulo `three:` y la media de
/// color de cada celda de 32x32 del lienzo de 256x256 (8x8 celdas), en hexadecimal.
const THREE_PAGE: &str = r#"<!doctype html><body style="margin:0"><canvas id=c width=256 height=256></canvas>
<script src="three.min.js"></script><script>
try {
  const canvas = document.getElementById('c');
  const r = new THREE.WebGLRenderer({ canvas, antialias: false, preserveDrawingBuffer: true });
  r.setPixelRatio(1); r.setSize(256, 256, false);
  const scene = new THREE.Scene(); scene.background = new THREE.Color(0x203040);
  const cam = new THREE.PerspectiveCamera(50, 1, 0.1, 100); cam.position.set(2, 2, 4); cam.lookAt(0, 0, 0);
  const box = new THREE.Mesh(new THREE.BoxGeometry(1.2, 1.2, 1.2), new THREE.MeshStandardMaterial({ color: 0xff8800, roughness: 0.5, metalness: 0.1 }));
  box.rotation.set(0.4, 0.7, 0); scene.add(box);
  const ball = new THREE.Mesh(new THREE.SphereGeometry(0.6, 32, 16), new THREE.MeshPhongMaterial({ color: 0x2288ff, shininess: 60 }));
  ball.position.set(-1.4, 0.2, 0.3); scene.add(ball);
  const ring = new THREE.Mesh(new THREE.TorusGeometry(0.5, 0.15, 16, 48), new THREE.MeshLambertMaterial({ color: 0x44dd66 }));
  ring.position.set(1.3, -0.3, 0.8); ring.rotation.x = 1.0; scene.add(ring);
  const tex = new Uint8Array(64 * 64 * 4);
  for (let i = 0; i < 64 * 64; i++) { const on = ((i % 64 >> 3) + (i >> 9)) & 1; tex.set(on ? [240, 240, 240, 255] : [60, 30, 90, 255], i * 4); }
  const t = new THREE.DataTexture(tex, 64, 64); t.wrapS = t.wrapT = THREE.RepeatWrapping; t.repeat.set(4, 4);
  t.magFilter = THREE.NearestFilter; t.minFilter = THREE.LinearMipmapLinearFilter; t.generateMipmaps = true; t.needsUpdate = true;
  const floor = new THREE.Mesh(new THREE.PlaneGeometry(6, 6), new THREE.MeshBasicMaterial({ map: t }));
  floor.rotation.x = -Math.PI / 2; floor.position.y = -0.9; scene.add(floor);
  scene.add(new THREE.AmbientLight(0x404040));
  const sun = new THREE.DirectionalLight(0xffffff, 0.9); sun.position.set(3, 5, 2); scene.add(sun);
  r.render(scene, cam);
  const gl = r.getContext(); const px = new Uint8Array(256 * 256 * 4);
  gl.readPixels(0, 0, 256, 256, gl.RGBA, gl.UNSIGNED_BYTE, px);
  let s = '';
  for (let cy = 0; cy < 8; cy++) for (let cx = 0; cx < 8; cx++) {
    const sum = [0, 0, 0];
    for (let y = 0; y < 32; y++) for (let x = 0; x < 32; x++) { const i = ((cy * 32 + y) * 256 + cx * 32 + x) * 4; sum[0] += px[i]; sum[1] += px[i + 1]; sum[2] += px[i + 2]; }
    for (const v of sum) { const a = Math.round(v / 1024); s += (a < 16 ? '0' : '') + a.toString(16); }
  }
  document.title = 'three:' + s + (r.capabilities.isWebGL2 ? '|2' : '|1');
} catch (e) { document.title = 'three-error:' + e.message; }
</script></body>"#;

fn three_server(lib: Vec<u8>) -> u16 {
    use std::io::{Read, Write};
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let lib = std::sync::Arc::new(lib);
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let lib = lib.clone();
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let mut b = [0u8; 4096];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&b[..n]),
                    }
                }
                let req = String::from_utf8_lossy(&buf).to_string();
                let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
                let (ct, body): (&str, &[u8]) =
                    if path == "/three.min.js" { ("text/javascript", &lib[..]) } else { ("text/html; charset=utf-8", THREE_PAGE.as_bytes()) };
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = s.write_all(head.as_bytes()).and_then(|_| s.write_all(body));
            });
        }
    });
    port
}

/// Pagina real con three.js, comparada con otro navegador. three.js no esta en el repositorio:
/// `WEBGL_THREE_JS` es la ruta de `three.min.js`; con `WEBGL_THREE_HTML` se escribe la pagina
/// (para abrirla en otro navegador junto a `three.min.js`) y con `WEBGL_THREE_REF` (el DOM que
/// guardo ese navegador) se comparan las medias de color. Sin `WEBGL_THREE_JS` no hace nada.
#[test]
fn three_js_scene_matches_reference() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let Ok(lib) = std::env::var("WEBGL_THREE_JS") else { return };
    if let Ok(p) = std::env::var("WEBGL_THREE_HTML") {
        std::fs::write(p, THREE_PAGE).unwrap();
    }
    if !hardware() {
        omitida("sin GPU de hardware");
        return;
    }
    let port = three_server(std::fs::read(lib).unwrap());
    let s = format!("esperar_gpu\nnavegar http://127.0.0.1:{port}/\nesperar_carga\nesperar_titulo three 60\ntitulo titulos.txt\ncapturar three.png\nsalir\n");
    let o = run("three", &s, None, false);
    assert_eq!(o.code, 0);
    let t = o.titles().first().cloned().unwrap_or_default();
    let Some(ours) = t.strip_prefix("three:") else { panic!("{t}") };
    // WebGL 2 esta activo por defecto y three.js tiene que usarlo; con `WEBGL_THREE_WEBGL1` el
    // navegador lleva `--sin-webgl2` y three.js vuelve a WebGL 1.
    let (ours, version) = ours.split_once('|').unwrap_or((ours, ""));
    let want = if std::env::var_os("WEBGL_THREE_WEBGL1").is_some() { "1" } else { "2" };
    assert_eq!(version, want, "version de WebGL que usa three.js");
    let Ok(reference) = std::env::var("WEBGL_THREE_REF") else { return };
    let r = std::fs::read_to_string(reference).unwrap();
    let theirs: String = r.split("three:").nth(1).unwrap_or("").chars().take_while(char::is_ascii_hexdigit).collect();
    assert_eq!(theirs.len(), ours.len(), "referencia");
    let byte = |s: &str, i: usize| u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).unwrap_or(0);
    let cells = ours.len() / 6;
    let (mut max, mut far) = (0u8, 0);
    for c in 0..cells {
        let d = (0..3).map(|k| byte(ours, c * 3 + k).abs_diff(byte(&theirs, c * 3 + k))).max().unwrap_or(0);
        max = max.max(d);
        far += (d > 6) as usize;
    }
    println!("three.js: {far} de {cells} celdas con mas de 6 de diferencia, maxima {max}");
    assert!(far * 20 <= cells, "demasiadas celdas distintas: {far} de {cells}");
}

/// Video H.264 de 64x64 con cuatro colores: rojo arriba a la izquierda, verde arriba a la
/// derecha, azul abajo a la izquierda y blanco abajo a la derecha (NV12, BT.601 limitado).
fn quadrants_clip(tag: &str) -> Vec<u8> {
    use rsm_sys::media::{MediaWriter, TICKS_PER_SECOND};
    let dir = std::env::temp_dir().join(format!("rsmium-webgl-video-{}-{tag}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("clip.mp4");
    let (w, h) = (64usize, 64usize);
    let mut wr = MediaWriter::create(&path).unwrap();
    let v = wr.add_h264(w as u32, h as u32, 30, 1_000_000).unwrap();
    let dur = TICKS_PER_SECOND / 30;
    // (Y, U, V) de cada cuadrante.
    let colors = [[81u8, 90, 240], [145, 54, 34], [41, 240, 110], [235, 128, 128]];
    let q = |x: usize, y: usize| (y >= h / 2) as usize * 2 + (x >= w / 2) as usize;
    let mut frame = vec![0u8; w * h * 3 / 2];
    for y in 0..h {
        for x in 0..w {
            frame[y * w + x] = colors[q(x, y)][0];
        }
    }
    for y in 0..h / 2 {
        for x in 0..w / 2 {
            let c = colors[q(x * 2, y * 2)];
            frame[w * h + y * w + x * 2] = c[1];
            frame[w * h + y * w + x * 2 + 1] = c[2];
        }
    }
    for f in 0..90u32 {
        wr.write(v, &frame, i64::from(f) * dur, dur).unwrap();
    }
    wr.finish().unwrap();
    let data = std::fs::read(&path).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    data
}

/// Pagina que sube el video a una textura WebGL cuando ya reproduce, la dibuja en un lienzo
/// de 64x64 y deja en el titulo los cuatro cuadrantes leidos con `readPixels`.
const VIDEO_PAGE: &str = r#"<!doctype html><body style="margin:0"><video id=v src="/v.mp4" autoplay muted loop width=64 height=64></video><canvas id=c width=64 height=64></canvas><script>
const v = document.getElementById('v');
// `#bucle`: `drawImage` en cada cuadro mientras el proceso de GPU muere y se relanza.
if (location.hash === '#bucle') {
  const ctx = document.getElementById('c').getContext('2d');
  let n = 0, drawn = 0;
  const loop = () => {
    if (v.readyState >= 2 && v.currentTime > 0.3) {
      ctx.drawImage(v, 0, 0, 64, 64);
      if (++drawn === 1) document.title = 'video:dibuja';
    }
    if (drawn >= 300) document.title = 'bucle-fin:' + drawn;
    else if (++n < 20000) requestAnimationFrame(loop);
  };
  requestAnimationFrame(loop);
  throw 'fin';
}
// `#2d`: por el lienzo 2D (`drawImage` y `getImageData`) en vez de WebGL.
if (location.hash === '#2d') {
  const ctx = document.getElementById('c').getContext('2d');
  let n = 0;
  const step2d = () => {
    if (v.readyState >= 2 && v.currentTime > 0.3) {
      ctx.drawImage(v, 0, 0, 64, 64);
      const at = (x, y) => Array.from(ctx.getImageData(x, y, 1, 1).data.slice(0, 3)).join(',');
      document.title = 'video:' + [at(16, 16), at(48, 16), at(16, 48), at(48, 48)].join('|') + '|0';
    } else if (++n < 3000) requestAnimationFrame(step2d);
    else document.title = 'video:sin-fotogramas';
  };
  requestAnimationFrame(step2d);
  throw 'fin';
}
const gl = document.getElementById('c').getContext('webgl');
const sh = (t, s) => { const x = gl.createShader(t); gl.shaderSource(x, s); gl.compileShader(x); return x; };
const p = gl.createProgram();
gl.attachShader(p, sh(gl.VERTEX_SHADER, 'attribute vec2 a; varying vec2 t; void main(){ t = a * 0.5 + 0.5; gl_Position = vec4(a, 0.0, 1.0); }'));
gl.attachShader(p, sh(gl.FRAGMENT_SHADER, 'precision mediump float; varying vec2 t; uniform sampler2D s; void main(){ gl_FragColor = texture2D(s, t); }'));
gl.linkProgram(p); gl.useProgram(p);
gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1,-1, 1,-1, -1,1, -1,1, 1,-1, 1,1]), gl.STATIC_DRAW);
gl.enableVertexAttribArray(0); gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);
gl.bindTexture(gl.TEXTURE_2D, gl.createTexture());
gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST); gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.NEAREST);
gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE); gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
const px = (x, y) => { const b = new Uint8Array(4); gl.readPixels(x, y, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, b); return Array.from(b.slice(0, 3)).join(','); };
let tries = 0;
function step() {
  if (v.readyState >= 2 && v.currentTime > 0.3 && location.hash === '#entre') {
    // Una copia de video entre dos dibujos (el estado de Direct3D se comparte con la composicion):
    // cada mitad del lienzo es el video entero; se leen los cuatro cuadrantes desde los extremos.
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, v);
    gl.viewport(0, 0, 32, 64); gl.drawArrays(gl.TRIANGLES, 0, 6);
    gl.activeTexture(gl.TEXTURE1); gl.bindTexture(gl.TEXTURE_2D, gl.createTexture());
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, v);
    gl.activeTexture(gl.TEXTURE0);
    gl.viewport(32, 0, 32, 64); gl.drawArrays(gl.TRIANGLES, 0, 6);
    document.title = 'video:' + [px(4, 16), px(60, 16), px(4, 48), px(60, 48)].join('|') + '|' + gl.getError();
  } else if (v.readyState >= 2 && v.currentTime > 0.3) {
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, v);
    gl.drawArrays(gl.TRIANGLES, 0, 6);
    // Sin UNPACK_FLIP_Y la fila 0 del video (arriba) es t = 0 (abajo del lienzo).
    document.title = 'video:' + [px(16, 16), px(48, 16), px(16, 48), px(48, 48)].join('|') + '|' + gl.getError();
  } else if (++tries < 3000) {
    requestAnimationFrame(step);
  } else {
    document.title = 'video:sin-fotogramas';
  }
}
requestAnimationFrame(step);
</script>"#;

fn video_page_server(data: Vec<u8>) -> u16 {
    use std::io::{Read, Write};
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let data = std::sync::Arc::new(data);
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let data = data.clone();
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let mut b = [0u8; 4096];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&b[..n]),
                    }
                }
                let req = String::from_utf8_lossy(&buf).to_string();
                let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
                let range = req
                    .lines()
                    .find_map(|l| l.to_ascii_lowercase().strip_prefix("range: bytes=").map(str::to_string))
                    .and_then(|r| r.split('-').next()?.parse::<usize>().ok());
                // `/mezcla/<puerto>/...`: su propio video y el de otro origen (`<puerto>`), sin CORS.
                let mixed = path.strip_prefix("/mezcla/").and_then(|r| r.split('/').next()).map(|p| {
                    format!(
                        "<!doctype html><body style=margin:0><video src=/v.mp4 autoplay muted loop width=64 height=64></video>\
                         <video src=http://127.0.0.1:{p}/v.mp4 autoplay muted loop width=64 height=64></video>"
                    )
                });
                let (ct, body): (&str, &[u8]) = if path == "/v.mp4" {
                    ("video/mp4", &data[..])
                } else if let Some(m) = &mixed {
                    ("text/html; charset=utf-8", m.as_bytes())
                } else if path.starts_with("/propio") {
                    // Control: una pagina con su propio video que tambien sondea.
                    ("text/html; charset=utf-8", VIDEO_PAGE.as_bytes())
                } else if path.starts_with("/sonda") {
                    ("text/html; charset=utf-8", b"<!doctype html><p>sonda".as_slice())
                } else {
                    ("text/html; charset=utf-8", VIDEO_PAGE.as_bytes())
                };
                let head = match range {
                    Some(start) if ct == "video/mp4" && start < body.len() => {
                        let part = &body[start..];
                        let h = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nContent-Range: bytes {start}-{}/{}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n",
                            part.len(),
                            body.len() - 1,
                            body.len()
                        );
                        let _ = s.write_all(h.as_bytes()).and_then(|_| s.write_all(part));
                        return;
                    }
                    _ => {
                        format!("HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n", body.len())
                    }
                };
                let _ = s.write_all(head.as_bytes()).and_then(|_| s.write_all(body));
            });
        }
    });
    port
}

/// Un video real subido como textura (`texImage2D(video)`) da su fotograma: `mode` es el modo
/// de prueba del proceso de GPU (`sin-dxva`: lo decodifica el proceso de medios).
fn video_upload(tag: &str, mode: Option<&str>, hash: &str) {
    if sandbox::is_sandboxed_child() {
        return;
    }
    if !hardware() {
        omitida("sin GPU de hardware");
        return;
    }
    let port = video_page_server(quadrants_clip(tag));
    let s = format!("esperar_gpu\nnavegar http://127.0.0.1:{port}/{hash}\nesperar_carga\nesperar_titulo video: 60\ntitulo titulos.txt\nsalir\n");
    let expected = [[255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 255]];
    let o = run(tag, &s, mode, false);
    assert_eq!(o.code, 0);
    let t = o.titles().first().cloned().unwrap_or_default();
    println!("{tag}: {t}");
    let parts: Vec<&str> = t.strip_prefix("video:").unwrap_or("").split('|').collect();
    assert_eq!(parts.len(), 5, "{tag}: {t}");
    assert_eq!(parts[4], "0", "{tag}: sin errores de GL");
    // Fila 0 del video abajo: abajo-izquierda del lienzo es el rojo, abajo-derecha el verde.
    for (i, want) in expected.iter().enumerate() {
        let got: Vec<i32> = parts[i].split(',').filter_map(|x| x.parse().ok()).collect();
        assert!(got.len() == 3 && got.iter().zip(want).all(|(g, w)| (g - w).abs() <= 40), "{tag}: cuadrante {i}: {got:?} en vez de {want:?}");
    }
}

#[test]
fn video_from_the_media_process_uploads_as_a_texture() {
    video_upload("video-medios", Some("sin-dxva"), "");
}

/// Video decodificado en el proceso de GPU: la textura se llena de GPU a GPU.
#[test]
fn video_decoded_on_the_gpu_uploads_as_a_texture() {
    video_upload("video-gpu", None, "");
}

/// `drawImage(video)` sin parar mientras el proceso de GPU muere y se relanza: las lecturas que
/// esperan al proceso nuevo se resuelven entonces y el renderer (honrado) no se expulsa.
#[test]
fn video_reads_survive_a_gpu_relaunch() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    if !hardware() {
        omitida("sin GPU de hardware");
        return;
    }
    let port = video_page_server(quadrants_clip("video-relanzar"));
    // Se mata la GPU con el video en ella. Con el equipo cargado el video puede pasar un rato a
    // software (la ventana sin componerlo mas de 1 s) y volver en el siguiente fotograma clave:
    // se espera a que este en la GPU, que es lo que esta prueba necesita.
    let s = format!(
        "esperar_gpu\nnavegar http://127.0.0.1:{port}/#bucle\nesperar_carga\nesperar_titulo video: 60\nesperar_video_gpu 1\ngpu gpu.txt\ngpu_matar\nesperar_titulo bucle-fin 60\ntitulo titulos.txt\nsalir\n"
    );
    let o = run("video-relanzar", &s, None, false);
    assert_eq!(o.code, 0);
    let t = o.titles();
    assert_eq!(t.first().map(String::as_str), Some("bucle-fin:300"), "{t:?}");
    // Antes de matarlo, el video estaba en la GPU (si no, no habria lecturas que esperar).
    let gpu = std::fs::read_to_string(o.dir.join("gpu.txt")).unwrap_or_default();
    assert!(gpu.contains("videos_gpu 1"), "{gpu}");
}

/// Copia de video en la GPU entre dos dibujos: el estado de Direct3D que comparte con la
/// composicion queda como estaba y el segundo dibujo sale bien.
#[test]
fn video_copy_between_two_draws_keeps_the_gl_state() {
    video_upload("video-gpu-entre", None, "#entre");
}

/// `drawImage(video)` en un lienzo 2D con el video en la GPU: el navegador lee el fotograma del
/// proceso de GPU para el renderer.
#[test]
fn video_decoded_on_the_gpu_draws_on_a_2d_canvas() {
    video_upload("video-gpu-2d", None, "#2d");
}

/// En incognito el video no se decodifica en la GPU (su proceso de GPU solo presenta): los dos
/// caminos dan el fotograma por el proceso de medios.
#[test]
fn video_in_incognito_uploads_and_draws() {
    video_upload("video-incognito", None, "");
    video_upload("video-incognito-2d", None, "#2d");
}

/// Pagina de las pruebas de origen. Cada caso dibuja un video o una imagen en un lienzo 2D y lo
/// lee, y lo sube a una textura WebGL; deja `caso=lectura,subida` (`lee`/`sube` o el error).
const ORIGIN_PAGE: &str = r#"<!doctype html><body><script>
const B = location.hash.slice(1);
const check = (el) => {
  const c = document.createElement('canvas'); c.width = c.height = 8;
  const x = c.getContext('2d'); x.drawImage(el, 0, 0, 8, 8);
  let r; try { x.getImageData(0, 0, 1, 1); r = 'lee'; } catch (e) { r = e.name; }
  const g = document.createElement('canvas').getContext('webgl');
  let u = 'sin-gl';
  if (g) { g.bindTexture(g.TEXTURE_2D, g.createTexture()); try { g.texImage2D(g.TEXTURE_2D, 0, g.RGBA, g.RGBA, g.UNSIGNED_BYTE, el); u = 'sube'; } catch (e) { u = e.name; } }
  return r + ',' + u;
};
const video = (src) => { const v = document.createElement('video'); v.muted = true; v.loop = true; v.autoplay = true; v.width = v.height = 32; v.src = src; document.body.appendChild(v); return v; };
const image = (src) => { const i = document.createElement('img'); i.src = src; document.body.appendChild(i); return i; };
const vready = v => v.readyState >= 2 && v.currentTime > 0.3;
const iready = i => i.complete && i.naturalWidth > 0;
if (location.pathname === '/marco') {
  // Marco con `sandbox`: su origen es opaco aunque la URL sea la del servidor.
  const v = video('/v.mp4'), i = image('/i.gif');
  let n = 0;
  const step = () => {
    if (vready(v) && iready(i)) parent.postMessage('marco-video=' + check(v) + '|marco-img=' + check(i), '*');
    else if (++n < 3000) requestAnimationFrame(step);
    else parent.postMessage('marco=sin-datos', '*');
  };
  requestAnimationFrame(step);
} else {
  const own = video('/v.mp4');
  const changed = video('http://127.0.0.1:' + B + '/v.mp4');
  const redir = video('/redir.mp4');
  const ownImg = image('/i.gif');
  const changedImg = image('http://127.0.0.1:' + B + '/i.gif');
  const redirImg = image('/redir.gif');
  let frame = null;
  addEventListener('message', e => { frame = e.data; });
  const f = document.createElement('iframe'); f.sandbox = 'allow-scripts'; f.src = '/marco'; document.body.appendChild(f);
  let n = 0;
  const step = () => {
    const ok = [own, changed, redir].every(vready) && [ownImg, changedImg, redirImg].every(iready) && frame;
    if (ok) {
      // Despues de cargar sin CORS se pide CORS: no cambia lo que ya se descargo.
      changed.crossOrigin = 'anonymous';
      changedImg.crossOrigin = 'anonymous';
      const r = ['propio=' + check(own), 'cambiado=' + check(changed), 'redir=' + check(redir),
                 'img-propia=' + check(ownImg), 'img-cambiada=' + check(changedImg), 'img-redir=' + check(redirImg), frame];
      document.title = 'origen:' + r.join('|');
    } else if (++n < 3000) requestAnimationFrame(step);
    else document.title = 'origen:sin-datos ' + [own, changed, redir].map(v => v.readyState + '@' + v.currentTime.toFixed(2) + (v.paused ? 'p' : '')) +
      ' img ' + [ownImg, changedImg, redirImg].map(iready) + ' marco ' + !!frame + ' ' + Math.round(performance.now()) + 'ms';
  };
  requestAnimationFrame(step);
}
</script>"#;

/// Dibuja un video de otro origen (en la GPU) en un lienzo de 300x300 que se ve en la pagina y
/// comprueba que queda contaminado; el video, pequeno y aparte.
const PAINT_PAGE: &str = r#"<!doctype html><body style="margin:0;background:#fff"><canvas id=c width=300 height=300 style="display:block"></canvas><video id=v muted loop autoplay width=32 height=32 style="position:absolute;left:400px;top:0"></video><script>
const v = document.getElementById('v');
v.src = 'http://127.0.0.1:' + location.hash.slice(1) + '/v.mp4';
const x = document.getElementById('c').getContext('2d');
let n = 0;
const step = () => {
  if (v.readyState >= 2 && v.currentTime > 0.3) {
    x.drawImage(v, 0, 0, 300, 300);
    let r; try { x.getImageData(0, 0, 1, 1); r = 'lee'; } catch (e) { r = e.name; }
    if (++n === 30) document.title = 'pinta:' + r;
  }
  requestAnimationFrame(step);
};
requestAnimationFrame(step);
</script>"#;

/// GIF de 1x1.
const GIF: &[u8] = &[
    0x47, 0x49, 0x46, 0x38, 0x39, 0x61, 1, 0, 1, 0, 0x80, 0, 0, 0xff, 0, 0, 0, 0, 0, 0x21, 0xf9, 4, 0, 0, 0, 0, 0, 0x2c, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 2, 0x44,
    1, 0, 0x3b,
];

/// Dos servidores (dos origenes): el de la pagina (A) y otro (B) con el mismo video y la misma
/// imagen, sin cabeceras CORS. A redirige `/redir.*` a B.
fn origin_servers(video: Vec<u8>) -> (u16, u16) {
    use std::io::{Read, Write};
    let la = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let lb = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let (a, b) = (la.local_addr().unwrap().port(), lb.local_addr().unwrap().port());
    let video = std::sync::Arc::new(video);
    for l in [la, lb] {
        let video = video.clone();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { continue };
                let video = video.clone();
                std::thread::spawn(move || {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        match s.read(&mut chunk) {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        }
                    }
                    let req = String::from_utf8_lossy(&buf).to_string();
                    let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
                    let (ct, body): (&str, &[u8]) = match path.as_str() {
                        "/v.mp4" => ("video/mp4", &video[..]),
                        "/i.gif" => ("image/gif", GIF),
                        "/pinta" => ("text/html; charset=utf-8", PAINT_PAGE.as_bytes()),
                        p if p.starts_with("/redir.") => {
                            let h = format!(
                                "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{b}/{}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                if p.ends_with("mp4") { "v.mp4" } else { "i.gif" }
                            );
                            let _ = s.write_all(h.as_bytes());
                            return;
                        }
                        _ => ("text/html; charset=utf-8", ORIGIN_PAGE.as_bytes()),
                    };
                    let h = format!("HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    let _ = s.write_all(h.as_bytes()).and_then(|_| s.write_all(body));
                });
            }
        });
    }
    (a, b)
}

/// Reglas de origen de los lienzos con videos e imagenes (decodificados en la GPU o en el proceso
/// de medios): se decide con la descarga, no con el atributo `crossorigin` de ahora; una
/// redireccion a otro origen sin CORS ensucia; en un marco con `sandbox` (origen opaco) nada
/// es del propio origen.
fn origin_rules(tag: &str, mode: Option<&str>) {
    if sandbox::is_sandboxed_child() {
        return;
    }
    if !hardware() {
        omitida("sin GPU de hardware");
        return;
    }
    let (a, b) = origin_servers(quadrants_clip(tag));
    let s = format!("esperar_gpu\nnavegar http://127.0.0.1:{a}/#{b}\nesperar_carga\nesperar_titulo origen: 60\ntitulo titulos.txt\ngpu gpu.txt\nsalir\n");
    let o = run(tag, &s, mode, false);
    assert_eq!(o.code, 0);
    let t = o.titles().first().cloned().unwrap_or_default();
    println!("{tag}: {t}");
    let tainted = "SecurityError,SecurityError";
    let want = [
        ("propio", "lee,sube"),
        ("cambiado", tainted),
        ("redir", tainted),
        ("img-propia", "lee,sube"),
        ("img-cambiada", tainted),
        ("img-redir", tainted),
        ("marco-video", tainted),
        ("marco-img", tainted),
    ];
    let got: Vec<(String, String)> =
        t.strip_prefix("origen:").unwrap_or("").split('|').filter_map(|x| x.split_once('=')).map(|(k, v)| (k.to_string(), v.to_string())).collect();
    for (k, v) in want {
        let found = got.iter().find(|g| g.0 == k).map(|g| g.1.as_str());
        assert_eq!(found, Some(v), "{tag}: {k} en {t}");
    }
    // Sin el modo de prueba, los videos se decodificaron en la GPU (si no, no probaria ese camino).
    // Cuenta lo decodificado alli, no si siguen alli al final: con el equipo cargado un video puede
    // dejar de componerse un momento y pasar a software (y volver en su siguiente fotograma clave).
    let gpu = std::fs::read_to_string(o.dir.join("gpu.txt")).unwrap_or_default();
    let frames = gpu
        .lines()
        .find_map(|l| l.strip_prefix("video_gpu_paquetes_fotogramas_mostrados_perdidas "))
        .and_then(|l| l.trim_matches(|c| c == '[' || c == ']').split(", ").nth(1)?.parse::<u32>().ok())
        .unwrap_or(0);
    // (Los contadores son del proceso de pruebas entero: sin GPU se mira que ningun video este alli.)
    if mode.is_none() {
        assert!(frames > 0, "{tag}: {gpu}");
    } else {
        assert!(gpu.contains("videos_gpu 0"), "{tag}: {gpu}");
    }
}

/// Un video de otro origen decodificado en la GPU se dibuja en un lienzo 2D (como por software y
/// en Chrome) y lo deja contaminado.
#[test]
fn cross_origin_gpu_video_draws_and_taints() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    if !hardware() {
        omitida("sin GPU de hardware");
        return;
    }
    let (a, b) = origin_servers(quadrants_clip("pinta"));
    // Con el equipo cargado la ventana puede volver un rato a GDI, y el video a software hasta su
    // siguiente fotograma clave: se espera a que este en la GPU antes de mirarlo.
    let s = format!(
        "esperar_gpu\nnavegar http://127.0.0.1:{a}/pinta#{b}\nesperar_carga\nesperar_titulo pinta: 60\ntitulo titulos.txt\nesperar_video_gpu 1\ngpu gpu.txt\ncapturar pinta.png\nsalir\n"
    );
    let o = run("pinta", &s, None, false);
    assert_eq!(o.code, 0);
    assert_eq!(o.titles().first().map(String::as_str), Some("pinta:SecurityError"));
    let gpu = std::fs::read_to_string(o.dir.join("gpu.txt")).unwrap_or_default();
    assert!(gpu.contains("videos_gpu 1"), "{gpu}");
    // El cuadrante rojo del lienzo (150x150) se ve; el video (32x32) aporta como mucho 16x16.
    let red = o.red_pixels("pinta.png");
    assert!(red > 100 * 100, "rojos: {red}");
}

#[test]
fn canvas_origin_rules_with_gpu_video() {
    origin_rules("origen-gpu", None);
}

#[test]
fn canvas_origin_rules_with_software_video() {
    origin_rules("origen-medios", Some("sin-dxva"));
}

/// Aislamiento de los videos de la GPU: mientras una pagina reproduce un video que se decodifica
/// en la GPU, otras paginas (de otro origen y del mismo origen en otra ventana) cuyo renderer
/// pide fotogramas nombrando reproductores que no son suyos (los vecinos y numeros al azar), por
/// `VideoTexture` y por `VideoPixels`, no obtienen nada y siempre reciben respuesta.
#[test]
fn other_pages_cannot_read_a_gpu_video() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    if !hardware() {
        omitida("sin GPU de hardware");
        return;
    }
    let victim = video_page_server(quadrants_clip("victima"));
    let other = video_page_server(Vec::new());
    // La victima es tambien el control: su pagina sondea con la misma sonda y lee su propio video
    // (asi la sonda detectaria una fuga); despues, las otras paginas no leen nada.
    let s = format!(
        "esperar_gpu\nnavegar http://127.0.0.1:{victim}/propio/sonda-video\nesperar_carga\nesperar_titulo sonda: 90\ntitulo titulos.txt\ngpu gpu.txt\n\
         tecla ctrl+n\nesperar 1000\nventana 1\nnavegar http://127.0.0.1:{other}/sonda-video\nesperar_carga\nesperar_titulo sonda: 90\ntitulo titulos.txt\n\
         ventana 0\ngpu gpu.txt\ntecla ctrl+n\nesperar 1000\nventana 2\nnavegar http://127.0.0.1:{victim}/sonda-video\nesperar_carga\nesperar_titulo sonda: 90\ntitulo titulos.txt\n\
         ventana 0\ngpu gpu.txt\nsalir\n"
    );
    let env = vec![("RSM_PRUEBA_SONDA_VIDEO".into(), "1".into())];
    let o = run_env("video-sonda", &s, None, false, env);
    assert_eq!(o.code, 0);
    let t = o.titles();
    println!("{t:?}");
    assert_eq!(t.len(), 3, "{t:?}");
    let own: u32 = t[0].strip_prefix("sonda:").and_then(|x| x.split(' ').next()).and_then(|n| n.parse().ok()).unwrap_or(0);
    assert!(own >= 1 && t[0].ends_with(" 0 140"), "control (su propio video): {}", t[0]);
    // 70 reproductores (del 0 al 64, que incluyen el de la victima, y cinco al azar) por 2 caminos:
    // ninguno da pixeles y todos contestan.
    assert_eq!(t[1], "sonda:0 0 140", "otro origen");
    assert_eq!(t[2], "sonda:0 0 140", "mismo origen, otra ventana");
    // El video de la victima seguia en la GPU mientras tanto (si no, la sonda no probaria nada).
    let gpu = std::fs::read_to_string(o.dir.join("gpu.txt")).unwrap_or_default();
    assert!(gpu.contains("videos_gpu 1"), "{gpu}");
}

/// Un video de otro origen sin CORS (respuesta opaca) que la pagina reproduce en la GPU no se
/// copia a una textura WebGL aunque su renderer lo pida directamente (como uno comprometido, sin
/// el `SecurityError` de la pagina): el navegador no da su fotograma. El suyo, en la misma pagina
/// y a la vez, si (control: la sonda veria una fuga). Sus pixeles si se dan, como en Chrome: el
/// lienzo 2D lo dibuja (y queda contaminado); ver docs/GPU.md.
#[test]
fn cross_origin_gpu_video_cannot_be_read() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    if !hardware() {
        omitida("sin GPU de hardware");
        return;
    }
    let page = video_page_server(quadrants_clip("propio"));
    let foreign = video_page_server(quadrants_clip("ajeno"));
    let s = format!(
        "esperar_gpu\nnavegar http://127.0.0.1:{page}/mezcla/{foreign}/sonda-video\nesperar_carga\nesperar_video_gpu 2\ngpu gpu.txt\n\
         esperar_titulo sonda: 300\ntitulo titulos.txt\ngpu gpu.txt\nsalir\n"
    );
    let env = vec![("RSM_PRUEBA_SONDA_VIDEO".into(), "1".into())];
    let o = run_env("video-ajeno", &s, None, false, env);
    assert_eq!(o.code, 0);
    let t = o.titles();
    println!("{t:?}");
    assert_eq!(t.len(), 1, "{t:?}");
    // Tras leer el suyo, diez vueltas mas: textura solo del suyo; pixeles de los dos; todo contesta.
    assert!(t[0].ends_with(" tras 1 2 0"), "textura solo de su propio video: {}", t[0]);
    let gpu = std::fs::read_to_string(o.dir.join("gpu.txt")).unwrap_or_default();
    assert_eq!(gpu.matches("videos_gpu 2").count(), 2, "los dos videos en la GPU mientras tanto: {gpu}");
}

/// Regresion (la inestabilidad de `without_gpu_get_context_returns_null` bajo carga): si lanzar el
/// renderer falla con un error que el aislamiento no reconoce como pasajero, se reintenta; y si
/// falla siempre, la pestana muestra la pagina de error con titulo y recargar la recupera.
#[test]
fn renderer_launch_failures_are_retried_and_recoverable() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let port = server();
    let s = format!("navegar http://127.0.0.1:{port}/\nesperar_carga\nesperar_titulo webgl: 60\ntitulo titulos.txt\nsalir\n");
    // Dos fallos: los reintentos los cubren.
    let o = run("fallo-lanzamiento-2", &s, None, true);
    assert_eq!(o.code, 0);
    assert_eq!(o.titles(), vec!["webgl:sin-contexto".to_string()]);
    // Todos los intentos fallan: pagina de error con su titulo; al recargar, ya arranca.
    let s = format!(
        "navegar http://127.0.0.1:{port}/\nesperar_carga\nesperar_titulo ¡Vaya 60\ntitulo titulos.txt\ntecla f5\nesperar_carga\nesperar_titulo webgl: 60\ntitulo titulos.txt\nsalir\n"
    );
    let o = run("fallo-lanzamiento-4", &s, None, true);
    assert_eq!(o.code, 0);
    assert_eq!(o.titles(), vec![rsmium::strings::CRASH_TITLE.to_string(), "webgl:sin-contexto".to_string()]);
}
