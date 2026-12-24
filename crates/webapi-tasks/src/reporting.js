// `ReportingObserver`, `ReportBody` y `CSPViolationReportBody` (Reporting API). Los informes son
// los de la CSP del documento; los guarda `lib.rs` y aqui llegan por `deliver` o, los anteriores,
// al observar con `buffered`.
(N, W, ran) => {
  'use strict';
  const apply = W['Reflect.apply'], create = W['Object.create'];
  const dp = (o, k, d) => W['Object.defineProperty'](o, k, W['Object.setPrototypeOf'](d, null));
  const setProto = W['Object.setPrototypeOf'], TE = W.TypeError, StringC = W.String, splice = W['Array.splice'];
  const WM = W.WeakMap, wmGet = W['WeakMap.get'], wmSet = W['WeakMap.set'];
  const toStringTag = W.Symbol.toStringTag, iteratorKey = W.Symbol.iterator;
  const nil = () => setProto([], null);
  const put = (list, v) => dp(list, list.length, { value: v, writable: true, enumerable: true, configurable: true });
  const isObject = v => v !== null && (typeof v === 'object' || typeof v === 'function');

  // Informes pendientes de un observador, como mucho.
  const MAX_QUEUE = 100;
  const data = new WM(), bodies = new WM(), observers = new WM();
  const read = (map, that) => {
    const x = isObject(that) ? apply(wmGet, map, [that]) : undefined;
    if (x === undefined) throw new TE('Illegal invocation');
    return x;
  };

  class ReportBody {
    constructor() { throw new TE("Failed to construct 'ReportBody': Illegal constructor"); }
    toJSON() {
      read(bodies, this);
      return {};
    }
  }
  const FIELDS = setProto(['sourceFile', 'lineNumber', 'columnNumber', 'documentURL', 'referrer', 'blockedURL', 'effectiveDirective', 'originalPolicy', 'sample', 'disposition', 'statusCode'], null);
  class CSPViolationReportBody extends ReportBody {
    get documentURL() { return read(bodies, this).documentURL; }
    get referrer() { return read(bodies, this).referrer; }
    get blockedURL() { return read(bodies, this).blockedURL; }
    get effectiveDirective() { return read(bodies, this).effectiveDirective; }
    get originalPolicy() { return read(bodies, this).originalPolicy; }
    get sourceFile() { return read(bodies, this).sourceFile; }
    get sample() { return read(bodies, this).sample; }
    get disposition() { return read(bodies, this).disposition; }
    get statusCode() { return read(bodies, this).statusCode; }
    get lineNumber() { return read(bodies, this).lineNumber; }
    get columnNumber() { return read(bodies, this).columnNumber; }
    toJSON() {
      const x = read(bodies, this), out = {};
      for (let i = 0; i < FIELDS.length; i++) dp(out, FIELDS[i], { value: x[FIELDS[i]], writable: true, enumerable: true, configurable: true });
      return out;
    }
  }
  // La interfaz de un informe no es global.
  class Report {
    get type() { return read(data, this).type; }
    get url() { return read(data, this).url; }
    get body() { return read(data, this).body; }
    toJSON() {
      const x = read(data, this);
      return { type: x.type, url: x.url, body: x.body };
    }
  }
  const made = record => {
    const body = create(CSPViolationReportBody.prototype);
    apply(wmSet, bodies, [body, record.body]);
    const report = create(Report.prototype);
    apply(wmSet, data, [report, { __proto__: null, type: record.type, url: record.url, body }]);
    return report;
  };

  // Los observadores que estan observando.
  let active = nil();
  const take = x => {
    const out = [];
    for (let i = 0; i < x.queue.length; i++) put(out, x.queue[i]);
    x.queue = nil();
    return out;
  };
  const push = (x, record) => {
    if (x.types !== null) {
      let wanted = false;
      for (let i = 0; i < x.types.length; i++) wanted = wanted || x.types[i] === record.type;
      if (!wanted) return;
    }
    if (x.queue.length >= MAX_QUEUE) return;
    put(x.queue, made(record));
    if (x.queue.length !== 1) return;
    N.queue(1, () => {
      if (x.queue.length === 0) return;
      const reports = take(x);
      try {
        apply(x.callback, x.face, [reports, x.face]);
      } catch (error) {
        N.report(error);
      }
    }, 0);
  };
  const deliver = record => {
    for (let i = 0; i < active.length; i++) push(active[i], record);
  };

  const fail = why => new TE("Failed to construct 'ReportingObserver': " + why);
  class ReportingObserver {
    constructor(callback, options = undefined) {
      if (arguments.length < 1) throw fail('1 argument required, but only 0 present.');
      if (typeof callback !== 'function') throw fail("parameter 1 is not of type 'Function'.");
      if (options !== undefined && options !== null && !isObject(options)) throw fail("The provided value is not of type 'ReportingObserverOptions'.");
      let buffered = false, types = null;
      if (options !== undefined && options !== null) {
        buffered = !!options.buffered;
        const list = options.types;
        if (list !== undefined) {
          if (!isObject(list) || typeof list[iteratorKey] !== 'function') throw fail("Failed to read the 'types' property from 'ReportingObserverOptions': The provided value cannot be converted to a sequence.");
          const wanted = nil();
          for (const t of list) put(wanted, StringC(t));
          // Una lista vacia es como no darla.
          if (wanted.length !== 0) types = wanted;
        }
      }
      apply(wmSet, observers, [this, { __proto__: null, face: this, callback, buffered, types, queue: nil() }]);
    }
    observe() {
      const x = read(observers, this);
      for (let i = 0; i < active.length; i++) if (active[i] === x) return;
      put(active, x);
      if (!x.buffered) return;
      x.buffered = false;
      const held = N.reports();
      for (let i = 0; i < held.length; i++) push(x, held[i]);
    }
    disconnect() {
      const x = read(observers, this);
      for (let i = 0; i < active.length; i++) {
        if (active[i] === x) {
          apply(splice, active, [i, 1]);
          return;
        }
      }
    }
    takeRecords() {
      return take(read(observers, this));
    }
  }

  const tag = (C, name) => dp(C.prototype, toStringTag, { value: name, configurable: true });
  tag(ReportingObserver, 'ReportingObserver');
  tag(ReportBody, 'ReportBody');
  tag(CSPViolationReportBody, 'CSPViolationReportBody');
  tag(Report, 'Report');
  const classes = { __proto__: null, ReportingObserver, ReportBody, CSPViolationReportBody, Report };
  ran('reporting', classes);
  return { __proto__: null, ReportingObserver, ReportBody, CSPViolationReportBody, deliver };
}
