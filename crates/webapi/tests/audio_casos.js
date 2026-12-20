// Casos de Web Audio que se comparan con Chrome 159 (ver `tests/audio.rs`): cada uno deja una linea.
const out = [];
const P = (...a) => out.push(a.map(String).join(' '));
const err = f => { try { f(); return 'ok'; } catch (e) { return e.name; } };
const sumAbs = d => { let s = 0; for (const x of d) s += Math.abs(x); return s; };
const r6 = x => Math.round(x * 1e6) / 1e6;
function wav(rate, ch, samples) {
  const n = samples.length / ch, b = new DataView(new ArrayBuffer(44 + samples.length * 2));
  const s = (o, t) => { for (let i = 0; i < t.length; i++) b.setUint8(o + i, t.charCodeAt(i)); };
  s(0, 'RIFF'); b.setUint32(4, 36 + samples.length * 2, true); s(8, 'WAVE'); s(12, 'fmt '); b.setUint32(16, 16, true);
  b.setUint16(20, 1, true); b.setUint16(22, ch, true); b.setUint32(24, rate, true); b.setUint32(28, rate * ch * 2, true);
  b.setUint16(32, ch * 2, true); b.setUint16(34, 16, true); s(36, 'data'); b.setUint32(40, samples.length * 2, true);
  samples.forEach((v, i) => b.setInt16(44 + i * 2, v, true));
  return b.buffer;
}
async function casos() {
  const c = new AudioContext();
  P('ctx', c.sampleRate, c.baseLatency, c.outputLatency, c.state, c.currentTime, c.destination.channelCount, c.destination.maxChannelCount,
    c.destination.channelCountMode, c.destination.numberOfInputs, c.destination.numberOfOutputs, c.listener.forwardZ.value, c.renderQuantumSize);
  P('proto', Object.getPrototypeOf(AudioContext.prototype) === BaseAudioContext.prototype, BaseAudioContext.prototype instanceof EventTarget,
    String(c), String(c.createGain()), String(c.createGain().gain), typeof AudioContext, AudioContext.length, OfflineAudioContext.length,
    GainNode.length, IIRFilterNode.length, c.createBuffer.length, c.decodeAudioData.length);
  P('ilegal', err(() => new AudioNode()), err(() => new AudioParam()), err(() => new BaseAudioContext()), err(() => AudioContext()));
  const g = c.createGain();
  P('gain', g.gain.value, g.gain.defaultValue, g.gain.minValue, g.gain.maxValue, g.gain.automationRate, g.channelCount, g.channelCountMode,
    g.channelInterpretation, g.numberOfInputs, g.numberOfOutputs, g.context === c);
  const o = c.createOscillator();
  P('osc', o.type, o.frequency.value, o.frequency.maxValue, o.detune.maxValue, err(() => { o.type = 'custom'; }), (o.type = 'nada', o.type));
  P('conexion', o.connect(g) === g, g.connect(c.destination) === c.destination, o.connect(g.gain), err(() => o.connect(g, 1)),
    err(() => g.connect(o)), err(() => g.connect({})), err(() => o.disconnect(c.destination)), (o.disconnect(g), 'ok'));
  P('errores', err(() => c.createBuffer(0, 10, 44100)), err(() => c.createBuffer(1, 0, 44100)), err(() => c.createBuffer(1, 1, 1000)),
    err(() => c.createDelay(0)), err(() => c.createDelay(180)), err(() => c.createChannelSplitter(0)), err(() => c.createIIRFilter([0], [1])),
    err(() => c.createIIRFilter([1], [0])), err(() => c.createScriptProcessor(100)), err(() => c.createPeriodicWave([1], [1, 2])),
    err(() => g.gain.setValueAtTime(1, -1)), err(() => g.gain.exponentialRampToValueAtTime(0, 1)), err(() => g.gain.value = NaN),
    err(() => { g.channelCount = 0; }), err(() => { c.createStereoPanner().channelCount = 3; }), err(() => { c.createStereoPanner().channelCountMode = 'max'; }));
  const a = c.createAnalyser();
  P('analyser', a.fftSize, a.frequencyBinCount, a.minDecibels, a.maxDecibels, a.smoothingTimeConstant, err(() => { a.fftSize = 100; }),
    err(() => { a.minDecibels = -20; }), err(() => a.getFloatFrequencyData(new Uint8Array(4))));
  const b = c.createBuffer(2, 100, 22050);
  b.getChannelData(1)[3] = 0.5; const t = new Float32Array(4); b.copyFromChannel(t, 1, 2); b.copyToChannel(new Float32Array([1, 2]), 0, 99);
  P('buffer', b.length, b.duration, b.sampleRate, b.numberOfChannels, Array.from(t), b.getChannelData(0)[99], err(() => b.getChannelData(2)));
  const n = new AudioBuffer({ length: 10, sampleRate: 8000 });
  P('buffer2', n.numberOfChannels, n.sampleRate, err(() => new AudioBuffer({ length: 10 })));
  const comp = c.createDynamicsCompressor(), bq = c.createBiquadFilter(), pn = c.createPanner(), ws = c.createWaveShaper();
  P('nodos', comp.threshold.value, comp.knee.value, comp.ratio.value, r6(comp.attack.value), comp.release.value, comp.reduction,
    comp.attack.automationRate, err(() => { comp.attack.automationRate = 'a-rate'; }), bq.type, bq.frequency.value, bq.Q.value, bq.gain.maxValue,
    pn.panningModel, pn.distanceModel, pn.refDistance, pn.maxDistance, pn.coneOuterAngle, pn.orientationX.value, ws.curve, ws.oversample,
    c.createChannelSplitter().numberOfOutputs, c.createChannelMerger(3).numberOfInputs, c.createConvolver().normalize,
    c.createScriptProcessor().bufferSize, c.createDelay(5).delayTime.maxValue, c.createStereoPanner().channelCountMode);
  const src = c.createBufferSource();
  P('fuente', src.buffer, src.loop, src.playbackRate.automationRate, err(() => src.stop()), (src.start(), err(() => src.start())),
    err(() => { src.buffer = c.createBuffer(1, 1, 8000); src.buffer = c.createBuffer(1, 1, 8000); }));
  const fr = new Float32Array([100, 1000, 10000]), mag = new Float32Array(3), ph = new Float32Array(3);
  bq.getFrequencyResponse(fr, mag, ph);
  P('respuesta', Array.from(mag, r6), Array.from(ph, r6), err(() => bq.getFrequencyResponse(fr, new Float32Array(2), ph)));
  P('estado', await c.suspend().then(() => c.state), await c.close().then(() => c.state), await c.resume().then(() => 'si', e => e.name),
    await c.close().then(() => 'si', e => e.name));
  // Sin conexion: determinista y como Chrome (sin compresor).
  const off = new OfflineAudioContext(2, 4410, 44100);
  const ev = [];
  off.onstatechange = () => ev.push('state:' + off.state);
  off.oncomplete = e => ev.push('complete:' + (e instanceof OfflineAudioCompletionEvent) + ':' + e.renderedBuffer.length);
  const os = off.createOscillator(); os.type = 'sine'; os.frequency.value = 440;
  const og = off.createGain(); og.gain.setValueAtTime(0, 0); og.gain.linearRampToValueAtTime(1, 0.05);
  const pan = off.createStereoPanner(); pan.pan.value = -0.5;
  os.connect(og).connect(pan).connect(off.destination); os.start(0.01); os.stop(0.09);
  os.onended = () => ev.push('ended');
  const cs = off.createConstantSource(); cs.offset.value = 0.25; const bq2 = off.createBiquadFilter(); bq2.frequency.value = 500;
  cs.connect(bq2).connect(off.destination); cs.start(0.05);
  P('offline', off.state, off.length, off.sampleRate, off.currentTime);
  const sp = off.suspend(0.05).then(() => { ev.push('suspendido:' + off.state + ':' + off.currentTime); off.resume(); });
  const rb = await off.startRendering();
  await sp; await new Promise(r => setTimeout(r, 50));
  const L = rb.getChannelData(0), R = rb.getChannelData(1);
  P('render', off.state, r6(sumAbs(L)), r6(sumAbs(R)), r6(L[1000]), r6(R[1000]), r6(L[4000]), r6(R[4400]), L[400], ev.join(','));
  P('repetir', err(() => off.startRendering()), await off.startRendering().then(() => 'si', e => e.name));
  // decodeAudioData: WAV de 16 bits a la frecuencia del contexto (el remuestreo no es el de Chrome).
  const d = new OfflineAudioContext(1, 100, 16000);
  const ab = wav(16000, 2, [0, 16384, 32767, -32768, 0, 0, 16384, -16384]);
  let cb = '';
  const db = await d.decodeAudioData(ab, x => { cb = 'ok' + x.length; });
  P('decodificar', ab.byteLength, db.sampleRate, db.numberOfChannels, db.length, r6(db.getChannelData(0)[1]), r6(db.getChannelData(1)[3]), cb,
    await d.decodeAudioData(new ArrayBuffer(10)).then(() => 'si', e => e.name), await d.decodeAudioData('x').then(() => 'si', e => e.name));
  return out.join('\n');
}
