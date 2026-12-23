// API JS de WebAssembly (WebIDL) sobre las nativas de wasm.rs. Corre al crear el realm, antes que la
// pagina: captura los intrinsecos que usa para que la pagina no pueda cambiar su comportamiento. Las
// nativas devuelven los errores como cadenas con prefijo (C, L, R, G, T) y propagan tal cual los valores
// lanzados por JS y las interrupciones.
(N, ran) => {
  'use strict';
  const O = Object, create = O.create, freeze = O.freeze, gopd = O.getOwnPropertyDescriptor, setProto = O.setPrototypeOf, rawDefine = O.defineProperty;
  // El cuerpo corre cuando ya ha corrido la pagina: el descriptor no hereda lo que ella ponga en
  // `Object.prototype`.
  const defProp = (o, k, d) => rawDefine(o, k, setProto(d, null));
  const apply = Reflect.apply, construct = Reflect.construct, isArray = Array.isArray;
  const WM = WeakMap, wmGet = WM.prototype.get, wmSet = WM.prototype.set;
  const MapC = Map, mapGet = MapC.prototype.get, mapSet = MapC.prototype.set;
  const BigIntC = BigInt, asIntN = BigInt.asIntN, asUintN = BigInt.asUintN;
  const NumberC = Number, StringC = String, trunc = Math.trunc, isNaNC = NumberC.isNaN;
  const PromiseC = Promise, pThen = PromiseC.prototype.then;
  const ErrorC = Error, TypeErrorC = TypeError, RangeErrorC = RangeError;
  const iterSym = Symbol.iterator, tagSym = Symbol.toStringTag;
  const objToString = O.prototype.toString;
  const strSplit = StringC.prototype.split, strTrim = StringC.prototype.trim, strLower = StringC.prototype.toLowerCase, strIncludes = StringC.prototype.includes;
  const strSlice = StringC.prototype.slice;
  // Los datos internos (arrays de las nativas, registros) se leen siempre por indice o propiedad propia:
  // nada de desestructurar, `...` ni `for of`, que pasan por intrinsecos que la pagina puede cambiar.

  // Lo demas, al primer uso de `WebAssembly` (o al recibir un modulo): antes solo se toma lo de
  // fabrica.
  const build = () => {
  const H = new WM();
  const brand = (o) => (o !== null && (typeof o === 'object' || typeof o === 'function')) ? apply(wmGet, H, [o]) : undefined;
  const mark = (o, rec) => { setProto(rec, null); apply(wmSet, H, [o, rec]); return o; };
  // Argumento `i` de una lista de argumentos: los que faltan son `undefined`, no lo que haya en
  // Array.prototype.
  const arg = (a, i) => i < a.length ? a[i] : undefined;
  const isObject = (v) => v !== null && (typeof v === 'object' || typeof v === 'function');
  function push(a, v) { defProp(a, a.length, { __proto__: null, value: v, writable: true, enumerable: true, configurable: true }); }
  function list(it) {
    const out = [];
    const iter = it[iterSym]();
    for (;;) { const r = iter.next(); if (r.done) break; push(out, r.value); }
    return out;
  }

  // ---------- errores ----------
  function nativeError(name) {
    const C = { [name]: function (message, options) { return construct(ErrorC, [message, options], new.target || C); } }[name];
    setProto(C, ErrorC);
    const P = create(ErrorC.prototype);
    defProp(P, 'constructor', { value: C, writable: true, configurable: true });
    defProp(P, 'name', { value: name, writable: true, configurable: true });
    defProp(P, 'message', { value: '', writable: true, configurable: true });
    defProp(C, 'prototype', { value: P, writable: false, enumerable: false, configurable: false });
    defProp(C, 'length', { value: 1, configurable: true });
    return C;
  }
  const CompileError = nativeError('CompileError');
  const LinkError = nativeError('LinkError');
  const RuntimeError = nativeError('RuntimeError');
  function fail(s) {
    const m = apply(strSlice, s, [2]);
    switch (s[0]) {
      case 'C': return new CompileError(m);
      case 'L': return new LinkError(m);
      case 'R': return new RuntimeError(m);
      case 'G': return new RangeErrorC(m);
      default: return new TypeErrorC(m);
    }
  }
  const check = (r) => { if (typeof r === 'string') throw fail(r); return r; };

  // ---------- conversiones ----------
  function enforce(v, what, max) {
    // ToNumber de WebIDL: un BigInt es un TypeError.
    let n = +v;
    if (isNaNC(n) || n === Infinity || n === -Infinity) throw new TypeErrorC(what + ' must be convertible to a valid number');
    n = trunc(n);
    if (n < 0 || n > (max === undefined ? 4294967295 : max)) throw new TypeErrorC(what + ' must be in the unsigned long range');
    return n + 0;
  }
  // JS -> WebAssembly en `flat` segun el codigo (i, I, f, F, v, x).
  function into(c, v, flat) {
    switch (c) {
      case 'i': push(flat, v | 0); return;
      case 'I': { const b = asIntN(64, v); push(flat, NumberC(asUintN(32, b))); push(flat, NumberC(asUintN(32, b >> 32n))); return; }
      case 'f': case 'F': push(flat, +v); return;
      case 'v': throw new TypeErrorC('type incompatibility when transforming from/to JS');
      default: push(flat, v);
    }
  }
  // WebAssembly -> JS: valores segun los codigos desde `flat`.
  function out(codes, flat) {
    const vals = [];
    let k = 0;
    for (let i = 0; i < codes.length; i++) {
      switch (codes[i]) {
        case 'i': push(vals, flat[k++] | 0); break;
        case 'I': { const lo = flat[k++], hi = flat[k++]; push(vals, asIntN(64, (BigIntC(hi) << 32n) | BigIntC(lo))); break; }
        case 'v': throw new TypeErrorC('type incompatibility when transforming from/to JS');
        default: push(vals, flat[k++]);
      }
    }
    return vals;
  }
  const typeCode = (t) => t === 'i32' ? 'i' : t === 'i64' ? 'I' : t === 'f32' ? 'f' : t === 'f64' ? 'F' : t === 'v128' ? 'v' : 'x';
  const isRefType = (t) => typeCode(t) === 'x';
  const defaultValue = (t) => t === 'i64' ? 0n : t === 'externref' ? undefined : isRefType(t) ? null : 0;
  const VALUE_TYPES = { __proto__: null, i32: 1, i64: 1, f32: 1, f64: 1, v128: 1, externref: 1, anyfunc: 1, funcref: 1, anyref: 1, eqref: 1, i31ref: 1, structref: 1, arrayref: 1, exnref: 1 };

  // ---------- interfaces ----------
  const ns = create(O.prototype);
  defProp(ns, tagSym, { value: 'WebAssembly', configurable: true });
  function iface(name, length, ctor) {
    const F = { [name]: function (...args) {
      if (new.target === undefined) throw new TypeErrorC("WebAssembly." + name + ": Class constructor cannot be invoked without 'new'");
      let proto = new.target.prototype;
      if (!isObject(proto)) proto = F.prototype;
      return ctor(create(proto), args);
    } }[name];
    defProp(F, 'length', { value: length, configurable: true });
    const P = F.prototype;
    defProp(F, 'prototype', { writable: false, enumerable: false, configurable: false });
    defProp(P, tagSym, { value: 'WebAssembly.' + name, configurable: true });
    defProp(ns, name, { value: F, writable: true, enumerable: false, configurable: true });
    return F;
  }
  function method(target, name, length, f) {
    defProp(f, 'length', { value: length, configurable: true });
    defProp(target, name, { value: f, writable: true, enumerable: true, configurable: true });
  }
  function getter(P, name, g, s) {
    defProp(P, name, { get: g, set: s, enumerable: true, configurable: true });
  }
  const need = (v, k, what) => { const r = brand(v); if (r === undefined || r.k !== k) throw new TypeErrorC(what); return r; };

  // ---------- Module ----------
  function copyOf(bytes) {
    if (!N.isBuffer(bytes)) throw new TypeErrorC('WebAssembly.Module(): Argument 0 must be a buffer source');
    return N.copyBytes(bytes);
  }
  function newModule(obj, bytes) { return mark(obj, { k: 'M', h: check(N.compile(bytes)) }); }
  const Module = iface('Module', 1, (o, args) => {
    if (args.length < 1) throw new TypeErrorC('WebAssembly.Module(): Argument 0 must be a buffer source');
    return newModule(o, copyOf(arg(args, 0)));
  });
  method(Module, 'exports', 1, { exports(m) {
    const h = need(m, 'M', 'WebAssembly.Module.exports(): Argument 0 must be a WebAssembly.Module').h;
    const info = check(N.moduleInfo(h))[1], r = [];
    for (let i = 0; i < info.length; i++) push(r, { name: info[i][0], kind: info[i][1] });
    return r;
  } }.exports);
  method(Module, 'imports', 1, { imports(m) {
    const h = need(m, 'M', 'WebAssembly.Module.imports(): Argument 0 must be a WebAssembly.Module').h;
    const info = check(N.moduleInfo(h))[0], r = [];
    for (let i = 0; i < info.length; i++) push(r, { module: info[i][0], name: info[i][1], kind: info[i][2] });
    return r;
  } }.imports);
  method(Module, 'customSections', 2, { customSections(m, name) {
    const h = need(m, 'M', 'WebAssembly.Module.customSections(): Argument 0 must be a WebAssembly.Module').h;
    if (arguments.length < 2) throw new TypeErrorC('WebAssembly.Module.customSections(): Argument 1 is required');
    return check(N.customSections(h, StringC(name)));
  } }.customSections);
  const moduleObj = (h) => mark(create(Module.prototype), { k: 'M', h });

  // ---------- objetos por asa (siempre el mismo) ----------
  const objs = { __proto__: null, Memory: new MapC(), Table: new MapC(), Global: new MapC(), Tag: new MapC() };
  function byHandle(kind, F, k, h) {
    const m = objs[kind];
    let o = apply(mapGet, m, [h]);
    if (o === undefined) { o = mark(create(F.prototype), { k, h }); apply(mapSet, m, [h, o]); }
    return o;
  }
  const remember = (kind, o, h) => { apply(mapSet, objs[kind], [h, o]); return o; };

  // ---------- Memory ----------
  const Memory = iface('Memory', 1, (o, args) => {
    const d = arg(args, 0);
    if (!isObject(d)) throw new TypeErrorC('WebAssembly.Memory(): Argument 0 must be a memory descriptor');
    const iv = d.initial;
    const mv = d.maximum;
    if (iv === undefined) throw new TypeErrorC("WebAssembly.Memory(): Property 'initial' is required");
    const initial = enforce(iv, "WebAssembly.Memory(): Property 'initial'");
    const maximum = mv === undefined ? undefined : enforce(mv, "WebAssembly.Memory(): Property 'maximum'");
    // `shared` exige maximo. Como Chrome, la memoria es compartida tambien sin aislamiento de origen
    // cruzado (lo que no puede es salir del hilo).
    const shared = !!d.shared;
    if (shared && maximum === undefined) throw new TypeErrorC("WebAssembly.Memory(): Property 'maximum': If shared is true, maximum property should be defined.");
    if (initial > 65536) throw new RangeErrorC("WebAssembly.Memory(): Property 'initial': value " + initial + ' is above the upper bound 65536');
    if (maximum !== undefined && maximum > 65536) throw new RangeErrorC("WebAssembly.Memory(): Property 'maximum': value " + maximum + ' is above the upper bound 65536');
    if (maximum !== undefined && maximum < initial) throw new RangeErrorC("WebAssembly.Memory(): Property 'maximum': value " + maximum + ' is below the lower bound ' + initial);
    const h = check(N.memNew(initial, maximum, shared));
    return remember('Memory', mark(o, { k: 'Mem', h }), h);
  });
  const memH = (m, what) => need(m, 'Mem', 'WebAssembly.Memory.' + what + ': Receiver is not a WebAssembly.Memory').h;
  method(Memory.prototype, 'grow', 1, { grow(delta) {
    const h = memH(this, 'grow()');
    const d = enforce(delta, 'WebAssembly.Memory.grow(): Argument 0');
    return check(N.memGrow(h, d));
  } }.grow);
  getter(Memory.prototype, 'buffer', gopd({ get buffer() { return check(N.memBuffer(memH(this, 'buffer'))); } }, 'buffer').get, undefined);

  // ---------- Table ----------
  const Table = iface('Table', 1, (o, args) => {
    const d = arg(args, 0);
    if (!isObject(d)) throw new TypeErrorC('WebAssembly.Table(): Argument 0 must be a table descriptor');
    const ev = d.element;
    const iv = d.initial;
    const mv = d.maximum;
    const element = StringC(ev);
    if (!(element === 'anyfunc' || element === 'funcref' || element === 'externref' || element === 'anyref' || element === 'eqref' || element === 'i31ref' || element === 'structref' || element === 'arrayref')) {
      throw new TypeErrorC("WebAssembly.Table(): Descriptor property 'element' must be a WebAssembly reference type");
    }
    if (iv === undefined) throw new TypeErrorC("WebAssembly.Table(): Property 'initial' is required");
    const initial = enforce(iv, "WebAssembly.Table(): Property 'initial'");
    const maximum = mv === undefined ? undefined : enforce(mv, "WebAssembly.Table(): Property 'maximum'");
    if (initial > 10000000) throw new RangeErrorC("WebAssembly.Table(): Property 'initial': value " + initial + ' is above the upper bound 10000000');
    if (maximum !== undefined && maximum < initial) throw new RangeErrorC("WebAssembly.Table(): Property 'maximum': value " + maximum + ' is below the lower bound ' + initial);
    const v = args.length > 1 ? arg(args, 1) : defaultValue(element);
    const h = check(N.tabNew(element, initial, maximum, [v]));
    return remember('Table', mark(o, { k: 'Tab', h }), h);
  });
  const tabH = (t, what) => need(t, 'Tab', 'WebAssembly.Table.' + what + ': Receiver is not a WebAssembly.Table').h;
  getter(Table.prototype, 'length', gopd({ get length() { return check(N.tabInfo(tabH(this, 'length')))[0]; } }, 'length').get, undefined);
  method(Table.prototype, 'get', 1, { get(index) {
    const h = tabH(this, 'get()');
    const i = enforce(index, 'WebAssembly.Table.get(): Argument 0');
    return check(N.tabGet(h, i))[0];
  } }.get);
  method(Table.prototype, 'set', 1, { set(index, value) {
    const h = tabH(this, 'set()');
    const i = enforce(index, 'WebAssembly.Table.set(): Argument 0');
    const v = arguments.length > 1 ? value : defaultValue(check(N.tabInfo(h))[1]);
    check(N.tabSet(h, i, [v]));
  } }.set);
  method(Table.prototype, 'grow', 1, { grow(delta, value) {
    const h = tabH(this, 'grow()');
    const d = enforce(delta, 'WebAssembly.Table.grow(): Argument 0');
    const v = arguments.length > 1 ? value : defaultValue(check(N.tabInfo(h))[1]);
    return check(N.tabGrow(h, d, [v]));
  } }.grow);

  // ---------- Global ----------
  const Global = iface('Global', 1, (o, args) => {
    const d = arg(args, 0);
    if (!isObject(d)) throw new TypeErrorC('WebAssembly.Global(): Argument 0 must be a global descriptor');
    const mutable = !!d.mutable;
    const type = StringC(d.value);
    if (!(type in VALUE_TYPES)) throw new TypeErrorC("WebAssembly.Global(): Descriptor property 'value' must be a WebAssembly type");
    if (type === 'v128') throw new TypeErrorC('WebAssembly.Global(): Descriptor property \'value\' must not be v128');
    const v = args.length > 1 && arg(args, 1) !== undefined ? arg(args, 1) : defaultValue(type);
    const flat = [];
    into(typeCode(type), v, flat);
    const h = check(N.globNew(type, mutable, flat));
    return remember('Global', mark(o, { k: 'Glob', h }), h);
  });
  const globH = (g, what) => need(g, 'Glob', 'WebAssembly.Global.' + what + ': Receiver is not a WebAssembly.Global').h;
  function globalValue(h) {
    const t = check(N.globType(h));
    return out(t[0], check(N.globGet(h)))[0];
  }
  getter(Global.prototype, 'value',
    gopd({ get value() { return globalValue(globH(this, 'value')); } }, 'value').get,
    gopd({ set value(v) {
      const h = globH(this, 'value');
      if (arguments.length < 1) throw new TypeErrorC('WebAssembly.Global.value: Argument 0 is required');
      const t = check(N.globType(h));
      if (!t[1]) throw new TypeErrorC("WebAssembly.Global.value: Can't set the value of an immutable global.");
      const flat = [];
      into(t[0], v, flat);
      check(N.globSet(h, flat));
    } }, 'value').set);
  method(Global.prototype, 'valueOf', 0, { valueOf() { return globalValue(globH(this, 'valueOf()')); } }.valueOf);

  // ---------- Tag y Exception ----------
  const Tag = iface('Tag', 1, (o, args) => {
    const d = arg(args, 0);
    if (!isObject(d)) throw new TypeErrorC('WebAssembly.Tag(): Argument 0 must be a tag type');
    const ps = d.parameters;
    if (!isObject(ps)) throw new TypeErrorC("WebAssembly.Tag(): Argument 0 must be a tag type with 'parameters'");
    const names = list(ps);
    for (let i = 0; i < names.length; i++) { names[i] = StringC(names[i]); if (!(names[i] in VALUE_TYPES)) throw new TypeErrorC('WebAssembly.Tag(): Argument 0 parameter type at index #' + i + ' must be a value type'); }
    const h = check(N.tagNew(names));
    return remember('Tag', mark(o, { k: 'Tag', h }), h);
  });
  const Exception = iface('Exception', 2, (o, args) => {
    const t = need(arg(args, 0), 'Tag', 'WebAssembly.Exception(): Argument 0 must be a WebAssembly tag');
    if (!isObject(arg(args, 1))) throw new TypeErrorC('WebAssembly.Exception(): Argument 1 must be an iterable object');
    const payload = list(arg(args, 1));
    const sig = check(N.tagSig(t.h))[0];
    if (payload.length !== sig.length) throw new TypeErrorC('WebAssembly.Exception(): Number of exception values does not match signature length');
    const flat = [];
    for (let i = 0; i < sig.length; i++) into(sig[i], payload[i], flat);
    const opts = arg(args, 2);
    if (opts !== undefined && opts !== null && !isObject(opts)) throw new TypeErrorC('WebAssembly.Exception(): Argument 2 must be an object');
    mark(o, { k: 'Exn', e: 0, tag: t.h });
    const e = check(N.exnNew(t.h, flat, o));
    brand(o).e = e;
    if (opts && opts.traceStack) defProp(o, 'stack', { value: new ErrorC().stack, writable: true, configurable: true });
    return o;
  });
  const exnRec = (x, what) => need(x, 'Exn', 'WebAssembly.Exception.' + what + ': Receiver is not a WebAssembly.Exception');
  method(Exception.prototype, 'getArg', 2, { getArg(tag, index) {
    const r = exnRec(this, 'getArg()');
    const t = need(tag, 'Tag', 'WebAssembly.Exception.getArg(): Argument 0 must be a WebAssembly.Tag');
    const i = enforce(index, 'WebAssembly.Exception.getArg(): Argument 1');
    const info = check(N.exnInfo(r.e));
    if (info[0] !== t.h) throw new TypeErrorC('WebAssembly.Exception.getArg(): First argument does not match the exception tag');
    const vals = out(check(N.tagSig(t.h))[0], info[1]);
    if (i >= vals.length) throw new RangeErrorC('WebAssembly.Exception.getArg(): Index out of range');
    return vals[i];
  } }.getArg);
  method(Exception.prototype, 'is', 1, { is(tag) {
    const r = exnRec(this, 'is()');
    const t = need(tag, 'Tag', 'WebAssembly.Exception.is(): Argument 0 must be a WebAssembly.Tag');
    return check(N.exnInfo(r.e))[0] === t.h;
  } }.is);

  // ---------- Instance ----------
  function readImports(h, io) {
    const info = check(N.moduleInfo(h))[0];
    if (info.length > 0 && io === undefined) throw new TypeErrorC('WebAssembly.Instance(): Imports argument must be present and must be an object');
    if (io !== undefined && !isObject(io)) throw new TypeErrorC('WebAssembly.Instance(): Argument 1 must be an object');
    const items = [];
    for (let i = 0; i < info.length; i++) {
      const e = info[i];
      const mod = e[0], name = e[1], kind = e[2], type = e[3], mutable = e[4];
      const o = io[mod];
      if (!isObject(o)) throw new TypeErrorC('WebAssembly.Instance(): Import #' + i + ' "' + mod + '": module is not an object or function');
      const v = o[name];
      const r = brand(v);
      switch (kind) {
        case 'function':
          if (typeof v !== 'function') throw new LinkError('WebAssembly.Instance(): Import #' + i + ' "' + mod + '" "' + name + '": function import requires a callable');
          push(items, v);
          break;
        case 'global':
          if (r !== undefined && r.k === 'Glob') { push(items, r.h); break; }
          if (mutable) throw new LinkError('WebAssembly.Instance(): Import #' + i + ' "' + mod + '" "' + name + '": imported mutable global must be a WebAssembly.Global object');
          if (type === 'i64' && typeof v !== 'bigint') throw new LinkError('WebAssembly.Instance(): Import #' + i + ' "' + mod + '" "' + name + '": global import must be a BigInt');
          if (type === 'v128') throw new LinkError('WebAssembly.Instance(): Import #' + i + ' "' + mod + '" "' + name + '": global import of type v128');
          if ((type === 'i32' || type === 'f32' || type === 'f64') && typeof v !== 'number') throw new LinkError('WebAssembly.Instance(): Import #' + i + ' "' + mod + '" "' + name + '": global import must be a number');
          {
            const flat = [];
            into(typeCode(type), v, flat);
            push(items, check(N.globNew(type, false, flat, [h, i])));
          }
          break;
        case 'memory':
          if (r === undefined || r.k !== 'Mem') throw new LinkError('WebAssembly.Instance(): Import #' + i + ' "' + mod + '" "' + name + '": memory import must be a WebAssembly.Memory object');
          push(items, r.h);
          break;
        case 'table':
          if (r === undefined || r.k !== 'Tab') throw new LinkError('WebAssembly.Instance(): Import #' + i + ' "' + mod + '" "' + name + '": table import requires a WebAssembly.Table');
          push(items, r.h);
          break;
        default:
          if (r === undefined || r.k !== 'Tag') throw new LinkError('WebAssembly.Instance(): Import #' + i + ' "' + mod + '" "' + name + '": tag import requires a WebAssembly.Tag');
          push(items, r.h);
      }
    }
    return items;
  }
  function instantiateCore(h, items, obj) {
    const r = check(N.instantiate(h, items));
    const ex = create(null);
    const list_ = r[1];
    for (let i = 0; i < list_.length; i++) {
      const e = list_[i];
      const name = e[0], kind = e[1], x = e[2];
      let v;
      switch (kind) {
        case 'function': v = x; break;
        case 'memory': v = byHandle('Memory', Memory, 'Mem', x); break;
        case 'table': v = byHandle('Table', Table, 'Tab', x); break;
        case 'global': v = byHandle('Global', Global, 'Glob', x); break;
        default: v = byHandle('Tag', Tag, 'Tag', x);
      }
      defProp(ex, name, { value: v, writable: true, enumerable: true, configurable: true });
    }
    freeze(ex);
    return mark(obj, { k: 'I', exports: ex });
  }
  const Instance = iface('Instance', 1, (o, args) => {
    const m = need(arg(args, 0), 'M', 'WebAssembly.Instance(): Argument 0 must be a WebAssembly.Module');
    return instantiateCore(m.h, readImports(m.h, arg(args, 1)), o);
  });
  getter(Instance.prototype, 'exports', gopd({ get exports() { return need(this, 'I', 'WebAssembly.Instance.exports: Receiver is not a WebAssembly.Instance').exports; } }, 'exports').get, undefined);

  // ---------- funciones del espacio de nombres ----------
  // `f` en una microtarea: la promesa se cumple con su resultado o se rechaza con lo que lance.
  // `then` sobre una promesa interna sin buscar su `constructor` ni `Symbol.species`, que la pagina puede
  // cambiar: con `constructor` propio indefinido, SpeciesConstructor usa %Promise%.
  const react = (p, ok) => { defProp(p, 'constructor', { __proto__: null, value: undefined }); return apply(pThen, p, [ok]); };
  const later = (f) => react(new PromiseC((r) => r(undefined)), () => f());
  method(ns, 'validate', 1, { validate(bytes) {
    if (!N.isBuffer(bytes)) throw new TypeErrorC('WebAssembly.validate(): Argument 0 must be a buffer source');
    return N.validate(bytes);
  } }.validate);
  method(ns, 'compile', 1, { compile(bytes) {
    let copy;
    try { copy = copyOf(bytes); } catch (e) { return later(() => { throw e; }); }
    return later(() => newModule(create(Module.prototype), copy));
  } }.compile);
  method(ns, 'instantiate', 1, { instantiate(source, importObject) {
    const m = brand(source);
    if (m !== undefined && m.k === 'M') {
      let items;
      try { items = readImports(m.h, importObject); } catch (e) { return later(() => { throw e; }); }
      return later(() => instantiateCore(m.h, items, create(Instance.prototype)));
    }
    let copy;
    try { copy = copyOf(source); } catch (e) { return later(() => { throw e; }); }
    return later(() => {
      const mod = newModule(create(Module.prototype), copy);
      const inst = instantiateCore(brand(mod).h, readImports(brand(mod).h, importObject), create(Instance.prototype));
      return { module: mod, instance: inst };
    });
  } }.instantiate);
  // Una respuesta: tipo CORS legible, estado correcto y `Content-Type: application/wasm`.
  function responseBytes(resp) {
    if (apply(objToString, resp, []) !== '[object Response]') throw new TypeErrorC('WebAssembly.compileStreaming(): Argument 0 must be provided and must be a Response');
    const type = resp.type;
    if (type === 'opaque' || type === 'opaqueredirect' || type === 'error') throw new TypeErrorC('WebAssembly.compileStreaming(): Response is not CORS-same-origin');
    const ct = resp.headers.get('Content-Type');
    const essence = ct === null ? '' : apply(strLower, apply(strTrim, apply(strSplit, ct, [';'])[0], []), []);
    if (essence !== 'application/wasm') throw new TypeErrorC("WebAssembly.compileStreaming(): Incorrect response MIME type. Expected 'application/wasm'.");
    if (!resp.ok) throw new TypeErrorC('WebAssembly.compileStreaming(): HTTP status code is not ok');
    return resp.arrayBuffer();
  }
  const compileStreaming = (source) => react(react(new PromiseC((r) => r(source)), responseBytes), (buf) => newModule(create(Module.prototype), copyOf(buf)));
  method(ns, 'compileStreaming', 1, { compileStreaming(source) { return compileStreaming(source); } }.compileStreaming);
  method(ns, 'instantiateStreaming', 1, { instantiateStreaming(source, importObject) {
    return react(compileStreaming(source), (mod) => ({ module: mod, instance: instantiateCore(brand(mod).h, readImports(brand(mod).h, importObject), create(Instance.prototype)) }));
  } }.instantiateStreaming);
  defProp(ns, 'CompileError', { value: CompileError, writable: true, enumerable: false, configurable: true });
  defProp(ns, 'LinkError', { value: LinkError, writable: true, enumerable: false, configurable: true });
  defProp(ns, 'RuntimeError', { value: RuntimeError, writable: true, enumerable: false, configurable: true });
  defProp(ns, 'JSTag', { value: byHandle('Tag', Tag, 'Tag', N.jsTag), writable: false, enumerable: true, configurable: true });

  // ---------- ayudantes para wasm.rs ----------
  // Llama a una importacion de JS con argumentos planos; devuelve los resultados planos.
  function callImport(f, params, results, flat) {
    if (apply(strIncludes, params, ['v']) || apply(strIncludes, results, ['v'])) throw new TypeErrorC('type incompatibility when transforming from/to JS');
    const args = out(params, flat);
    const ret = apply(f, undefined, args);
    const r = [];
    if (results.length === 1) into(results[0], ret, r);
    else if (results.length > 1) {
      if (!isObject(ret)) throw new TypeErrorC('multi-return value must be iterable');
      const vals = list(ret);
      if (vals.length !== results.length) throw new TypeErrorC('multi-return length mismatch');
      for (let i = 0; i < results.length; i++) into(results[i], vals[i], r);
    }
    return r;
  }
  // Envoltorio de una funcion exportada: no es constructor, `name` es su indice y `length` sus parametros.
  function wrapFunc(fh, name, params, results) {
    const f = { [name]: (...args) => {
      if (apply(strIncludes, params, ['v']) || apply(strIncludes, results, ['v'])) throw new TypeErrorC('type incompatibility when transforming from/to JS');
      const flat = [];
      for (let i = 0; i < params.length; i++) into(params[i], i < args.length ? args[i] : undefined, flat);
      const vals = out(results, check(N.call(fh, flat)));
      return vals.length === 0 ? undefined : vals.length === 1 ? vals[0] : vals;
    } }[name];
    defProp(f, 'length', { value: params.length, configurable: true });
    return f;
  }
  // Objeto opaco de GC: sin prototipo y congelado.
  const wrapGc = () => freeze(create(null));
  const wrapExn = (e) => mark(create(Exception.prototype), { k: 'Exn', e });
  N.setHelpers(callImport, wrapFunc, wrapGc, wrapExn);
  // Clonado estructurado (postMessage a un worker, structuredClone): `Module` y `Memory` por su asa.
  N.setShare((o) => { const r = brand(o); return r !== undefined && (r.k === 'M' || r.k === 'Mem') ? [r.k, r.h] : undefined; },
    (k, h) => k === 'M' ? moduleObj(h) : byHandle('Memory', Memory, 'Mem', h));
  ran('wasm');
  return ns;
  };
  let made;
  return () => made || (made = build());
}
