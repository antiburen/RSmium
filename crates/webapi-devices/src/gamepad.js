// Mandos sobre las primitivas de `pads.rs` (N). El navegador no dice nada de ningun mando hasta
// que el usuario pulsa un boton con la pagina a la vista; lo que dice llega a `update`.
// `W` son las funciones de fabrica (`originals.rs`): se carga cuando la pagina ya ha corrido.
(function (N, W) {
  'use strict';
  const dp = (o, k, d) => W['Object.defineProperty'](o, k, W['Object.setPrototypeOf'](d, null)), apply = W['Reflect.apply'];
  const setProto = W['Object.setPrototypeOf'], freeze = W['Object.freeze'];
  const TE = W.TypeError, NumberC = W.Number, StringC = W.String, DOMEx = W.DOMException, PromiseC = W.Promise, EventC = W.Event;
  const WM = W.WeakMap, wmGet = W['WeakMap.get'], wmSet = W['WeakMap.set'];
  const tagSym = W.Symbol.toStringTag;
  const reject = W['Promise.reject'], resolve = W['Promise.resolve'];

  const D = new WM();
  const data = o => o !== null && typeof o === 'object' ? apply(wmGet, D, [o]) : undefined;
  const own = (o, kind) => { const x = data(o); if (x === undefined || x.kind !== kind) throw new TE('Illegal invocation'); return x; };
  const bind = (o, x) => { setProto(x, null); apply(wmSet, D, [o, x]); };
  let making = null;
  const build = (C, x) => { making = x; try { return new C(); } finally { making = null; } };
  const brand = o => { const x = making; if (x === null) throw new TE('Illegal constructor'); making = null; bind(o, x); };

  class Gamepad {
    constructor() { brand(this); }
    get id() { own(this, 'pad'); return 'Xbox 360 Controller (XInput STANDARD GAMEPAD)'; }
    get index() { return own(this, 'pad').index; }
    get connected() { return own(this, 'pad').connected; }
    get timestamp() { return own(this, 'pad').timestamp; }
    get mapping() { own(this, 'pad'); return 'standard'; }
    get axes() { return own(this, 'pad').axes; }
    get buttons() { return own(this, 'pad').buttons; }
    get vibrationActuator() { return own(this, 'pad').actuator; }
  }

  class GamepadButton {
    constructor() { brand(this); }
    get pressed() { return own(this, 'button').value > 30 / 255; }
    get touched() { return own(this, 'button').value > 0; }
    get value() { return own(this, 'button').value; }
  }

  const eventFailure = "Failed to construct 'GamepadEvent': ";
  class GamepadEvent extends EventC {
    constructor(type) {
      if (arguments.length < 1) throw new TE(eventFailure + '1 argument required, but only 0 present.');
      const init = arguments.length > 1 ? arguments[1] : undefined;
      if (init !== undefined && init !== null && typeof init !== 'object' && typeof init !== 'function') throw new TE(eventFailure + "The provided value is not of type 'GamepadEventInit'.");
      super(type, init);
      let gamepad = init === undefined || init === null ? null : init.gamepad;
      if (gamepad === undefined) gamepad = null;
      if (gamepad !== null && (data(gamepad) === undefined || data(gamepad).kind !== 'pad')) throw new TE(eventFailure + "Failed to read the 'gamepad' property from 'GamepadEventInit': Failed to convert value to 'Gamepad'.");
      bind(this, { kind: 'event', gamepad });
    }
    get gamepad() { return own(this, 'event').gamepad; }
  }

  const playing = 'playEffect', failure = "Failed to execute 'playEffect' on 'GamepadHapticActuator': ";
  const EFFECTS = freeze(['dual-rumble']);

  // El efecto en curso de `a` acaba con `result`.
  const finish = (a, result) => {
    const done = a.done;
    if (done === null) return;
    a.done = null;
    done(result);
  };

  class GamepadHapticActuator {
    constructor() { brand(this); }
    get effects() { own(this, 'actuator'); return EFFECTS; }
    get type() { own(this, 'actuator'); return 'dual-rumble'; }
    playEffect(type, params) {
      let a, delay, duration, strong, weak;
      try {
        a = own(this, 'actuator');
        if (arguments.length < 2) throw new TE(failure + '2 arguments required, but only ' + arguments.length + ' present.');
        const t = StringC(type);
        if (t !== 'dual-rumble' && t !== 'trigger-rumble') throw new TE(failure + "The provided value '" + t + "' is not a valid enum value of type GamepadHapticEffectType.");
        if (params !== undefined && params !== null && typeof params !== 'object' && typeof params !== 'function') throw new TE(failure + "The provided value is not of type 'GamepadEffectParameters'.");
        const member = k => {
          const v = params === undefined || params === null ? undefined : params[k];
          if (v === undefined) return 0;
          const n = NumberC(v);
          if (n - n !== 0) throw new TE(failure + "Failed to read the '" + k + "' property from 'GamepadEffectParameters': The provided double value is non-finite.");
          return n;
        };
        duration = member('duration');
        delay = member('startDelay');
        strong = member('strongMagnitude');
        weak = member('weakMagnitude');
        if (t === 'trigger-rumble') throw new DOMEx(failure + 'The effect type is not supported.', 'NotSupportedError');
        if (!(duration >= 0 && delay >= 0 && duration + delay <= 5000 && strong >= 0 && strong <= 1 && weak >= 0 && weak <= 1)) throw new TE(failure + 'Invalid effect parameters.');
      } catch (e) {
        return apply(reject, PromiseC, [e]);
      }
      return new PromiseC(done => {
        finish(a, 'preempted');
        a.done = done;
        const serial = ++a.serial;
        N.rumble(a.index, delay, duration, strong, weak);
        N.later(delay + duration, () => { if (a.serial === serial) finish(a, 'complete'); });
      });
    }
    reset() {
      let a;
      try { a = own(this, 'actuator'); } catch (e) { return apply(reject, PromiseC, [e]); }
      finish(a, 'preempted');
      a.serial++;
      N.rumble(a.index, 0, 0, 0, 0);
      return apply(resolve, PromiseC, ['complete']);
    }
  }

  const CLASSES = [Gamepad, GamepadButton, GamepadEvent, GamepadHapticActuator];
  const NAMES = ['Gamepad', 'GamepadButton', 'GamepadEvent', 'GamepadHapticActuator'];
  for (let i = 0; i < 4; i++) dp(CLASSES[i].prototype, tagSym, { value: NAMES[i], configurable: true });

  // Los mandos conectados, por puesto. Cada uno conserva sus objetos mientras siga conectado.
  const slots = [null, null, null, null];
  const records = [null, null, null, null];

  const fire = (type, gamepad) => {
    // De confianza: lo crea el navegador, no el constructor que la pagina podria cambiar.
    const ev = N.trusted(type);
    setProto(ev, GamepadEvent.prototype);
    bind(ev, { kind: 'event', gamepad });
    N.dispatch(ev);
  };

  return {
    Gamepad,
    GamepadButton,
    GamepadEvent,
    GamepadHapticActuator,
    list() {
      return [slots[0], slots[1], slots[2], slots[3], null, null, null, null];
    },
    // `values` son los botones y despues los cuatro ejes; sin ellos, el puesto quedo vacio.
    update(index, timestamp, values) {
      let r = records[index];
      if (values === undefined) {
        if (r === null) return;
        const pad = slots[index];
        r.connected = false;
        r.actuatorData.serial++;
        finish(r.actuatorData, 'preempted');
        slots[index] = records[index] = null;
        fire('gamepaddisconnected', pad);
        return;
      }
      const count = values.length - 4;
      const fresh = r === null;
      if (fresh) {
        const actuatorData = { kind: 'actuator', index, done: null, serial: 0 };
        // Definidos, no asignados: asignar llamaria a lo que la pagina ponga en `Object.prototype`.
        const buttons = [], states = [];
        const add = (list, i, value) => dp(list, i, { value, writable: true, enumerable: true, configurable: true });
        for (let i = 0; i < count; i++) {
          add(states, i, { kind: 'button', value: values[i] });
          add(buttons, i, build(GamepadButton, states[i]));
        }
        r = { kind: 'pad', index, connected: true, timestamp, buttons: freeze(buttons), states, axes: null, actuator: build(GamepadHapticActuator, actuatorData), actuatorData };
        slots[index] = build(Gamepad, r);
        records[index] = r;
      }
      r.timestamp = timestamp;
      for (let i = 0; i < count; i++) r.states[i].value = values[i];
      r.axes = freeze([values[count], values[count + 1], values[count + 2], values[count + 3]]);
      if (fresh) fire('gamepadconnected', slots[index]);
    },
  };
});
