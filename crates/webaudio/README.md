# rsm-webaudio

DSP engine of the Web Audio API: a graph of nodes, AudioParam with its automation timeline, channel mixing and the
nodes of the specification, processed in quanta of 128 samples. It is pure and deterministic: no JS, no operating
system, no threads, no clock, no randomness; the same calls give the same samples bit for bit. The JS API lives in
another crate that uses this one.

## Allowed dependencies
None (only `std`).

## Public interface
- `Graph`: create nodes (`create` with `NodeKind`), connect and disconnect (to nodes and to parameters), channel
  configuration, AudioParam (`param_value`, `set_param_value`, `schedule`, `cancel`, `cancel_and_hold`,
  `set_automation_rate`), sources (`start`, `stop`, `take_ended`), the settings of each node and `render_quantum`,
  which returns the channels of the destination.
- Types: `NodeKind`, `Automation`, `AutomationError`, `ChannelConfig`, `CountMode`, `Interpretation`, `AudioData`,
  `OscType`, `FilterType`, `Oversample`, `PannerSettings`, `PanningModel`, `DistanceModel`.
- `wav::decode` (RIFF/WAVE PCM u8/i16/i24/i32, float32/64, WAVE_FORMAT_EXTENSIBLE) and `resample` (windowed sinc).
- Public limits: `MAX_NODES`, `MAX_CHANNELS`, `MAX_PORTS`, `MAX_EVENTS`, `MAX_DELAY_FRAMES`, `MAX_DELAY_SAMPLES`,
  `MAX_CONVOLVER_FRAMES`, `MAX_FFT_SIZE`, `MAX_COEFFICIENTS`, `MAX_IIR_COEFS`, `MAX_RESAMPLED_SAMPLES`,
  `wav::MAX_WAV_SAMPLES`.

Identifiers 0 and 1 are reserved: `Graph::DESTINATION` and `Graph::LISTENER` (a hidden node with the nine
parameters of the AudioListener). Parameter indexes per node: see `NodeKind` and the table in `lib.rs`.

## Behaviour compared with Chrome
- Processing order by strongly connected components (iterative Tarjan). As in Chrome, an edge that enters a
  DelayNode from its own cycle reads the output of the previous quantum: the delay of the loop is `delayTime + 128`
  samples (the specification asks for `max(delayTime, 128)`). Cycles without a DelayNode are silenced.
- Same as Chrome (tests in `tests/chrome.rs`): AudioParam (all the automations), start and end of sources (rounding
  up, sub-sample start in AudioBufferSourceNode), AudioBufferSourceNode (rate, detune, loops, offset, duration,
  buffers at another rate, extrapolation past the last sample), Gain, Delay, StereoPanner, Biquad (the formulas of
  the specification, per-sample coefficients under automation), IIR, WaveShaper without oversampling, channel
  mixing, Splitter/Merger, Analyser, equalpower Panner and convolution without normalization.
- Approximate:
  - Oscillator: band-limited tables (3 per octave, no interpolation between tables). Sine and triangle follow Chrome
    to 1e-5/1e-2; in square and sawtooth the Gibbs ripple differs (Chrome uses fewer harmonics), the energy stays
    within 1 %.
  - DynamicsCompressor: the structure of the specification (detector, envelope, makeup gain `(1/curve(1))^0.6`,
    6 ms pre-delay); the shape of the knee, the detector and the envelope is our own. With the usual fingerprinting
    case (10 kHz triangle, 4410 samples) it gives 1932.04 against Chrome's 1079.89. `reduction` is the compressor
    gain in dB, without the makeup.
  - ConvolverNode normalization: the formula of the specification; Chrome gives 0.7 % more.
  - WaveShaper with oversampling: a 31-coefficient half-band FIR per stage (x2, or two stages for x4); the latency
    does not match Chrome's.
- Not implemented: HRTF (equalpower is used). The `NodeKind::Silent` nodes (ScriptProcessor, MediaElementSource,
  MediaStreamSource/Destination, AudioWorklet) only give silence.

## Security invariants
- No `unsafe`, no panics on hostile input (identifiers, indexes, NaN and infinities) and no recursion: Tarjan and
  the timeline are iterative.
- Memory bounded by constants: nodes per graph, events per parameter, the ring of each DelayNode, the ConvolverNode
  response, the analyser FFT size, PeriodicWave coefficients, ports per node, samples of `wav::decode` and of
  `resample`.
- Non-finite automation values are discarded; the computed value of each parameter is clamped to its nominal range
  and a NaN becomes the default value. Filters, IIR and compressor clear their state of non-finite values.

## How to test
`cargo test -p rsm-webaudio`. The references in `tests/chrome.rs` come from Chrome 159 with OfflineAudioContext
(local pages); each case states its tolerance.

## Key files
`src/lib.rs` (API), `src/graph.rs` (order and render), `src/param.rs` (AudioParam), `src/mix.rs` (mixing),
`src/source.rs` (sources), `src/filter.rs`, `src/effects.rs`, `src/analyser.rs`, `src/convolver.rs`,
`src/compressor.rs`, `src/wave.rs`, `src/wav.rs`, `src/resample.rs`.
