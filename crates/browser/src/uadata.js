// `navigator.userAgentData` (User-Agent Client Hints) con datos reducidos y genericos. El navegador
// lo pasa como preludio de cada realm (ventanas, marcos y workers) solo con `--client-hints`, y lo
// llama con los datos: `{ brands: [[marca, version mayor, version completa]], platform, platformVersion,
// architecture, bitness, uaFullVersion }`. Como en Chrome, solo existe en contextos seguros: el
// motor solo ejecuta el preludio en ellos.
(d) => {
  'use strict';
  const g = globalThis;
  const navs = [g.Navigator, g.WorkerNavigator].filter(n => typeof n === 'function');
  if (!navs.length) return;
  const freeze = Object.freeze, P = Promise;
  const list = full => freeze(d.brands.map(b => freeze({ brand: b[0], version: full ? b[2] : b[1] })));
  const HIGH = {
    architecture: () => d.architecture,
    bitness: () => d.bitness,
    formFactors: () => freeze(['Desktop']),
    fullVersionList: () => list(true),
    model: () => '',
    platformVersion: () => d.platformVersion,
    uaFullVersion: () => d.uaFullVersion,
    wow64: () => false,
  };
  const mine = new WeakSet();
  const check = o => { if (!mine.has(o)) throw new TypeError('Illegal invocation'); };
  class NavigatorUAData {
    constructor() { throw new TypeError('Illegal constructor'); }
    get brands() { check(this); return list(false); }
    get mobile() { check(this); return false; }
    get platform() { check(this); return d.platform; }
    getHighEntropyValues(hints) {
      try {
        check(this);
        const out = { brands: list(false), mobile: false, platform: d.platform };
        for (const h of hints) { const k = String(h); if (Object.hasOwn(HIGH, k)) out[k] = HIGH[k](); }
        return P.resolve(out);
      } catch (e) { return P.reject(e); }
    }
    toJSON() { check(this); return { brands: list(false), mobile: false, platform: d.platform }; }
  }
  Object.defineProperty(NavigatorUAData.prototype, Symbol.toStringTag, { value: 'NavigatorUAData', configurable: true });
  const ua = Object.create(NavigatorUAData.prototype);
  mine.add(ua);
  Object.defineProperty(g, 'NavigatorUAData', { value: NavigatorUAData, writable: true, configurable: true });
  const get = Object.getOwnPropertyDescriptor({ get userAgentData() { return ua; } }, 'userAgentData').get;
  for (const n of navs) Object.defineProperty(n.prototype, 'userAgentData', { get, enumerable: true, configurable: true });
}
