//! Integrados recientes: ayudantes de iterador, metodos de `Set`, `getOrInsert`,
//! `Math.sumPrecise`, `RegExp.escape`, `JSON.rawJSON` y compania.
#![forbid(unsafe_code)]

mod common;
use common::{check, ev_in, runtime};

#[test]
fn iteradores() {
    check(&[
        ("[1,2,3,4].values().map(x => x * 2).filter(x => x > 2).take(2).toArray().join()", "4,6"),
        ("[1,2,3].values().drop(1).flatMap(x => [x, -x]).toArray().join()", "2,-2,3,-3"),
        ("[1,2,3].values().reduce((a, b) => a + b) + ' ' + [1,2,3].values().some(x => x > 2) + [1].values().join('-') + ''", "6 true1"),
        ("[1,2].values().join(';') + [1,null,2].values().join() + [1,2,3].values().includes(1, 1)", "1;21,,2false"),
        ("Iterator.concat([1], new Set([2, 3]), []).toArray().join()", "1,2,3"),
        ("JSON.stringify(Iterator.zip([[1,2],[3,4,5]]).toArray())", "[[1,3],[2,4]]"),
        ("JSON.stringify(Iterator.zipKeyed({a: [1], b: [2, 3]}, {mode: 'longest', padding: {a: 0}}).toArray())", "[{\"a\":1,\"b\":2},{\"a\":0,\"b\":3}]"),
        ("try { Iterator.zip([[1,2],[3]], {mode: 'strict'}).toArray() } catch (e) { e.name }", "TypeError"),
        ("try { Iterator.zip([1]) } catch (e) { e.message }", "1 is not iterable"),
        ("Iterator.from({next() { return {done: true} }}).toArray().length", "0"),
        ("class X extends Iterator { next() { return {done: true} } } new X().map(x => x).toArray().length + String(new X())", "0[object Iterator]"),
        ("try { new Iterator() } catch (e) { e.name }", "TypeError"),
        (
            "['take', 'drop'].map(m => { try { [].values()[m](2 ** 53) } catch (e) { return e.name } }) + [2 ** 53 - 1, Infinity].map(n => [1].values().includes(1, n)).join()",
            "RangeError,RangeErrorfalse,false",
        ),
        ("try { [1].values().includes(1, 2 ** 53) } catch (e) { e.name }", "RangeError"),
        // Cerrar el ayudante cierra el origen una sola vez, haya empezado o no.
        (
            "var n = 0; var src = Iterator.from({next() { return {value: 1} }, return() { n++; return {} }}); \
             var a = src.map(x => x); a.return(); a.return(); var b = src.take(5); b.next(); b.return(); b.next().done + '' + n",
            "true2",
        ),
        ("var h = [1,2].values().map(x => h.next()); try { h.next() } catch (e) { e.name }", "TypeError"),
        ("var o = Object.create(Iterator.prototype); o.constructor = 1; o.constructor + Object.keys(o).join()", "1constructor"),
    ]);
}

#[test]
fn conjuntos() {
    check(&[
        ("[...new Set([1,2]).union(new Set([2,3]))].join()", "1,2,3"),
        ("[...new Set([1,2,3]).intersection(new Set([3,1]))] + '|' + [...new Set([1,2,3]).intersection(new Set([3,1,5,6]))]", "3,1|1,3"),
        ("[...new Set([1,2,3]).difference(new Set([2]))] + '|' + [...new Set([1,2]).symmetricDifference(new Map([[2,0],[3,0]]))]", "1,3|1,3"),
        (
            "new Set([1]).isSubsetOf(new Set([1,2])) + '' + new Set([1,2]).isSupersetOf(new Set([1])) + new Set([1]).isDisjointFrom(new Set([2]))",
            "truetruetrue",
        ),
        // `has` cambia el conjunto mientras se recorre: se ve lo que hay en cada momento.
        (
            "var s = new Set([1,2]), seen = []; s.isSubsetOf({size: 10, keys() {}, has(x) { seen.push(x); if (x == 1) { s.delete(2); s.add(3) } return true }}); seen.join()",
            "1,3",
        ),
        ("var s = new Set([1,2,3]); [...s.intersection({size: 10, keys() {}, has(x) { if (x == 1) { s.clear(); s.add(4) } return true }})].join()", "1,4"),
        // `has` borra y anade cientos: el recorrido no se descoloca.
        (
            "var s = new Set([0]); var k = 0; s.isDisjointFrom({size: 1e9, keys() {}, has(x) { if (x < 500) { s.delete(x); s.add(x + 1) } k++; return false }}); k + ':' + [...s]",
            "501:500",
        ),
        ("var s = new Set([1]); try { s.union({size: -1}) } catch (e) { e.name + e.message }", "RangeError'-1' is an invalid size"),
        ("try { new Set().union([1]) } catch (e) { e.name }", "TypeError"),
        ("try { Set.prototype.union.call(new Map(), new Set()) } catch (e) { e.name }", "TypeError"),
    ]);
}

#[test]
fn get_or_insert() {
    check(&[
        ("var m = new Map(); m.getOrInsert('a', 1) + m.getOrInsert('a', 2) + m.getOrInsertComputed('b', k => k + '!') + m.size", "2b!2"),
        ("var m = new Map(); m.getOrInsertComputed(-0, k => Object.is(k, 0)) + '' + m.getOrInsert(0, 5)", "truetrue"),
        ("var m = new Map(); m.getOrInsertComputed(1, () => { m.set(1, 'a'); return 'b' }); [...m].join()", "1,b"),
        ("var w = new WeakMap(), k = {}; w.getOrInsert(k, 1) + w.getOrInsertComputed(k, () => 2) + w.getOrInsertComputed({}, () => 3)", "5"),
        ("var w = new WeakMap(), k = {}; w.getOrInsertComputed(k, () => { w.set(k, 1); return 2 }) + w.get(k)", "4"),
        ("try { new WeakMap().getOrInsert(1, 2) } catch (e) { e.name }", "TypeError"),
        ("try { new Map().getOrInsertComputed(1, 2) } catch (e) { e.name }", "TypeError"),
    ]);
}

#[test]
fn matematicas_promesas_errores_y_escape() {
    check(&[
        ("Math.sumPrecise([1e20, 0.1, -1e20]) + ' ' + Object.is(Math.sumPrecise([]), -0) + ' ' + Math.sumPrecise([1e308, 1e308, -1e308])", "0.1 true 1e+308"),
        ("Math.sumPrecise([Infinity, -Infinity]) + ' ' + Math.sumPrecise(new Set([0.1, 0.2, 0.3]))", "NaN 0.6"),
        (
            "var closed = false; var it = {[Symbol.iterator]() { return this }, next() { return {value: '1'} }, return() { closed = true; return {} }}; try { Math.sumPrecise(it) } catch (e) { e.name + closed }",
            "TypeErrortrue",
        ),
        ("Math.f16round(1.337) + ' ' + Math.f16round(65520) + ' ' + Math.f16round('2')", "1.3369140625 Infinity 2"),
        ("RegExp.escape('a.b c-d\\n1foo_,')", "\\x61\\.b\\x20c\\x2dd\\n1foo_\\x2c"),
        ("RegExp.escape('/\\u2028\\ufeff\\ud800\\u{1F600}\\u00e9')", "\\/\\u2028\\ufeff\\ud800\u{1F600}\u{e9}"),
        ("new RegExp('^' + RegExp.escape('1+1=(2)?') + '$').test('1+1=(2)?')", "true"),
        ("try { RegExp.escape(1) } catch (e) { e.name }", "TypeError"),
        ("'123'.match(/(2)/); RegExp.$1 = 5; RegExp.lastMatch = 6; RegExp.$1 + RegExp.lastMatch", "22"),
        ("Object.getOwnPropertyDescriptor(RegExp, '$&').set.name", "set $&"),
        (
            "Error.isError(new TypeError()) + '' + Error.isError(new AggregateError([])) + Error.isError(Object.create(Error.prototype)) + Error.isError(new Proxy(new Error(), {}))",
            "truetruefalsefalse",
        ),
        ("typeof Intl.Locale.supportedLocalesOf + typeof Intl.Collator.supportedLocalesOf", "undefinedfunction"),
    ]);
    let mut rt = runtime();
    ev_in(
        &mut rt,
        "var out = []; Promise.try((a, b) => a + b, 1, 2).then(v => out.push(v)); \
         Promise.try(() => { throw 'x' }).catch(e => out.push(e)); Promise.try(async () => 4).then(v => out.push(v));",
    );
    rt.run_microtasks().expect("microtareas");
    assert_eq!(ev_in(&mut rt, "out.join()"), "3,x,4");
    // Como `Promise.resolve`: una promesa de la misma clase no se envuelve, y `f` corre antes de
    // construir la nueva.
    assert_eq!(ev_in(&mut rt, "var p = Promise.resolve(); Promise.try(() => p) === p"), "true");
    assert_eq!(
        ev_in(
            &mut rt,
            "var log = []; class L extends Promise { constructor(f) { log.push('ctor'); super(f) } } L.try(() => { log.push('f'); return 1 }); log.join()"
        ),
        "f,ctor"
    );
    assert_eq!(
        ev_in(
            &mut rt,
            "class P extends Promise { constructor(f) { super((res, rej) => f(() => { throw 'res' }, rej)) } } try { P.try(() => 1) } catch (e) { e }"
        ),
        "res"
    );
}

#[test]
fn json_con_texto_original() {
    check(&[
        ("JSON.stringify({a: JSON.rawJSON('1.0000000000000000001'), b: [JSON.rawJSON('\"\\\\u0041\"')]})", "{\"a\":1.0000000000000000001,\"b\":[\"\\u0041\"]}"),
        (
            "var r = JSON.rawJSON(1); [Object.getOwnPropertyNames(r), Object.getPrototypeOf(r), Object.isFrozen(r), JSON.isRawJSON(r), JSON.isRawJSON({rawJSON: '1'})].join()",
            "rawJSON,,true,true,false",
        ),
        (
            "['', ' 1', '1\\n', '{}', '[1]', 'x', '1 2'].map(s => { try { JSON.rawJSON(s); return 'ok' } catch (e) { return e.name } }).join() === Array(7).fill('SyntaxError').join()",
            "true",
        ),
        (
            "var seen = []; JSON.parse('{\"n\": 12345678901234567890 , \"s\":\"\\\\u0041\", \"l\": [true,null]}', (k, v, c) => { seen.push(k + '=' + c.source); return v }); seen.join(' ')",
            "n=12345678901234567890 s=\"\\u0041\" 0=true 1=null l=undefined =undefined",
        ),
        // Un valor cambiado por el `reviver` ya no tiene texto original, ni lo que contiene.
        ("var seen = []; JSON.parse('[1,2,3]', function (k, v, c) { if (k === '0') this[1] = 9; seen.push(c.source); return v }); seen.join()", "1,,3,"),
        (
            "var seen = []; JSON.parse('[1,[2]]', function (k, v, c) { if (k === '0') this[1] = [2]; if (k !== '') seen.push(k + ':' + c.source); return v }); seen.join()",
            "0:1,0:undefined,1:undefined",
        ),
        // De una clave repetida vale la ultima.
        (
            "var seen = []; JSON.parse('{\"a\":[1,2],\"a\":{\"x\":3.0},\"b\":1,\"b\":2.0}', (k, v, c) => { if (c.source) seen.push(k + ':' + c.source); return v }); seen.join()",
            "x:3.0,b:2.0",
        ),
        ("JSON.parse('12.50', (k, v, c) => c.source)", "12.50"),
        // Cada manera de llegar al tercer argumento.
        (
            "[function () { return arguments[2].source }, (...r) => r[2].source, function (k, v) { return eval('arguments[2].source') }, \
              ((k, v, c) => c.source).bind(null), new Proxy((k, v) => v, {apply(t, self, a) { return a[2].source }}), \
              (k, {length} = 0, c) => c.source, async (k, v, c) => c, (k, v) => v, function (k, v) { return arguments.length }] \
              .map(f => String(JSON.parse('1.0', f))).join()",
            "1.0,1.0,1.0,1.0,1.0,1.0,[object Promise],1,3",
        ),
        ("try { JSON.parse('['.repeat(1000) + ']'.repeat(1000), (k, v) => v) } catch (e) { e.name }", "RangeError"),
    ]);
}

/// Con el recolector en cada reserva: los ayudantes, los conjuntos y el `source` conservan lo
/// que usan.
#[test]
fn recoleccion_en_cada_reserva() {
    let mut rt = runtime();
    rt.set_gc_stress(true);
    let src = r#"
        var out = [];
        var words = () => ['a', 'b', 'c'].values().map(x => x + x);
        out.push(Iterator.zip([words(), words().filter(x => x != 'bb')], {mode: 'longest', padding: ['p', 'q']}).map(p => p.join('')).toArray().join());
        out.push(words().flatMap(x => [x + 1, x + 2]).drop(1).take(3).toArray().join());
        out.push(Iterator.concat(words(), [{v: 'z'}]).map(x => x.v || x).join(''));
        var s = new Set(['x', 'y'].map(c => c + c));
        var other = {size: 5, has: k => k.length == 2, keys: () => ['yy', 'zz'].map(c => c + '').values()};
        out.push([...s.union(other), ...s.intersection(other), ...s.symmetricDifference(other)].join());
        out.push(JSON.parse('{"k":["s",{"t":"u"}]}', function (k, v, c) { if (k === 'k') return v; if (k === '0') this[1] = {t: 'w' + 'w'}; return c.source === undefined ? v : c.source + '' }).k.map(JSON.stringify).join());
        var m = new Map(); m.getOrInsertComputed('k' + 1, k => k + k); out.push([...m].join());
        out.join(' | ')
    "#;
    assert_eq!(ev_in(&mut rt, src), "aaaa,bbcc,ccq | aa2,bb1,bb2 | aabbccz | xx,yy,zz,xx,yy,xx,zz | \"\\\"s\\\"\",{\"t\":\"ww\"} | k1,k1k1");
}

#[test]
fn modificadores_y_nombres_repetidos() {
    check(&[
        ("/(?i:a)b/.test('Ab') + ',' + /(?i:a)b/.test('aB') + ',' + /(?-i:a)b/i.test('aB') + ',' + /(?-i:a)b/i.test('Ab')", "true,false,true,false"),
        ("/(?s:.)/.test('\\n') + ',' + /(?-s:.)/s.test('\\n') + ',' + /(?m:^a)/.test('\\na') + ',' + /(?-m:a$)/m.test('a\\n')", "true,false,true,false"),
        ("/(?i:\\b)./u.exec('\\u017f')[0].length + ',' + /\\b/u.test('\\u017f') + ',' + /(?i:[a-z])[a-z]/.exec('Aa')[0]", "1,false,Aa"),
        ("/(?i:(a))\\1/.test('aA') + ',' + /(a)(?i:\\1)/.test('aA')", "false,true"),
        ("try { new RegExp('(?ii:a)') } catch (e) { e.name }", "SyntaxError"),
        ("try { new RegExp('(?i-i:a)') } catch (e) { e.name }", "SyntaxError"),
        ("try { new RegExp('(?-:a)') } catch (e) { e.name }", "SyntaxError"),
        ("try { new RegExp('(?g:a)') } catch (e) { e.name }", "SyntaxError"),
        // El mismo nombre en alternativas distintas.
        ("const m = 'b'.match(/(?<x>a)|(?<x>b)/d); [m.groups.x, Object.keys(m.groups), m.indices.groups.x].join(';')", "b;x;0,1"),
        ("'2024-12 12/2025'.replace(/(?<y>\\d{4})-\\d\\d|\\d\\d\\/(?<y>\\d{4})/g, '$<y>')", "2024 2025"),
        ("/^(?:(?<c>a)|(?<c>b))\\k<c>$/.test('bb') + ',' + /^(?:(?<c>a)|(?<c>b))\\k<c>$/.test('ab')", "true,false"),
        ("Object.keys(/(?<y>a)(?<x>b)|(?<x>c)(?<y>d)/.exec('cd').groups).join()", "y,x"),
        ("try { new RegExp('(?<x>a)(?<x>b)') } catch (e) { e.name }", "SyntaxError"),
        ("try { new RegExp('(?<x>a)|(?<x>b)(?<x>c)') } catch (e) { e.name }", "SyntaxError"),
        ("try { new RegExp('(?:(?<x>a)|b)(?<x>c)') } catch (e) { e.name }", "SyntaxError"),
        ("try { new RegExp('(?<x>(?<x>a))') } catch (e) { e.name }", "SyntaxError"),
    ]);
}

#[test]
fn informacion_del_idioma() {
    check(&[
        (
            "const l = new Intl.Locale('en-US'); [l.getCalendars(), l.getHourCycles(), l.getNumberingSystems(), l.getCollations()].join(';')",
            "gregory;h12;latn;emoji,eor",
        ),
        (
            "JSON.stringify([new Intl.Locale('en-US').getWeekInfo(), new Intl.Locale('fa').getWeekInfo(), new Intl.Locale('hi').getWeekInfo()])",
            "[{\"firstDay\":7,\"weekend\":[6,7]},{\"firstDay\":6,\"weekend\":[5]},{\"firstDay\":7,\"weekend\":[7]}]",
        ),
        (
            "new Intl.Locale('ar-EG').getCalendars().join() + ';' + new Intl.Locale('ar').getTextInfo().direction + ';' + new Intl.Locale('es').getTextInfo().direction",
            "gregory,coptic,islamic,islamic-civil,islamic-tbla;rtl;ltr",
        ),
        ("new Intl.Locale('es-ES').getTimeZones().join() + ';' + new Intl.Locale('es').getTimeZones()", "Africa/Ceuta,Atlantic/Canary,Europe/Madrid;undefined"),
        (
            "const d = new Intl.Locale('de-u-co-phonebk-hc-h11-nu-arab-ca-buddhist'); [d.getCollations(), d.getHourCycles(), d.getNumberingSystems(), d.getCalendars()].join()",
            "phonebk,h11,arab,buddhist",
        ),
        // La region de `rg` manda sobre la de la etiqueta, y la de `sd` suple a la que falta.
        ("new Intl.Locale('en-US-u-rg-dezzzz').getHourCycles() + ',' + new Intl.Locale('en-u-sd-inka').getCalendars()", "h23,gregory,indian"),
        (
            "const f = new Intl.Locale('en', {firstDayOfWeek: 3}); f.toString() + ' ' + f.firstDayOfWeek + ' ' + f.getWeekInfo().firstDay + ' ' + new Intl.Locale('en').firstDayOfWeek",
            "en-u-fw-wed wed 3 undefined",
        ),
        ("try { new Intl.Locale('en', {firstDayOfWeek: 8}) } catch (e) { e.name }", "RangeError"),
    ]);
}

#[test]
fn formato_de_duraciones() {
    check(&[
        ("new Intl.DurationFormat('es', {style: 'long'}).format({hours: 1, minutes: 2, seconds: 3})", "1 hora, 2 minutos y 3 segundos"),
        ("new Intl.DurationFormat('es', {style: 'digital'}).format({days: 2, hours: 1, minutes: 2, seconds: 3, milliseconds: 5})", "2 d y 1:02:03,005"),
        ("new Intl.DurationFormat('en').format({hours: -1, minutes: -30})", "-1 hr, 30 min"),
        ("new Intl.DurationFormat('es', {hours: '2-digit'}).format({hours: 1, minutes: 2, seconds: 3})", "01:02:03"),
        // Sin perder precision al juntar las fracciones.
        ("new Intl.DurationFormat('en', {style: 'digital'}).format({seconds: 10000000, nanoseconds: 1})", "0:00:10000000.000000001"),
        (
            "new Intl.DurationFormat('en').formatToParts({minutes: 5}).map(p => p.type + ':' + p.value + ':' + p.unit).join('|')",
            "integer:5:minute|literal: :minute|unit:min:minute",
        ),
        ("try { new Intl.DurationFormat('en').format({}) } catch (e) { e.name }", "TypeError"),
        ("try { new Intl.DurationFormat('en').format({hours: 1, minutes: -1}) } catch (e) { e.name }", "RangeError"),
        ("try { new Intl.DurationFormat('en').format({seconds: 2 ** 53}) } catch (e) { e.name }", "RangeError"),
        ("try { new Intl.DurationFormat('en').format('PT1H') } catch (e) { e.name }", "RangeError"),
        ("try { new Intl.DurationFormat('en', {hours: 'numeric', minutes: 'long'}) } catch (e) { e.name }", "RangeError"),
        ("try { Intl.DurationFormat() } catch (e) { e.name }", "TypeError"),
    ]);
}
