//! Comportamiento del grafo, API y entradas hostiles (sin referencias externas).
#![forbid(unsafe_code)]

use rsm_webaudio::*;
use std::sync::Arc;

const SR: f32 = 44100.0;

fn render(g: &mut Graph, quanta: usize) -> Vec<Vec<f32>> {
    let mut out: Vec<Vec<f32>> = Vec::new();
    for _ in 0..quanta {
        let q = g.render_quantum();
        if out.len() < q.len() {
            out.resize(q.len(), Vec::new());
        }
        for (o, c) in out.iter_mut().zip(q) {
            o.extend_from_slice(c);
        }
    }
    out
}

fn all_finite(r: &[Vec<f32>]) -> bool {
    r.iter().flatten().all(|x| x.is_finite())
}

/// Un grafo con casi todos los tipos de nodo.
fn busy_graph() -> Graph {
    let mut g = Graph::new(48000.0, 2);
    let o = g.create(NodeKind::Oscillator).unwrap();
    g.set_oscillator_type(o, OscType::Sawtooth);
    g.schedule(o, 0, Automation::ExponentialRamp { value: 2000.0, end_time: 0.05 }).unwrap();
    let lfo = g.create(NodeKind::Oscillator).unwrap();
    g.set_param_value(lfo, 0, 5.0);
    let depth = g.create(NodeKind::Gain).unwrap();
    g.set_param_value(depth, 0, 300.0);
    g.connect(lfo, 0, depth, 0);
    let f = g.create(NodeKind::Biquad).unwrap();
    g.connect_param(depth, 0, f, 0);
    g.connect(o, 0, f, 0);
    let w = g.create(NodeKind::WaveShaper).unwrap();
    g.set_curve(w, Some((0..64).map(|i| ((i as f32 / 31.5) - 1.0).tanh()).collect()));
    g.set_oversample(w, Oversample::X4);
    g.connect(f, 0, w, 0);
    let p = g.create(NodeKind::Panner).unwrap();
    g.schedule(p, 0, Automation::LinearRamp { value: 5.0, end_time: 0.05 }).unwrap();
    g.connect(w, 0, p, 0);
    let d = g.create(NodeKind::Delay { max_time: 0.5 }).unwrap();
    g.set_param_value(d, 0, 0.01);
    let fb = g.create(NodeKind::Gain).unwrap();
    g.set_param_value(fb, 0, 0.4);
    g.connect(p, 0, d, 0);
    g.connect(d, 0, fb, 0);
    g.connect(fb, 0, d, 0);
    let cv = g.create(NodeKind::Convolver).unwrap();
    let ir: Vec<f32> = (0..700).map(|i| (-(i as f32) / 100.0).exp() * if i % 2 == 0 { 1.0 } else { -0.5 }).collect();
    g.set_convolver(cv, Some(Arc::new(AudioData { sample_rate: 48000.0, channels: vec![ir.clone(), ir] })), true);
    g.connect(d, 0, cv, 0);
    let c = g.create(NodeKind::DynamicsCompressor).unwrap();
    g.connect(cv, 0, c, 0);
    g.connect(p, 0, c, 0);
    let a = g.create(NodeKind::Analyser).unwrap();
    g.connect(c, 0, a, 0);
    let sp = g.create(NodeKind::StereoPanner).unwrap();
    g.set_param_value(sp, 0, -0.3);
    g.connect(a, 0, sp, 0);
    g.connect(sp, 0, Graph::DESTINATION, 0);
    g.schedule(Graph::LISTENER, 0, Automation::LinearRamp { value: -2.0, end_time: 0.05 }).unwrap();
    for s in [o, lfo] {
        g.start(s, 0.0, 0.0, None);
    }
    g
}

#[test]
fn deterministic_bit_for_bit() {
    let a = render(&mut busy_graph(), 40);
    let b = render(&mut busy_graph(), 40);
    assert!(all_finite(&a));
    assert!(a[0].iter().any(|x| *x != 0.0));
    let bits = |r: &[Vec<f32>]| r.iter().flatten().map(|x| x.to_bits()).collect::<Vec<_>>();
    assert_eq!(bits(&a), bits(&b));
}

#[test]
fn unknown_ids_and_params_are_noops() {
    let mut g = Graph::new(SR, 2);
    let k = g.create(NodeKind::Gain).unwrap();
    let bad = 9999;
    assert!(!g.connect(bad, 0, k, 0));
    assert!(!g.connect(k, 5, Graph::DESTINATION, 0));
    assert!(!g.connect(k, 0, Graph::DESTINATION, 3));
    assert!(!g.connect(k, 0, Graph::LISTENER, 0));
    assert!(!g.connect_param(k, 0, k, 7));
    assert!(!g.disconnect(bad, None, None, None));
    assert!(!g.disconnect_param(k, None, bad, 0));
    assert_eq!(g.param_value(bad, 0), 0.0);
    assert_eq!(g.param_value(k, 9), 0.0);
    g.set_param_value(bad, 0, 1.0);
    assert_eq!(g.schedule(bad, 0, Automation::SetValue { value: 1.0, time: 0.0 }), Ok(()));
    g.cancel(bad, 0, 0.0);
    g.cancel_and_hold(k, 4, 0.0);
    g.set_automation_rate(bad, 0, false);
    g.start(k, 0.0, 0.0, None);
    g.stop(bad, 0.0);
    g.set_oscillator_type(k, OscType::Square);
    g.set_periodic_wave(k, 0, &[0.0, 1.0], &[0.0, 1.0], true);
    g.set_buffer(k, None);
    g.set_loop(k, true, 0.0, 1.0);
    g.set_filter_type(k, FilterType::Notch);
    let (mut m, mut p) = ([1.0f32; 2], [1.0f32; 2]);
    g.frequency_response(k, &[100.0, 200.0], &mut m, &mut p);
    assert_eq!(m, [1.0; 2]);
    g.set_curve(k, Some(vec![0.0]));
    g.set_oversample(k, Oversample::X2);
    g.set_analyser(k, 64, -1.0, 0.0, 0.1);
    let mut f = [0.0f32; 4];
    g.analyser_float_frequency(k, &mut f);
    let mut b = [7u8; 4];
    g.analyser_byte_frequency(bad, &mut b);
    g.analyser_float_time(k, &mut f);
    g.analyser_byte_time(k, &mut b);
    assert_eq!(b, [7; 4]);
    g.set_convolver(k, None, true);
    g.set_panner(k, PannerSettings::default());
    assert_eq!(g.compressor_reduction(k), 0.0);
    g.set_channel_config(bad, ChannelConfig { count: 1, mode: CountMode::Max, interpretation: Interpretation::Speakers });
    assert_eq!(g.number_of_inputs(bad), 0);
    assert_eq!(g.number_of_outputs(bad), 0);
    let r = render(&mut g, 2);
    assert!(r[0].iter().all(|x| *x == 0.0));
}

#[test]
fn node_shapes() {
    let mut g = Graph::new(SR, 2);
    let shape = |g: &mut Graph, k: NodeKind| {
        let id = g.create(k).unwrap();
        (g.number_of_inputs(id), g.number_of_outputs(id))
    };
    assert_eq!((g.number_of_inputs(Graph::DESTINATION), g.number_of_outputs(Graph::DESTINATION)), (1, 0));
    assert_eq!(shape(&mut g, NodeKind::Gain), (1, 1));
    assert_eq!(shape(&mut g, NodeKind::Oscillator), (0, 1));
    assert_eq!(shape(&mut g, NodeKind::ChannelSplitter { outputs: 6 }), (1, 6));
    assert_eq!(shape(&mut g, NodeKind::ChannelMerger { inputs: 4 }), (4, 1));
    assert_eq!(shape(&mut g, NodeKind::ChannelMerger { inputs: 1000 }), (MAX_PORTS, 1));
    assert_eq!(shape(&mut g, NodeKind::Silent { inputs: 0, outputs: 1, output_channels: 2 }), (0, 1));
    assert_eq!(shape(&mut g, NodeKind::Silent { inputs: 1, outputs: 0, output_channels: 1 }), (1, 0));
}

#[test]
fn silent_node_outputs_its_channels() {
    let mut g = Graph::new(SR, 2);
    let s = g.create(NodeKind::Silent { inputs: 0, outputs: 1, output_channels: 2 }).unwrap();
    let m = g.create(NodeKind::ChannelSplitter { outputs: 2 }).unwrap();
    g.connect(s, 0, m, 0);
    let c = g.create(NodeKind::ConstantSource).unwrap();
    g.start(c, 0.0, 0.0, None);
    // La segunda salida del divisor solo tiene senal si la entrada tiene dos canales: aqui silencio.
    g.connect(m, 1, Graph::DESTINATION, 0);
    let r = render(&mut g, 1);
    assert!(r.iter().flatten().all(|x| *x == 0.0));
}

#[test]
fn max_nodes_limit() {
    let mut g = Graph::new(SR, 1);
    let mut n = 2;
    while g.create(NodeKind::Gain).is_some() {
        n += 1;
        assert!(n <= MAX_NODES);
    }
    assert_eq!(n, MAX_NODES);
    // Una cadena larga de nodos: el orden se calcula sin recursion.
    let mut g = Graph::new(SR, 1);
    let s = g.create(NodeKind::ConstantSource).unwrap();
    g.start(s, 0.0, 0.0, None);
    let mut prev = s;
    for _ in 0..20000 {
        let k = g.create(NodeKind::Gain).unwrap();
        g.connect(prev, 0, k, 0);
        prev = k;
    }
    g.connect(prev, 0, Graph::DESTINATION, 0);
    let r = render(&mut g, 1);
    assert_eq!(r[0][5], 1.0);
}

#[test]
fn channel_config_constraints() {
    let mut g = Graph::new(SR, 2);
    let sp = g.create(NodeKind::StereoPanner).unwrap();
    let s = g.create(NodeKind::ConstantSource).unwrap();
    g.start(s, 0.0, 0.0, None);
    // Max no esta permitido en StereoPanner, ni mas de 2 canales: se ignora.
    g.set_channel_config(sp, ChannelConfig { count: 2, mode: CountMode::Max, interpretation: Interpretation::Speakers });
    g.set_channel_config(sp, ChannelConfig { count: 3, mode: CountMode::Explicit, interpretation: Interpretation::Speakers });
    g.connect(s, 0, sp, 0);
    g.connect(sp, 0, Graph::DESTINATION, 0);
    let r = render(&mut g, 1);
    // Entrada mono con pan 0: cos(pi/4) en cada lado.
    assert!((r[0][0] - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6);
    // El destino no pasa de su maximo; bajar a 1 canal si.
    g.set_channel_config(Graph::DESTINATION, ChannelConfig { count: 3, mode: CountMode::Explicit, interpretation: Interpretation::Speakers });
    assert_eq!(render(&mut g, 1).len(), 2);
    g.set_channel_config(Graph::DESTINATION, ChannelConfig { count: 1, mode: CountMode::Explicit, interpretation: Interpretation::Speakers });
    assert_eq!(g.render_quantum().len(), 1);
    g.set_channel_config(s, ChannelConfig { count: 0, mode: CountMode::Max, interpretation: Interpretation::Speakers });
    g.set_channel_config(s, ChannelConfig { count: 33, mode: CountMode::Max, interpretation: Interpretation::Speakers });
}

#[test]
fn disconnect_variants() {
    let mut g = Graph::new(SR, 1);
    let s = g.create(NodeKind::ConstantSource).unwrap();
    let k = g.create(NodeKind::Gain).unwrap();
    g.start(s, 0.0, 0.0, None);
    assert!(g.connect(s, 0, k, 0));
    assert!(g.connect(s, 0, k, 0)); // duplicada: se ignora
    assert!(g.connect_param(s, 0, k, 0));
    g.connect(k, 0, Graph::DESTINATION, 0);
    // gain = 1 + 1 (entrada de audio en el parametro).
    assert_eq!(render(&mut g, 1)[0][0], 2.0);
    assert!(g.disconnect(s, None, Some(k), None));
    assert!(!g.disconnect(s, None, Some(k), None));
    assert_eq!(render(&mut g, 1)[0][0], 0.0);
    assert!(g.disconnect(s, Some(0), None, None));
    assert!(!g.disconnect_param(s, None, k, 0));
    g.connect_param(s, 0, k, 0);
    assert!(g.disconnect_param(s, Some(0), k, 0));
}

#[test]
fn param_value_and_rates() {
    let mut g = Graph::new(SR, 1);
    let k = g.create(NodeKind::Gain).unwrap();
    assert_eq!(g.param_value(k, 0), 1.0);
    g.set_param_value(k, 0, 0.3);
    assert_eq!(g.param_value(k, 0), 0.3);
    g.set_param_value(k, 0, f32::NAN);
    assert_eq!(g.param_value(k, 0), 0.3);
    g.schedule(k, 0, Automation::LinearRamp { value: 1.3, end_time: 1.0 }).unwrap();
    render(&mut g, 10);
    let want = 0.3 + (1280.0 / 44100.0 - 128.0 / 44100.0) * 1.0;
    assert!((g.param_value(k, 0) as f64 - want).abs() < 1e-5, "{}", g.param_value(k, 0));
    // Los parametros solo k-rate no pasan a a-rate.
    let c = g.create(NodeKind::DynamicsCompressor).unwrap();
    g.set_automation_rate(c, 0, true);
    // El valor fuera del rango nominal se guarda, pero el calculado se limita.
    g.set_param_value(c, 0, -500.0);
    assert_eq!(g.param_value(c, 0), -500.0);
    // Valores no finitos en la automatizacion se ignoran.
    assert_eq!(g.schedule(k, 0, Automation::SetValue { value: f32::INFINITY, time: 2.0 }), Ok(()));
    assert_eq!(g.schedule(k, 0, Automation::SetTarget { target: 1.0, start: f64::NAN, time_constant: f64::NAN }), Ok(()));
    let r = render(&mut g, 4);
    assert!(all_finite(&r));
}

#[test]
fn ended_events_in_order() {
    let mut g = Graph::new(SR, 1);
    let a = g.create(NodeKind::Oscillator).unwrap();
    let b = g.create(NodeKind::BufferSource).unwrap();
    g.set_buffer(b, Some(Arc::new(AudioData { sample_rate: SR, channels: vec![vec![0.5; 300]] })));
    let c = g.create(NodeKind::ConstantSource).unwrap();
    g.start(a, 0.0, 0.0, None);
    g.stop(a, 500.0 / 44100.0);
    g.start(b, 0.0, 0.0, None);
    g.start(c, 0.0, 0.0, None);
    g.stop(c, 0.0);
    render(&mut g, 1);
    assert_eq!(g.take_ended(), vec![c]);
    render(&mut g, 2);
    assert_eq!(g.take_ended(), vec![b]);
    render(&mut g, 2);
    assert_eq!(g.take_ended(), vec![a]);
    render(&mut g, 4);
    assert!(g.take_ended().is_empty());
    // Un segundo start no reinicia nada.
    g.start(c, 0.0, 0.0, None);
    render(&mut g, 1);
    assert!(g.take_ended().is_empty());
}

#[test]
fn param_cycle_without_delay_is_muted() {
    let mut g = Graph::new(SR, 1);
    let o = g.create(NodeKind::Oscillator).unwrap();
    let k = g.create(NodeKind::Gain).unwrap();
    g.connect(o, 0, k, 0);
    g.connect_param(k, 0, o, 0);
    g.connect(k, 0, Graph::DESTINATION, 0);
    g.start(o, 0.0, 0.0, None);
    let r = render(&mut g, 2);
    assert!(r[0].iter().all(|x| *x == 0.0));
    // Al romper el ciclo vuelve a sonar.
    g.disconnect_param(k, None, o, 0);
    let r = render(&mut g, 1);
    assert!(r[0].iter().any(|x| *x != 0.0));
}

#[test]
fn hostile_values_stay_finite() {
    let mut g = Graph::new(f32::NAN, 0);
    assert_eq!(g.sample_rate(), 44100.0);
    let mut g2 = Graph::new(1e12, 1000);
    assert_eq!(g2.sample_rate(), MAX_SAMPLE_RATE);
    assert_eq!(g2.render_quantum().len(), MAX_CHANNELS as usize);
    // Retardo enorme: el anillo esta acotado.
    let d = g.create(NodeKind::Delay { max_time: 1e9 }).unwrap();
    let d2 = g.create(NodeKind::Delay { max_time: f64::NAN }).unwrap();
    // Buffer vacio, bucle absurdo y velocidad enorme.
    let b = g.create(NodeKind::BufferSource).unwrap();
    g.set_buffer(b, Some(Arc::new(AudioData { sample_rate: 0.0, channels: vec![vec![1.0; 10], vec![]] })));
    g.start(b, f64::NAN, f64::INFINITY, Some(f64::NAN));
    let b2 = g.create(NodeKind::BufferSource).unwrap();
    g.set_buffer(b2, Some(Arc::new(AudioData { sample_rate: 3000.0, channels: vec![vec![1.0, -1.0, f32::NAN]; 3] })));
    g.set_loop(b2, true, 1e-300, 2e-300);
    g.set_param_value(b2, 0, 3e38);
    g.set_param_value(b2, 1, 1e30);
    g.start(b2, 0.0, -5.0, None);
    // Oscilador por encima de Nyquist y onda propia gigante.
    let o = g.create(NodeKind::Oscillator).unwrap();
    g.set_param_value(o, 0, 1e30);
    g.set_param_value(o, 1, f32::MAX);
    let big: Vec<f32> = (0..100_000).map(|i| (i % 7) as f32).collect();
    g.set_periodic_wave(o, 0, &big, &[f32::NAN, f32::INFINITY], true);
    g.set_periodic_wave(o, 0, &[], &[], false);
    g.start(o, 0.0, 0.0, None);
    // IIR inestable.
    let f = g.create(NodeKind::IirFilter { feedforward: vec![1.0; 40], feedback: vec![1.0, -3.0, 0.1] }).unwrap();
    let f2 = g.create(NodeKind::IirFilter { feedforward: vec![], feedback: vec![0.0] }).unwrap();
    // Biquad con todo extremo.
    let q = g.create(NodeKind::Biquad).unwrap();
    for p in 0..4 {
        g.set_param_value(q, p, 1e30);
    }
    g.set_filter_type(q, FilterType::Peaking);
    // WaveShaper con curva de un punto y NaN.
    let w = g.create(NodeKind::WaveShaper).unwrap();
    g.set_curve(w, Some(vec![f32::NAN]));
    g.set_curve(w, Some(vec![0.25]));
    // Convolver con 3 canales (no admitido) y con uno vacio.
    let c = g.create(NodeKind::Convolver).unwrap();
    g.set_convolver(c, Some(Arc::new(AudioData { sample_rate: 44100.0, channels: vec![vec![1.0]; 3] })), true);
    g.set_convolver(c, Some(Arc::new(AudioData { sample_rate: 22050.0, channels: vec![vec![0.0; 5]] })), true);
    // Panner en el mismo sitio que el oyente, con conos y distancias degeneradas.
    let p = g.create(NodeKind::Panner).unwrap();
    g.set_panner(
        p,
        PannerSettings {
            model: PanningModel::Hrtf,
            distance_model: DistanceModel::Exponential,
            ref_distance: 0.0,
            max_distance: 0.0,
            rolloff: f64::NAN,
            cone_inner: f64::INFINITY,
            cone_outer: -1.0,
            cone_outer_gain: f64::NAN,
        },
    );
    let a = g.create(NodeKind::Analyser).unwrap();
    g.set_analyser(a, 7, f64::NAN, -f64::INFINITY, f64::NAN);
    g.set_analyser(a, u32::MAX, 0.0, 0.0, 2.0);
    let k = g.create(NodeKind::DynamicsCompressor).unwrap();
    for (src, dst) in
        [(b, d), (b2, d2), (o, f), (d, f2), (d2, q), (q, w), (f, c), (w, p), (p, a), (c, k), (f2, k), (a, Graph::DESTINATION), (k, Graph::DESTINATION)]
    {
        g.connect(src, 0, dst, 0);
    }
    for (src, dst, prm) in [(b2, d, 0), (o, p, 0), (f, q, 2)] {
        g.connect_param(src, 0, dst, prm);
    }
    g.schedule(o, 0, Automation::SetCurve { values: vec![f32::MAX, -f32::MAX], start: 0.0, duration: 1e-300 }).ok();
    g.schedule(o, 0, Automation::ExponentialRamp { value: -1.0, end_time: 1e300 }).ok();
    let r = render(&mut g, 20);
    assert!(all_finite(&r));
    let mut spec = vec![0.0f32; 40000];
    g.analyser_float_frequency(a, &mut spec);
    let mut bytes = vec![0u8; 40000];
    g.analyser_byte_frequency(a, &mut bytes);
    g.analyser_byte_time(a, &mut bytes);
    let (mut m, mut ph) = ([0.0f32; 3], [0.0f32; 1]);
    g.frequency_response(q, &[f32::NAN, -1.0, 100.0], &mut m, &mut ph);
    g.frequency_response(f, &[100.0], &mut m, &mut ph);
    assert!(g.compressor_reduction(k).is_finite());
}

#[test]
fn wav_round_trip_and_resample() {
    let mut w = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
    w.extend_from_slice(&16u32.to_le_bytes());
    w.extend_from_slice(&1u16.to_le_bytes());
    w.extend_from_slice(&1u16.to_le_bytes());
    w.extend_from_slice(&22050u32.to_le_bytes());
    w.extend_from_slice(&44100u32.to_le_bytes());
    w.extend_from_slice(&2u16.to_le_bytes());
    w.extend_from_slice(&16u16.to_le_bytes());
    w.extend_from_slice(b"data");
    let samples: Vec<i16> = (0..1000).map(|i| ((i as f32 * 0.05).sin() * 16000.0) as i16).collect();
    w.extend_from_slice(&((samples.len() * 2) as u32).to_le_bytes());
    for s in &samples {
        w.extend_from_slice(&s.to_le_bytes());
    }
    let a = wav::decode(&w).unwrap();
    assert_eq!(a.frames(), 1000);
    let r = resample(&a, 44100.0);
    assert_eq!(r.frames(), 2000);
    assert_eq!(r.sample_rate, 44100.0);
    // Las muestras originales se conservan (sinc enventanada; lejos de los bordes).
    for i in 100..900 {
        assert!((r.channels[0][2 * i] - a.channels[0][i]).abs() < 2e-3);
    }
}

/// Una entrada y un parametro admiten `MAX_FAN_IN` conexiones distintas; las demas se ignoran.
#[test]
fn fan_in_is_bounded() {
    let mut g = Graph::new(SR, 1);
    let sum = g.create(NodeKind::Gain).unwrap();
    let carrier = g.create(NodeKind::ConstantSource).unwrap();
    g.start(carrier, 0.0, 0.0, None);
    let amp = g.create(NodeKind::Gain).unwrap();
    g.connect(carrier, 0, amp, 0);
    g.set_param_value(amp, 0, 0.0);
    for _ in 0..MAX_FAN_IN + 100 {
        let s = g.create(NodeKind::ConstantSource).unwrap();
        g.start(s, 0.0, 0.0, None);
        assert!(g.connect(s, 0, sum, 0));
        assert!(g.connect_param(s, 0, amp, 0));
    }
    g.connect(sum, 0, Graph::DESTINATION, 0);
    let a = render(&mut g, 1)[0][0];
    assert_eq!(a, MAX_FAN_IN as f32);
    // El parametro: 0 + una unidad por conexion.
    let mut g2 = g;
    g2.disconnect(sum, None, None, None);
    g2.connect(amp, 0, Graph::DESTINATION, 0);
    let b = render(&mut g2, 1)[0][0];
    assert_eq!(b, MAX_FAN_IN as f32);
}

/// Al calcular, los buses crecen solo dentro del margen (`set_headroom`): sin margen, los canales
/// que no caben suenan a silencio y la memoria no crece.
#[test]
fn buses_grow_only_within_headroom() {
    let run = |headroom: usize| {
        let mut g = Graph::new(48_000.0, 32);
        let s = g.create(NodeKind::BufferSource).unwrap();
        let k = g.create(NodeKind::Gain).unwrap();
        g.set_buffer(s, Some(Arc::new(AudioData { sample_rate: 48_000.0, channels: vec![vec![0.5; 128]; 32] })));
        g.connect(s, 0, k, 0);
        g.connect(k, 0, Graph::DESTINATION, 0);
        g.start(s, 0.0, 0.0, None);
        let before = g.native_bytes();
        g.set_headroom(headroom);
        let out = g.render_quantum();
        let (c0, c31) = (out[0][0], out.get(31).map_or(0.0, |c| c[0]));
        (c0, c31, g.native_bytes() - before)
    };
    let (c0, c31, grew) = run(usize::MAX);
    assert_eq!((c0, c31), (0.5, 0.5));
    assert!(grew > 3 * 31 * 128 * 4, "{grew}");
    // Sin margen no crece nada: el canal de sobra de cada bus (donde va lo que se pierde) ya
    // contaba desde que se creo. Solo el orden de calculo (5 bytes por nodo) se hace al calcular.
    let (c0, c31, grew) = run(0);
    assert_eq!((c0, c31), (0.5, 0.0));
    assert!(grew <= 5 * 4, "{grew}");
}

/// El estado por canal de los nodos (filtros del sobremuestreo, historia de los IIR y biquads,
/// anillos y lineas de retardo del convolver) no crece al calcular mas alla del margen: con 32
/// canales de entrada, lo que crece cabe en el margen dado y, sin margen, los canales que no
/// caben suenan a silencio. Con margen de sobra suenan todos.
#[test]
fn per_channel_state_grows_only_within_headroom() {
    let make = |g: &mut Graph, kind: usize| -> NodeId {
        match kind {
            0 => {
                let n = g.create(NodeKind::WaveShaper).unwrap();
                assert!(g.set_curve(n, Some(vec![-1.0, 1.0])));
                g.set_oversample(n, Oversample::X4);
                n
            }
            1 => g.create(NodeKind::IirFilter { feedforward: vec![0.5; 20], feedback: vec![1.0; 20] }).unwrap(),
            2 => g.create(NodeKind::Biquad).unwrap(),
            _ => {
                let n = g.create(NodeKind::Convolver).unwrap();
                g.set_convolver(n, Some(Arc::new(AudioData { sample_rate: 48_000.0, channels: vec![vec![0.25; 1 << 14]; 2] })), false);
                n
            }
        }
    };
    let run = |kind: usize, headroom: usize| {
        let mut g = Graph::new(48_000.0, 32);
        let s = g.create(NodeKind::BufferSource).unwrap();
        g.set_buffer(s, Some(Arc::new(AudioData { sample_rate: 48_000.0, channels: vec![vec![0.5; 1 << 12]; 32] })));
        let n = make(&mut g, kind);
        g.connect(s, 0, n, 0);
        g.connect(n, 0, Graph::DESTINATION, 0);
        g.start(s, 0.0, 0.0, None);
        let before = g.native_bytes();
        g.set_headroom(headroom);
        let mut last = Vec::new();
        for _ in 0..4 {
            last = g.render_quantum().iter().map(|c| c[127]).collect();
        }
        (g.native_bytes().saturating_sub(before), last)
    };
    for kind in 0..4 {
        for headroom in [0, 4096, 64 << 10] {
            let (grew, _) = run(kind, headroom);
            // Mas el orden de calculo: 5 bytes por nodo.
            assert!(grew <= headroom + 5 * 4, "nodo {kind}: crecio {grew} con margen {headroom}");
        }
        let (grew, last) = run(kind, usize::MAX);
        let ch = if kind == 3 { 1 } else { 31 };
        assert!(last.get(ch).is_some_and(|x| *x != 0.0), "nodo {kind}: con margen suena el canal {ch}: {last:?} ({grew})");
    }
}

/// El trabajo de un cuanto cuenta lo que de verdad cuesta: cada conexion que se mezcla, cada
/// coeficiente de un IIR, cada paso por los filtros del sobremuestreo de un WaveShaper y los
/// coeficientes por muestra de un biquad automatizado.
#[test]
fn work_counts_mixing_and_costly_nodes() {
    let quantum = |g: &mut Graph| {
        let w = g.work();
        g.render_quantum();
        g.work() - w
    };
    let base = |g: &mut Graph, n: NodeId| {
        let s = g.create(NodeKind::ConstantSource).unwrap();
        g.start(s, 0.0, 0.0, None);
        g.connect(s, 0, n, 0);
        g.connect(n, 0, Graph::DESTINATION, 0);
    };
    // Una fuente con mil conexiones a un mismo nodo: mil mezclas por cuanto.
    let mut g = Graph::new(48_000.0, 1);
    let k = g.create(NodeKind::Gain).unwrap();
    g.connect(k, 0, Graph::DESTINATION, 0);
    for _ in 0..1000 {
        let s = g.create(NodeKind::ConstantSource).unwrap();
        g.start(s, 0.0, 0.0, None);
        g.connect(s, 0, k, 0);
    }
    quantum(&mut g);
    assert!(quantum(&mut g) >= 1000 * 128, "conexiones");
    // IIR de orden 20: 40 productos por muestra.
    let mut g = Graph::new(48_000.0, 1);
    let n = g.create(NodeKind::IirFilter { feedforward: vec![0.1; 20], feedback: vec![1.0; 20] }).unwrap();
    base(&mut g, n);
    quantum(&mut g);
    assert!(quantum(&mut g) >= 40 * 128, "iir");
    // WaveShaper x4: 12 pasos por filtros de 31 coeficientes por muestra.
    let mut g = Graph::new(48_000.0, 1);
    let n = g.create(NodeKind::WaveShaper).unwrap();
    assert!(g.set_curve(n, Some(vec![-1.0, 1.0])));
    g.set_oversample(n, Oversample::X4);
    base(&mut g, n);
    quantum(&mut g);
    assert!(quantum(&mut g) >= 12 * 31 * 128, "shaper");
    // Biquad con la frecuencia automatizada: coeficientes en cada muestra.
    let mut g = Graph::new(48_000.0, 1);
    let n = g.create(NodeKind::Biquad).unwrap();
    base(&mut g, n);
    g.schedule(n, 0, Automation::LinearRamp { value: 100.0, end_time: 1.0 }).unwrap();
    quantum(&mut g);
    assert!(quantum(&mut g) >= 64 * 128, "biquad");
    // Fuentes mono en una entrada de 32 canales fijos: cada conexion mezcla 32 canales.
    let mut g = Graph::new(48_000.0, 1);
    let k = g.create(NodeKind::Gain).unwrap();
    g.set_channel_config(k, ChannelConfig { count: 32, mode: CountMode::Explicit, interpretation: Interpretation::Discrete });
    g.connect(k, 0, Graph::DESTINATION, 0);
    for _ in 0..100 {
        let s = g.create(NodeKind::ConstantSource).unwrap();
        g.start(s, 0.0, 0.0, None);
        g.connect(s, 0, k, 0);
    }
    quantum(&mut g);
    assert!(quantum(&mut g) >= 100 * 32 * 128, "entrada de 32 canales");
    // Salidas de 32 canales en AudioParams: cada conexion las reduce a mono enteras. Con las
    // mismas fuentes en tres parametros en vez de uno, 200 reducciones mas.
    let params = |k: usize| {
        let mut g = Graph::new(48_000.0, 1);
        let gains: Vec<NodeId> = (0..k).map(|_| g.create(NodeKind::Gain).unwrap()).collect();
        for &n in &gains {
            g.connect(n, 0, Graph::DESTINATION, 0);
        }
        for _ in 0..100 {
            let s = g.create(NodeKind::ConstantSource).unwrap();
            g.start(s, 0.0, 0.0, None);
            let m = g.create(NodeKind::ChannelMerger { inputs: 32 }).unwrap();
            g.connect(s, 0, m, 0);
            for &n in &gains {
                assert!(g.connect_param(m, 0, n, 0));
            }
        }
        quantum(&mut g);
        quantum(&mut g)
    };
    let (one, three) = (params(1), params(3));
    assert!(three >= one + 200 * 32 * 128, "parametros: {one} con uno, {three} con tres");
}

/// Sin margen no se anaden eventos de automatizacion, formas de onda propias ni tablas de las
/// formas de onda de serie; con margen, si.
#[test]
fn growth_outside_rendering_needs_headroom() {
    let mut g = Graph::new(768_000.0, 1);
    let k = g.create(NodeKind::Gain).unwrap();
    let o = g.create(NodeKind::Oscillator).unwrap();
    let s = g.create(NodeKind::ConstantSource).unwrap();
    g.connect(s, 0, k, 0);
    g.connect(k, 0, Graph::DESTINATION, 0);
    g.start(s, 0.0, 0.0, None);
    g.set_headroom(0);
    g.schedule(k, 0, Automation::SetValue { value: 5.0, time: 0.0 }).unwrap();
    assert_eq!(g.render_quantum()[0][0], 1.0, "evento sin margen");
    let (re, im) = (vec![0.0; 64], vec![1.0; 64]);
    assert!(!g.set_periodic_wave(o, 0, &re, &im, true), "onda propia sin margen");
    assert!(!g.set_oscillator_type(o, OscType::Square), "tabla de serie sin margen");
    g.set_headroom(usize::MAX);
    g.schedule(k, 0, Automation::SetValue { value: 5.0, time: 0.0 }).unwrap();
    assert_eq!(g.render_quantum()[0][0], 5.0);
    assert!(g.set_periodic_wave(o, 0, &re, &im, true) && g.set_oscillator_type(o, OscType::Square));
}

/// El margen se gasta: lo que crece en un cuanto ya no esta para el siguiente, y las conexiones
/// tambien lo gastan.
#[test]
fn headroom_is_spent_across_quanta() {
    let mut g = Graph::new(48_000.0, 32);
    let s = g.create(NodeKind::BufferSource).unwrap();
    g.set_buffer(s, Some(Arc::new(AudioData { sample_rate: 48_000.0, channels: vec![vec![0.5; 1 << 12]; 32] })));
    g.start(s, 0.0, 0.0, None);
    let paths: Vec<NodeId> = (0..4).map(|_| g.create(NodeKind::Gain).unwrap()).collect();
    let before = g.native_bytes();
    // Lo justo para unos dos caminos de 32 canales (entrada y salida de cada ganancia).
    let headroom = 2 * 2 * 31 * 128 * 4 + 31 * 128 * 4;
    g.set_headroom(headroom);
    for p in paths {
        g.connect(s, 0, p, 0);
        g.connect(p, 0, Graph::DESTINATION, 0);
        g.render_quantum();
    }
    let grew = g.native_bytes() - before;
    assert!(grew <= headroom + 64, "crecio {grew} con margen {headroom}");
    // Sin margen no se crean nodos ni conexiones (a entradas o a parametros).
    g.set_headroom(0);
    assert!(g.create(NodeKind::Gain).is_none());
    g.set_headroom(usize::MAX);
    let srcs: Vec<NodeId> = (0..100).map(|_| g.create(NodeKind::ConstantSource).unwrap()).collect();
    let k = g.create(NodeKind::Gain).unwrap();
    let before_conns = g.native_bytes();
    g.set_headroom(0);
    for s in &srcs {
        g.connect_param(*s, 0, k, 0);
        g.connect(*s, 0, k, 0);
    }
    assert_eq!(g.native_bytes(), before_conns, "conexiones sin margen");
}

/// Cambiar el buffer de una fuente suelta la cuenta del anterior.
#[test]
fn replaced_shared_data_is_no_longer_counted() {
    let mut g = Graph::new(48_000.0, 1);
    let s = g.create(NodeKind::BufferSource).unwrap();
    let big = || Some(Arc::new(AudioData { sample_rate: 48_000.0, channels: vec![vec![0.5; 1 << 20]] }));
    let base = g.native_bytes();
    g.set_buffer(s, big());
    let one = g.native_bytes() - base;
    assert!(one >= 4 << 20, "{one}");
    for _ in 0..4 {
        g.set_buffer(s, big());
    }
    assert_eq!(g.native_bytes() - base, one);
    g.set_buffer(s, None);
    assert!(g.native_bytes() - base < 1 << 10);
}

/// El trabajo de un convolver cuenta sus FFT y productos.
#[test]
fn convolver_work_is_counted() {
    let work = |conv: bool| {
        let mut g = Graph::new(48_000.0, 1);
        let s = g.create(NodeKind::ConstantSource).unwrap();
        let n = if conv {
            let n = g.create(NodeKind::Convolver).unwrap();
            g.set_convolver(n, Some(Arc::new(AudioData { sample_rate: 48_000.0, channels: vec![vec![0.1; 1 << 16]] })), false);
            n
        } else {
            g.create(NodeKind::Gain).unwrap()
        };
        g.connect(s, 0, n, 0);
        g.connect(n, 0, Graph::DESTINATION, 0);
        g.start(s, 0.0, 0.0, None);
        for _ in 0..512 {
            g.render_quantum();
        }
        g.work()
    };
    let (plain, conv) = (work(false), work(true));
    assert!(conv > 10 * plain, "{plain} {conv}");
}
