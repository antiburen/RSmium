//! Modulos ES a traves de la API publica: el anfitrion es un mapa de fuentes en memoria.
#![forbid(unsafe_code)]

use rsm_js::{DynamicImport, JsError, Limits, ModuleId, Rooted, Runtime, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

type Pending = Rc<RefCell<Vec<(DynamicImport, Rooted)>>>;

struct Host {
    rt: Runtime,
    files: HashMap<String, String>,
    known: HashMap<String, ModuleId>,
    pending: Pending,
}

impl Host {
    fn new(files: &[(&str, &str)]) -> Host {
        let mut rt = Runtime::new(Limits::default());
        rt.eval("var log = []", "inicio.js").unwrap();
        let pending = Pending::default();
        let p = pending.clone();
        rt.set_dynamic_import_hook(move |rt, d| {
            let root = rt.root(d.promise);
            p.borrow_mut().push((d, root));
        });
        rt.set_import_meta_hook(|rt, _, meta| {
            let v = rt.string("app:meta").unwrap();
            rt.set_property(meta, "url", v).unwrap();
        });
        Host { rt, files: files.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect(), known: HashMap::new(), pending }
    }
    fn one(&mut self, name: &str) -> Result<ModuleId, JsError> {
        if let Some(&m) = self.known.get(name) {
            return Ok(m);
        }
        let text = self.files.get(name).cloned().unwrap_or_else(|| panic!("falta {name}"));
        let m = if name.ends_with(".json") { self.rt.compile_json_module(&text, name)? } else { self.rt.compile_module(&text, name)? };
        self.known.insert(name.into(), m);
        Ok(m)
    }
    fn load(&mut self, name: &str) -> Result<ModuleId, JsError> {
        let root = self.one(name)?;
        let mut todo = vec![root];
        let mut seen = std::collections::HashSet::from([root]);
        while let Some(m) = todo.pop() {
            for (i, r) in self.rt.module_requests(m).into_iter().enumerate() {
                let d = self.one(&r.specifier)?;
                self.rt.set_module_dependency(m, i, d);
                if seen.insert(d) {
                    todo.push(d);
                }
            }
        }
        Ok(root)
    }
    fn drain(&mut self) {
        loop {
            self.rt.run_microtasks().unwrap();
            let list = std::mem::take(&mut *self.pending.borrow_mut());
            if list.is_empty() {
                return;
            }
            for (d, p) in list {
                let m =
                    if self.files.contains_key(&d.specifier) { self.load(&d.specifier).map_err(|e| e.value) } else { Err(self.rt.string("sin red").unwrap()) };
                let p = p.get(&self.rt);
                self.rt.finish_dynamic_import(p, m).unwrap();
            }
        }
    }
    fn run(&mut self, name: &str) -> Result<(), JsError> {
        let m = self.load(name)?;
        self.rt.link_module(m)?;
        let p = self.rt.evaluate_module(m)?;
        let p = self.rt.root(p);
        let v = p.get(&self.rt);
        self.rt.on_settled(v, |_, _| {});
        self.drain();
        match self.rt.promise_state(p.get(&self.rt)) {
            Some(Ok(_)) => Ok(()),
            Some(Err(e)) => Err(self.rt.to_js_error(e)),
            None => panic!("modulo pendiente"),
        }
    }
    fn log(&mut self) -> String {
        let v = self.rt.eval("log.join()", "log.js").unwrap();
        self.rt.value_to_string(v).unwrap()
    }
}

fn run(files: &[(&str, &str)]) -> String {
    let mut h = Host::new(files);
    h.run("main").unwrap();
    h.log()
}
fn fails(files: &[(&str, &str)]) -> JsError {
    Host::new(files).run("main").unwrap_err()
}

#[test]
fn live_bindings() {
    let dep = "export let n = 0; export function inc() { n++ } export { n as alias }; export default class {}";
    let main = "import C, { n, inc, alias } from 'dep'; import * as ns from 'dep';
        log.push(n); inc(); log.push(n, alias, ns.n, C.name, Object.keys(ns));
        try { n = 5 } catch (e) { log.push(e.name) }
        try { ns.n = 5 } catch (e) { log.push(e.name) }
        log.push(typeof this, Object.prototype.toString.call(ns));";
    assert_eq!(run(&[("main", main), ("dep", dep)]), "0,1,1,1,default,alias,default,inc,n,TypeError,TypeError,undefined,[object Module]");
}

#[test]
fn cycles_and_order() {
    let files = [
        ("main", "import { b, early } from 'b'; export function a() { return 'a' + typeof later } export const later = 1; log.push('main', b(), early)"),
        (
            "b",
            "import { a, later } from 'main'; import 'c'; export function b() { return a() } export let early = a.name;
               try { later } catch (e) { log.push(e.name) } log.push('b')",
        ),
        ("c", "log.push('c')"),
    ];
    assert_eq!(run(&files), "c,ReferenceError,b,main,anumber,a");
}

#[test]
fn reexports_and_namespaces() {
    let files = [
        (
            "main",
            "import * as all from 'hub'; import { inner, x, renamed, d } from 'hub';
                  log.push(Object.keys(all).join('|'), x, renamed, d, inner.x === x, inner === all.inner, 'dup' in all)",
        ),
        ("hub", "export * from 'p'; export * from 'q'; export * as inner from 'p'; export { y as renamed, default as d } from 'q'"),
        ("p", "export const x = 1; export const dup = 1; export default 'no'"),
        ("q", "export const y = 2; export const dup = 2; export default 'si'"),
    ];
    assert_eq!(run(&files), "d|inner|renamed|x|y,1,2,si,true,true,false");
}

#[test]
fn link_errors() {
    let e = fails(&[("main", "\n  import { nada } from 'dep'; log.push('nunca')"), ("dep", "export let algo")]);
    assert_eq!((e.name.as_str(), e.line, e.column), ("SyntaxError", 2, 12));
    assert!(e.message.contains("'dep' does not provide an export named 'nada'"), "{}", e.message);
    let e = fails(&[("main", "import { x } from 'hub'"), ("hub", "export * from 'a'; export * from 'b'"), ("a", "export let x"), ("b", "export let x")]);
    assert!(e.message.contains("conflicting star exports"), "{}", e.message);
    // Reexportacion circular sin origen.
    assert_eq!(fails(&[("main", "export { x } from 'dep'"), ("dep", "export { x } from 'main'")]).name, "SyntaxError");
    assert_eq!(fails(&[("main", "import x from 'dep' with { tipo: 'json' }"), ("dep", "")]).name, "SyntaxError");
    // Un fallo de enlazado no impide usar despues las dependencias sanas.
    let mut h =
        Host::new(&[("main", "import { nada } from 'dep'"), ("dep", "export let n = 1; log.push('dep')"), ("otro", "import { n } from 'dep'; log.push(n)")]);
    assert!(h.run("main").is_err());
    h.run("otro").unwrap();
    assert_eq!(h.log(), "dep,1");
}

#[test]
fn evaluation_errors_are_remembered() {
    let mut h = Host::new(&[("main", "import 'dep'; log.push('nunca')"), ("dep", "log.push('una vez'); throw new RangeError('x')"), ("otro", "import 'dep'")]);
    assert_eq!(h.run("main").unwrap_err().name, "RangeError");
    assert_eq!(h.run("main").unwrap_err().name, "RangeError");
    assert_eq!(h.run("otro").unwrap_err().name, "RangeError");
    assert_eq!(h.log(), "una vez");
    assert!(h.rt.take_unhandled_rejections().is_empty());
}

#[test]
fn top_level_await() {
    let files = [
        ("main", "import { v } from 'slow'; import 'sync'; log.push('main', v); for await (const x of [1, Promise.resolve(2)]) log.push(x)"),
        ("slow", "log.push('slow1'); export const v = await new Promise(r => Promise.resolve().then(() => r(7))); log.push('slow2')"),
        ("sync", "log.push('sync')"),
    ];
    assert_eq!(run(&files), "slow1,sync,slow2,main,7,1,2");
    let e = fails(&[("main", "import 'a'; log.push('nunca')"), ("a", "await 0; throw new TypeError('tarde')")]);
    assert_eq!(e.name, "TypeError");
    // Ciclo con espera.
    assert_eq!(run(&[("main", "import { x } from 'b'; export const y = 1; log.push(x)"), ("b", "import { y } from 'main'; export const x = await 5")]), "5");
}

#[test]
fn dynamic_import_and_meta() {
    let files = [
        (
            "main",
            "log.push(import.meta.url, import.meta === import.meta, Object.getPrototypeOf(import.meta));
                  const ns = await import('dep'); log.push(ns.default, (await import('dep')) === ns);
                  for (const s of ['roto', 'ausente', 'lanza']) await import(s).catch(e => log.push(e.name ?? e));
                  import('dep', { with: { type: 1 } }).catch(e => log.push(e.name)); import({ toString() { throw 9 } }).catch(e => log.push(e))",
        ),
        ("dep", "export default 42"),
        ("roto", "let let"),
        ("lanza", "throw new URIError"),
    ];
    assert_eq!(run(&files), "app:meta,true,,42,true,SyntaxError,sin red,URIError,TypeError,9");
    // Desde un script clasico, tambien a traves de `eval` y `Function`.
    let mut h = Host::new(&[("dep", "export let x = 3")]);
    let seen: Rc<RefCell<Vec<String>>> = Rc::default();
    let s = seen.clone();
    let pending = h.pending.clone();
    h.rt.set_dynamic_import_hook(move |rt, d| {
        assert!(d.module.is_none());
        s.borrow_mut().push(d.referrer.clone());
        let root = rt.root(d.promise);
        pending.borrow_mut().push((d, root));
    });
    h.rt.eval("import('dep').then(n => log.push(n.x)); eval(\"import('dep')\"); Function(\"import('dep')\")(); (0, eval)(\"import('dep')\")", "clasico.js")
        .unwrap();
    h.drain();
    assert_eq!(h.log(), "3");
    assert_eq!(*seen.borrow(), ["clasico.js"; 4]);
}

#[test]
fn json_modules() {
    let files = [("main", "import d, { default as e } from 'a.json' with { type: 'json' }; log.push(d.k[1], d === e)"), ("a.json", "{\"k\": [1, 2]}")];
    assert_eq!(run(&files), "2,true");
    assert_eq!(fails(&[("main", "import d from 'a.json' with { type: 'json' }"), ("a.json", "{k}")]).name, "SyntaxError");
    let mut rt = Runtime::new(Limits::default());
    let m = rt.compile_module("import a from 'x' with { type: 'json' };\nimport 'x'; import b from 'x'", "m").unwrap();
    let r: Vec<_> = rt.module_requests(m).into_iter().map(|r| (r.specifier, r.module_type, r.line)).collect();
    assert_eq!(r, [("x".to_string(), Some("json".to_string()), 1), ("x".to_string(), None, 2)]);
}

/// Los fuentes grandes aplazan la compilacion de sus funciones: deben ver las mismas celdas.
#[test]
fn lazy_functions_in_modules() {
    let pad = "/* relleno para superar el tamano minimo de la compilacion aplazada ............................ */\n".repeat(60);
    let dep = format!(
        "{pad}export let n = 1; export function set(v) {{ {} n = v; return () => {{ {} return [n, import.meta.url, typeof await0].join('-') }} }} let await0 = 1;",
        pad, pad
    );
    let main = format!(
        "{pad}import {{ n, set }} from 'dep'; const local = 'l'; function f() {{ {pad} return local + n }} log.push(f()); const g = set(2); log.push(f(), g()); eval('log.push(local + n)')"
    );
    assert_eq!(run(&[("main", &main), ("dep", &dep)]), "l1,l2,2-app:meta-number,l2");
}

#[test]
fn deep_graphs_do_not_recurse() {
    const N: usize = 20_000;
    let mut rt = Runtime::new(Limits::default());
    let last = rt.compile_module("export const fin = 'fin'", "fin").unwrap();
    let (mut prev, first) = (last, rt.compile_module("export * from 'x'; export * as ns from 'x'", "0").unwrap());
    for _ in 0..N {
        let m = rt.compile_module("export * from 'x'", "m").unwrap();
        rt.set_module_dependency(m, 0, prev);
        prev = m;
    }
    rt.set_module_dependency(first, 0, prev);
    rt.link_module(first).unwrap();
    let p = rt.evaluate_module(first).unwrap();
    assert!(matches!(rt.promise_state(p), Some(Ok(_))));
    let ns = rt.module_namespace(first).unwrap();
    let v = rt.get_property(ns, "fin").unwrap();
    assert_eq!(rt.value_to_string(v).unwrap(), "fin");
}

#[test]
fn survives_gc_and_misuse() {
    let mut h = Host::new(&[
        ("main", "import * as d from 'dep'; export { d }; export const f = () => d.k.join(); await 0; log.push(f())"),
        ("dep", "export const k = ['a', 'b' + 'c']"),
    ]);
    h.rt.set_gc_stress(true);
    h.run("main").unwrap();
    h.rt.set_gc_stress(false);
    h.rt.collect_garbage();
    let m = h.known["main"];
    let ns = h.rt.module_namespace(m).unwrap();
    let f = h.rt.get_property(ns, "f").unwrap();
    let v = h.rt.call_function(f, Value::UNDEFINED, &[]).unwrap();
    assert_eq!(h.rt.value_to_string(v).unwrap(), "a,bc");
    assert_eq!(h.log(), "a,bc");
    // Sin dependencias o sin enlazar: errores, no panicos.
    let m = h.rt.compile_module("import 'nada'", "x").unwrap();
    assert!(h.rt.evaluate_module(m).is_err());
    assert!(h.rt.module_namespace(m).is_err());
    assert_eq!(h.rt.link_module(m).unwrap_err().name, "TypeError");
    // Una interrupcion deja el modulo fallido.
    let m = h.rt.compile_module("for (;;);", "bucle").unwrap();
    h.rt.link_module(m).unwrap();
    h.rt.set_time_budget(Some(std::time::Duration::from_millis(20)));
    assert_eq!(h.rt.evaluate_module(m).unwrap_err().kind, rsm_js::ErrorKind::Timeout);
    let p = h.rt.evaluate_module(m).unwrap();
    assert!(matches!(h.rt.promise_state(p), Some(Err(_))));
}

#[test]
fn each_realm_gets_its_own_module_hooks() {
    let mut rt = Runtime::new(Limits::default());
    let main = rt.current_realm();
    let other = rt.create_realm().unwrap();
    let third = rt.create_realm().unwrap();
    let asked = Rc::new(RefCell::new(Vec::new()));
    for (realm, name) in [(main, "principal"), (other, "marco")] {
        rt.enter_realm(realm).unwrap();
        let a = asked.clone();
        rt.set_dynamic_import_hook(move |_, d| a.borrow_mut().push(format!("{name}:{}", d.specifier)));
    }
    rt.enter_realm(main).unwrap();
    let g = rt.realm_global(other).unwrap();
    let mg = rt.global_object();
    rt.set_property(mg, "marco", g).unwrap();
    let t = rt.realm_global(third).unwrap();
    rt.set_property(mg, "tercero", t).unwrap();
    // Cada `import()` llega a quien puso el enganche en el realm del codigo que lo escribe, lo
    // llame quien lo llame; un realm sin el suyo usa el primero que se puso.
    rt.eval("marco.eval(\"(function () { import('./a'); })\")(); import('./b'); tercero.eval(\"import('./c')\"); marco.eval(\"import('./d')\")", "quien.js")
        .unwrap();
    assert_eq!(asked.borrow().join(","), "marco:./a,principal:./b,principal:./c,marco:./d");
}
