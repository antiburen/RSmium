// `MediaStreamAudioSourceNode` y `MediaStreamAudioDestinationNode`, con lo que `audio.js` les da (A)
// y las primitivas de `stream.rs`.
(function (N, P, A) {
  'use strict';
  const { TE } = P;
  const { AudioNode, KEY, node, ctxOf, own, ex, dict, needC, need, bare, STD, later, DEFAULT_RATE, GAIN } = A;
  // Los tipos de `stream.rs` para la primitiva `node`.
  const SOURCE = 100, DESTINATION = 101;
  // Estos nodos son solo de un `AudioContext`.
  const realtime = (context, on) => {
    const C = ctxOf(context, on);
    if (C.offline) throw new TE(`Failed to construct '${on}': parameter 1 is not of type 'AudioContext'.`);
    return C;
  };

  class MediaStreamAudioSourceNode extends AudioNode {
    constructor(context, options) {
      needC(2, arguments.length, 'MediaStreamAudioSourceNode');
      const w = "Failed to construct 'MediaStreamAudioSourceNode': ";
      const C = realtime(context, 'MediaStreamAudioSourceNode'), o = dict(options, w);
      const stream = o.mediaStream;
      const member = `${w}Failed to read the 'mediaStream' property from 'MediaStreamAudioSourceOptions': `;
      if (stream === undefined) throw new TE(`${member}Required member is undefined.`);
      const found = N.streamCheck(stream);
      if (found === 0) throw new TE(`${member}Failed to convert value to 'MediaStream'.`);
      if (found === 1) throw ex('InvalidStateError', `${w}MediaStream has no audio track`);
      super(KEY);
      node(this, C, SOURCE, 'MediaStreamAudioSourceNode', o, STD, stream).media = stream;
    }
    get mediaStream() { return own(this, 'node').media; }
  }

  class MediaStreamAudioDestinationNode extends AudioNode {
    constructor(context, options = undefined) {
      needC(1, arguments.length, 'MediaStreamAudioDestinationNode');
      const C = realtime(context, 'MediaStreamAudioDestinationNode');
      const o = dict(options, "Failed to construct 'MediaStreamAudioDestinationNode': ");
      super(KEY);
      const out = bare();
      const n = node(this, C, DESTINATION, 'MediaStreamAudioDestinationNode', o, [2, 2, 0, null], out);
      n.media = out[0];
    }
    get stream() { return own(this, 'node').media; }
  }

  // El sonido de un elemento multimedia con `srcObject`: un contexto propio, que la pagina no ve.
  const play = stream => {
    const id = N.ctx(DEFAULT_RATE, 2, true);
    if (id < 0) return null;
    const from = N.node(id, SOURCE, stream), gain = N.node(id, GAIN);
    if (from < 0 || gain < 0) { N.close(id); return null; }
    N.connect(id, from, 0, gain, 0);
    N.connect(id, gain, 0, 0, 0);
    let running = false, timer = false;
    // Sin hilo de audio lo calculan estos pasos; con el, no hacen nada.
    const pump = () => {
      if (timer || !running) return;
      timer = true;
      later(() => { timer = false; if (running) { N.pump(id); pump(); } }, 20);
    };
    return {
      __proto__: null,
      run(on) {
        if (on === running) return;
        running = on;
        if (on) { N.resume(id); pump(); } else N.suspend(id);
      },
      volume(v) { N.pset(id, gain, 0, v); },
      close() { running = false; N.close(id); },
    };
  };

  return {
    __proto__: null,
    play,
    MediaStreamAudioSourceNode,
    MediaStreamAudioDestinationNode,
    // `AudioContext.createMediaStreamSource`.
    createSource(context, args) {
      const on = "Failed to execute 'createMediaStreamSource' on 'AudioContext': ";
      need(1, args.length, 'createMediaStreamSource', 'AudioContext');
      const found = N.streamCheck(args[0]);
      if (found === 0) throw new TE(`${on}parameter 1 is not of type 'MediaStream'.`);
      if (found === 1) throw ex('InvalidStateError', `${on}MediaStream has no audio track`);
      return new MediaStreamAudioSourceNode(context, { __proto__: null, mediaStream: args[0] });
    },
  };
})
