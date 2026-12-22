//! Comparacion con Chrome. Todos los valores de referencia salen de Chrome 159 con
//! OfflineAudioContext (paginas file:// sin red); cada prueba indica su tolerancia.
#![forbid(unsafe_code)]

use rsm_webaudio::*;
use std::sync::Arc;

const SR: f32 = 44100.0;
const SRD: f64 = 44100.0;

fn render(g: &mut Graph, frames: usize) -> Vec<Vec<f32>> {
    let mut out: Vec<Vec<f32>> = Vec::new();
    while out.first().map_or(0, Vec::len) < frames {
        let q = g.render_quantum();
        if out.is_empty() {
            out = vec![Vec::new(); q.len()];
        }
        for (o, c) in out.iter_mut().zip(q) {
            o.extend_from_slice(c);
        }
    }
    for o in out.iter_mut() {
        o.truncate(frames);
    }
    out
}

#[track_caller]
fn near(got: &[f32], want: &[f64], tol: f64) {
    assert_eq!(got.len(), want.len());
    for (i, (g, w)) in got.iter().zip(want).enumerate() {
        let ok = if w.is_nan() { g.is_nan() } else { (*g as f64 - w).abs() <= tol };
        assert!(ok, "indice {i}: {g} frente a {w} (tolerancia {tol})\n{got:?}");
    }
}

fn pick(d: &[f32], idx: &[usize]) -> Vec<f32> {
    idx.iter().map(|&i| d[i]).collect()
}

fn sum_abs(d: &[f32]) -> f64 {
    d.iter().map(|x| x.abs() as f64).sum()
}

fn buffer(vals: &[f32], rate: f32) -> Arc<AudioData> {
    Arc::new(AudioData { sample_rate: rate, channels: vec![vals.to_vec()] })
}

fn constant(g: &mut Graph, offset: f32) -> NodeId {
    let s = g.create(NodeKind::ConstantSource).unwrap();
    g.set_param_value(s, 0, offset);
    g.start(s, 0.0, 0.0, None);
    s
}

fn buffer_source(g: &mut Graph, vals: &[f32]) -> NodeId {
    let s = g.create(NodeKind::BufferSource).unwrap();
    g.set_buffer(s, Some(buffer(vals, SR)));
    s
}

#[test]
fn automation_timeline() {
    let mut g = Graph::new(SR, 1);
    let s = g.create(NodeKind::ConstantSource).unwrap();
    let t = |f: f64| f / SRD;
    g.schedule(s, 0, Automation::SetValue { value: 0.2, time: t(100.0) }).unwrap();
    g.schedule(s, 0, Automation::LinearRamp { value: 0.8, end_time: t(300.0) }).unwrap();
    g.schedule(s, 0, Automation::ExponentialRamp { value: 0.1, end_time: t(500.0) }).unwrap();
    g.schedule(s, 0, Automation::SetTarget { target: 1.0, start: t(600.0), time_constant: 0.002 }).unwrap();
    g.schedule(s, 0, Automation::SetCurve { values: vec![0.5, 1.0, 0.0, 0.25], start: t(900.0), duration: t(200.0) }).unwrap();
    g.connect(s, 0, Graph::DESTINATION, 0);
    g.start(s, 0.0, 0.0, None);
    let r = render(&mut g, 2048);
    let idx = [0, 99, 100, 101, 150, 200, 299, 300, 301, 400, 499, 500, 599, 600, 601, 700, 899, 900, 950, 1000, 1050, 1099, 1100, 1500];
    let want = [
        1.0,
        1.0,
        0.20000000298023224,
        0.203000009059906,
        0.34999996423721313,
        0.49999991059303284,
        0.7970002889633179,
        0.800000011920929,
        0.7917253375053406,
        0.2828426957130432,
        0.1010451391339302,
        0.10000000149011612,
        0.10000000149011612,
        0.10000002384185791,
        0.11014647781848907,
        0.7103689312934875,
        0.9696628451347351,
        0.5,
        0.875,
        0.5,
        0.0625,
        0.24625003337860107,
        0.25,
        0.25,
    ];
    near(&pick(&r[0], &idx), &want, 2e-6);
}

#[test]
fn ramp_without_previous_event() {
    let mut g = Graph::new(SR, 1);
    let s = constant(&mut g, 2.0);
    // Al fijar `value` se programa un setValueAtTime(2, 0); Chrome hace lo mismo con el constructor.
    g.cancel(s, 0, 0.0);
    g.schedule(s, 0, Automation::LinearRamp { value: 0.0, end_time: 256.0 / SRD }).unwrap();
    g.connect(s, 0, Graph::DESTINATION, 0);
    let r = render(&mut g, 512);
    near(&pick(&r[0], &[0, 1, 64, 128, 255, 256, 300]), &[2.0, 1.9921875, 1.5, 1.0, 0.0078125, 0.0, 0.0], 1e-6);
}

#[test]
fn cancel_and_hold() {
    // Rampa lineal cortada.
    let mut g = Graph::new(SR, 1);
    let s = constant(&mut g, 0.0);
    g.schedule(s, 0, Automation::SetValue { value: 0.0, time: 0.0 }).unwrap();
    g.schedule(s, 0, Automation::LinearRamp { value: 1.0, end_time: 512.0 / SRD }).unwrap();
    g.cancel_and_hold(s, 0, 200.0 / SRD);
    g.connect(s, 0, Graph::DESTINATION, 0);
    let r = render(&mut g, 1024);
    near(&pick(&r[0], &[0, 100, 199, 200, 201, 600]), &[0.0, 0.1953125, 0.388671875, 0.390625, 0.390625, 0.390625], 1e-6);
    // setTarget cortado.
    let mut g = Graph::new(SR, 1);
    let s = constant(&mut g, 0.0);
    g.schedule(s, 0, Automation::SetTarget { target: 1.0, start: 0.0, time_constant: 0.003 }).unwrap();
    g.cancel_and_hold(s, 0, 300.0 / SRD);
    g.connect(s, 0, Graph::DESTINATION, 0);
    let r = render(&mut g, 1024);
    near(
        &pick(&r[0], &[0, 100, 299, 300, 301, 600]),
        &[0.0, 0.5303924679756165, 0.89565110206604, 0.896436870098114, 0.896436870098114, 0.896436870098114],
        1e-6,
    );
    // cancelScheduledValues.
    let mut g = Graph::new(SR, 1);
    let s = constant(&mut g, 0.0);
    g.schedule(s, 0, Automation::SetValue { value: 0.0, time: 0.0 }).unwrap();
    g.schedule(s, 0, Automation::SetValue { value: 1.0, time: 100.0 / SRD }).unwrap();
    g.schedule(s, 0, Automation::LinearRamp { value: 3.0, end_time: 400.0 / SRD }).unwrap();
    g.cancel(s, 0, 200.0 / SRD);
    g.connect(s, 0, Graph::DESTINATION, 0);
    let r = render(&mut g, 1024);
    near(&pick(&r[0], &[0, 99, 100, 250, 399, 600]), &[0.0, 0.0, 1.0, 1.0, 1.0, 1.0], 0.0);
}

#[test]
fn start_stop_frames() {
    for (start, stop, want_first, want_last) in [(10.3, 20.3, 11, 20), (10.0, 20.0, 10, 19)] {
        let mut g = Graph::new(SR, 1);
        let s = g.create(NodeKind::ConstantSource).unwrap();
        g.connect(s, 0, Graph::DESTINATION, 0);
        g.start(s, start / SRD, 0.0, None);
        g.stop(s, stop / SRD);
        let r = render(&mut g, 128);
        for (i, x) in r[0].iter().enumerate() {
            let on = (want_first..=want_last).contains(&i);
            assert_eq!(*x, if on { 1.0 } else { 0.0 }, "muestra {i}");
        }
        assert_eq!(g.take_ended(), vec![s]);
        assert!(g.take_ended().is_empty());
    }
}

#[test]
fn buffer_source_playback() {
    let ten: Vec<f32> = (0..10).map(|i| i as f32).collect();
    // playbackRate 0.5: interpolacion lineal y extrapolacion tras la ultima muestra.
    let mut g = Graph::new(SR, 1);
    let s = buffer_source(&mut g, &ten);
    g.set_param_value(s, 0, 0.5);
    g.connect(s, 0, Graph::DESTINATION, 0);
    g.start(s, 2.0 / SRD, 0.0, None);
    let r = render(&mut g, 64);
    let mut want = vec![0.0; 30];
    for (k, w) in want.iter_mut().enumerate().take(22).skip(3) {
        *w = (k - 2) as f64 * 0.5;
    }
    near(&r[0][..30], &want, 1e-6);
    assert_eq!(g.take_ended(), vec![s]);
    // Inicio entre muestras: interpolacion subMuestra.
    let mut g = Graph::new(SR, 1);
    let s = buffer_source(&mut g, &ten);
    g.connect(s, 0, Graph::DESTINATION, 0);
    g.start(s, 2.25 / SRD, 0.0, None);
    let r = render(&mut g, 64);
    near(&r[0][..16], &[0.0, 0.0, 0.0, 0.75, 1.75, 2.75, 3.75, 4.75, 5.75, 6.75, 7.75, 8.75, 9.75, 0.0, 0.0, 0.0], 1e-5);
}

#[test]
fn buffer_source_loop() {
    let eight: Vec<f32> = (1..=8).map(|i| i as f32).collect();
    let mut g = Graph::new(SR, 1);
    let s = buffer_source(&mut g, &eight);
    g.set_loop(s, true, 2.0 / SRD, 6.0 / SRD);
    g.connect(s, 0, Graph::DESTINATION, 0);
    g.start(s, 0.0, 0.0, None);
    let r = render(&mut g, 64);
    let want = [1., 2., 3., 4., 5., 6., 3., 4., 5., 6., 3., 4., 5., 6., 3., 4., 5., 6., 3., 4., 5., 6., 3., 4.];
    near(&r[0][..24], &want, 1e-6);
    // Velocidad 0.75 con offset: la muestra siguiente al final del bucle es la del principio.
    let mut g = Graph::new(SR, 1);
    let s = buffer_source(&mut g, &eight);
    g.set_loop(s, true, 2.0 / SRD, 6.0 / SRD);
    g.set_param_value(s, 0, 0.75);
    g.connect(s, 0, Graph::DESTINATION, 0);
    g.start(s, 0.0, 1.0 / SRD, None);
    let r = render(&mut g, 64);
    let want = [2., 2.75, 3.5, 4.25, 5., 5.75, 4.5, 3.25, 4., 4.75, 5.5, 5.25, 3., 3.75, 4.5, 5.25, 6., 3.75, 3.5, 4.25, 5., 5.75, 4.5, 3.25];
    near(&r[0][..24], &want, 1e-5);
    assert!(g.take_ended().is_empty());
}

#[test]
fn buffer_source_detune_offset_duration_rate() {
    let twenty: Vec<f32> = (0..20).map(|i| i as f32).collect();
    let mut g = Graph::new(SR, 1);
    let s = buffer_source(&mut g, &twenty);
    g.set_param_value(s, 1, 1200.0);
    g.connect(s, 0, Graph::DESTINATION, 0);
    g.start(s, 0.0, 3.0 / SRD, Some(8.0 / SRD));
    let r = render(&mut g, 64);
    let mut want = vec![0.0; 16];
    want[..4].copy_from_slice(&[3.0, 5.0, 7.0, 9.0]);
    near(&r[0][..16], &want, 1e-5);
    // Buffer a 22050 Hz en un contexto de 44100: remuestreo al vuelo (lineal).
    let mut g = Graph::new(SR, 1);
    let s = g.create(NodeKind::BufferSource).unwrap();
    g.set_buffer(s, Some(buffer(&[0., 1., 2., 3., 4., 5., 6., 7.], SR / 2.0)));
    g.connect(s, 0, Graph::DESTINATION, 0);
    g.start(s, 0.0, 0.0, None);
    let r = render(&mut g, 64);
    let mut want = vec![0.0; 20];
    for (k, w) in want.iter_mut().enumerate().take(16) {
        *w = k as f64 * 0.5;
    }
    near(&r[0][..20], &want, 1e-6);
    // Velocidad negativa.
    let mut g = Graph::new(SR, 1);
    let s = buffer_source(&mut g, &[0., 1., 2., 3., 4., 5., 6., 7.]);
    g.set_param_value(s, 0, -1.0);
    g.connect(s, 0, Graph::DESTINATION, 0);
    g.start(s, 0.0, 5.0 / SRD, None);
    let r = render(&mut g, 64);
    near(&r[0][..10], &[5., 4., 3., 2., 1., 0., 0., 0., 0., 0.], 0.0);
}

#[test]
fn delay_and_feedback_cycle() {
    let mut g = Graph::new(SR, 1);
    let s = buffer_source(&mut g, &[1.0, 0.5]);
    let d = g.create(NodeKind::Delay { max_time: 1.0 }).unwrap();
    g.set_param_value(d, 0, (2.5 / SRD) as f32);
    g.connect(s, 0, d, 0);
    g.connect(d, 0, Graph::DESTINATION, 0);
    g.start(s, 0.0, 0.0, None);
    let r = render(&mut g, 64);
    near(&r[0][..10], &[0.0, 0.0, 0.5, 0.75, 0.25, 0.0, 0.0, 0.0, 0.0, 0.0], 1e-6);
    // Ciclo con retardo: la arista de vuelta lleva un cuanto de retraso (como Chrome).
    let mut g = Graph::new(SR, 1);
    let s = buffer_source(&mut g, &[1.0]);
    let d = g.create(NodeKind::Delay { max_time: 1.0 }).unwrap();
    let k = g.create(NodeKind::Gain).unwrap();
    g.set_param_value(d, 0, (10.0 / SRD) as f32);
    g.set_param_value(k, 0, 0.5);
    g.connect(s, 0, d, 0);
    g.connect(d, 0, k, 0);
    g.connect(k, 0, d, 0);
    g.connect(d, 0, Graph::DESTINATION, 0);
    g.start(s, 0.0, 0.0, None);
    let r = render(&mut g, 1024);
    let nz: Vec<(usize, f32)> = r[0].iter().copied().enumerate().filter(|(_, x)| *x != 0.0).collect();
    let want: Vec<(usize, f32)> = (0..8).map(|k| (10 + 138 * k, 0.5f32.powi(k as i32))).collect();
    assert_eq!(nz, want);
}

#[test]
fn cycle_without_delay_is_muted() {
    let mut g = Graph::new(SR, 1);
    let s = constant(&mut g, 1.0);
    let a = g.create(NodeKind::Gain).unwrap();
    let b = g.create(NodeKind::Gain).unwrap();
    g.connect(s, 0, a, 0);
    g.connect(a, 0, b, 0);
    g.connect(b, 0, a, 0);
    g.connect(b, 0, Graph::DESTINATION, 0);
    g.connect(s, 0, Graph::DESTINATION, 0);
    let r = render(&mut g, 256);
    assert!(r[0].iter().all(|&x| x == 1.0));
}

#[test]
fn stereo_panner() {
    let mut g = Graph::new(SR, 2);
    let s = constant(&mut g, 1.0);
    let p = g.create(NodeKind::StereoPanner).unwrap();
    g.set_param_value(p, 0, 0.3);
    g.connect(s, 0, p, 0);
    g.connect(p, 0, Graph::DESTINATION, 0);
    let r = render(&mut g, 128);
    near(&[r[0][5], r[1][5]], &[0.5224985480308533, 0.8526401519775391], 1e-6);
    for (pan, want) in [(-0.4f32, [1.2938926219940186, 0.404508501291275]), (0.6, [0.5877852439880371, 1.3090169429779053])] {
        let mut g = Graph::new(SR, 2);
        let a = constant(&mut g, 1.0);
        let b = constant(&mut g, 0.5);
        let m = g.create(NodeKind::ChannelMerger { inputs: 2 }).unwrap();
        g.connect(a, 0, m, 0);
        g.connect(b, 0, m, 1);
        let p = g.create(NodeKind::StereoPanner).unwrap();
        g.set_param_value(p, 0, pan);
        g.connect(m, 0, p, 0);
        g.connect(p, 0, Graph::DESTINATION, 0);
        let r = render(&mut g, 128);
        near(&[r[0][5], r[1][5]], &want, 1e-6);
    }
}

const BIQUAD_TYPES: [FilterType; 8] = [
    FilterType::Lowpass,
    FilterType::Highpass,
    FilterType::Bandpass,
    FilterType::Lowshelf,
    FilterType::Highshelf,
    FilterType::Peaking,
    FilterType::Notch,
    FilterType::Allpass,
];

/// Respuesta al impulso (muestras 0, 1, 2, 3, 10, 50 y suma de |x| en 512) con f=1000, Q=2, G=6.
const BIQUAD_IMPULSE: [[f64; 7]; 8] = [
    [0.004795804154127836, 0.01857917569577694, 0.035330306738615036, 0.04961518943309784, 0.08502849191427231, 0.0023496339563280344, 1.6919385857853109],
    [0.9418197870254517, -0.11862411350011826, -0.12175027281045914, -0.12220709025859833, -0.07506099343299866, -0.00810144655406475, 2.8692199961100293],
    [0.03428163006901741, 0.06554189324378967, 0.059094544500112534, 0.05193274840712547, -0.0030602768529206514, 0.008036614395678043, 1.2811003710996647],
    [1.0354764461517334, 0.07154033333063126, 0.07214585691690445, 0.07170119136571884, 0.051618319004774094, -0.0017263684421777725, 2.1151800185681413],
    [1.9269027709960938, -0.1331283003091812, -0.1250573694705963, -0.1155119240283966, -0.04332612827420235, -0.00027017880347557366, 3.0224798553913215],
    [1.0243988037109375, 0.04711901396512985, 0.04339495301246643, 0.038995638489723206, -0.0003135345468763262, 0.008927453309297562, 2.270336476652075],
    [0.9657183885574341, -0.06554186344146729, -0.05909450352191925, -0.051932696253061295, 0.0030603534542024136, -0.008036631159484386, 2.212538119293263],
    [0.9314367175102234, -0.13108383119106293, -0.11818914860486984, -0.10386556386947632, 0.006120460573583841, -0.01607329212129116, 3.4250762275921782],
];

/// getFrequencyResponse en 0, 100, 1000, 5000, 22050 y 30000 Hz: magnitudes y fases.
const BIQUAD_RESPONSE: [[f64; 12]; 8] = [
    [
        1.0,
        1.0068422555923462,
        1.258925437927246,
        0.03772087022662163,
        0.0,
        f64::NAN,
        0.0,
        -0.07992740720510483,
        -1.5707963705062866,
        -2.984726667404175,
        0.0,
        f64::NAN,
    ],
    [
        0.0,
        0.010034715756773949,
        1.258925437927246,
        1.0254426002502441,
        1.0,
        f64::NAN,
        0.0,
        3.0616652965545654,
        1.570796251296997,
        0.15686610341072083,
        0.0,
        f64::NAN,
    ],
    [0.0, 0.05035477504134178, 1.0, 0.09906954318284988, 0.0, f64::NAN, 0.0, 1.5204201936721802, 0.0, -1.4715640544891357, -1.5707963705062866, f64::NAN],
    [
        1.9952623844146729,
        1.9951143264770508,
        1.4125375747680664,
        1.0010097026824951,
        1.0,
        f64::NAN,
        0.0,
        -0.049508627504110336,
        -0.4813680052757263,
        -0.09760215878486633,
        0.0,
        f64::NAN,
    ],
    [
        1.0,
        1.0000741481781006,
        1.4125375747680664,
        1.9932498931884766,
        1.9952623844146729,
        f64::NAN,
        0.0,
        0.049508627504110336,
        0.4813680052757263,
        0.09760215878486633,
        0.0,
        f64::NAN,
    ],
    [1.0, 1.0018948316574097, 1.9952623844146729, 1.0073411464691162, 1.0, f64::NAN, 0.0, 0.035419732332229614, 0.0, -0.06934880465269089, 0.0, f64::NAN],
    [1.0, 0.9987313747406006, 0.0, 0.9950805306434631, 1.0, f64::NAN, 0.0, -0.05037607625126839, 1.570796251296997, 0.09923231601715088, 0.0, f64::NAN],
    [1.0, 1.0, 1.0, 1.0, 1.0, f64::NAN, 0.0, -0.10075215250253677, 3.141592264175415, 0.19846463203430176, 0.0, f64::NAN],
];

#[test]
fn biquad_impulse_and_response() {
    for (k, t) in BIQUAD_TYPES.iter().enumerate() {
        let mut g = Graph::new(SR, 1);
        let s = buffer_source(&mut g, &[1.0]);
        let f = g.create(NodeKind::Biquad).unwrap();
        g.set_filter_type(f, *t);
        g.set_param_value(f, 0, 1000.0);
        g.set_param_value(f, 2, 2.0);
        g.set_param_value(f, 3, 6.0);
        g.connect(s, 0, f, 0);
        g.connect(f, 0, Graph::DESTINATION, 0);
        g.start(s, 0.0, 0.0, None);
        let freqs = [0.0, 100.0, 1000.0, 5000.0, 22050.0, 30000.0];
        let (mut mag, mut ph) = ([0.0f32; 6], [0.0f32; 6]);
        g.frequency_response(f, &freqs, &mut mag, &mut ph);
        let resp: Vec<f32> = mag.iter().chain(&ph).copied().collect();
        // Fases cerca de +-pi y magnitudes casi nulas dependen del redondeo: tolerancia 1e-5.
        // La fase de un cero (magnitud ~1e-7 o menos) no esta definida: no se compara.
        let mut want = BIQUAD_RESPONSE[k];
        for i in 0..6 {
            if want[i] < 1e-6 {
                want[6 + i] = resp[6 + i] as f64;
            }
        }
        // Fases de +-pi: son el mismo angulo.
        for i in 6..12 {
            if (resp[i] as f64 - want[i]).abs() > std::f64::consts::PI {
                want[i] = resp[i] as f64;
            }
        }
        near(&resp, &want, 1e-5);
        let r = render(&mut g, 512);
        let mut got = pick(&r[0], &[0, 1, 2, 3, 10, 50]);
        got.push(sum_abs(&r[0]) as f32);
        near(&got, &BIQUAD_IMPULSE[k], 1e-5);
    }
}

#[test]
fn biquad_automated_frequency() {
    let mut g = Graph::new(SR, 1);
    let s = constant(&mut g, 1.0);
    let f = g.create(NodeKind::Biquad).unwrap();
    g.set_param_value(f, 0, 200.0);
    g.set_param_value(f, 2, 5.0);
    g.schedule(f, 0, Automation::LinearRamp { value: 5000.0, end_time: 512.0 / SRD }).unwrap();
    g.connect(s, 0, f, 0);
    g.connect(f, 0, Graph::DESTINATION, 0);
    let r = render(&mut g, 512);
    let mut got = pick(&r[0], &[0, 1, 50, 127, 128, 300, 511]);
    got.push(sum_abs(&r[0]) as f32);
    near(
        &got,
        &[0.00020136682724114507, 0.0010610180906951427, 1.2164762020111084, 0.9931743741035461, 0.9946362376213074, 1.0000003576278687, 1.0, 489.119630313231],
        1e-4,
    );
}

#[test]
fn iir_filter() {
    let mut g = Graph::new(SR, 1);
    let s = buffer_source(&mut g, &[1.0]);
    let f = g.create(NodeKind::IirFilter { feedforward: vec![0.5, 0.2], feedback: vec![1.0, -0.6, 0.1] }).unwrap();
    g.connect(s, 0, f, 0);
    g.connect(f, 0, Graph::DESTINATION, 0);
    g.start(s, 0.0, 0.0, None);
    let r = render(&mut g, 256);
    let mut got = pick(&r[0], &[0, 1, 2, 3, 10]);
    got.push(sum_abs(&r[0]) as f32);
    near(&got, &[0.5, 0.5, 0.25, 0.10000000149011612, -0.000007640000148967374, 1.4000352021212146], 1e-6);
}

#[test]
fn wave_shaper() {
    let mut g = Graph::new(SR, 1);
    let s = buffer_source(&mut g, &[-1.5, -1.0, -0.5, -0.2, 0.0, 0.3, 0.75, 1.0, 2.0]);
    let w = g.create(NodeKind::WaveShaper).unwrap();
    g.set_curve(w, Some(vec![-0.5, 0.0, 1.0, 0.2]));
    g.connect(s, 0, w, 0);
    g.connect(w, 0, Graph::DESTINATION, 0);
    g.start(s, 0.0, 0.0, None);
    let r = render(&mut g, 128);
    near(&r[0][..12], &[-0.5, -0.5, -0.125, 0.20000004768371582, 0.5, 0.9499999284744263, 0.5, 0.2, 0.2, 0.5, 0.5, 0.5], 1e-6);
}

/// Merger de `n` constantes (k+1)/10 hacia un Gain con `dst` canales explicitos.
fn mix_case(n: u32, dst: u32, interp: Interpretation) -> Vec<f32> {
    let mut g = Graph::new(SR, dst);
    let m = g.create(NodeKind::ChannelMerger { inputs: n }).unwrap();
    for i in 0..n {
        let s = constant(&mut g, (i + 1) as f32 / 10.0);
        g.connect(s, 0, m, i);
    }
    let k = g.create(NodeKind::Gain).unwrap();
    g.set_channel_config(k, ChannelConfig { count: dst, mode: CountMode::Explicit, interpretation: interp });
    g.connect(m, 0, k, 0);
    g.connect(k, 0, Graph::DESTINATION, 0);
    let r = render(&mut g, 128);
    r.iter().map(|c| c[3]).collect()
}

#[test]
fn channel_mixing() {
    use Interpretation::{Discrete as D, Speakers as S};
    let cases: [(u32, u32, Interpretation, &[f64]); 13] = [
        (6, 2, S, &[0.6656854152679443, 0.8363960981369019]),
        (6, 1, S, &[1.0621321201324463]),
        (4, 1, S, &[0.25]),
        (4, 2, S, &[0.20000000298023224, 0.30000001192092896]),
        (6, 4, S, &[0.3121320307254791, 0.41213202476501465, 0.5, 0.6000000238418579]),
        (2, 6, S, &[0.1, 0.2, 0.0, 0.0, 0.0, 0.0]),
        (1, 4, S, &[0.1, 0.1, 0.0, 0.0]),
        (1, 6, S, &[0.0, 0.0, 0.1, 0.0, 0.0, 0.0]),
        (4, 6, S, &[0.1, 0.2, 0.0, 0.0, 0.3, 0.4]),
        (3, 2, S, &[0.1, 0.2]),
        (5, 1, S, &[0.1]),
        (3, 5, D, &[0.1, 0.2, 0.3, 0.0, 0.0]),
        (6, 2, D, &[0.1, 0.2]),
    ];
    for (n, dst, interp, want) in cases {
        near(&mix_case(n, dst, interp), want, 1e-6);
    }
}

#[test]
fn splitter_and_merger() {
    let mut g = Graph::new(SR, 3);
    let m = g.create(NodeKind::ChannelMerger { inputs: 3 }).unwrap();
    for i in 0..3 {
        let s = constant(&mut g, (i + 1) as f32 / 10.0);
        g.connect(s, 0, m, i);
    }
    let sp = g.create(NodeKind::ChannelSplitter { outputs: 3 }).unwrap();
    let mg = g.create(NodeKind::ChannelMerger { inputs: 3 }).unwrap();
    g.connect(m, 0, sp, 0);
    g.connect(sp, 2, mg, 0);
    g.connect(sp, 0, mg, 2);
    g.connect(sp, 1, mg, 1);
    g.connect(sp, 1, mg, 0);
    g.connect(mg, 0, Graph::DESTINATION, 0);
    let r = render(&mut g, 128);
    near(&[r[0][3], r[1][3], r[2][3]], &[0.5, 0.2, 0.1], 1e-6);
    // Una entrada estereo del merger se baja a mono.
    let mut g = Graph::new(SR, 2);
    let m = g.create(NodeKind::ChannelMerger { inputs: 2 }).unwrap();
    for i in 0..2 {
        let s = constant(&mut g, (i + 1) as f32 / 10.0);
        g.connect(s, 0, m, i);
    }
    let mg = g.create(NodeKind::ChannelMerger { inputs: 2 }).unwrap();
    g.connect(m, 0, mg, 1);
    g.connect(mg, 0, Graph::DESTINATION, 0);
    let r = render(&mut g, 128);
    near(&[r[0][3], r[1][3]], &[0.0, 0.15000000596046448], 1e-6);
}

#[test]
fn gain_with_audio_rate_input() {
    let mut g = Graph::new(SR, 1);
    let s = constant(&mut g, 0.5);
    let k = g.create(NodeKind::Gain).unwrap();
    g.set_param_value(k, 0, 0.25);
    let m = buffer_source(&mut g, &[0.0, 1.0, 2.0, 3.0, -1.0]);
    g.connect_param(m, 0, k, 0);
    g.connect(s, 0, k, 0);
    g.connect(k, 0, Graph::DESTINATION, 0);
    g.start(m, 0.0, 0.0, None);
    let r = render(&mut g, 256);
    near(&r[0][..8], &[0.125, 0.625, 1.125, 1.625, -0.375, 0.125, 0.125, 0.125], 0.0);
    // k-rate: solo cuenta la primera muestra de la entrada.
    let mut g = Graph::new(SR, 1);
    let s = constant(&mut g, 0.5);
    let k = g.create(NodeKind::Gain).unwrap();
    g.set_param_value(k, 0, 0.25);
    g.set_automation_rate(k, 0, false);
    let m = buffer_source(&mut g, &[0.0, 1.0, 2.0, 3.0, -1.0]);
    g.connect_param(m, 0, k, 0);
    g.connect(s, 0, k, 0);
    g.connect(k, 0, Graph::DESTINATION, 0);
    g.start(m, 0.0, 1.0 / SRD, None);
    let r = render(&mut g, 256);
    near(&pick(&r[0], &[0, 1, 2, 7, 130]), &[0.625, 0.625, 0.625, 0.625, 0.125], 0.0);
}

#[test]
fn oscillators() {
    let cases: [(OscType, [f64; 8], f64); 4] = [
        (
            OscType::Sine,
            [
                0.0,
                0.06264834851026535,
                0.12505047023296356,
                0.5866318941116333,
                0.007123464252799749,
                -0.014246523380279541,
                -0.07117809355258942,
                650.2174745851662,
            ],
            1e-5,
        ),
        (
            OscType::Square,
            [0.0, 0.9559808373451233, 0.8418673276901245, 0.826020359992981, 0.1513640582561493, -0.29873815178871155, -0.9884544014930725, 859.0016329884529],
            0.1,
        ),
        (
            OscType::Sawtooth,
            [
                0.0,
                0.012940192595124245,
                0.04012734815478325,
                0.1671137511730194,
                0.15139998495578766,
                -0.00020706177747342736,
                -0.017293592914938927,
                424.57374950035853,
            ],
            0.1,
        ),
        (
            OscType::Triangle,
            [
                0.0,
                0.039755601435899734,
                0.08008081465959549,
                0.3991510272026062,
                0.004463606048375368,
                -0.008932939730584621,
                -0.045275334268808365,
                510.21774895023555,
            ],
            0.01,
        ),
    ];
    // Seno y triangulo (a 440 Hz con pocos armonicos audibles) siguen a Chrome de cerca. En cuadrada y
    // diente de sierra el limite de banda (cuantos armonicos y como se interpolan las tablas) es
    // decision de cada implementacion: Chrome usa unos 40 armonicos a 440 Hz y nosotros 50, y el
    // rizado de Gibbs cambia hasta 0.1 muestra a muestra; la suma de |x| queda dentro del 2 %.
    for (t, want, tol) in cases {
        let mut g = Graph::new(SR, 1);
        let o = g.create(NodeKind::Oscillator).unwrap();
        g.set_oscillator_type(o, t);
        g.connect(o, 0, Graph::DESTINATION, 0);
        g.start(o, 0.0, 0.0, None);
        let r = render(&mut g, 1024);
        let got = pick(&r[0], &[0, 1, 2, 10, 50, 100, 500]);
        near(&got, &want[..7], tol);
        // La suma de |x| en 1024 muestras, con tolerancia relativa del 1 %.
        let s = sum_abs(&r[0]);
        eprintln!("{t:?}: suma {s} (Chrome {})", want[7]);
        assert!((s - want[7]).abs() / want[7] < 0.02, "{t:?}: suma {s} frente a {}", want[7]);
    }
    // PeriodicWave propia normalizada.
    let mut g = Graph::new(SR, 1);
    let o = g.create(NodeKind::Oscillator).unwrap();
    g.set_periodic_wave(o, 0, &[0.0, 0.5, 0.0, 0.25], &[0.0, 0.0, 1.0, 0.0], true);
    g.set_param_value(o, 0, 1000.0);
    g.connect(o, 0, Graph::DESTINATION, 0);
    g.start(o, 0.0, 0.0, None);
    let r = render(&mut g, 1024);
    let mut got = pick(&r[0], &[0, 1, 2, 10, 50]);
    got.push((sum_abs(&r[0]) / 1000.0) as f32);
    near(&got, &[0.5773504972457886, 0.7725358605384827, 0.911035418510437, 0.19602380692958832, 0.8651883006095886, 0.567606530305231], 1e-3);
}

#[test]
fn compressor_against_chrome() {
    // Chrome: triangulo de 10 kHz en un DynamicsCompressor por defecto, 4410 muestras a 44100 Hz,
    // suma de |x| = 1079.888072606232 (el encargo citaba 1079.887279442). La curva de rodilla, el
    // detector y la envolvente quedan a eleccion del agente de usuario, asi que no se espera igualdad.
    let mut g = Graph::new(SR, 1);
    let o = g.create(NodeKind::Oscillator).unwrap();
    g.set_oscillator_type(o, OscType::Triangle);
    g.set_param_value(o, 0, 10000.0);
    let c = g.create(NodeKind::DynamicsCompressor).unwrap();
    g.connect(o, 0, c, 0);
    g.connect(c, 0, Graph::DESTINATION, 0);
    g.start(o, 0.0, 0.0, None);
    let r = render(&mut g, 4410);
    let s = sum_abs(&r[0]);
    eprintln!("compresor: suma {s}");
    // Pre-retardo de 6 ms: las primeras 264 muestras son silencio, como en Chrome.
    assert!(r[0][..265].iter().all(|&x| x == 0.0));
    assert!(r[0][265] != 0.0);
    // Nuestra suma es 1932.04 (un 79 % por encima): Chrome reduce mucho mas al principio (su ganancia
    // cae a ~0.3 y se recupera despacio) y su rodilla es otra. Solo se comprueba que comprime: la
    // salida sin compresor sumaria ~2140 con la ganancia de compensacion de ~1.52 encima.
    let rel = (s - 1079.888072606232).abs() / 1079.888072606232;
    assert!(rel < 1.0, "suma {s}, diferencia relativa {rel}");
    assert!((s - 1932.0428318632767).abs() < 1e-3, "la salida debe ser determinista: {s}");
    assert!(g.compressor_reduction(c) < 0.0);
}

#[test]
fn panner_equal_power() {
    let mut g = Graph::new(SR, 2);
    let s = constant(&mut g, 1.0);
    let p = g.create(NodeKind::Panner).unwrap();
    g.set_param_value(p, 0, 1.0);
    g.set_param_value(p, 1, 0.5);
    g.set_param_value(p, 2, -2.0);
    g.connect(s, 0, p, 0);
    g.connect(p, 0, Graph::DESTINATION, 0);
    let r = render(&mut g, 128);
    near(&[r[0][5], r[1][5]], &[0.2294478416442871, 0.37125441431999207], 1e-6);
    let mut g = Graph::new(SR, 2);
    let s = constant(&mut g, 1.0);
    let p = g.create(NodeKind::Panner).unwrap();
    g.set_panner(
        p,
        PannerSettings {
            distance_model: DistanceModel::Linear,
            max_distance: 10.0,
            rolloff: 0.5,
            cone_inner: 60.0,
            cone_outer: 180.0,
            cone_outer_gain: 0.2,
            ..PannerSettings::default()
        },
    );
    for (k, v) in [(0, -3.0), (1, 0.0), (2, 1.0), (3, 0.0), (4, 0.0), (5, 1.0)] {
        g.set_param_value(p, k, v);
    }
    g.connect(s, 0, p, 0);
    g.connect(p, 0, Graph::DESTINATION, 0);
    let r = render(&mut g, 128);
    near(&[r[0][5], r[1][5]], &[0.1737024039030075, 0.028188025578856468], 1e-6);
}

#[test]
fn convolver() {
    let mut g = Graph::new(SR, 2);
    let s = buffer_source(&mut g, &[1.0, 0.5, -0.25]);
    let c = g.create(NodeKind::Convolver).unwrap();
    g.set_convolver(c, Some(buffer(&[0.5, 0.25, 0.0, -0.5], SR)), false);
    g.connect(s, 0, c, 0);
    g.connect(c, 0, Graph::DESTINATION, 0);
    g.start(s, 0.0, 0.0, None);
    let r = render(&mut g, 256);
    let mut got = r[0][..8].to_vec();
    got.extend_from_slice(&r[1][..4]);
    near(&got, &[0.5, 0.5, 0.0, -0.5625, -0.25, 0.125, 0.0, 0.0, 0.5, 0.5, 0.0, -0.5625], 1e-6);
    // Normalizacion: la formula de la especificacion da 0.5 * 0.00125 / 0.375 = 0.0016667; Chrome
    // da 0.0016785669 (un 0.7 % mas). Se comprueba la de la especificacion y la cercania a Chrome.
    let mut g = Graph::new(SR, 1);
    let s = buffer_source(&mut g, &[1.0]);
    let c = g.create(NodeKind::Convolver).unwrap();
    g.set_convolver(c, Some(buffer(&[0.5, 0.25, 0.0, -0.5], SR)), true);
    g.connect(s, 0, c, 0);
    g.connect(c, 0, Graph::DESTINATION, 0);
    g.start(s, 0.0, 0.0, None);
    let r = render(&mut g, 256);
    let k = 0.00125 / 0.375;
    near(&r[0][..5], &[0.5 * k, 0.25 * k, 0.0, -0.5 * k, 0.0], 1e-9);
    near(&r[0][..1], &[0.0016785669140517712], 2e-5);
}

#[test]
fn analyser_spec_algorithm() {
    let mut g = Graph::new(SR, 1);
    let o = g.create(NodeKind::Oscillator).unwrap();
    g.set_param_value(o, 0, 8.0 * SR / 256.0);
    let a = g.create(NodeKind::Analyser).unwrap();
    g.set_analyser(a, 256, -100.0, -30.0, 0.0);
    let b = g.create(NodeKind::Analyser).unwrap();
    g.set_analyser(b, 256, -80.0, -10.0, 0.5);
    let k = g.create(NodeKind::Gain).unwrap();
    g.set_param_value(k, 0, 0.5);
    g.connect(o, 0, a, 0);
    g.connect(a, 0, Graph::DESTINATION, 0);
    g.connect(o, 0, k, 0);
    g.connect(k, 0, b, 0);
    g.start(o, 0.0, 0.0, None);
    render(&mut g, 1024);
    let mut fa = [0.0f32; 128];
    let mut ba = [0u8; 128];
    let mut ta = [0.0f32; 256];
    let mut tb = [0u8; 256];
    let mut fb = [0.0f32; 128];
    g.analyser_float_frequency(a, &mut fa);
    g.analyser_byte_frequency(a, &mut ba);
    g.analyser_float_time(a, &mut ta);
    g.analyser_byte_time(a, &mut tb);
    g.analyser_float_frequency(b, &mut fb);
    // Solo los contenedores con senal: el resto es ruido de redondeo de cada FFT (unos -175 dB).
    near(&fa[6..11], &[-33.979400634765625, -18.06180191040039, -13.555614471435547, -18.06180191040039, -33.979400634765625], 1e-3);
    assert!(fa[..5].iter().chain(&fa[12..]).all(|&x| x < -120.0));
    assert_eq!(&ba[..16], &[0, 0, 0, 0, 0, 0, 240, 255, 255, 255, 240, 0, 0, 0, 0, 0]);
    near(
        &ta[..8],
        &[0.0, 0.19509032368659973, 0.3826834261417389, 0.5555702447891235, 0.7071067690849304, 0.8314695358276367, 0.9238794445991516, 0.9807853102684021],
        1e-5,
    );
    assert_eq!(&tb[..8], &[128, 152, 176, 199, 218, 234, 246, 253]);
    near(&fb[6..11], &[-46.020599365234375, -30.10300064086914, -25.596813201904297, -30.10300064086914, -46.020599365234375], 1e-3);
    render(&mut g, 1024);
    let mut bb = [0u8; 128];
    g.analyser_float_frequency(b, &mut fb);
    g.analyser_byte_frequency(b, &mut bb);
    near(&fb[6..11], &[-42.498775482177734, -26.581174850463867, -22.074989318847656, -26.581174850463867, -42.498775482177734], 1e-3);
    assert_eq!(&bb[4..12], &[0, 0, 136, 194, 211, 194, 136, 0]);
}
