//! Pruebas del analizador: programas validos, errores tempranos y entradas hostiles.

use crate::parser::{Goal, parse};

fn check(src: &str, goal: Goal) -> Result<(), String> {
    let u: Vec<u16> = src.encode_utf16().collect();
    parse(&u, &goal, false, 500).map(|_| ()).map_err(|e| e.msg)
}
fn ok(src: &str) {
    if let Err(e) = check(src, Goal::Script) {
        panic!("deberia analizarse: {src}\n  {e}");
    }
}
fn bad(src: &str) {
    assert!(check(src, Goal::Script).is_err(), "deberia fallar: {src}");
}
fn ok_mod(src: &str) {
    if let Err(e) = check(src, Goal::Module) {
        panic!("deberia analizarse como modulo: {src}\n  {e}");
    }
}
fn bad_mod(src: &str) {
    assert!(check(src, Goal::Module).is_err(), "deberia fallar como modulo: {src}");
}

#[test]
fn sentencias_y_expresiones() {
    for s in [
        "var a = 1, b; let c = [1, , 2, ...a]; const d = {a, b: 2, [c]: 3, ...a, get x() { return 1 }, set x(v) {}};",
        "if (a) b; else if (c) d; else e;",
        "for (var i = 0; i < 10; i++) {} for (const k in o) ; for (let [a, b] of m) ; for (;;) break;",
        "l1: for (;;) { l2: while (1) { continue l1; } break l1; } do x++; while (x < 5)",
        "switch (x) { case 1: case 2: f(); break; default: g() }",
        "try { a() } catch { b() } finally { c() } try {} catch ({message}) {}",
        "function f(a, b = 1, {c, d: [e]} = {}, ...rest) { return a + b }",
        "function* g() { yield; yield 1; yield* g(); const yielded = yield yield 2; }",
        "async function h() { await 1; for await (const x of y) ; } async () => await 1; async x => x;",
        "class A extends B { #p = 1; static s = 2; static #q; constructor() { super(); } get v() { return this.#p }\n static { this.z = 1 } #m() {} static async *gen() {} 'str'() {} 42() {} [k]() {} }",
        "a?.b?.[c]?.(d); a ?? b; a ||= b; a &&= c; a ??= d; a **= 2; x = a ? b : c ? d : e;",
        "`a${b}c${`nested ${d}`}` ; tag`x\\u{zz}${1}`; /ab+c/gi.test(s); a = b / c / d; x = /[/]/;",
        "({a, b: [c = 1, ...d], ...e} = f); [a, b] = [b, a]; (a) = 1; [a.b, c[d]] = e;",
        "var f = (a, b) => a + b, g = ({a}, [b]) => {}, h = () => ({}); (x, y, ...z) => 0;",
        "x = 0x1F + 0o17 + 0b11 + 1_000 + .5 + 1e3 + 10n + 0xFFn; y = 'a\\n\\x41\\u0042\\u{1F600}';",
        "function k() { return new.target } new A; new A.B(); new (f())(); new new X()();",
        "a\n++b\nc\n--d; var e = 1\nvar f = 2\n;[1].x; return_ = 1; let\nz = 1;",
        "var let_ = 1; var async = 1; async\nfunction q() {} var of, get, set, static_, yield_; yield = 1; await = 2; let = 3;",
        "x = a in b; for (var i = (1 in o); i;) break; label: function lf() {} if (a) function g2() {}",
        "<!-- comentario html\nx = 1;\n--> otro\n/* c */ y = 2 // fin",
        "x = function fact(n) { return n ? n * fact(n - 1) : 1 }; delete a.b; typeof a; void 0; (-a) ** 2 || 0;",
        "with (o) { p = 1 } eval('1'); arguments => 1; 010 + 08; 'use\\x20strict'; debugger;",
        "o = { async *m() {}, async n() {}, *g() {}, get: 1, set: 2, async: 3, static: 4, await: 5, new: 6, if: 7 }; o.if.class.new;",
        "a = b ? (c, d) => e : f; a = (b, c) ? d : e; (a, b); ((a)); (a) => (b) => c;",
        "#!shebang\nx",
    ] {
        ok(s);
    }
    ok("#!/usr/bin/env x\nvar a;");
}

#[test]
fn errores_tempranos() {
    for s in [
        "var 1a;",
        "let a; let a;",
        "let a; var a;",
        "const a;",
        "function f() { 'use strict'; with (a) {} }",
        "'use strict'; var eval;",
        "'use strict'; x = 010;",
        "'use strict'; delete x;",
        "'use strict'; function f(a, a) {}",
        "'use strict'; var yield;",
        "function f(a = 1) { 'use strict' }",
        "(a, a) => 1",
        "break;",
        "continue;",
        "x: x: ;",
        "return 1",
        "a => {}()",
        "1 = 2",
        "a++ = 1",
        "++a++",
        "({a: 1} = 1)",
        "({a = 1})",
        "[...a, b] = c",
        "[...a,] = c",
        "class A { constructor() {} constructor() {} }",
        "class A { constructor() { super() } }",
        "class A extends B { foo() { super() } }",
        "class A { #a; #a }",
        "class A { foo() { this.#b } }",
        "class A { get constructor() {} }",
        "class A { static prototype() {} }",
        "function f() { super.x }",
        "new.target",
        "function* g() { var yield; }",
        "function* g(a = yield) {}",
        "async function f() { var await; }",
        "async function f(a = await 1) {}",
        "for (let a, b of c) ;",
        "for (let a = 1 of c) ;",
        "for (let let of x) ;",
        "if (1) let\n[a] = 1",
        "while (1) function f() {}",
        "if (1) class C {}",
        "a ?? b || c",
        "-a ** 2",
        "a?.b`x`",
        "new a?.b()",
        "a?.b = 1",
        "`${a`",
        "'abc",
        "/a",
        "/(/",
        "/a/gg",
        "x = {get a(b) {}}",
        "x = {set a() {}}",
        "try {}",
        "try {} catch (a) { let a }",
        "switch (1) { default: default: }",
        "import x from 'y'",
        "export var a",
        "await 1; var await",
        "1_",
        "1__0",
        "0x",
        "3in x",
        "\\u0061wait: 1; class X { static { await } }",
        "var \\u{76}ar",
        "v\\u0061r a",
        "({ a: 1, async\nf() {} })",
        "async (a, ...b, c) => 1",
        "(...a, b) => 1",
        "(a\n) \n=> 1; ()\n=> 1",
        "function f() { break }",
        "a: { continue a; }",
        "({ __proto__: 1, __proto__: 2 })",
        "let [a, a] = [];",
        "class A extends B { constructor() { (super)() } }",
        "'use strict'; arguments = 1",
        "function f(...a = []) {}",
        "({a}) = 1",
        "'use strict'; yield => 1",
    ] {
        bad(s);
    }
}

#[test]
fn modulos() {
    ok_mod("import a, {b, c as d, default as e, 'str' as f} from 'm'; import * as ns from 'n'; import 'side';");
    ok_mod("export var a = 1; export let b; export const c = 2; export function f() {} export class K {} export {a as z};");
    ok_mod("export default function () {} export * from 'm'; export * as q from 'm'; export {x, y as default2} from 'm';");
    ok_mod("export default class {}");
    ok_mod("export default 1 + 1; await 1; import.meta.url; import('x').then(f);");
    bad_mod("export {nope};");
    bad_mod("export var a; export {a};");
    bad_mod("import a from 'm'; let a;");
    bad_mod("{ import a from 'm' }");
    bad_mod("var await;");
    bad_mod("with (a) {}");
    bad_mod("export default 1; export default 2;");
    bad_mod("<!-- x");
}

#[test]
fn asi() {
    ok("a = b\n(c)");
    ok("a\n;b");
    ok("x\n++\ny");
    ok("if (a) b\nelse c");
    ok("do x; while (0) y");
    ok("var a = 1\nvar b = a\n++b");
    bad("a b");
    bad("if (a) b else c");
    bad("for (a; b\n) ;");
    bad("throw\nx");
    bad("x = a++\n++\nb c");
}

#[test]
fn entradas_hostiles() {
    let deep = format!("{}1{}", "(".repeat(100_000), ")".repeat(100_000));
    let e = check(&deep, Goal::Script).unwrap_err();
    assert!(e.contains("nesting"), "{e}");
    for (a, b) in [
        ("[", "]"),
        ("{a:", "}"),
        ("f(", ")"),
        ("!", ""),
        ("a=", ""),
        ("{", "}"),
        ("x?", ":0"),
        ("new ", ""),
        ("`${", "}`"),
        ("()=>", ""),
        ("function f(){", "}"),
        ("class A{m(){", "}}"),
        ("if(1)", ""),
        ("a+(", ")"),
        ("[...", "]"),
        ("({a:", "}=0)"),
    ] {
        let s = format!("{}1{}", a.repeat(100_000), b.repeat(100_000));
        assert!(check(&s, Goal::Script).is_err(), "{a}");
    }
    let s = format!("x = {}1;", "1 + ".repeat(200_000));
    ok(&s);
    let s = format!("x = {}0;", "a ? b : ".repeat(100_000));
    ok(&s);
    let s = format!("{}x;", "if (a) b; else ".repeat(100_000));
    ok(&s);
    let s = format!("x = a{};", ".b".repeat(200_000));
    ok(&s);
    let s = format!("x = [{}];", "1,".repeat(300_000));
    ok(&s);
    let s = format!("/{}a{}/", "(".repeat(5000), ")".repeat(5000));
    bad(&s);
    // Bytes arbitrarios: no debe entrar en panico.
    let mut seed = 12345u32;
    for _ in 0..300 {
        let v: Vec<u16> = (0..200)
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let c = (seed >> 16) as u16;
                if c & 3 == 0 { c } else { b" (){}[]`'\"\\/=+-*<>!?.:;,#$abc019\n"[(c % 33) as usize] as u16 }
            })
            .collect();
        let _ = parse(&v, &Goal::Script, false, 500);
        let _ = parse(&v, &Goal::Module, false, 500);
    }
}
