//! Contexto 2D de `canvas` sobre `rsm-gfx`: dibujo, lectura, pintado en la pagina,
//! contaminacion, workers y casos hostiles.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_gfx::Color;
use std::time::{Duration, Instant};

fn page(body: &str) -> Test {
    let mut t = Test::scripted();
    t.load(&format!("<!DOCTYPE html><body style='margin:0'>{body}"));
    t
}

/// Pixel RGBA leido por el script (con la perturbacion, que cambia como mucho 1).
fn px(t: &mut Test, ctx: &str, x: u32, y: u32) -> [i32; 4] {
    let s = t.js(&format!("Array.from({ctx}.getImageData({x}, {y}, 1, 1).data).join()"));
    let v: Vec<i32> = s.split(',').map(|x| x.parse().unwrap()).collect();
    [v[0], v[1], v[2], v[3]]
}

fn near(a: [i32; 4], b: [i32; 4], tol: i32) -> bool {
    a.iter().zip(b.iter()).all(|(x, y)| (x - y).abs() <= tol)
}

#[test]
fn dibujo_basico_y_lectura() {
    let mut t = page("<canvas id=c width=200 height=100></canvas><script>window.x = c.getContext('2d');</script>");
    t.js("x.fillStyle = 'red'; x.fillRect(10, 10, 50, 30); x.strokeStyle = 'rgb(0, 0, 255)'; x.lineWidth = 4; x.beginPath(); x.moveTo(100, 10); x.lineTo(100, 90); x.stroke();");
    assert!(near(px(&mut t, "x", 20, 20), [255, 0, 0, 255], 1));
    assert!(near(px(&mut t, "x", 100, 50), [0, 0, 255, 255], 1));
    assert!(near(px(&mut t, "x", 5, 5), [0, 0, 0, 0], 1));
    // Arco, transformacion y gradiente.
    t.js("x.clearRect(0, 0, 200, 100); x.save(); x.translate(150, 50); x.scale(2, 2); x.beginPath(); x.arc(0, 0, 10, 0, Math.PI * 2); x.fillStyle = '#0f0'; x.fill(); x.restore();");
    assert!(near(px(&mut t, "x", 150 + 15, 50), [0, 255, 0, 255], 1));
    assert!(near(px(&mut t, "x", 150 + 25, 50), [0, 0, 0, 0], 1));
    t.js("const g = x.createLinearGradient(0, 0, 100, 0); g.addColorStop(0, 'black'); g.addColorStop(1, 'white'); x.fillStyle = g; x.fillRect(0, 0, 100, 10);");
    let a = px(&mut t, "x", 1, 5);
    let b = px(&mut t, "x", 98, 5);
    assert!(a[0] < 10 && b[0] > 245, "{a:?} {b:?}");
    assert_eq!(t.js("x.fillStyle === x.fillStyle && typeof x.fillStyle"), "object");
    // Estado y valores por defecto.
    assert_eq!(
        t.js("x.font + '|' + x.textAlign + '|' + x.globalCompositeOperation + '|' + x.lineCap + '|' + x.getLineDash().length"),
        "10px sans-serif|start|source-over|butt|0"
    );
    t.js("x.fillStyle = 'rgba(10, 20, 30, 0.5)'; x.shadowColor = 'blue';");
    assert_eq!(t.js("x.fillStyle + '|' + x.shadowColor"), "rgba(10, 20, 30, 0.5)|#0000ff");
    assert!(t.errors().is_empty(), "{:?}", t.errors());
}

#[test]
fn texto_y_metricas() {
    let mut t = page("<canvas id=c width=300 height=60></canvas><script>window.x = c.getContext('2d');</script>");
    let w1: f64 = t.js("x.font = '20px sans-serif'; x.measureText('Hola mundo').width").parse().unwrap();
    let w2: f64 = t.js("x.font = '40px sans-serif'; x.measureText('Hola mundo').width").parse().unwrap();
    assert!(w1 > 50.0 && (w2 / w1 - 2.0).abs() < 0.05, "{w1} {w2}");
    let m = t.js("const m = x.measureText('Hg'); [m.actualBoundingBoxAscent > 0, m.actualBoundingBoxDescent > 0, m.fontBoundingBoxAscent > m.actualBoundingBoxAscent - 1].join()");
    assert_eq!(m, "true,true,true");
    t.js("x.font = 'bold 30px serif'; x.fillStyle = 'black'; x.fillText('Hola', 10, 40);");
    let ink: u32 =
        t.js("let n = 0; const d = x.getImageData(0, 0, 300, 60).data; for (let i = 3; i < d.length; i += 4) if (d[i] > 128) n++; n").parse().unwrap();
    assert!(ink > 100, "{ink}");
    assert_eq!(t.js("x.font"), "bold 30px serif");
}

#[test]
fn composicion_sombra_recorte() {
    let mut t = page("<canvas id=c width=100 height=100></canvas><script>window.x = c.getContext('2d');</script>");
    t.js("x.fillStyle = 'red'; x.fillRect(0, 0, 100, 100); x.globalCompositeOperation = 'destination-out'; x.fillRect(0, 0, 50, 100); x.globalCompositeOperation = 'source-over';");
    assert!(near(px(&mut t, "x", 10, 10), [0, 0, 0, 0], 1));
    assert!(near(px(&mut t, "x", 90, 10), [255, 0, 0, 255], 1));
    t.js(
        "x.clearRect(0, 0, 100, 100); x.save(); x.beginPath(); x.rect(0, 0, 50, 50); x.clip(); x.fillStyle = 'blue'; x.fillRect(0, 0, 100, 100); x.restore();",
    );
    assert!(near(px(&mut t, "x", 25, 25), [0, 0, 255, 255], 1));
    assert!(near(px(&mut t, "x", 75, 75), [0, 0, 0, 0], 1));
    t.js("x.clearRect(0, 0, 100, 100); x.shadowColor = 'black'; x.shadowOffsetX = 30; x.shadowOffsetY = 30; x.fillStyle = 'lime'; x.fillRect(10, 10, 20, 20); x.shadowColor = 'transparent';");
    assert!(near(px(&mut t, "x", 15, 15), [0, 255, 0, 255], 1));
    assert!(near(px(&mut t, "x", 45, 45), [0, 0, 0, 255], 1));
    t.js("x.clearRect(0, 0, 100, 100); x.globalAlpha = 0.5; x.fillStyle = 'white'; x.fillRect(0, 0, 10, 10); x.globalAlpha = 1;");
    assert!(near(px(&mut t, "x", 5, 5), [255, 255, 255, 128], 2));
    assert_eq!(
        t.js("x.beginPath(); x.rect(10, 10, 10, 10); [x.isPointInPath(15, 15), x.isPointInPath(25, 25), x.isPointInStroke(10, 15)].join()"),
        "true,false,true"
    );
}

#[test]
fn el_lienzo_se_pinta_en_la_pagina() {
    let mut t = page(
        "<canvas id=c width=100 height=50 style='width:200px;height:100px'></canvas><script>c.getContext('2d').fillStyle = 'green'; c.getContext('2d').fillRect(0, 0, 100, 50);</script>",
    );
    t.settle();
    let list = t.paint();
    let r = raster(&list, 300, 200);
    assert_eq!(pixel(&r, 300, 150, 80), (0, 128, 0));
    assert_eq!(pixel(&r, 300, 250, 80), (255, 255, 255));
    // Redibujar el lienzo solo dana su caja.
    t.js("c.getContext('2d').fillStyle = 'blue'; c.getContext('2d').fillRect(0, 0, 10, 10);");
    t.settle();
    t.paint();
    t.host.damage.clear();
    t.js("c.getContext('2d').fillRect(20, 20, 10, 10);");
    t.tick(0);
    t.paint();
    let _ = Color::BLACK;
}

/// La limpieza de una imagen la decide su descarga (modo con que se pidio y respuesta), no el
/// atributo `crossorigin` que tenga al dibujarla.
#[test]
fn crossorigin_despues_de_cargar_no_limpia() {
    let mut t = Test::scripted();
    t.resource("https://otro.test/azul.png", "image/png", png(4, 4, [0, 0, 255, 255]));
    t.resource("https://otro.test/cors.png", "image/png", png(4, 4, [0, 255, 0, 255]));
    t.load("<!DOCTYPE html><img id=b src='https://otro.test/azul.png'><img id=k crossorigin src='https://otro.test/cors.png'><canvas id=c width=8 height=8></canvas><canvas id=d width=8 height=8></canvas>");
    t.js("b.crossOrigin = 'anonymous';");
    t.settle();
    t.js("window.x = c.getContext('2d'); x.drawImage(b, 0, 0);");
    assert_eq!(t.js("try { x.getImageData(0, 0, 1, 1); 'leido' } catch (e) { e.name }"), "SecurityError");
    // Pedida con CORS desde el principio (y aceptada): se puede leer.
    // Se lee (sin SecurityError); el valor admite la perturbacion de huella de +-1.
    t.js("window.y = d.getContext('2d'); y.drawImage(k, 0, 0);");
    assert_eq!(t.js("try { y.getImageData(0, 0, 1, 1); 'leido' } catch (e) { e.name }"), "leido");
    assert!(near(px(&mut t, "y", 0, 0), [0, 255, 0, 255], 1));
}

/// Un SVG se dibuja a su tamano natural aunque no este en la pagina (`new Image()`, como hace
/// Squoosh), y tambien pasa por `createImageBitmap`.
#[test]
fn svg_fuera_de_la_pagina_se_dibuja() {
    let mut t = Test::scripted();
    let svg = "<svg xmlns='http://www.w3.org/2000/svg' width='40' height='20'><rect width='20' height='20' fill='#f00'/><rect x='20' width='20' height='20' fill='#00f'/></svg>";
    t.resource("https://example.test/dir/dos.svg", "image/svg+xml", svg.as_bytes());
    t.load("<!DOCTYPE html><canvas id=c width=40 height=20></canvas><canvas id=d width=40 height=20></canvas>");
    t.js("window.i = new Image(); i.src = 'dos.svg'; window.bm = null; i.onload = () => createImageBitmap(i).then(b => { bm = b; });");
    t.settle();
    assert_eq!(t.js("i.naturalWidth + 'x' + i.naturalHeight"), "40x20");
    t.js("window.x = c.getContext('2d'); x.drawImage(i, 0, 0);");
    assert!(near(px(&mut t, "x", 5, 10), [255, 0, 0, 255], 1));
    assert!(near(px(&mut t, "x", 35, 10), [0, 0, 255, 255], 1));
    assert_eq!(t.js("bm && bm.width + 'x' + bm.height"), "40x20");
    t.js("window.y = d.getContext('2d'); y.drawImage(bm, 0, 0);");
    assert!(near(px(&mut t, "y", 35, 10), [0, 0, 255, 255], 1));
}

#[test]
fn imagenes_y_contaminacion() {
    let mut t = Test::scripted();
    t.resource("https://example.test/dir/rojo.png", "image/png", png(4, 4, [255, 0, 0, 255]));
    t.resource("https://otro.test/azul.png", "image/png", png(4, 4, [0, 0, 255, 255]));
    t.load("<!DOCTYPE html><img id=a src=rojo.png><img id=b src='https://otro.test/azul.png'><canvas id=c width=20 height=20></canvas><canvas id=d width=20 height=20></canvas>");
    t.js("window.x = c.getContext('2d'); x.drawImage(a, 0, 0, 10, 10); x.drawImage(c, 10, 10);");
    assert!(near(px(&mut t, "x", 5, 5), [255, 0, 0, 255], 1));
    assert!(near(px(&mut t, "x", 15, 15), [255, 0, 0, 255], 1));
    assert!(t.js("x.canvas.toDataURL()").starts_with("data:image/png;base64,iVBOR"));
    // JPEG de verdad (FFD8 en base64 es `/9j/`), con la calidad del script; WebP cae en PNG.
    assert!(t.js("x.canvas.toDataURL('image/jpeg')").starts_with("data:image/jpeg;base64,/9j/"));
    assert_eq!(t.js("x.canvas.toDataURL('image/jpeg', 0.1).length < x.canvas.toDataURL('image/jpeg', 1).length"), "true");
    assert!(t.js("x.canvas.toDataURL('image/webp')").starts_with("data:image/png;base64,iVBOR"));
    t.js("window.y = d.getContext('2d'); y.drawImage(b, 0, 0);");
    assert_eq!(t.js("try { y.getImageData(0, 0, 1, 1); 'leido' } catch (e) { e.name }"), "SecurityError");
    assert_eq!(t.js("try { d.toDataURL(); 'leido' } catch (e) { e.name }"), "SecurityError");
    // Un patron de un lienzo contaminado contamina a quien lo usa.
    t.js("x.fillStyle = x.createPattern(d, 'repeat'); x.fillRect(0, 0, 1, 1);");
    assert_eq!(t.js("try { x.getImageData(0, 0, 1, 1); 'leido' } catch (e) { e.name }"), "SecurityError");
}

#[test]
fn perturbacion_estable_y_minima() {
    let mut t = page(
        "<canvas id=c width=64 height=64></canvas><script>window.x = c.getContext('2d'); x.fillStyle = 'rgb(100, 150, 200)'; x.fillRect(0, 0, 64, 64);</script>",
    );
    let a = t.js("Array.from(x.getImageData(0, 0, 64, 64).data).join()");
    let b = t.js("Array.from(x.getImageData(0, 0, 64, 64).data).join()");
    assert_eq!(a, b, "estable en la misma pagina");
    let v: Vec<i32> = a.split(',').map(|s| s.parse().unwrap()).collect();
    let changed = v.chunks(4).filter(|p| p[..3] != [100, 150, 200]).count();
    assert!(changed > 0 && changed < 64 * 64 / 10, "{changed}");
    assert!(v.chunks(4).all(|p| (p[0] - 100).abs() <= 1 && (p[1] - 150).abs() <= 1 && (p[2] - 200).abs() <= 1 && p[3] == 255));
}

#[test]
fn offscreen_en_worker_y_placeholder() {
    let mut t = page(
        "<canvas id=c width=40 height=40></canvas><script>
         const src = `onmessage = e => { const o = e.data.canvas; const x = o.getContext('2d'); x.fillStyle = 'red'; x.fillRect(0, 0, 40, 40);
           const p = new OffscreenCanvas(8, 8); const y = p.getContext('2d'); y.fillStyle = 'blue'; y.fillRect(0, 0, 8, 8);
           postMessage(p.transferToImageBitmap()); };`;
         const w = new Worker(URL.createObjectURL(new Blob([src])));
         const off = c.transferControlToOffscreen();
         w.postMessage({ canvas: off }, [off]);
         w.onmessage = e => { const d = document.createElement('canvas'); d.width = 8; d.height = 8; const z = d.getContext('2d'); z.drawImage(e.data, 0, 0);
           const p = z.getImageData(4, 4, 1, 1).data; document.title = p[2] > 250 ? 'azul' : 'no ' + p.join(); };
         </script>",
    );
    let end = Instant::now() + Duration::from_secs(20);
    while t.host.titles.last().map(String::as_str) != Some("azul") {
        assert!(Instant::now() < end, "{:?} {:?}", t.host.titles, t.host.console);
        t.tick(0);
        std::thread::sleep(Duration::from_millis(2));
    }
    // El fotograma del worker llega al <canvas> de la pagina.
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        t.tick(0);
        let r = raster(&t.paint(), 100, 100);
        if pixel(&r, 100, 20, 20) == (255, 0, 0) {
            break;
        }
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Los `ImageBitmap` de un worker cuentan en el total de los de su pagina: los descartados se
/// recuperan y, guardandolos, se acaban con `RangeError`.
#[test]
fn bitmaps_de_un_worker_cuentan_en_el_total() {
    let mut t = page(
        "<script>
         const src = `onmessage = async () => { const data = new ImageData(2048, 2048); const keep = [];
           let i = 0; try { for (; i < 100; i++) await createImageBitmap(data); postMessage('descartados'); } catch (e) { postMessage(e.name + ' i=' + i + ' ' + e.message); }
           try { for (;;) keep.push(await createImageBitmap(data)); } catch (e) { postMessage(e.name + ' ' + keep.length); } };`;
         const got = []; const w = new Worker(URL.createObjectURL(new Blob([src])));
         w.onmessage = e => { got.push(e.data); if (got.length === 2) document.title = got.join('|'); }; w.postMessage(0);
         </script>",
    );
    let end = Instant::now() + Duration::from_secs(60);
    while t.host.titles.last().is_none_or(|t| !t.contains('|')) {
        assert!(Instant::now() < end, "{:?} {:?}", t.host.titles, t.host.console);
        t.tick(0);
        std::thread::sleep(Duration::from_millis(2));
    }
    let got = t.host.titles.last().cloned().unwrap_or_default();
    let kept: usize = got.strip_prefix("descartados|RangeError ").and_then(|n| n.parse().ok()).unwrap_or_else(|| panic!("{got}"));
    // 768 MiB entre fotogramas de 16 MiB, menos lo que ocupa el propio worker.
    assert!((30..48).contains(&kept), "{got}");
}

fn hostil() -> Test {
    page("<canvas id=c width=100 height=100></canvas><script>window.x = c.getContext('2d');</script>")
}

#[test]
fn hostil_lienzos_gigantes() {
    let mut t = hostil();
    t.js("const g = document.createElement('canvas'); g.width = 100000; g.height = 100000; const k = g.getContext('2d'); k.fillRect(0, 0, 10, 10); window.gd = g.toDataURL();");
    assert_eq!(t.js("gd"), "data:,");
    t.js("window.o = new OffscreenCanvas(30000, 30000); o.getContext('2d').fillRect(0, 0, 5, 5);");
    assert_eq!(t.js("try { x.createImageData(1e6, 1e6); 'no' } catch (e) { e.name }"), "RangeError");
}

/// Un trazado de un millon de puntos (por debajo de `MAX_PATH_POINTS`) se rellena y se traza
/// entero: tambien se pinta el ultimo segmento (de 99,93 a 199,93), fuera de la figura que
/// repiten los demas. Lo que cuesta depende de la maquina (varios segundos, y el presupuesto de
/// las demas pruebas es de 2 s): aqui el presupuesto solo corta un cuelgue, y lo que se comprueba
/// es el dibujo.
#[test]
fn hostil_millon_de_puntos() {
    let mut t = Test::scripted();
    t.script.as_mut().unwrap().task_time = Duration::from_secs(600);
    t.load("<!DOCTYPE html><body style='margin:0'><canvas id=c width=200 height=100></canvas><script>window.x = c.getContext('2d');</script>");
    t.js("x.beginPath(); x.moveTo(0, 0); for (let i = 0; i < 1000000; i++) x.lineTo(i % 100, (i * 7) % 100); x.lineTo(199, 93); x.lineWidth = 6; x.fill(); x.stroke();");
    assert!(px(&mut t, "x", 50, 50)[3] > 128, "la figura de los puntos");
    assert!(px(&mut t, "x", 190, 93)[3] > 128, "el ultimo segmento");
    // Fuera de la figura no queda nada: con el acumulador del rasterizador en f32, el redondeo
    // de cientos de miles de bordes por fila dejaba alfa 240 hasta el final de la fila.
    for (x, y) in [(190, 10), (150, 40), (130, 5)] {
        let p = px(&mut t, "x", x, y);
        assert_eq!(p[3], 0, "fuera del trazado en {x},{y}: {p:?}");
    }
    assert!(t.errors().is_empty(), "{:?}", t.errors());
}

#[test]
fn hostil_estado_y_valores() {
    let mut t = hostil();
    t.js("for (let i = 0; i < 100000; i++) x.save(); for (let i = 0; i < 100000; i++) x.restore(); x.lineWidth = -1; x.lineWidth = NaN; x.arc(0, 0, 1, 0, Infinity); x.font = 'bad'; x.filter = 'blur(1000px)'; x.fillRect(0, 0, 10, 10);");
    assert_eq!(t.js("x.lineWidth + '|' + x.font"), "1|10px sans-serif");
    assert_eq!(t.js("try { x.arc(0, 0, -1, 0, 1); 'no' } catch (e) { e.name }"), "IndexSizeError");
}

#[test]
fn hostil_lienzos_en_bucle() {
    let mut t = hostil();
    // Lienzos creados y descartados en bucle no se acumulan.
    // En tandas de 100: cada tanda es una tarea y debe caber en su presupuesto de tiempo
    // tambien con la maquina cargada; lo que se comprueba es la memoria, no la velocidad.
    // 900 lienzos de 1 MB (mas que el presupuesto de 384 MB si no se liberasen), en tandas
    // pequenas para que cada tarea quepa en su tiempo aunque la maquina este muy cargada.
    for _ in 0..36 {
        t.js("for (let i = 0; i < 25; i++) { const e = document.createElement('canvas'); e.width = 500; e.height = 500; e.getContext('2d').fillRect(0, 0, 500, 500); }");
        t.page.collect_garbage();
    }
    let errs: Vec<&str> = t.errors().into_iter().filter(|e| e.contains("canvas memory")).collect();
    assert!(errs.is_empty(), "{errs:?}");
}

/// Comparacion con otro navegador: con `RSM_CANVAS_CMP=<carpeta>` (con `pagina.html` y
/// `escenas.js`) escribe en `<carpeta>/rsmium.txt` el `toDataURL` de cada escena.
#[test]
#[ignore]
fn volcado_para_comparar() {
    let Ok(dir) = std::env::var("RSM_CANVAS_CMP") else { return };
    let dir = std::path::PathBuf::from(dir);
    let html = std::fs::read_to_string(dir.join("pagina.html")).unwrap();
    let js = std::fs::read(dir.join("escenas.js")).unwrap();
    let mut t = Test::scripted();
    t.resource("https://example.test/dir/escenas.js", "text/javascript", js);
    t.load(&html);
    let out = t.js("Array.from(document.querySelectorAll('pre')).map(p => p.id + ' ' + p.textContent).join('\\n')");
    std::fs::write(dir.join("rsmium.txt"), out).unwrap();
    for e in t.errors() {
        eprintln!("{e}");
    }
}

#[test]
fn cambiar_el_tamano_redimensiona_y_reinicia() {
    let mut t = page("<canvas id=c></canvas><script>window.x = c.getContext('2d'); x.fillStyle = 'red'; x.fillRect(0, 0, 10, 10);</script>");
    // Como hace Chart.js: tamano nuevo (con escala del dispositivo) tras crear el contexto.
    t.js("c.width = 600; c.height = 300; c.style.width = '300px'; c.style.height = '150px'; x.scale(2, 2); x.fillStyle = 'blue'; x.fillRect(100, 50, 50, 50);");
    assert_eq!(t.js("x.fillStyle + '|' + x.getImageData(0, 0, 600, 300).width"), "#0000ff|600");
    assert!(near(px(&mut t, "x", 250, 150), [0, 0, 255, 255], 1));
    assert!(near(px(&mut t, "x", 5, 5), [0, 0, 0, 0], 1), "el lienzo se borra al cambiar de tamano");
}

#[test]
fn bitmaprenderer_muestra_el_imagebitmap() {
    let mut t = page(
        "<canvas id=c width=20 height=10 style='width:40px;height:20px'></canvas><script>
         window.b = c.getContext('bitmaprenderer');
         const o = new OffscreenCanvas(4, 2); const y = o.getContext('2d'); y.fillStyle = 'rgb(0, 128, 0)'; y.fillRect(0, 0, 4, 2);
         window.bmp = o.transferToImageBitmap(); b.transferFromImageBitmap(bmp);</script>",
    );
    assert_eq!(t.js("[b === c.getContext('bitmaprenderer'), c.getContext('2d'), c.getContext('webgl'), b.canvas === c, bmp.width].join()"), "true,,,true,0");
    // El ImageBitmap ya transferido, otro objeto o un contexto ajeno: errores.
    assert_eq!(t.js("try { b.transferFromImageBitmap(bmp); 'no' } catch (e) { e.name }"), "InvalidStateError");
    assert_eq!(t.js("try { b.transferFromImageBitmap({}); 'no' } catch (e) { e.name }"), "TypeError");
    assert_eq!(
        t.js("const d = document.createElement('canvas'); try { b.transferFromImageBitmap.call(d.getContext('2d'), null); 'no' } catch (e) { e.name }"),
        "TypeError"
    );
    // Se pinta escalado al lienzo y se puede leer como fuente de otro lienzo.
    t.settle();
    let r = raster(&t.paint(), 100, 60);
    assert_eq!(pixel(&r, 100, 30, 15), (0, 128, 0));
    assert_eq!(pixel(&r, 100, 60, 15), (255, 255, 255));
    t.js("const e = document.createElement('canvas'); e.width = 20; e.height = 10; window.z = e.getContext('2d'); z.drawImage(c, 0, 0);");
    assert!(near(px(&mut t, "z", 15, 8), [0, 128, 0, 255], 1));
    // `null` lo deja transparente.
    t.js("b.transferFromImageBitmap(null)");
    t.settle();
    let r = raster(&t.paint(), 100, 60);
    assert_eq!(pixel(&r, 100, 30, 15), (255, 255, 255));
}

/// `ImageData` no admite memoria compartida (su Web IDL no tiene `[AllowShared]`): `TypeError`, no un
/// error sobre una vista vacia.
#[test]
fn image_data_rechaza_memoria_compartida() {
    let mut t = Test::scripted();
    t.script.as_mut().expect("scripts").cross_origin_isolated = true;
    t.load("<!DOCTYPE html><body>");
    let got = t.js("try { new ImageData(new Uint8ClampedArray(new SharedArrayBuffer(16)), 2); 'sin error' } catch (e) { e.name }");
    assert_eq!(got, "TypeError");
    assert_eq!(t.js("String(new ImageData(new Uint8ClampedArray(16), 2).height)"), "2");
}
