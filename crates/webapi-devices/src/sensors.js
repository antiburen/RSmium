// Sensores de movimiento y orientacion sobre las primitivas de `motion.rs` (N): los sucesos
// `devicemotion` y `deviceorientation*` y la familia `Sensor`. El navegador lee y redondea; aqui
// llega cada lectura a `sensed`. `W` son las funciones de fabrica (`originals.rs`).
(function (N, W) {
  'use strict';
  const dp = (o, k, d) => W['Object.defineProperty'](o, k, W['Object.setPrototypeOf'](d, null)), apply = W['Reflect.apply'];
  const setProto = W['Object.setPrototypeOf'], freeze = W['Object.freeze'];
  const TE = W.TypeError, NumberC = W.Number, StringC = W.String, DOMEx = W.DOMException, PromiseC = W.Promise, EventC = W.Event, EventTargetC = W.EventTarget;
  const WM = W.WeakMap, wmGet = W['WeakMap.get'], wmSet = W['WeakMap.set'];
  const tagSym = W.Symbol.toStringTag;
  const resolve = W['Promise.resolve'];

  const D = new WM();
  const data = o => o !== null && typeof o === 'object' ? apply(wmGet, D, [o]) : undefined;
  const own = (o, kind) => { const x = data(o); if (x === undefined || x.kind !== kind) throw new TE('Illegal invocation'); return x; };
  const bind = (o, x) => { setProto(x, null); apply(wmSet, D, [o, x]); };
  let making = null;
  const build = (C, x) => { making = x; try { return new C(); } finally { making = null; } };
  const brand = o => { const x = making; if (x === null) throw new TE('Illegal constructor'); making = null; bind(o, x); };

  const ACCEL = 0, GYRO = 1, ABSOLUTE = 2, RELATIVE = 3;
  const G = 9.80665, DEG = 180 / 3.141592653589793;
  // La trigonometria no esta entre las funciones de fabrica: viene del motor.
  const atan2 = N.atan2, asin = N.asin;
  const addListener = W['EventTarget.addEventListener'];
  // Listas sin prototipo: asignar en una normal llamaria a lo que la pagina ponga en `Object.prototype`.
  const bare = () => setProto([], null);

  // ---- diccionarios ----
  const dict = (v, failure, name) => {
    if (v === undefined || v === null) return null;
    if (typeof v !== 'object' && typeof v !== 'function') throw new TE(failure + "The provided value is not of type '" + name + "'.");
    return v;
  };
  const nullable = (o, k, failure) => {
    const v = o === null ? undefined : o[k];
    if (v === undefined || v === null) return null;
    const n = NumberC(v);
    if (n - n !== 0) throw new TE(failure + "Failed to read the '" + k + "' property: The provided double value is non-finite.");
    return n;
  };

  // ---- DeviceMotionEvent ----
  class DeviceMotionEventAcceleration {
    constructor() { brand(this); }
    get x() { return own(this, 'vector').a; }
    get y() { return own(this, 'vector').b; }
    get z() { return own(this, 'vector').c; }
  }
  class DeviceMotionEventRotationRate {
    constructor() { brand(this); }
    get alpha() { return own(this, 'rate').a; }
    get beta() { return own(this, 'rate').b; }
    get gamma() { return own(this, 'rate').c; }
  }
  const vector = (a, b, c) => build(DeviceMotionEventAcceleration, { kind: 'vector', a, b, c });
  const rate = (a, b, c) => build(DeviceMotionEventRotationRate, { kind: 'rate', a, b, c });

  const motionFailure = "Failed to construct 'DeviceMotionEvent': ";
  class DeviceMotionEvent extends EventC {
    constructor(type) {
      if (arguments.length < 1) throw new TE(motionFailure + '1 argument required, but only 0 present.');
      const init = dict(arguments.length > 1 ? arguments[1] : undefined, motionFailure, 'DeviceMotionEventInit');
      super(type, init === null ? undefined : init);
      // Sin el miembro no hay objeto; `null` es un diccionario vacio, como en Chrome.
      const three = (key, names, make) => {
        const given = init === null ? undefined : init[key];
        if (given === undefined) return null;
        const v = dict(given, motionFailure, 'DeviceMotionEventAccelerationInit');
        return make(nullable(v, names[0], motionFailure), nullable(v, names[1], motionFailure), nullable(v, names[2], motionFailure));
      };
      const acceleration = three('acceleration', ['x', 'y', 'z'], vector);
      const gravity = three('accelerationIncludingGravity', ['x', 'y', 'z'], vector);
      const rotation = three('rotationRate', ['alpha', 'beta', 'gamma'], rate);
      const interval = nullable(init, 'interval', motionFailure);
      bind(this, { kind: 'motion', acceleration, gravity, rotation, interval: interval === null ? 0 : interval });
    }
    get acceleration() { return own(this, 'motion').acceleration; }
    get accelerationIncludingGravity() { return own(this, 'motion').gravity; }
    get rotationRate() { return own(this, 'motion').rotation; }
    get interval() { return own(this, 'motion').interval; }
    static requestPermission() { return apply(resolve, PromiseC, ['granted']); }
  }

  const orientationFailure = "Failed to construct 'DeviceOrientationEvent': ";
  class DeviceOrientationEvent extends EventC {
    constructor(type) {
      if (arguments.length < 1) throw new TE(orientationFailure + '1 argument required, but only 0 present.');
      const init = dict(arguments.length > 1 ? arguments[1] : undefined, orientationFailure, 'DeviceOrientationEventInit');
      super(type, init === null ? undefined : init);
      const alpha = nullable(init, 'alpha', orientationFailure), beta = nullable(init, 'beta', orientationFailure), gamma = nullable(init, 'gamma', orientationFailure);
      bind(this, { kind: 'orientation', alpha, beta, gamma, absolute: init !== null && !!init.absolute });
    }
    get alpha() { return own(this, 'orientation').alpha; }
    get beta() { return own(this, 'orientation').beta; }
    get gamma() { return own(this, 'orientation').gamma; }
    get absolute() { return own(this, 'orientation').absolute; }
    static requestPermission() { return apply(resolve, PromiseC, ['granted']); }
  }

  // ---- la familia Sensor ----
  // Los sensores en marcha, por cada flujo del navegador.
  const active = [bare(), bare(), bare(), bare()];

  // Pide al navegador lo que haga falta: el intervalo mas corto de quienes quieren cada flujo.
  const wanted = [0, 0, 0, 0];
  const listening = [0, 0, 0, 0];
  const update = () => {
    for (let k = 0; k < 4; k++) {
      let best = listening[k];
      const list = active[k];
      for (let i = 0; i < list.length; i++) if (best === 0 || list[i].interval < best) best = list[i].interval;
      if (best !== wanted[k]) {
        wanted[k] = best;
        N.sense(k, best);
      }
    }
  };
  const drop = x => {
    for (let n = 0; n < x.kinds.length; n++) {
      const list = active[x.kinds[n]];
      for (let i = 0; i < list.length; i++) if (list[i] === x) { list[i] = list[list.length - 1]; list.length--; break; }
    }
  };

  const handler = (o, x, name, v) => {
    const old = x.handlers[name];
    x.handlers[name] = typeof v === 'function' || (v !== null && typeof v === 'object') ? v : null;
    if (old === null && x.handlers[name] !== null) apply(addListener, o, [name, e => { const f = x.handlers[name]; if (typeof f === 'function') apply(f, o, [e]); }]);
  };

  class Sensor extends EventTargetC {
    constructor() {
      super();
      const x = making;
      if (x === null || new.target === Sensor) throw new TE("Failed to construct 'Sensor': Illegal constructor");
      making = null;
      bind(this, x);
    }
    get activated() { return own(this, 'sensor').activated; }
    get hasReading() { return own(this, 'sensor').values !== null; }
    get timestamp() { return own(this, 'sensor').values === null ? null : own(this, 'sensor').timestamp; }
    get onerror() { return own(this, 'sensor').handlers.error; }
    set onerror(v) { handler(this, own(this, 'sensor'), 'error', v); }
    get onreading() { return own(this, 'sensor').handlers.reading; }
    set onreading(v) { handler(this, own(this, 'sensor'), 'reading', v); }
    get onactivate() { return own(this, 'sensor').handlers.activate; }
    set onactivate(v) { handler(this, own(this, 'sensor'), 'activate', v); }
    start() {
      const x = own(this, 'sensor');
      if (x.started) return;
      x.started = true;
      x.pub = this;
      for (let n = 0; n < x.kinds.length; n++) active[x.kinds[n]][active[x.kinds[n]].length] = x;
      update();
    }
    stop() {
      const x = own(this, 'sensor');
      if (!x.started) return;
      x.started = false;
      x.activated = false;
      x.values = null;
      drop(x);
      update();
    }
  }

  // El constructor de cada sensor: sus opciones y lo que la politica del documento le deja.
  const make = (self, name, options, kinds, spatial) => {
    const failure = "Failed to construct '" + name + "': ";
    if (!N.allowed(kinds[0])) throw new DOMEx(failure + 'Access to sensor features is disallowed by permissions policy', 'SecurityError');
    const o = dict(options, failure, 'SensorOptions');
    let frequency = o === null ? undefined : o.frequency;
    if (frequency !== undefined) {
      frequency = NumberC(frequency);
      if (frequency - frequency !== 0) throw new TE(failure + "Failed to read the 'frequency' property from 'SensorOptions': The provided double value is non-finite.");
    }
    if (spatial && o !== null && o.referenceFrame !== undefined) {
      const f = StringC(o.referenceFrame);
      if (f !== 'device' && f !== 'screen') throw new TE(failure + "Failed to read the 'referenceFrame' property from 'SpatialSensorOptions': The provided value '" + f + "' is not a valid enum value of type LocalCoordinateSystem.");
    }
    // Como mucho 60 por segundo, y sin decirlo, 5.
    const hz = frequency === undefined || !(frequency > 0) ? 5 : frequency > 60 ? 60 : frequency;
    const x = { kind: 'sensor', kinds, interval: NumberC(1000 / hz) | 0 || 16, started: false, activated: false, values: null, timestamp: 0, pub: null, handlers: { __proto__: null, error: null, reading: null, activate: null }, seen: [null, null, null, null] };
    return x;
  };

  class Accelerometer extends Sensor {
    constructor() {
      if (making === null) making = make(new.target, 'Accelerometer', arguments.length > 0 ? arguments[0] : undefined, [ACCEL], true);
      super();
    }
    get x() { const v = own(this, 'sensor').values; return v === null ? null : v[0]; }
    get y() { const v = own(this, 'sensor').values; return v === null ? null : v[1]; }
    get z() { const v = own(this, 'sensor').values; return v === null ? null : v[2]; }
  }
  class LinearAccelerationSensor extends Accelerometer {
    constructor() {
      making = make(new.target, 'LinearAccelerationSensor', arguments.length > 0 ? arguments[0] : undefined, [ACCEL, RELATIVE], true);
      making.linear = true;
      super();
    }
  }
  class GravitySensor extends Accelerometer {
    constructor() {
      making = make(new.target, 'GravitySensor', arguments.length > 0 ? arguments[0] : undefined, [ACCEL, RELATIVE], true);
      making.gravity = true;
      super();
    }
  }
  class Gyroscope extends Sensor {
    constructor() {
      making = make(new.target, 'Gyroscope', arguments.length > 0 ? arguments[0] : undefined, [GYRO], true);
      super();
    }
    get x() { const v = own(this, 'sensor').values; return v === null ? null : v[0]; }
    get y() { const v = own(this, 'sensor').values; return v === null ? null : v[1]; }
    get z() { const v = own(this, 'sensor').values; return v === null ? null : v[2]; }
  }
  const matrixFailure = "Failed to execute 'populateMatrix' on 'OrientationSensor': ";
  class OrientationSensor extends Sensor {
    constructor() {
      if (making === null || new.target === OrientationSensor) { making = null; throw new TE("Failed to construct 'OrientationSensor': Illegal constructor"); }
      super();
    }
    get quaternion() { const v = own(this, 'sensor').values; return v === null ? null : freeze([v[0], v[1], v[2], v[3]]); }
    populateMatrix(target) {
      const v = own(this, 'sensor').values;
      if (arguments.length < 1) throw new TE(matrixFailure + '1 argument required, but only 0 present.');
      if (v === null) throw new DOMEx(matrixFailure + 'Orientation data is not available.', 'NotReadableError');
      const x = v[0], y = v[1], z = v[2], w = v[3];
      const written = N.matrix(target, [
        1 - 2 * (y * y + z * z), 2 * (x * y - z * w), 2 * (x * z + y * w), 0,
        2 * (x * y + z * w), 1 - 2 * (x * x + z * z), 2 * (y * z - x * w), 0,
        2 * (x * z - y * w), 2 * (y * z + x * w), 1 - 2 * (x * x + y * y), 0,
        0, 0, 0, 1,
      ]);
      if (written === 1) throw new TE(matrixFailure + "parameter 1 is not of type '(Float32Array or Float64Array or DOMMatrix)'.");
      if (written === 2) throw new TE(matrixFailure + 'Target buffer is too small.');
    }
  }
  class AbsoluteOrientationSensor extends OrientationSensor {
    constructor() {
      making = make(new.target, 'AbsoluteOrientationSensor', arguments.length > 0 ? arguments[0] : undefined, [ABSOLUTE], true);
      super();
    }
  }
  class RelativeOrientationSensor extends OrientationSensor {
    constructor() {
      making = make(new.target, 'RelativeOrientationSensor', arguments.length > 0 ? arguments[0] : undefined, [RELATIVE], true);
      super();
    }
  }

  class SensorErrorEvent extends EventC {
    constructor(type, errorEventInitDict) {
      const failure = "Failed to construct 'SensorErrorEvent': ";
      if (arguments.length < 2) throw new TE(failure + '2 arguments required, but only ' + arguments.length + ' present.');
      const o = dict(errorEventInitDict, failure, 'SensorErrorEventInit');
      const error = o === null ? undefined : o.error;
      if (error === undefined) throw new TE(failure + "Failed to read the 'error' property from 'SensorErrorEventInit': Required member is undefined.");
      super(type, o);
      bind(this, { kind: 'error', error });
    }
    get error() { return own(this, 'error').error; }
  }

  const CLASSES = [DeviceMotionEvent, DeviceMotionEventAcceleration, DeviceMotionEventRotationRate, DeviceOrientationEvent, Sensor, SensorErrorEvent, Accelerometer, LinearAccelerationSensor, GravitySensor, Gyroscope, OrientationSensor, AbsoluteOrientationSensor, RelativeOrientationSensor];
  const NAMES = ['DeviceMotionEvent', 'DeviceMotionEventAcceleration', 'DeviceMotionEventRotationRate', 'DeviceOrientationEvent', 'Sensor', 'SensorErrorEvent', 'Accelerometer', 'LinearAccelerationSensor', 'GravitySensor', 'Gyroscope', 'OrientationSensor', 'AbsoluteOrientationSensor', 'RelativeOrientationSensor'];
  for (let i = 0; i < 13; i++) dp(CLASSES[i].prototype, tagSym, { value: NAMES[i], configurable: true });

  // ---- lo que llega ----
  // El unico sitio que lanza sucesos de confianza: en `target` (sin el, la ventana), uno de la interfaz
  // `C` con los datos `x`.
  const emit = (target, type, C, x) => { const ev = N.trusted(type); setProto(ev, C.prototype); bind(ev, x); N.fire(target, ev); };

  // La gravedad que ve el aparato con la orientacion `q`.
  const down = q => {
    const x = q[0], y = q[1], z = q[2], w = q[3];
    return [2 * (x * z - y * w) * G, 2 * (y * z + x * w) * G, (1 - 2 * (x * x + y * y)) * G];
  };
  const tenth = v => (v < 0 ? -((-v * 10 + 0.5) | 0) : (v * 10 + 0.5) | 0) / 10;
  // Los angulos de `deviceorientation` (z, x', y'') de un cuaternion, en grados.
  const angles = q => {
    const x = q[0], y = q[1], z = q[2], w = q[3];
    const r31 = 2 * (x * z - y * w), r32 = 2 * (y * z + x * w), r33 = 1 - 2 * (x * x + y * y);
    const r12 = 2 * (x * y - z * w), r22 = 1 - 2 * (x * x + z * z);
    let beta = asin(r32 > 1 ? 1 : r32 < -1 ? -1 : r32) * DEG, alpha = atan2(-r12, r22) * DEG, gamma = atan2(-r31, r33) * DEG;
    // gamma queda entre -90 y 90 y beta entre -180 y 180.
    if (r33 < 0) {
      beta = beta >= 0 ? 180 - beta : -180 - beta;
      gamma += gamma >= 0 ? -180 : 180;
      alpha += 180;
    }
    if (alpha < 0) alpha += 360;
    if (alpha >= 360) alpha -= 360;
    return [tenth(alpha), tenth(beta), tenth(gamma)];
  };

  // Lo ultimo de cada flujo: `false`, no hay sensor; `null`, aun nada.
  const last = [null, null, null, null];
  const told = { __proto__: null, motion: false, relative: null, absolute: null };

  const motion = () => {
    const a = last[ACCEL], g = last[GYRO], q = last[RELATIVE];
    // Sin saber todavia de un sensor, se espera.
    if (a === null || g === null || q === null) return;
    if (a === false && g === false && told.motion) return;
    told.motion = true;
    const held = a ? a : [null, null, null];
    let linear = [null, null, null];
    if (a && q) {
      const d = down(q);
      linear = [tenth(a[0] - d[0]), tenth(a[1] - d[1]), tenth(a[2] - d[2])];
    }
    const r = g ? [tenth(g[0] * DEG), tenth(g[1] * DEG), tenth(g[2] * DEG)] : [null, null, null];
    emit(undefined, 'devicemotion', DeviceMotionEvent, { kind: 'motion', acceleration: vector(linear[0], linear[1], linear[2]), gravity: vector(held[0], held[1], held[2]), rotation: rate(r[0], r[1], r[2]), interval: 16 });
  };
  const orientation = absolute => {
    const q = last[absolute ? ABSOLUTE : RELATIVE];
    if (q === null) return;
    const v = q ? angles(q) : [null, null, null];
    const key = v[0] + ' ' + v[1] + ' ' + v[2], which = absolute ? 'absolute' : 'relative';
    if (told[which] === key) return;
    told[which] = key;
    emit(undefined, absolute ? 'deviceorientationabsolute' : 'deviceorientation', DeviceOrientationEvent, { kind: 'orientation', alpha: v[0], beta: v[1], gamma: v[2], absolute });
  };

  const fail = x => {
    x.started = false;
    x.activated = false;
    x.values = null;
    drop(x);
    const error = new DOMEx('Could not connect to a sensor', 'NotReadableError');
    emit(x.pub, 'error', SensorErrorEvent, { kind: 'error', error });
  };

  const reading = (x, kind, values, time) => {
    x.seen[kind] = values;
    let out = values;
    if (x.linear || x.gravity) {
      const a = x.seen[ACCEL], q = x.seen[RELATIVE];
      if (a === null || q === null) return;
      const d = down(q);
      out = x.gravity ? [tenth(d[0]), tenth(d[1]), tenth(d[2])] : [tenth(a[0] - d[0]), tenth(a[1] - d[1]), tenth(a[2] - d[2])];
      if (kind !== ACCEL) return;
    }
    x.values = out;
    x.timestamp = time;
    if (!x.activated) {
      x.activated = true;
      emit(x.pub, 'activate', EventC, { kind: 'event' });
    }
    if (x.started) emit(x.pub, 'reading', EventC, { kind: 'event' });
  };

  return {
    DeviceMotionEvent,
    DeviceMotionEventAcceleration,
    DeviceMotionEventRotationRate,
    DeviceOrientationEvent,
    Sensor,
    SensorErrorEvent,
    Accelerometer,
    LinearAccelerationSensor,
    GravitySensor,
    Gyroscope,
    OrientationSensor,
    AbsoluteOrientationSensor,
    RelativeOrientationSensor,
    // `document.createEvent` de uno de los dos sucesos.
    create(orientation) { return orientation ? new DeviceOrientationEvent('') : new DeviceMotionEvent(''); },
    // La pagina escucha `devicemotion` (0), `deviceorientation` (1) o `deviceorientationabsolute` (2).
    listen(what) {
      if (what === 0) listening[ACCEL] = listening[GYRO] = listening[RELATIVE] = 16;
      else listening[what === 1 ? RELATIVE : ABSOLUTE] = 16;
      update();
    },
    sensed(kind, time, values) {
      last[kind] = values === undefined ? false : values;
      const list = active[kind];
      const now = bare();
      for (let i = 0; i < list.length; i++) now[i] = list[i];
      for (let i = 0; i < now.length; i++) {
        if (!now[i].started) continue;
        if (values === undefined) fail(now[i]);
        else reading(now[i], kind, values, time);
      }
      update();
      if (listening[ACCEL] && (kind === ACCEL || kind === GYRO || kind === RELATIVE)) motion();
      if (listening[RELATIVE] && kind === RELATIVE) orientation(false);
      if (listening[ABSOLUTE] && kind === ABSOLUTE) orientation(true);
    },
  };
});
