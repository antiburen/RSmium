//! Mide el DynamicsCompressorNode con las mismas pruebas que se pasaron a Chrome 159 (curva estatica
//! con continua, escalones de ataque y liberacion, y la huella del triangulo de 10 kHz) y lo compara
//! con lo que dio Chrome. `cargo run --release -p rsm-webaudio --example medir_compresor`.
#![forbid(unsafe_code)]

use rsm_webaudio::{Automation, Graph, NodeKind, OscType};

const RATE: f32 = 44100.0;

/// Una continua de nivel `x` (con un cambio a `then` en `at` s) por un compresor con parametros
/// `(param, valor)`: las muestras de salida.
fn render(frames: usize, x: f32, then: Option<(f64, f32)>, params: &[(u32, f32)], osc: bool) -> Vec<f32> {
    let mut g = Graph::new(RATE, 1);
    let src = if osc {
        let o = g.create(NodeKind::Oscillator).unwrap();
        g.set_oscillator_type(o, OscType::Triangle);
        g.set_param_value(o, 0, 10000.0);
        o
    } else {
        let s = g.create(NodeKind::ConstantSource).unwrap();
        g.set_param_value(s, 0, x);
        if let Some((at, v)) = then {
            g.schedule(s, 0, Automation::SetValue { value: v, time: at }).unwrap();
        }
        s
    };
    let k = g.create(NodeKind::DynamicsCompressor).unwrap();
    for &(p, v) in params {
        g.set_param_value(k, p, v);
    }
    g.connect(src, 0, k, 0);
    g.connect(k, 0, Graph::DESTINATION, 0);
    g.start(src, 0.0, 0.0, None);
    let mut out = Vec::with_capacity(frames + 128);
    while out.len() < frames {
        out.extend_from_slice(&g.render_quantum()[0]);
    }
    out.truncate(frames);
    out
}

fn main() {
    let db = |d: f32| 10f32.powf(d / 20.0);
    let mut err = 0.0f64;
    println!("estatica (nivel dB: nuestra / Chrome)");
    let chrome_static = [
        (-60, 1.52412208),
        (-30, 1.52412194),
        (-24, 1.52412177),
        (-22, 1.51921721),
        (-20, 1.50449976),
        (-16, 1.44439346),
        (-12, 1.33940338),
        (-8, 1.18523191),
        (-4, 0.984525488),
        (0, 0.755064547),
        (4, 0.531287864),
        (8, 0.350916073),
        (12, 0.230074681),
    ];
    for (d, want) in chrome_static {
        let x = db(d as f32);
        let o = render(44100 * 3, x, None, &[], false);
        let have = f64::from(o[o.len() - 1] / x);
        err += ((have - want) / want).abs();
        println!("  {d:4}: {have:.6} / {want:.6}");
    }
    for (name, params, rows) in [
        ("knee 0", vec![(1, 0.0)], vec![(-60, 4.57081757), (-20, 2.99684227), (-12, 1.28825378), (0, 0.363079935), (6, 0.192753480)]),
        (
            "knee 40 thr -50 ratio 4",
            vec![(0, -50.0), (1, 40.0), (2, 4.0)],
            vec![(-60, 2.92813405), (-30, 2.66952704), (-12, 1.36226002), (0, 0.488581449), (6, 0.291031052)],
        ),
        ("ratio 1", vec![(2, 1.0)], vec![(-60, 1.02642120), (-12, 1.01923722), (0, 0.982743621), (6, 0.936285400)]),
    ] {
        println!("estatica {name}");
        for (d, want) in rows {
            let x = db(d as f32);
            let o = render(44100 * 3, x, None, &params, false);
            let have = f64::from(o[o.len() - 1] / x);
            err += ((have - want) / want).abs();
            println!("  {d:4}: {have:.6} / {want:.6}");
        }
    }
    let idx = [265usize, 280, 300, 400, 700, 1000, 2000, 3000, 5000, 10000];
    for (at, want) in [
        (0.003f32, [0.367746860, 0.368512601, 0.369596004, 0.375728726, 0.397297472, 0.419055969, 0.483926624, 0.539859593, 0.635614157, 0.755064547]),
        (0.03, [1.13254416, 1.11026132, 1.08248425, 0.971637726, 0.819628596, 0.775886118, 0.755670965, 0.755079210, 0.755067587, 0.755067587]),
        (0.0, [0.188113689, 0.189579353, 0.191590428, 0.202287570, 0.237557188, 0.273119271, 0.370628864, 0.444259733, 0.558863878, 0.755060613]),
    ] {
        let o = render(44100, 1.0, None, &[(3, at)], false);
        println!("ataque {at}");
        for (i, w) in idx.iter().zip(want) {
            err += ((f64::from(o[*i]) - w) / w).abs();
            println!("  {i:6}: {:.6} / {w:.6}", o[*i]);
        }
    }
    let idx = [44400usize, 44500, 45000, 46000, 48000, 52000, 60000, 70000];
    for (rel, want) in [
        (0.25f32, [0.771180959, 0.779955788, 0.843080413, 1.00824833, 1.27452500, 1.50259985, 1.52412197, 1.52412197]),
        (0.05, [0.832165033, 0.870752987, 1.09645817, 1.44159812, 1.52407819, 1.52412197, 1.52412197, 1.52412197]),
        (1.0, [0.759131042, 0.761379534, 0.778499804, 0.831287261, 0.948536117, 1.13140699, 1.35086710, 1.48460995]),
    ] {
        let o = render(44100 * 2, 1.0, Some((1.0, 0.01)), &[(4, rel)], false);
        println!("liberacion {rel}");
        for (i, w) in idx.iter().zip(want) {
            let have = f64::from(o[*i] / 0.01);
            err += ((have - w) / w).abs();
            println!("  {i:6}: {have:.6} / {w:.6}");
        }
    }
    let o = render(4410, 0.0, None, &[], true);
    let s: f64 = o.iter().map(|x| f64::from(x.abs())).sum();
    println!("huella {s:.6} / 1079.888073 ({:+.2} %)", (s / 1079.888072606232 - 1.0) * 100.0);
    println!("error relativo medio de las pruebas: {:.4}", err / 62.0);
}
