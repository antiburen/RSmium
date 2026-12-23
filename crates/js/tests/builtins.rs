//! Objetos integrados: una bateria de casos por area.
#![forbid(unsafe_code)]

mod common;
use common::{check, ev_in, runtime};

#[test]
fn object_y_function() {
    check(&[
        ("Object.keys({b: 1, a: 2, 1: 3, 0: 4}).join()", "0,1,b,a"),
        ("Object.entries({a: 1}).join()", "a,1"),
        ("JSON.stringify(Object.assign({a: 1}, {b: 2}, null, {a: 3}))", "{\"a\":3,\"b\":2}"),
        ("var o = Object.create({x: 1}, {y: {value: 2, enumerable: true}}); o.x + o.y + Object.keys(o).join()", "3y"),
        ("var o = {}; Object.defineProperty(o, 'x', {get() { return 7 }}); o.x = 9; o.x", "7"),
        ("'use strict'; var o = Object.freeze({a: 1}); try { o.a = 2 } catch (e) { e.name + Object.isFrozen(o) }", "TypeErrortrue"),
        ("var o = Object.seal({a: 1}); o.a = 2; delete o.a; o.b = 1; JSON.stringify(o) + Object.isSealed(o)", "{\"a\":2}true"),
        ("Object.getOwnPropertyNames('ab').join()", "0,1,length"),
        ("JSON.stringify(Object.getOwnPropertyDescriptor({get a() { return 1 }}, 'a'))", "{\"enumerable\":true,\"configurable\":true}"),
        ("Object.getPrototypeOf([]) === Array.prototype", "true"),
        ("Object.is(NaN, NaN) + '' + Object.is(0, -0)", "truefalse"),
        ("JSON.stringify(Object.fromEntries([['a', 1], ['b', 2]]))", "{\"a\":1,\"b\":2}"),
        (
            "Object.prototype.toString.call(null) + Object.prototype.toString.call([]) + Object.prototype.toString.call(new Date(0))",
            "[object Null][object Array][object Date]",
        ),
        ("({}).hasOwnProperty.call({a: 1}, 'a') + '' + Object.hasOwn({}, 'a')", "truefalse"),
        ("JSON.stringify(Object.groupBy([1, 2, 3, 4], x => x % 2 ? 'odd' : 'even'))", "{\"odd\":[1,3],\"even\":[2,4]}"),
        ("function f(a, b) {} f.length + f.name + (function () {}).name + (() => {}).name", "2f"),
        ("var g = function () { return this.x + [].slice.call(arguments).join() }.bind({x: 'x'}, 1); g(2) + g.name + g.length", "x1,2bound 0"),
        ("Math.max.apply(null, [1, 5, 3]) + Math.min.call(null, 4, 2)", "7"),
        ("(function foo(a) { return a }).toString()", "function foo(a) { return a }"),
        ("typeof Function.prototype + Function.prototype()", "functionundefined"),
        ("Reflect.ownKeys({a: 1, [Symbol.iterator]: 2}).length + Reflect.has({a: 1}, 'a') + Reflect.apply(Math.max, null, [1, 2])", "5"),
        ("Reflect.construct(function () { this.a = new.target === Array }, [], Array).a", "true"),
        ("var s = Symbol('d'); s.toString() + s.description + (Symbol.for('k') === Symbol.for('k')) + Symbol.keyFor(Symbol.for('k'))", "Symbol(d)dtruek"),
        ("var e = new RangeError('m', {cause: 5}); e.name + e.message + e.cause + (e instanceof Error) + String(e)", "RangeErrorm5trueRangeError: m"),
        ("typeof new Error('x').stack", "string"),
        ("new AggregateError([1, 2], 'm').errors.length", "2"),
        ("globalThis === this", "true"),
        ("parseInt('0x1f') + parseInt('12px') + parseFloat('3.5e2x') + parseInt('z', 36)", "428"),
        ("isNaN('x') + '' + isFinite('1')", "truetrue"),
        ("encodeURIComponent('a b&c/ñ€') + decodeURIComponent('%E2%82%AC') + encodeURI('a b/?')", "a%20b%26c%2F%C3%B1%E2%82%AC€a%20b/?"),
        ("escape('a b+ñ') + unescape('%u0041%20')", "a%20b+%F1A "),
    ]);
}

#[test]
fn array() {
    check(&[
        ("[3, 1, 2].sort().join()", "1,2,3"),
        ("[10, 9, 1].sort().join()", "1,10,9"),
        ("[10, 9, 1].sort((a, b) => a - b).join()", "1,9,10"),
        ("[1, 2, 3].map(x => x * 2).filter(x => x > 2).reduce((a, b) => a + b, 0)", "10"),
        ("[1, [2, [3, [4]]]].flat(Infinity).join()", "1,2,3,4"),
        ("[1, 2].flatMap(x => [x, x * 10]).join()", "1,10,2,20"),
        ("var a = [1, 2, 3, 4, 5]; a.splice(1, 2, 'x').join() + '|' + a.join()", "2,3|1,x,4,5"),
        ("[1, 2, 3].slice(-2).join() + [1, 2, 3].at(-1)", "2,33"),
        ("[1, 2, 3].indexOf(2) + '' + [NaN].includes(NaN) + [NaN].indexOf(NaN) + [1, 2, 1].lastIndexOf(1)", "1true-12"),
        ("var a = [1, 2]; a.push(3, 4) + a.pop() + a.shift() + a.unshift(0) + a.join()", "120,2,3"),
        ("[1, 2, 3].reverse().concat([4], 5, [[6]]).length", "6"),
        ("Array.from('abc').join('-') + Array.from({length: 3}, (_, i) => i * 2) + Array.of(7, 8)", "a-b-c0,2,47,8"),
        ("Array.isArray([]) + '' + Array.isArray({length: 0}) + new Array(3).length + new Array(1, 2).length", "truefalse32"),
        ("[1, 2, 3].find(x => x > 1) + [1, 2, 3].findIndex(x => x > 5) + [1, 2, 3].findLast(x => x < 3) + '' + [1, 2, 3].findLastIndex(x => x < 3)", "31"),
        ("[1, 2, 3].every(x => x > 0) + '' + [1, 2, 3].some(x => x > 2)", "truetrue"),
        ("new Array(3).fill(0).join() + [1, 2, 3, 4, 5].copyWithin(0, 3).join()", "0,0,04,5,3,4,5"),
        ("[...[1, 2, 3].entries()].join('|') + [...[7, 8].keys()].join()", "0,1|1,2|2,30,1"),
        ("var a = [1, 2, 3]; a.length = 1; a[3] = 9; a.length + JSON.stringify(a)", "4[1,null,null,9]"),
        ("var a = []; a[5] = 1; a.length + Object.keys(a).join() + (2 in a)", "65false"),
        ("var a = [1, 2, 3]; var s = ''; a.forEach((v, i) => { s += i + ':' + v + ' ' }); s", "0:1 1:2 2:3 "),
        ("[3, 1, 2].toSorted().join() + [1, 2, 3].toReversed().join() + [1, 2, 3].with(1, 9).join() + [1, 2, 3].toSpliced(0, 1).join()", "1,2,33,2,11,9,32,3"),
        ("[1, 2, 3].reduceRight((a, b) => a + '' + b)", "321"),
        ("[,1].length + '' + (0 in [,1]) + [1, , 3].join('-')", "2false1--3"),
        ("var a = [1, 2, 3]; a.join = undefined; String(a)", "[object Array]"),
        ("[1, [2, 3], 'x'].toString() + String([null, undefined, 1])", "1,2,3,x,,1"),
        ("var a = [1]; a.push(a); a.join()", "1,"),
        ("try { new Array(-1) } catch (e) { e.name }", "RangeError"),
        ("var a = [5, 1, 4]; a.sort((x, y) => y - x); a.join()", "5,4,1"),
        (
            "var big = []; for (var i = 0; i < 1000; i++) big.push((i * 7919) % 1000); big.sort((a, b) => a - b); big[0] + ',' + big[500] + ',' + big[999]",
            "0,500,999",
        ),
        ("var o = {length: 2, 0: 'a', 1: 'b'}; Array.prototype.map.call(o, x => x + x).join()", "aa,bb"),
        ("[1, 2, 3].includes(2, 2) + '' + [].concat.length + Array.prototype.length", "false10"),
    ]);
}

#[test]
fn string() {
    check(&[
        ("'abc'.charAt(1) + 'abc'.charCodeAt(1) + 'abc'[2] + 'abc'.at(-1) + 'abc'.length", "b98cc3"),
        ("'a,b,c'.split(',').length + 'abc'.split('').join('-') + 'a1b2'.split(/\\d/).join()", "3a-b-ca,b,"),
        ("'Hello'.toUpperCase() + 'Hello'.toLowerCase() + 'straße'.toUpperCase() + 'İ'.toLowerCase().length", "HELLOhelloSTRASSE2"),
        ("'  x '.trim() + '|' + ' x '.trimStart() + '|' + ' x '.trimEnd() + '|'", "x|x | x|"),
        ("'abc'.padStart(5, '-') + 'abc'.padEnd(6, '12') + 'ab'.repeat(3)", "--abcabc121ababab"),
        ("'abcdef'.slice(1, -1) + 'abcdef'.substring(4, 1) + 'abcdef'.substr(-3, 2)", "bcdebcdde"),
        ("'abc'.indexOf('c') + 'abcabc'.lastIndexOf('b') + '' + 'abc'.includes('bc') + 'abc'.startsWith('b', 1) + 'abc'.endsWith('b', 2)", "6truetruetrue"),
        ("'a-b-c'.replace('-', '+') + 'a-b-c'.replaceAll('-', '+') + 'abc'.replace(/(b)/, '[$1$&$`$\\'$$]')", "a+b-ca+b+ca[bbac$]c"),
        ("'aXbX'.replace(/x/gi, (m, i) => i) + 'x'.replace('x', '$&$&')", "a1b3xx"),
        ("'2020-01-02'.replace(/(?<y>\\d+)-(?<m>\\d+)-(?<d>\\d+)/, '$<d>/$<m>/$<y>')", "02/01/2020"),
        ("'abc'.match(/b/).index + 'aXbXc'.match(/X/g).length + String('abc'.match(/z/)) + 'a1b22'.search(/\\d\\d/)", "3null3"),
        ("[...'a1b2'.matchAll(/\\d/g)].map(m => m[0] + m.index).join()", "11,23"),
        ("String.fromCharCode(72, 105) + String.fromCodePoint(0x1F600).length + '😀'.codePointAt(0) + [...'😀a'].length", "Hi21285122"),
        ("'a\\u0301'.normalize('NFC').length + 'é'.normalize('NFD').length + '\\uFB01'.normalize('NFKC')", "3fi"),
        ("'b'.localeCompare('a') + 'a'.localeCompare('b') + 'a'.localeCompare('a')", "0"),
        ("String.raw`a\\n${1}b` + String(null) + String(Symbol('s')) + new String('x').length", "a\\n1bnullSymbol(s)1"),
        ("'abc'.concat(1, 2) + 'x'.anchor('a\"b')", "abc12<a name=\"a&quot;b\">x</a>"),
        ("'\\uD800'.isWellFormed() + '' + '\\uD800a'.toWellFormed().charCodeAt(0)", "false65533"),
        ("var s = 'x'; for (var i = 0; i < 20; i++) s += s; s.length", "1048576"),
        ("'%'.codePointAt() + typeof 'a'.valueOf() + ('a' < 'b') + ('a' + 1 === 'a1')", "37stringtruetrue"),
        ("try { 'a'.repeat(-1) } catch (e) { e.name }", "RangeError"),
        ("try { 'abc'.repeat(1e9) } catch (e) { e.name }", "RangeError"),
    ]);
}

#[test]
fn numeros_y_math() {
    check(&[
        (
            "(255).toString(16) + (0.5).toString(2) + (-255).toString(36) + (1e21).toString() + (123.456).toFixed(1) + (0.000001234).toExponential(2)",
            "ff0.1-731e+21123.51.23e-6",
        ),
        (
            "(1.005).toFixed(2) + ' ' + (1.45).toFixed(1) + ' ' + (0).toFixed(2) + ' ' + (1234.5678).toPrecision(6) + ' ' + (0.00001).toPrecision(1)",
            "1.00 1.4 0.00 1234.57 0.00001",
        ),
        ("1e21 + '' + 1e-7 + 123456789012345680000 + 0.000001 + -0 + (1/3)", "1e+211e-71234567890123456800000.00000100.3333333333333333"),
        ("5e-324 + '' + 1.7976931348623157e308 + 4.35 + 0.1 * 3 + 100 + 1.5e300", "5e-3241.7976931348623157e+3084.350.300000000000000041001.5e+300"),
        ("Number('0x10') + Number('  12  ') + Number('') + Number('1e3') + Number('0b11') + Number(null) + Number(true)", "1032"),
        ("Number('12px') + '' + Number(undefined) + Number('Infinity') + Number('-0') + Number([5]) + Number('1_0')", "NaNNaNInfinity05NaN"),
        (
            "Number.MAX_SAFE_INTEGER + ' ' + Number.EPSILON + ' ' + Number.isInteger(5.0) + Number.isSafeInteger(2 ** 53) + Number.isNaN('x')",
            "9007199254740991 2.220446049250313e-16 truefalsefalse",
        ),
        ("Math.round(2.5) + Math.round(-2.5) + Math.round(0.49999999999999994) + Math.trunc(-4.7) + Math.sign(-3) + Math.floor(-0.5) + Math.ceil(0.2)", "-4"),
        ("Math.max() + Math.min() + Math.hypot(3, 4) + Math.cbrt(27) + Math.clz32(1) + Math.imul(0xffffffff, 5) + Math.fround(5.5)", "NaN"),
        (
            "Math.hypot(3, 4) + Math.cbrt(27) + Math.clz32(1) + Math.imul(0xffffffff, 5) + Math.fround(5.5) + Math.abs(-2) + Math.sqrt(16) + Math.pow(2, 10)",
            "1069.5",
        ),
        ("var r = Math.random(); r >= 0 && r < 1", "true"),
        ("typeof Math.PI + Math.atan2(1, 1).toFixed(4) + Math.log2(8) + Math.expm1(0) + Math.sinh(0)", "number0.7854300"),
        ("0.1 + 0.2 === 0.3", "false"),
        (
            "9007199254740993n + 2n + '' + (2n ** 64n) + (-7n / 2n) + (-7n % 2n) + (5n > 4) + (2n == 2) + typeof (1n + 1n)",
            "900719925474099518446744073709551616-3-1truetruebigint",
        ),
        (
            "BigInt('0xff') + BigInt(10) + '' + BigInt.asUintN(8, 257n) + BigInt.asIntN(8, 255n) + (1n << 70n) + (-1n >> 1n) + (5n & 3n) + (~5n)",
            "2651-11180591620717411303424-11-6",
        ),
        ("try { 1n + 1 } catch (e) { e.name }", "TypeError"),
        ("try { BigInt(1.5) } catch (e) { e.name }", "RangeError"),
        ("(25).toString(36) + (0.1).toString(3).slice(0, 8) + (-0).toString() + (1e100).toString(2).length", "p0.0022000333"),
        ("new Number(5) + 1 + typeof new Number(5) + new Boolean(false).valueOf() + Boolean('') + Boolean('0')", "6objectfalsefalsetrue"),
        ("0xFF + 0o17 + 0b11 + 1_000 + .5", "1273.5"),
        ("parseFloat('1e1000') + parseFloat('-.5') + parseInt('  -42abc') + '' + parseInt('') + parseInt('9007199254740993')", "InfinityNaN9007199254740992"),
    ]);
}

#[test]
fn json_y_date() {
    check(&[
        (
            "JSON.stringify({a: [1, 'x', null, undefined, () => 1], b: undefined, c: {d: true}, e: NaN})",
            "{\"a\":[1,\"x\",null,null,null],\"c\":{\"d\":true},\"e\":null}",
        ),
        ("JSON.stringify({a: 1, b: [1, 2]}, null, 2)", "{\n  \"a\": 1,\n  \"b\": [\n    1,\n    2\n  ]\n}"),
        ("JSON.stringify({a: 1, b: 2, c: {a: 3, z: 1}}, ['a', 'c'])", "{\"a\":1,\"c\":{\"a\":3}}"),
        ("JSON.stringify({a: 1, b: 2}, (k, v) => k === 'a' ? undefined : v)", "{\"b\":2}"),
        ("JSON.stringify('\\u2028\"\\\\\\n\\ud800')", "\"\u{2028}\\\"\\\\\\n\\ud800\""),
        ("JSON.stringify({toJSON() { return 'j' }}) + JSON.stringify(new Date(0)) + JSON.stringify(undefined)", "\"j\"\"1970-01-01T00:00:00.000Z\"undefined"),
        ("JSON.stringify([]) + JSON.stringify({}, null, 2) + JSON.stringify([[]], null, 1)", "[]{}[\n []\n]"),
        ("var o = JSON.parse('{\"a\":[1,2,{\"b\":null}],\"c\":\"x\\\\u0041\\\\n\",\"d\":-1.5e2}'); o.a[2].b + o.c + o.d + o.a.length", "nullxA\n-1503"),
        ("JSON.parse('[1,2,3]', (k, v) => Array.isArray(v) ? v : v * 2).join()", "2,4,6"),
        ("JSON.parse('{\"__proto__\": 1}').__proto__", "1"),
        (
            "['{a:1}', '[1,]', '01', '\"\\t\"', '', '1 2', 'nul', '{\"a\":1,}'].map(s => { try { JSON.parse(s); return 'ok' } catch (e) { return e.name } }).join()",
            "SyntaxError,SyntaxError,SyntaxError,SyntaxError,SyntaxError,SyntaxError,SyntaxError,SyntaxError",
        ),
        ("var c = {}; c.c = c; try { JSON.stringify(c) } catch (e) { e.name }", "TypeError"),
        ("new Date(2020, 0, 31, 12, 30, 15, 5).toISOString() + new Date('2020-02-30').getTime()", "2020-01-31T12:30:15.005ZNaN"),
        ("Date.UTC(2000, 1, 29) + ' ' + new Date(Date.UTC(2000, 1, 29)).toUTCString()", "951782400000 Tue, 29 Feb 2000 00:00:00 GMT"),
        ("String(new Date(0)) + '|' + new Date(0).toDateString()", "Thu Jan 01 1970 00:00:00 GMT+0000 (Coordinated Universal Time)|Thu Jan 01 1970"),
        // El nombre de la zona entre parentesis no impide volver a leer la fecha.
        (
            "const d = new Date(2026, 6, 15, 10, 20, 30); Date.parse(d.toString()) === d.getTime() && Date.parse(d.toTimeString().replace(/^/, 'Jul 15 2026 ')) === d.getTime()",
            "true",
        ),
        (
            "Date.parse('Tue, 15 Dec 2026 10:20:30 GMT') === Date.UTC(2026, 11, 15, 10, 20, 30) && Date.parse('2026-12-15T10:20:30+02:00') === Date.UTC(2026, 11, 15, 8, 20, 30)",
            "true",
        ),
        ("Date.parse(String(new Date(1e12))) + Date.parse(new Date(1e12).toUTCString())", "2000000000000"),
        // Formatos sin dia y fecha ISO con hora a la antigua, como en los demas navegadores.
        (
            "['12/2026', '2026/12', 'Dec 2026', 'December 17, 2026'].map(s => new Date(s).getMonth() + '-' + new Date(s).getDate()).join()",
            "11-1,11-1,11-1,11-17",
        ),
        (
            "Date.parse('2026-12-17 10:00:00 GMT+0100') === Date.UTC(2026, 11, 17, 9) && isNaN(Date.parse('2026-02-30 10:00:00 GMT')) && isNaN(Date.parse('12/17'))",
            "true",
        ),
        ("var d = new Date(Date.UTC(2021, 0, 31)); d.setUTCMonth(1); d.toISOString() + new Date(8.64e15 + 1).getTime()", "2021-03-03T00:00:00.000ZNaN"),
        ("new Date(-1).toISOString() + new Date(-62198755200000).toISOString()", "1969-12-31T23:59:59.999Z-000001-01-01T00:00:00.000Z"),
        ("typeof Date() + typeof (new Date() + 1) + typeof (new Date() - 1) + new Date(2020, 5).getMonth()", "stringstringnumber5"),
    ]);
}

/// `JSON.stringify` recuerda que la cadena de prototipos no tiene `toJSON`: un `toJSON` que
/// aparece a mitad de la serializacion (en un prototipo ya comprobado, o cambiando el prototipo
/// de un objeto) se respeta en los objetos siguientes.
#[test]
fn json_y_tojson_que_aparece_despues() {
    check(&[
        (
            "const a = [{ x: 1 }, { get x() { Object.prototype.toJSON = () => 'T'; return 2 } }, { x: 3 }, [4]]; const r = JSON.stringify(a); delete Object.prototype.toJSON; r",
            "[{\"x\":1},{\"x\":2},\"T\",\"T\"]",
        ),
        ("Array.prototype.toJSON = () => 'A'; const r = JSON.stringify({ a: [1], b: {} }); delete Array.prototype.toJSON; r", "{\"a\":\"A\",\"b\":{}}"),
        (
            "const p = {}; const o1 = Object.create(p), o2 = Object.create(p); JSON.stringify([o1, { get y() { p.toJSON = () => 'P'; return 0 } }, o2])",
            "[{},{\"y\":0},\"P\"]",
        ),
        (
            "const q = { toJSON() { return 'Q' } }; const o = {}; JSON.stringify([o, { get z() { Object.setPrototypeOf(o, q); return 1 } }, o, { toJSON: () => 'own' }])",
            "[{},{\"z\":1},\"Q\",\"own\"]",
        ),
        ("JSON.stringify([Object.create(null), new Proxy({}, { get: (t, k) => k === 'toJSON' ? () => 'X' : undefined })])", "[{},\"X\"]"),
    ]);
}

#[test]
fn regexp() {
    check(&[
        ("/(\\d+)-(?:x)(y)?/.exec('a12-xz').join('|')", "12-x|12|"),
        ("/a{2,3}/.exec('caaaat')[0] + /a{2,3}?/.exec('caaaat')[0] + /<.+?>/.exec('<a><b>')[0] + /<.+>/.exec('<a><b>')[0]", "aaaaa<a><a><b>"),
        ("/(?<=\\$)\\d+/.exec('a$42')[0] + /(?<!\\$)\\b\\d+/.exec('$42 7')[0] + /\\d+(?=%)/.exec('1 20%')[0] + /q(?!u)/.exec('qu qa').index", "427203"),
        ("/(a)|(b)/.exec('b').length + String(/(a)|(b)/.exec('b')[1]) + /(?:(a)|b)*/.exec('ab')[1]", "3undefinedundefined"),
        ("/\\bfoo\\b/i.test('a FOO b') + '' + /^b$/m.test('a\\nb') + /a.c/.test('a\\nc') + /a.c/s.test('a\\nc')", "truetruefalsetrue"),
        ("var r = /o/g; r.test('foo'); r.lastIndex + '' + r.test('foo') + r.test('foo') + r.lastIndex", "2truefalse0"),
        ("var r = /o/y; r.test('foo') + '' + (r.lastIndex = 1, r.test('foo')) + r.lastIndex", "falsetrue2"),
        ("/(?<a>.)(?<b>.)\\k<a>/.exec('xyx').groups.b + /(.)\\1/.exec('abccd')[0]", "ycc"),
        ("/^.$/.test('😀') + '' + /^.$/u.test('😀') + /\\u{1F600}/u.test('😀') + /[😀]/u.exec('😀')[0].length", "falsetruetrue2"),
        ("/\\p{L}+/u.exec('123ñandú!')[0] + /\\p{Script=Greek}/u.test('α') + /\\P{Lu}/u.exec('ABc')[0]", "ñandútruec"),
        ("/[\\w--\\d]+/v.exec('12ab')[0] + /[[a-z]&&[aeiou]]+/v.exec('xyzaeb')[0]", "abae"),
        ("/a/dgi.flags + /a\\/b/.source + new RegExp('/').source + String(new RegExp('')) + new RegExp('a', 'g').global", "dgia\\/b\\//(?:)/true"),
        ("/a(b)/d.exec('xab').indices[1].join()", "2,3"),
        (
            "['(', 'a**', '[b-a]', '(?<a>.)(?<a>.)', '\\\\', '*'].map(p => { try { new RegExp(p); return 1 } catch (e) { return e.name } }).join()",
            "SyntaxError,SyntaxError,SyntaxError,SyntaxError,SyntaxError,SyntaxError",
        ),
        ("'a1b2c3'.split(/(\\d)/).join('|') + 'abc'.split(/(?:)/).join('-')", "a|1|b|2|c|3|a-b-c"),
        (
            "/[^]/.test('\\n') + '' + /[]/.test('a') + /\\cJ/.test('\\n') + /\\0/.test('\\0') + /]/.test(']') + /{/.test('{') + /a{,2}/.test('a{,2}')",
            "truefalsetruetruetruetruetrue",
        ),
        ("/(z)((a+)?(b+)?(c))*/.exec('zaacbbbcac').join()", "zaacbbbcac,z,ac,a,,c"),
        ("/(?=(a+))a*b\\1/.exec('baaabac').join()", "aba,a"),
        ("/\\u017f/i.test('s') + '' + /\\u017f/iu.test('s') + /[^x]/i.test('X') + /É/i.test('é')", "falsetruefalsetrue"),
        ("/(?:a|ab)(?:c|bcd)(?:d*)/.exec('abcd')[0]", "abcd"),
        // Propiedades heredadas de la ultima coincidencia (detectores de navegador las usan).
        (
            "/chrome\\/([\\d.]+) (x)?/.test('mozilla chrome/140.0 safari'); [RegExp.$1, RegExp.$2, RegExp.lastMatch, RegExp['$`'], RegExp.rightContext, RegExp.lastParen, RegExp.input].join('|')",
            "140.0||chrome/140.0 |mozilla |safari||mozilla chrome/140.0 safari",
        ),
        ("'a-b'.replace(/(\\w)-(\\w)/, '$2'); RegExp.$1 + RegExp.$2 + RegExp.$9 + (/z/.test('y'), RegExp.$1)", "aba"),
        ("RegExp.input = 'x'; RegExp.$_ + Object.getOwnPropertyNames(RegExp).includes('$1')", "xtrue"),
    ]);
}

#[test]
fn colecciones_e_iteradores() {
    check(&[
        (
            "var m = new Map([[1, 'a'], ['1', 'b'], [NaN, 'c']]); m.get(1) + m.get('1') + m.get(NaN) + m.size + m.has(2) + m.delete(1) + m.size",
            "abc3falsetrue2",
        ),
        ("var m = new Map([[0, 1]]); m.has(-0) + '' + Object.is([...m.keys()][0], 0) + [...new Map([[1, 2], [3, 4]])].join('|')", "truetrue1,2|3,4"),
        ("var s = new Set([1, 2, 2, 3]); s.add(4).size + [...s].join() + s.has(3)", "41,2,3,4true"),
        ("var m = new Map(); for (var i = 0; i < 100; i++) m.set(i, i); var n = 0; for (var [k] of m) { m.delete(k); n++ } n + '' + m.size", "1000"),
        ("var s = new Set([1, 2, 3]); var r = []; s.forEach(v => { r.push(v); if (v < 6) s.add(v + 3) }); r.join()", "1,2,3,4,5,6,7,8"),
        ("var w = new WeakMap(), k = {}; w.set(k, 5); w.get(k) + '' + w.has({}) + w.delete(k) + w.has(k)", "5falsetruefalse"),
        ("try { new WeakMap().set(1, 2) } catch (e) { e.name } ", "TypeError"),
        ("new WeakRef({a: 1}).deref().a + '' + new WeakSet([k = {}]).has(k)", "1true"),
        ("Object.prototype.toString.call(new Map()) + Object.prototype.toString.call(new Map().entries())", "[object Map][object Map Iterator]"),
        ("Map.groupBy([1, 2, 3], x => x % 2).get(1).join()", "1,3"),
        ("var it = [1, 2][Symbol.iterator](); it.next().value + '' + it[Symbol.iterator]().next().value + it.next().done", "12true"),
        ("var m = new Map([[1, 1], [2, 2], [3, 3]]); var it = m.keys(); it.next(); m.delete(1); m.delete(2); it.next().value", "3"),
    ]);
}

#[test]
fn proxy_y_typed_arrays() {
    check(&[
        (
            "var log = []; var p = new Proxy({a: 1}, {get(t, k) { log.push(k); return t[k] }, has(t, k) { return k === 'z' }, deleteProperty() { log.push('del'); return true }, ownKeys() { return ['a', 'q'] }}); p.a + ('z' in p) + delete p.a + Reflect.ownKeys(p) + log",
            "3a,qa,del",
        ),
        ("var p = new Proxy(function () {}, {apply(t, th, a) { return a.length }, construct(t, a) { return {n: a[0]} }}); p(1, 2) + new p(5).n", "7"),
        ("var {proxy, revoke} = Proxy.revocable({}, {}); revoke(); try { proxy.x } catch (e) { e.name }", "TypeError"),
        ("var p = new Proxy([1, 2], {}); Array.isArray(p) + p.length + JSON.stringify(p) + p.map(x => x + 1)", "3[1,2]2,3"),
        ("var o = Object.freeze({a: 1}); try { new Proxy(o, {get() { return 2 }}).a } catch (e) { e.name }", "TypeError"),
        ("var s = new Proxy({}, {set(t, k, v) { t[k] = v * 2; return true }}); s.x = 4; s.x", "8"),
        ("var a = new Uint8Array([1, 2, 300]); a.join() + a.length + a.byteLength + new Uint8ClampedArray([300, -5, 1.5]).join()", "1,2,4433255,0,2"),
        (
            "var b = new ArrayBuffer(8); var v = new DataView(b); v.setInt16(0, -2); v.setFloat32(4, 1.5, true); v.getUint16(0) + v.getInt8(1) + v.getFloat32(4, true) + new Uint8Array(b)[0]",
            "65788.5",
        ),
        ("var f = new Float64Array(2); f[0] = 1.5; f[5] = 1; f['1.5'] = 2; f[0] + '' + f[5] + Object.keys(f)", "1.5undefined0,1"),
        (
            "new Int32Array([3, 1, 2]).sort().join() + new Int8Array([1, 2, 3]).map(x => x * 100).join() + Int16Array.from([1, 2], x => x * 2).join()",
            "1,2,3100,-56,442,4",
        ),
        (
            "var a = new Uint16Array([1, 2, 3, 4]); var s = a.subarray(1, 3); s[0] = 9; a.join() + s.byteOffset + a.slice(2).join() + a.buffer.slice(2, 4).byteLength",
            "1,9,3,423,42",
        ),
        ("var a = new BigInt64Array(1); a[0] = -5n; a[0] + '' + new BigUint64Array(a.buffer)[0]", "-518446744073709551611"),
        (
            "var a = new Uint8Array(4); a.set([1, 2], 1); a.fill(7, 3); a.join() + a.indexOf(2) + a.includes(7) + a.at(-1) + a.reduce((x, y) => x + y)",
            "0,1,2,72true710",
        ),
        ("try { new Uint16Array(new ArrayBuffer(3)) } catch (e) { e.name } ", "RangeError"),
        ("try { new Uint8Array(-1) } catch (e) { e.name } ", "RangeError"),
        ("Object.prototype.toString.call(new Uint8Array()) + (new Uint8Array() instanceof Object.getPrototypeOf(Int8Array))", "[object Uint8Array]true"),
    ]);
}

/// `stack` empieza por el nombre y el mensaje: hay paginas que solo registran la traza.
#[test]
fn cabecera_de_stack() {
    check(&[
        ("new TypeError('roto').stack.split('\\n')[0]", "TypeError: roto"),
        ("new Error().stack.split('\\n')[0]", "Error"),
        ("try { null.x } catch (e) { e.stack.startsWith('TypeError: Cannot read') }", "true"),
        ("class A extends Error {} ; new A('m').stack.startsWith('Error: m\\n    at ')", "true"),
        ("try { eval('1 +') } catch (e) { e.stack.startsWith('SyntaxError: ') }", "true"),
    ]);
}

#[test]
fn globales_ausentes() {
    // `SharedArrayBuffer` solo si el anfitrion lo publica (`crossOriginIsolated`); `Atomics` siempre, como Chrome.
    check(&[("typeof SharedArrayBuffer + typeof Atomics + typeof FinalizationRegistry + typeof Temporal", "undefinedobjectfunctionundefined")]);
}

/// Orden de microtareas y semantica de promesas.
#[test]
fn promesas() {
    let run = |src: &str| {
        let mut rt = common::runtime();
        rt.eval("var log = [];", "p.js").unwrap();
        rt.eval(src, "p.js").unwrap();
        rt.run_microtasks().unwrap();
        common::ev_in(&mut rt, "log.join()")
    };
    let cases = [
        ("Promise.resolve(1).then(v => { log.push(v); return v + 1 }).then(v => log.push(v)); log.push(0)", "0,1,2"),
        ("Promise.reject('e').catch(e => log.push(e)).finally(() => log.push('f')).then(() => log.push('t'))", "e,f,t"),
        ("(async () => { log.push(1); await null; log.push(3) })(); log.push(2)", "1,2,3"),
        ("(async () => { try { await Promise.reject(new Error('x')) } catch (e) { log.push(e.message) } return 9 })().then(v => log.push(v))", "x,9"),
        ("Promise.all([1, Promise.resolve(2), new Promise(r => r(3))]).then(v => log.push(v.join('-')))", "1-2-3"),
        ("Promise.allSettled([1, Promise.reject(2)]).then(v => log.push(v.map(x => x.status).join('-')))", "fulfilled-rejected"),
        (
            "Promise.any([Promise.reject(1), 2]).then(v => log.push(v)); Promise.any([Promise.reject(1)]).catch(e => log.push(e.constructor.name + e.errors))",
            "2,AggregateError1",
        ),
        ("Promise.race([new Promise(() => {}), Promise.resolve('r')]).then(v => log.push(v))", "r"),
        ("new Promise((a, b) => { a(1); b(2); throw 3 }).then(v => log.push(v))", "1"),
        ("Promise.resolve({then(r) { log.push('then'); r('v') }}).then(v => log.push(v))", "then,v"),
        (
            "async function* g() { yield 1; yield Promise.resolve(2); return 3 } (async () => { for await (const x of g()) log.push(x); log.push('end') })()",
            "1,2,end",
        ),
        ("(async () => { for await (const x of [Promise.resolve(1), 2]) log.push(x) })()", "1,2"),
        (
            "async function* g() { try { yield 1; yield 2 } finally { log.push('fin') } } (async () => { for await (const x of g()) { log.push(x); break } })()",
            "1,fin",
        ),
        ("var p = Promise.resolve(); p.then(() => log.push('a')).then(() => log.push('c')); p.then(() => log.push('b')).then(() => log.push('d'))", "a,b,c,d"),
        (
            "async function* a() { var r = yield* b(); log.push(r) } async function* b() { yield 'x'; return 'r' } (async () => { for await (var v of a()) log.push(v) })()",
            "x,r",
        ),
        ("async function f() { throw 5 } f().then(null, e => log.push(e)); (async (x = (() => { throw 6 })()) => {})().catch(e => log.push(e))", "5,6"),
        ("var {promise, resolve} = Promise.withResolvers(); promise.then(v => log.push(v)); resolve(4)", "4"),
        ("class P extends Promise {} log.push(P.resolve(1).then(() => {}) instanceof P)", "true"),
    ];
    let bad: Vec<String> = cases
        .iter()
        .filter_map(|(s, w)| {
            let g = run(s);
            (g != *w).then(|| format!("  {s}\n    esperado: {w}\n    obtenido: {g}"))
        })
        .collect();
    assert!(bad.is_empty(), "{} casos fallidos:\n{}", bad.len(), bad.join("\n"));
}

/// Ida y vuelta numero -> cadena -> numero con valores aleatorios y limites.
#[test]
fn numeros_ida_y_vuelta() {
    let mut rt = common::runtime();
    let f = rt.eval("(x => Number(String(x)) === x && parseFloat(String(x)) === x && Number(x.toExponential()) === x && +x.toPrecision(17) === x && JSON.parse(JSON.stringify(x)) === x)", "n.js").unwrap();
    let f = rt.root(f);
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut vals = vec![
        5e-324,
        f64::MIN_POSITIVE,
        f64::MAX,
        0.1,
        1.0 / 3.0,
        9007199254740993.0,
        123456789012345680000.0,
        1e21,
        1e-7,
        4.35,
        f64::from_bits(0x000F_FFFF_FFFF_FFFF),
    ];
    for _ in 0..3000 {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let x = f64::from_bits(seed);
        if x.is_finite() {
            vals.push(x);
        }
    }
    for x in vals {
        let r = rt.call_function(f.get(&rt), rsm_js::Value::UNDEFINED, &[x.into()]).unwrap();
        assert_eq!(r, rsm_js::Value::TRUE, "{x:e}");
    }
}

/// Propiedades binarias de Unicode de PropList y derivadas (TikTok usa `\p{Diacritic}`).
#[test]
fn propiedades_binarias_de_unicode() {
    check(&[
        ("'e\u{301}'.normalize('NFD').replace(/\\p{Diacritic}/gu, '') + /\\p{Dia}/u.test('^')", "etrue"),
        (
            "[/\\p{Dash}/u.test('-'), /\\p{Ideographic}/u.test('\u{4e00}'), /\\p{Ideo}/u.test('a'), /\\p{Bidi_M}/u.test('('), /\\p{QMark}/u.test('\"'), /\\p{Pat_WS}/u.test('\\n'), /\\p{STerm}/u.test('.'), /\\p{NChar}/u.test('\\uFFFF'), /\\p{CWKCF}/u.test('A')].join()",
            "true,true,false,true,true,true,true,true,true",
        ),
        ("/\\P{Unified_Ideograph}/u.test('\u{4e00}')", "false"),
    ]);
}

/// `JSON.parse` de objetos con las mismas claves (que reutilizan las transiciones de forma), con
/// claves repetidas, en otro orden, numericas, `__proto__` y mas claves que las de una forma
/// compartida (diccionario).
#[test]
fn json_parse_de_objetos_repetidos() {
    let many: String = (0..120).map(|i| format!("\"k{i}\":{i}")).collect::<Vec<_>>().join(",");
    let big = format!("[{{{many}}},{{{many}}}]");
    check(&[
        (
            r#"var a = JSON.parse('[{"x":1,"y":2},{"x":3,"y":4},{"y":5,"x":6},{"x":7,"x":8,"y":9},{"0":1,"x":2},{"__proto__":1,"x":2}]');
               a.map(o => Object.keys(o).join('') + Object.values(o).join('')).join('|') + '|' + (Object.getPrototypeOf(a[5]) === Object.prototype) + a[5].__proto__"#,
            "xy12|xy34|yx56|xy89|0x12|__proto__x12|true1",
        ),
        (
            &format!("var b = JSON.parse('{big}'); [Object.keys(b[0]).length, Object.keys(b[1]).length, b[1].k0, b[1].k119, Object.keys(b[1])[119]].join()"),
            "120,120,0,119,k119",
        ),
        (
            r#"var c = JSON.parse('[{"x":1,"y":2},{"x":1,"y":2}]'); Object.defineProperty(c[0], 'z', { value: 3, enumerable: false });
               var d = JSON.parse('[{"x":1,"y":2,"z":4}]')[0]; [Object.keys(d).join(''), d.z, Object.getOwnPropertyDescriptor(d, 'z').writable, Object.getOwnPropertyDescriptor(d, 'z').enumerable].join()"#,
            "xyz,4,true,true",
        ),
    ]);
}

/// La primera clave de cada objeto se prueba antes con la del ultimo objeto abierto a la misma
/// profundidad: acierte o no, con escapes, y con el recolector en estres (la pista caduca).
#[test]
fn json_parse_primera_clave_por_profundidad() {
    let src = r#"var t = '[' + Array.from({ length: 300 }, (_, i) => i % 3 == 0 ? '{"a":{"b":' + i + '},"c":[{"d":1}]}' : i % 3 == 1 ? '{"a":{"e":' + i + '},"c":[{"f":2}]}' : '{"\u0061b":{"b":' + i + '},"g":{}}').join() + ']';
        var r = JSON.parse(t), out = [];
        for (const o of r) out.push(Object.keys(o).join('') + ':' + Object.keys(Object.values(o)[0]).join('') + ':' + JSON.stringify(Object.values(o)[1]));
        out.slice(0, 3).join('|') + '|' + out.slice(297).join('|') + '|' + r.length + ',' + (r[2].ab.b + r[299].ab.b)"#;
    let want = r#"ac:b:[{"d":1}]|ac:e:[{"f":2}]|abg:b:{}|ac:b:[{"d":1}]|ac:e:[{"f":2}]|abg:b:{}|300,301"#;
    for stress in [false, true] {
        let mut rt = common::runtime();
        rt.set_gc_stress(stress);
        assert_eq!(common::ev_in(&mut rt, src), want, "estres: {stress}");
    }
}

/// Lo que V8 hace distinto de la especificacion y las paginas dan por hecho, comprobado contra
/// Chrome 159: `toString` de funciones ligadas, `Error.captureStackTrace`,
/// `Error.stackTraceLimit` y el formato y las columnas de las lineas de `stack`.
#[test]
fn errores_y_funciones_como_v8() {
    check(&[
        ("(function f(a, b) {}).bind(null).toString()", "function () { [native code] }"),
        (
            "[(() => 1).bind().toString(), Math.max.bind().toString(), Math.max.toString()].join('|')",
            "function () { [native code] }|function () { [native code] }|function max() { [native code] }",
        ),
        ("new Proxy(function f() {}, {}).toString()", "function () { [native code] }"),
        (
            "[typeof Error.captureStackTrace, Error.captureStackTrace.length, JSON.stringify(Object.getOwnPropertyDescriptor(Error, 'stackTraceLimit'))].join()",
            r#"function,2,{"value":10,"writable":true,"enumerable":true,"configurable":true}"#,
        ),
        ("try { null.x } catch (e) { e.message }", "Cannot read properties of null (reading 'x')"),
        ("try { undefined[Symbol('s')] = 1 } catch (e) { e.message }", "Cannot set properties of undefined (setting 'Symbol(s)')"),
        ("try { null[Symbol()] } catch (e) { e.message }", "Cannot read properties of null (reading 'Symbol()')"),
        ("try { null[5] } catch (e) { e.message }", "Cannot read properties of null (reading '5')"),
        ("var o = {}; try { o.foo() } catch (e) { e.message }", "o.foo is not a function"),
        ("var explicit = null; try { explicit() } catch (e) { e.message }", "explicit is not a function"),
        ("var o = { a: {} }; try { o.a.b .c () } catch (e) { e.message }", "Cannot read properties of undefined (reading 'c')"),
    ]);
    let src = "function g(){ return new Error('x').stack }
var out = [g()];
function h(){ return new Error('y') } function h2(){ return h() }
out.push(h2().stack);
var o = {}; Error.captureStackTrace(o); out.push(o.stack, Object.keys(o).length);
var o2 = {message:'m', name:'N'}; function k1(){ Error.captureStackTrace(o2, k1) } function k0(){ k1() } k0(); out.push(o2.stack);
Error.stackTraceLimit = 1; out.push(h2().stack);
Error.stackTraceLimit = 0; out.push(h2().stack);
Error.stackTraceLimit = 'x'; var e4 = h2(); out.push(String(e4.stack), e4.hasOwnProperty('stack'));
delete Error.stackTraceLimit; out.push(String(h2().stack));
Error.stackTraceLimit = 10;
try { Error.captureStackTrace(1) } catch (er) { out.push(er.constructor.name + ':' + er.message) }
try { Error.captureStackTrace(Object.freeze({})) } catch (er) { out.push(er.constructor.name + ':' + er.message) }
var p = { m() { return new Error('a').stack } }; out.push(p.m(), p . m());
class P { constructor() { this.s = new Error('e').stack } meth() { return new Error('f').stack } static st() { return new Error('g').stack } }
out.push(new P().s, new P().meth(), P.st(), (0, function () { return new Error('d').stack })());
try { undefinedFn() } catch (e) { out.push(e.stack) }
function F() { return new Error('x').stack }
var px = new Proxy({}, {}); px.m = F; var sinp = Object.create(null); sinp.F = F; out.push(px.m(), sinp.F());
var sk = {}; function k2() { Error.captureStackTrace(sk, Math.max) } k2(); out.push(sk.stack);
Error.stackTraceLimit = 1.7; out.push(h2().stack); Error.stackTraceLimit = -1; out.push(h2().stack); Error.stackTraceLimit = Infinity; out.push(h2().stack); Error.stackTraceLimit = 10;
try { null['k'.repeat(300)] } catch (e) { out.push(e.message.length) }
function G() { return new Error('x').stack.split('\\n')[1] }
var p2 = Object.create(Array.prototype); Object.defineProperty(p2, 'constructor', { get() { out.push('getter!'); return Map } }); var e2 = Object.create(p2); e2.G = G;
var a5 = Object.create({ constructor: 5 }); a5.G = G; out.push(G.call(globalThis), e2.G(), a5.G());
out.join('\\n--\\n')";
    let want = "Error: x
    at g (test.js:1:22)
    at test.js:2:12
--
Error: y
    at h (test.js:3:22)
    at h2 (test.js:3:61)
    at test.js:4:10
--
Error
    at test.js:5:19
--
0
--
N: m
    at k0 (test.js:6:99)
    at test.js:6:106
--
Error: y
    at h (test.js:3:22)
--
Error: y
--
undefined
--
true
--
undefined
--
TypeError:invalid_argument
--
TypeError:Cannot define property stack, object is not extensible
--
Error: a
    at Object.m (test.js:14:24)
    at test.js:14:61
--
Error: a
    at Object.m (test.js:14:24)
    at test.js:14:70
--
Error: e
    at new P (test.js:15:36)
    at test.js:16:10
--
Error: f
    at P.meth (test.js:15:75)
    at test.js:16:29
--
Error: g
    at P.st (test.js:15:119)
    at test.js:16:39
--
Error: d
    at test.js:16:70
    at test.js:16:93
--
ReferenceError: undefinedFn is not defined
    at test.js:17:7
--
Error: x
    at Proxy.F (test.js:18:23)
    at test.js:19:95
--
Error: x
    at Object.F (test.js:18:23)
    at test.js:19:105
--
Error
--
Error: y
    at h (test.js:3:22)
--
Error: y
--
Error: y
    at h (test.js:3:22)
    at h2 (test.js:3:61)
    at test.js:21:145
--
343
--
    at G (test.js:23:23)
--
    at Array.G (test.js:23:23)
--
    at Object.G (test.js:23:23)";
    let got = common::ev(src);
    assert_eq!(got, want);
}

/// `Array.fromAsync`, comparado con Chrome 159. Diferencia a proposito: Chrome cierra el iterador
/// ante cualquier fallo, tambien cuando falla su propio `next()` (y el sincrono, dos veces); aqui,
/// como la especificacion (y test262), solo cuando falla lo que hace `fromAsync` con el valor.
#[test]
fn array_from_async() {
    let src = r#"var log = [];
function it(vals, name) { var i = 0; return { [Symbol.iterator]() { return { next() { return i < vals.length ? { value: vals[i++], done: false } : { done: true } }, return() { log.push(name + ' cerrado'); return {} } } } } }
function ait(name, fail) { var i = 0; return { [Symbol.asyncIterator]() { return { next() { i++; if (fail && i == 2) return Promise.reject('rechazo'); return Promise.resolve(i > 3 ? { done: true } : { value: i, done: false }) }, return() { log.push(name + ' cerrado'); return {} } } } } }
class Sub extends Array {}
var r = [];
var steps = [
  () => Array.fromAsync([1, Promise.resolve(2), 3], function (x, i) { return x * 2 + i + this.k }, { k: 100 }),
  () => Array.fromAsync({ length: 3, 0: 'a', 1: Promise.resolve('b') }),
  () => Array.fromAsync((async function* () { yield 1; yield Promise.resolve(2) })()),
  () => Array.fromAsync(ait('a')),
  () => Array.fromAsync(ait('b', true)),
  () => Array.fromAsync(it([1, Promise.reject('malo'), 3], 's')),
  () => Array.fromAsync(it([1, 2], 'm'), x => { if (x == 2) throw 'mapa'; return x }),
  () => Array.fromAsync(it([1, 2], 'p'), x => x == 2 ? Promise.reject('promesa') : x),
  () => Array.fromAsync.call(Sub, [1, 2]).then(a => (a instanceof Sub) + ':' + a.length),
  () => Array.fromAsync.call(function () { return Object.create(null) }, { length: 1, 0: 'x' }).then(a => JSON.stringify(a)),
  () => Array.fromAsync(5),
  () => Array.fromAsync(null),
  () => Array.fromAsync([1], 7),
  () => { try { return Array.fromAsync.call(1, 'xy') } catch (e) { return 'sync ' + e } },
  () => Array.fromAsync({ length: 2, 0: Promise.reject('r'), 1: 2 }),
  () => { var n = 0; return Array.fromAsync({ [Symbol.iterator]() { return { next() { if (n++) throw 'next'; return { value: 1, done: false } }, return() { log.push('n cerrado'); return {} } } } }) },
  () => Array.fromAsync({ [Symbol.asyncIterator]() { return { next() { return Promise.resolve(1) }, return() { log.push('o cerrado'); return {} } } } }),
  () => Array.fromAsync({ [Symbol.asyncIterator]() { return { next() { return Promise.resolve({ get done() { throw 'done' } }) }, return() { log.push('d cerrado'); return {} } } } }),
  () => Array.fromAsync.call(function () { return Object.freeze({}) }, it([1], 'c')),
  () => Array.fromAsync({ [Symbol.asyncIterator]() { return { next() { return Promise.resolve({ done: false, get value() { throw 'value' } }) }, return() { log.push('v cerrado'); return {} } } } }),
  () => Array.fromAsync({ length: 1, 0: 1 }, () => { throw 'mapa tipo array' }),
];
var chain = Promise.resolve();
steps.forEach((s, n) => { chain = chain.then(() => Promise.resolve(s()).then(v => r.push(n + ' ok ' + (Array.isArray(v) ? '[' + v.join() + ']' : v)), e => r.push(n + ' err ' + (e && e.constructor && e.constructor.name == 'TypeError' ? 'TypeError' : e)))) });
chain.then(() => globalThis.salida = ([Array.fromAsync.length, Array.fromAsync.name, typeof Array.fromAsync([]).then, ...r, ...log].join('\n')));"#;
    let mut rt = runtime();
    rt.eval(src, "test.js").unwrap();
    rt.run_microtasks().unwrap();
    assert_eq!(
        ev_in(&mut rt, "salida"),
        r#"1
fromAsync
function
0 ok [102,105,108]
1 ok [a,b,]
2 ok [1,2]
3 ok [1,2,3]
4 err rechazo
5 err malo
6 err mapa
7 err promesa
8 ok true:2
9 ok {"0":"x","length":1}
10 ok []
11 err TypeError
12 err TypeError
13 ok [x,y]
14 err r
15 err next
16 err TypeError
17 err done
18 err TypeError
19 err value
20 err mapa tipo array
s cerrado
m cerrado
p cerrado
c cerrado"#
    );
}

/// Los mensajes de error no convierten enteros los textos enormes de la pagina. Los nombres se
/// muestran enteros hasta 1024 unidades (V8 no recorta las cadenas); los simbolos y los BigInt,
/// como Chrome 159.
#[test]
fn errores_con_textos_enormes_acotados() {
    let read = |key: &str| format!("try {{ null[{key}] }} catch (e) {{ e.message }}");
    let want = |key: &str| format!("Cannot read properties of null (reading '{key}')");
    let cut = |c: char| format!("{0}...<omitted>...{0}", c.to_string().repeat(56));
    let cases = [
        (read("'k'.repeat(1024)"), want(&"k".repeat(1024))),
        (read("'k'.repeat(1025)"), want(&cut('k'))),
        (read("'k'.repeat(1 << 20)"), want(&cut('k'))),
        (read("Symbol('s'.repeat(128))"), want(&format!("Symbol({})", "s".repeat(128)))),
        (read("Symbol('s'.repeat(129))"), want(&format!("Symbol({})", cut('s')))),
        ("try { null[1n << 6399n] } catch (e) { e.message.includes('very large') }".into(), "false".into()),
        (read("(1n << 6400n)"), want("<a very large BigInt>")),
        (
            "var k = 'p'.repeat(1 << 20); try { undefined[k] = 1 } catch (e) { e.message }".into(),
            format!("Cannot set properties of undefined (setting '{}')", cut('p')),
        ),
        ("try { new ((1n << 6400n)) } catch (e) { e.message }".into(), "<a very large BigInt> is not a constructor".into()),
        (
            "try { Object.create('o'.repeat(100)) } catch (e) { e.message }".into(),
            format!("Object prototype may only be an Object or null: \"{}\"", "o".repeat(40)),
        ),
        (
            "var f = () => 0; Object.defineProperty(f, 'name', { value: 'n'.repeat(5000) }); try { new f() } catch (e) { e.message }".into(),
            "f is not a constructor".into(),
        ),
        (
            "var f = () => 0; Object.defineProperty(f, 'name', { value: 'n'.repeat(5000) }); try { class A extends f {} } catch (e) { e.message }".into(),
            format!("Class extends value function {} is not a constructor or null", cut('n')),
        ),
        (
            "var f = () => 0; Object.defineProperty(f, 'name', { value: 'n'.repeat(5000) }); try { Reflect.construct(f, []) } catch (e) { e.message }".into(),
            format!("function {} is not a constructor", cut('n')),
        ),
        ("var o = {}; try { eval('new o.' + 'a'.repeat(1 << 20) + '()') } catch (e) { e.message }".into(), "undefined is not a constructor".into()),
        ("try { new RegExp('('.repeat(5000)) } catch (e) { e.message.length < 300 && e.message.includes('...<omitted>...') }".into(), "true".into()),
        (
            "try { new Intl.Locale('!'.repeat(100000)) } catch (e) { e.message.length }".into(),
            format!("{}", "Incorrect locale information provided: ".len() + 64),
        ),
        (
            "try { new Intl.Collator('en', { usage: 'u'.repeat(100000) }) } catch (e) { e.message.length }".into(),
            format!("{}", "Value  out of range for Intl option usage".len() + 64),
        ),
    ];
    for (src, want) in &cases {
        let mut rt = common::runtime();
        let got = common::ev_in(&mut rt, src);
        assert_eq!(&got, want, "{src}");
    }
}

/// Lineas de las funciones de la biblioteca en la pila (`at Array.map (<anonymous>)`), comparadas
/// con Chrome 159: las que solo pasan la llamada (`call`, `apply`, `Reflect.apply`), las del
/// anfitrion y los metodos de protocolo que llama otra nativa (`[Symbol.replace]`) no salen; los
/// accesores salen como `get x` y los metodos llamados con otra clave con `[as clave]`.
#[test]
fn pila_con_funciones_nativas() {
    let src = r#"var out = [];
function st(f) { try { f(); } catch (e) { out.push(e.stack.split('\n').slice(1).map(l => l.replace(/\(test\.js[^)]*\)|test\.js\S*/, 'F').trim()).join(' | ')); } }
function thr() { throw new Error('x'); }
st(() => [1].map(thr));
st(() => [1].forEach(function g() { thr(); }));
st(() => [3, 1, 2].sort((a, b) => thr()));
st(() => JSON.parse('{"a":1}', thr));
st(() => JSON.parse('{'));
st(() => [].reduce((a, b) => a));
st(() => { var e; new Promise(function ex() { e = new Error('p'); }); throw e; });
st(() => thr.call(null));
st(() => thr.apply(null, []));
st(() => Reflect.apply(thr, null, []));
st(() => Array.from([1], thr));
st(() => 'ab'.replace(/a/, thr));
st(() => new Map([[1, 2]]).forEach(thr));
st(() => ({ get x() { thr(); } }).x);
st(() => String({ toString: thr }));
st(() => Object.defineProperty(1, 'x', {}));
st(() => [1].map(x => [2].map(thr)));
st(() => { class A { constructor() { [1].map(thr); } } new A(); });
st(() => Array.prototype.map.call({ length: 1, 0: 1 }, thr));
st(() => Math.max({ valueOf: thr }));
st(() => new Set([1]).forEach(thr));
st(() => Function.prototype.call.call(thr));
st(() => [1].map.call('a', thr));
st(() => new Uint8Array([1]).map(thr));
st(() => Object.keys(null));
st(() => { function* g() { [1].map(thr); } g().next(); });
st(() => { function* g() { [1].map(thr); } for (const x of g()) {} });
st(() => { function* g() { yield 1; thr(); } Array.from(g()); });
st(() => { var o = { *m() { thr(); } }; o.m().next(); });
st(() => { (function* () { thr(); })().next(); });
st(() => { function* g() { yield* h(); } function* h() { [1].map(thr); } g().next(); });
st(() => ['{'].map(JSON.parse));
st(() => Array.from([null], Object.keys));
out.join('\n')"#;
    let want = r#"at thr F | at Array.map (<anonymous>) | at F | at st F | at F
at thr F | at g F | at Array.forEach (<anonymous>) | at F | at st F | at F
at thr F | at F | at Array.sort (<anonymous>) | at F | at st F | at F
at Object.thr F | at JSON.parse (<anonymous>) | at F | at st F | at F
at JSON.parse (<anonymous>) | at F | at st F | at F
at Array.reduce (<anonymous>) | at F | at st F | at F
at ex F | at new Promise (<anonymous>) | at F | at st F | at F
at thr F | at F | at st F | at F
at thr F | at F | at st F | at F
at thr F | at F | at st F | at F
at thr F | at Array.from (<anonymous>) | at F | at st F | at F
at thr F | at String.replace (<anonymous>) | at F | at st F | at F
at thr F | at Map.forEach (<anonymous>) | at F | at st F | at F
at thr F | at get x F | at F | at st F | at F
at Object.thr [as toString] F | at String (<anonymous>) | at F | at st F | at F
at Object.defineProperty (<anonymous>) | at F | at st F | at F
at thr F | at Array.map (<anonymous>) | at F | at Array.map (<anonymous>) | at F | at st F | at F
at thr F | at Array.map (<anonymous>) | at new A F | at F | at st F | at F
at thr F | at Object.map (<anonymous>) | at F | at st F | at F
at Object.thr [as valueOf] F | at Math.max (<anonymous>) | at F | at st F | at F
at thr F | at Set.forEach (<anonymous>) | at F | at st F | at F
at thr F | at F | at st F | at F
at thr F | at String.map (<anonymous>) | at F | at st F | at F
at thr F | at Uint8Array.map (<anonymous>) | at F | at st F | at F
at Object.keys (<anonymous>) | at F | at st F | at F
at thr F | at Array.map (<anonymous>) | at g F | at g.next (<anonymous>) | at F | at st F | at F
at thr F | at Array.map (<anonymous>) | at g F | at g.next (<anonymous>) | at F | at st F | at F
at thr F | at g F | at g.next (<anonymous>) | at Array.from (<anonymous>) | at F | at st F | at F
at thr F | at Object.m F | at m.next (<anonymous>) | at F | at st F | at F
at thr F | at F | at Generator.next (<anonymous>) | at F | at st F | at F
at thr F | at Array.map (<anonymous>) | at h F | at h.next (<anonymous>) | at g F | at g.next (<anonymous>) | at F | at st F | at F
at parse (<anonymous>) | at Array.map (<anonymous>) | at F | at st F | at F
at keys (<anonymous>) | at Array.from (<anonymous>) | at F | at st F | at F"#;
    assert_eq!(common::ev(src), want);
}

/// Un generador asincrono: su `next` sale en la pila mientras lo que corre viene de esa
/// llamada, no tras un `await` (como Chrome 159).
#[test]
fn pila_de_generador_asincrono() {
    let mut rt = common::runtime();
    let src = r#"var out = [];
function f(e) { out.push(e.stack.split('\n').slice(1).map(l => l.replace(/\(test\.js[^)]*\)|test\.js\S*/, 'F').trim()).join(' | ')); }
function thr() { throw new Error('x'); }
async function* ag() { thr(); }
ag().next().catch(f);
(async function* () { thr(); })().next().catch(f);
async function* later() { await 1; [1].map(thr); }
later().next().catch(f);"#;
    rt.eval(src, "test.js").unwrap();
    rt.run_microtasks().unwrap();
    let want = r#"at thr F | at ag F | at ag.next (<anonymous>) | at F
at thr F | at F | at AsyncGenerator.next (<anonymous>) | at F
at thr F | at Array.map (<anonymous>) | at later F"#;
    assert_eq!(common::ev_in(&mut rt, r"out.join('\n')"), want);
}

/// Mas lineas nativas comparadas con Chrome 159: el resto de constructores de error, `new` de una
/// nativa, receptores primitivos, `[as clave]` solo si hace falta, la etiqueta de una funcion,
/// `captureStackTrace` y `stackTraceLimit` contando tambien las nativas y los metodos de clave
/// simbolo.
#[test]
fn pila_nativas_receptores_y_limites() {
    let src = r#"var out = [];
function st(f) { try { f(); out.push('ok'); } catch (e) { out.push(e.stack.split('\n').slice(1).map(l => l.replace(/\(test\.js[^)]*\)|test\.js\S*/, 'F').trim()).join(' | ')); } }
function thr() { throw new Error('x'); }
st(() => { [1].map(() => { throw new AggregateError([], 'y'); }); });
st(() => { [1].map(function h() { var o = {}; Error.captureStackTrace(o); throw o; }); });
st(() => new Map([1]));
st(() => (1).toFixed(200));
st(() => 1n.toString(99));
st(() => true.valueOf.call(1));
st(() => Symbol.prototype.toString.call(1));
var al = function al2() { thr(); };
st(() => al());
var o = { m() { thr(); } }; o.n = o.m;
st(() => o.m());
st(() => o.n());
function F() {} F[Symbol.toStringTag] = 'zz'; F.from = Array.from;
st(() => F.from([1], thr));
st(() => { function marca() { var o = {}; Error.captureStackTrace(o, marca); throw o; } [1].map(function uno() { [2].forEach(function dos() { marca(); }); }); });
st(() => { function marca() { var o = {}; Error.captureStackTrace(o, dos); throw o; } function dos() { marca(); } [1].map(function uno() { dos(); }); });
st(() => { Error.stackTraceLimit = 2; try { [1].map(x => [2].map(thr)); } finally { Error.stackTraceLimit = 10; } });
st(() => { Error.stackTraceLimit = 1; try { JSON.parse('{'); } finally { Error.stackTraceLimit = 10; } });
st(() => { Error.stackTraceLimit = 1; try { [1].map(thr); } finally { Error.stackTraceLimit = 10; } });
st(() => { function marca() { [1].map(() => { var o = {}; Error.captureStackTrace(o, marca); throw o; }); } marca(); });
st(() => globalThis.al());
st(() => al.call(globalThis));
st(() => { Boolean.prototype.length = 1; Boolean.prototype[0] = 0; try { [].forEach.call(true, thr); } finally { delete Boolean.prototype.length; delete Boolean.prototype[0]; } });
st(() => { var s = Symbol(); Symbol.prototype.length = 1; Symbol.prototype[0] = 0; try { [].forEach.call(s, thr); } finally { delete Symbol.prototype.length; delete Symbol.prototype[0]; } });
st(() => [1].map(() => /a/[Symbol.replace]('a', thr)));
st(() => /a/[Symbol.split]({ toString: thr }));
st(() => Date.prototype[Symbol.toPrimitive].call({ toString: thr }, 'string'));
st(() => Function.prototype[Symbol.hasInstance].call(new Proxy(function () {}, { get: thr }), {}));
st(() => { throw [1].map(Error)[0]; });
out.join('\n')"#;
    let want = r#"at F | at Array.map (<anonymous>) | at F | at st F | at F
at h F | at Array.map (<anonymous>) | at F | at st F | at F
at new Map (<anonymous>) | at F | at st F | at F
at Number.toFixed (<anonymous>) | at F | at st F | at F
at BigInt.toString (<anonymous>) | at F | at st F | at F
at Number.valueOf (<anonymous>) | at F | at st F | at F
at Number.toString (<anonymous>) | at F | at st F | at F
at thr F | at al2 F | at F | at st F | at F
at thr F | at Object.m F | at F | at st F | at F
at thr F | at Object.m F | at F | at st F | at F
at thr F | at F.from (<anonymous>) | at F | at st F | at F
at dos F | at Array.forEach (<anonymous>) | at uno F | at Array.map (<anonymous>) | at F | at st F | at F
at uno F | at Array.map (<anonymous>) | at F | at st F | at F
at thr F | at Array.map (<anonymous>)
at JSON.parse (<anonymous>)
at thr F
at F | at st F | at F
at thr F | at al2 F | at F | at st F | at F
at thr F | at al2 F | at F | at st F | at F
at thr F | at Boolean.forEach (<anonymous>) | at F | at st F | at F
at thr F | at Symbol.forEach (<anonymous>) | at F | at st F | at F
at thr F | at [Symbol.replace] (<anonymous>) | at F | at Array.map (<anonymous>) | at F | at st F | at F
at Object.thr [as toString] F | at [Symbol.split] (<anonymous>) | at F | at st F | at F
at Object.thr [as toString] F | at [Symbol.toPrimitive] (<anonymous>) | at F | at st F | at F
at Object.thr [as get] F | at [Symbol.hasInstance] (<anonymous>) | at F | at st F | at F
at Array.map (<anonymous>) | at F | at st F | at F"#;
    assert_eq!(common::ev(src), want);
}

/// "x is not a constructor" con el texto de lo construido, comparado con Chrome 159. Difieren dos:
/// una expresion que no es una cadena de nombres se nombra por su valor, y la de `super` sigue
/// con el mensaje de siempre.
#[test]
fn no_es_un_constructor_como_v8() {
    let src = r#"var out = [];
function m(f) { try { f(); out.push('ok'); } catch (e) { out.push(e.message); } }
var o = { foo: 1, bar: {} }, u, a = [1];
m(() => new o.foo());
m(() => new o.bar());
m(() => new o.nope());
m(() => new u());
m(() => new o.bar.baz());
m(() => new a[0]());
m(() => new (o.foo)());
m(() => new o.foo);
m(() => new Math.max());
m(() => new (() => 1)());
m(() => new 5());
m(() => new 'x'());
m(() => new o['foo']());
m(() => { const q = Symbol; new q(); });
m(() => new o.foo(1, 2));
m(() => Reflect.construct(o.foo, []));
m(() => new o.bar.baz);
m(() => new u);
m(() => new o.foo(...[1]));
m(() => new (o.foo || 2)());
m(() => new o . bar . baz());
m(() => new o
    .bar
    .baz());
m(() => new a [0]());
m(() => new o[u]());
m(() => Reflect.construct(Object, [], 1));
m(() => new o['0']());
m(() => new o['a b']());
m(() => new a[a[0]]());
m(() => new a[o['x y']]());
m(() => { class A extends Object {} Object.setPrototypeOf(A, Math.max); class C extends A { constructor() { super(); } } new C(); });
m(() => { class D extends Object { constructor() { super(); } } Object.setPrototypeOf(D, Math.max); new D(); });
m(() => new o['a' + 'b']());
m(() => { class A extends Object {} Object.setPrototypeOf(A, Math.max); new A(); });
m(() => { class A extends Object {} Object.setPrototypeOf(A, Math.max); class B extends A { constructor(...x) { super(...x); } } new B(); });
out.join('\n')"#;
    let want = r#"o.foo is not a constructor
o.bar is not a constructor
o.nope is not a constructor
u is not a constructor
o.bar.baz is not a constructor
a[0] is not a constructor
o.foo is not a constructor
o.foo is not a constructor
Math.max is not a constructor
(intermediate value) is not a constructor
5 is not a constructor
"x" is not a constructor
o.foo is not a constructor
Symbol is not a constructor
o.foo is not a constructor
1 is not a constructor
o.bar.baz is not a constructor
u is not a constructor
o.foo is not a constructor
1 is not a constructor
o.bar.baz is not a constructor
o.bar.baz is not a constructor
a[0] is not a constructor
o[u] is not a constructor
1 is not a constructor
o.0 is not a constructor
o.a b is not a constructor
a[a[0]] is not a constructor
undefined is not a constructor
function max is not a constructor
function max is not a constructor
undefined is not a constructor
function max is not a constructor
function max is not a constructor"#;
    assert_eq!(common::ev(src), want);
}

#[test]
fn mapas_con_muchos_borrados() {
    // Borrar y volver a poner: contra un modelo en un array, en el mismo orden.
    check(&[(
        r#"var seed = 7, m = new Map(), s = new Set(), model = [], ok = true;
            function rnd(n) { seed = (seed * 75 + 74) % 65537; return seed % n; }
            for (var i = 0; i < 20000; i++) {
                var k = rnd(3) === 0 ? 'k' + rnd(40) : rnd(rnd(5) === 0 ? 400 : 12);
                var at = model.findIndex(function (e) { return e[0] === k; });
                if (m.has(k) !== at >= 0 || s.has(k) !== at >= 0) ok = 'has ' + i;
                if (rnd(2)) {
                    if (m.delete(k) !== at >= 0) ok = 'delete ' + i;
                    s.delete(k);
                    if (at >= 0) model.splice(at, 1);
                } else {
                    m.set(k, i); s.add(k);
                    if (at >= 0) model[at][1] = i; else model.push([k, i]);
                }
                if (i % 997 === 0 || i === 19999) {
                    if (JSON.stringify([...m]) !== JSON.stringify(model)) ok = 'mapa ' + i;
                    if (JSON.stringify([...s]) !== JSON.stringify(model.map(function (e) { return e[0]; }))) ok = 'conjunto ' + i;
                }
            }
            ok + ''"#,
        "true",
    )]);
}

#[test]
fn globales_heredados_del_prototipo() {
    // Un nombre suelto que resuelve un prototipo del global: datos, accesores (con el global de
    // receptor, las veces que se lea) y lo que no esta.
    check(&[(
        r#"var P = Object.create(Object.getPrototypeOf(globalThis)), n = 0, out = [];
            Object.defineProperty(P, 'leido', { get: function () { n++; return this === globalThis; }, configurable: true });
            Object.defineProperty(P, 'soloPone', { set: function (v) {}, configurable: true });
            Object.defineProperty(P, 'rompe', { get: function () { throw new RangeError('no'); }, configurable: true });
            P.dato = 7;
            Object.setPrototypeOf(globalThis, P);
            for (var i = 0; i < 4; i++) out.push(leido, dato);
            out.push(n, soloPone, typeof soloPone, typeof falta);
            try { rompe; } catch (e) { out.push(e.name); }
            try { typeof rompe; } catch (e) { out.push(e.name); }
            try { falta; } catch (e) { out.push(e.name); }
            delete P.dato;
            try { dato; } catch (e) { out.push(e.name); }
            out.join()"#,
        "true,7,true,7,true,7,true,7,4,,undefined,undefined,RangeError,RangeError,ReferenceError,ReferenceError",
    )]);
}
