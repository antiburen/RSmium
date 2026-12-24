// navigator.geolocation sobre las primitivas de `lib.rs` (N): los objetos, las conversiones de
// argumentos y el plazo de cada peticion. Quien decide y averigua la posicion es el navegador.
// `W` son las funciones de fabrica (`originals.rs`): se carga cuando la pagina ya ha corrido.
(function (N, W) {
  'use strict';
  const dp = (o, k, d) => W['Object.defineProperty'](o, k, W['Object.setPrototypeOf'](d, null)), apply = W['Reflect.apply'];
  const TE = W.TypeError, NumberC = W.Number;
  const WM = W.WeakMap, wmGet = W['WeakMap.get'], wmSet = W['WeakMap.set'];
  const MapC = W.Map, mGet = W['Map.get'], mSet = W['Map.set'], mDel = W['Map.delete'];
  const trunc = W['Math.trunc'];
  const tagSym = W.Symbol.toStringTag;

  const D = new WM();
  const own = (o, kind) => { const x = o !== null && typeof o === 'object' ? apply(wmGet, D, [o]) : undefined; if (x === undefined || x.kind !== kind) throw new TE('Illegal invocation'); return x; };
  let making = null;
  const build = (C, x) => { making = x; try { return new C(); } finally { making = null; } };
  const brand = o => { const x = making; if (x === null) throw new TE('Illegal constructor'); making = null; W['Object.setPrototypeOf'](x, null); apply(wmSet, D, [o, x]); };

  // Peticiones sin acabar, por numero (las de `watchPosition` devuelven el suyo).
  const reqs = new MapC();
  let count = 0, next = 1;
  const upd = () => N.busy(count > 0);
  const forget = id => { if (apply(mDel, reqs, [id])) { count--; upd(); } };

  const plain = x => ({ latitude: x.latitude, longitude: x.longitude, altitude: x.altitude, accuracy: x.accuracy, altitudeAccuracy: x.altitudeAccuracy, heading: x.heading, speed: x.speed });

  class GeolocationCoordinates {
    constructor() { brand(this); }
    get latitude() { return own(this, 'coords').latitude; }
    get longitude() { return own(this, 'coords').longitude; }
    get altitude() { return own(this, 'coords').altitude; }
    get accuracy() { return own(this, 'coords').accuracy; }
    get altitudeAccuracy() { return own(this, 'coords').altitudeAccuracy; }
    get heading() { return own(this, 'coords').heading; }
    get speed() { return own(this, 'coords').speed; }
    toJSON() { return plain(own(this, 'coords')); }
  }

  class GeolocationPosition {
    constructor() { brand(this); }
    get coords() { return own(this, 'position').coords; }
    get timestamp() { return own(this, 'position').timestamp; }
    toJSON() {
      const x = own(this, 'position');
      return { timestamp: x.timestamp, coords: plain(x.values) };
    }
  }

  class GeolocationPositionError {
    constructor() { brand(this); }
    get code() { return own(this, 'error').code; }
    get message() { return own(this, 'error').message; }
  }
  const CODES = ['PERMISSION_DENIED', 'POSITION_UNAVAILABLE', 'TIMEOUT'];
  for (let i = 0; i < 3; i++) {
    dp(GeolocationPositionError, CODES[i], { value: i + 1, enumerable: true });
    dp(GeolocationPositionError.prototype, CODES[i], { value: i + 1, enumerable: true });
  }

  const failure = method => "Failed to execute '" + method + "' on 'Geolocation': ";
  // [Clamp] unsigned long: NaN es 0, se acota y se redondea al par mas cercano.
  const clamp = v => {
    const n = NumberC(v);
    if (!(n > 0)) return 0;
    if (n >= 4294967295) return 4294967295;
    let r = trunc(n);
    const rest = n - r;
    if (rest > 0.5 || (rest === 0.5 && r % 2 === 1)) r++;
    return r;
  };

  const request = (method, args, watch) => {
    const n = args.length;
    if (n < 1) throw new TE(failure(method) + '1 argument required, but only 0 present.');
    const success = args[0], error = n > 1 ? args[1] : undefined, options = n > 2 ? args[2] : undefined;
    if (typeof success !== 'function') throw new TE(failure(method) + "parameter 1 is not of type 'Function'.");
    if (error !== undefined && error !== null && typeof error !== 'function') throw new TE(failure(method) + "parameter 2 is not of type 'Function'.");
    let high = false, maximumAge = 0, timeout = 4294967295;
    if (options !== undefined && options !== null) {
      if (typeof options !== 'object' && typeof options !== 'function') throw new TE(failure(method) + "The provided value is not of type 'PositionOptions'.");
      high = !!options.enableHighAccuracy;
      let v = options.maximumAge;
      if (v !== undefined) maximumAge = clamp(v);
      v = options.timeout;
      if (v !== undefined) timeout = clamp(v);
    }
    // Como Chrome, el documento de un marco quitado no pide ni avisa.
    if (N.gone()) return 0;
    const id = next++;
    const r = { __proto__: null, watch, success, error: typeof error === 'function' ? error : null, timeout, maximumAge, waiting: true };
    // Mas peticiones de las que admite el navegador: no salen, y fallan como las demas.
    const room = count < 64;
    apply(mSet, reqs, [id, r]);
    count++;
    upd();
    if (room) N.locate(id, high, watch, maximumAge);
    else { r.watch = false; N.fail(id); }
    return id;
  };

  class Geolocation {
    constructor() { brand(this); }
    getCurrentPosition(successCallback) {
      own(this, 'geolocation');
      request('getCurrentPosition', arguments, false);
    }
    watchPosition(successCallback) {
      own(this, 'geolocation');
      return request('watchPosition', arguments, true);
    }
    clearWatch(watchID) {
      own(this, 'geolocation');
      if (arguments.length < 1) throw new TE(failure('clearWatch') + '1 argument required, but only 0 present.');
      const id = NumberC(watchID) >>> 0;
      const r = apply(mGet, reqs, [id]);
      if (r === undefined || !r.watch) return;
      forget(id);
      N.stop(id);
    }
  }

  const expire = id => {
    const r = apply(mGet, reqs, [id]);
    if (r === undefined || !r.waiting) return;
    r.waiting = false;
    if (!r.watch) {
      forget(id);
      N.stop(id);
    }
    if (r.error !== null) apply(r.error, undefined, [build(GeolocationPositionError, { kind: 'error', code: 3, message: 'Timeout expired' })]);
  };

  const CLASSES = [Geolocation, GeolocationCoordinates, GeolocationPosition, GeolocationPositionError];
  const NAMES = ['Geolocation', 'GeolocationCoordinates', 'GeolocationPosition', 'GeolocationPositionError'];
  for (let i = 0; i < 4; i++) dp(CLASSES[i].prototype, tagSym, { value: NAMES[i], configurable: true });

  return {
    Geolocation,
    GeolocationCoordinates,
    GeolocationPosition,
    GeolocationPositionError,
    geolocation: build(Geolocation, { kind: 'geolocation' }),
    // Concedida: desde ahora corre el plazo de la primera posicion.
    locating(id) {
      const r = apply(mGet, reqs, [id]);
      if (r === undefined || !r.waiting || r.timeout === 4294967295) return;
      // Sin plazo y sin admitir una guardada, ninguna posicion llega a tiempo.
      if (r.timeout === 0 && r.maximumAge === 0) expire(id);
      else N.deadline(id, r.timeout);
    },
    expire,
    position(id, latitude, longitude, altitude, accuracy, altitudeAccuracy, heading, speed, timestamp) {
      const r = apply(mGet, reqs, [id]);
      if (r === undefined) return;
      r.waiting = false;
      if (!r.watch) forget(id);
      const values = { kind: 'coords', latitude, longitude, altitude, accuracy, altitudeAccuracy, heading, speed };
      const coords = build(GeolocationCoordinates, values);
      apply(r.success, undefined, [build(GeolocationPosition, { kind: 'position', coords, values, timestamp })]);
    },
    failed(id, code, message) {
      const r = apply(mGet, reqs, [id]);
      if (r === undefined) return;
      r.waiting = false;
      // Sin permiso se acaban tambien las que vigilan.
      if (!r.watch || code === 1) forget(id);
      if (r.error !== null) apply(r.error, undefined, [build(GeolocationPositionError, { kind: 'error', code, message })]);
    },
  };
});
