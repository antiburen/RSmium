//! `Intl` contrastado con un navegador de referencia: `intl/chrome.txt` guarda, para cada
//! expresion de `intl/cases.js`, el resultado de Chrome. Las diferencias conocidas estan en
//! `intl/diferencias.txt` y la prueba comprueba que la lista siga al dia.
#![forbid(unsafe_code)]

use rsm_js::{Limits, Runtime};
use std::collections::HashSet;

fn runtime() -> Runtime {
    let mut rt = Runtime::new(Limits::default());
    rt.eval(include_str!("intl/cases.js"), "cases.js").unwrap();
    rt
}

fn run(rt: &mut Runtime, expr: &str) -> String {
    let code = format!("JSON.stringify((0, eval)({}))", serde(expr));
    match rt.eval(&code, "caso") {
        Ok(v) => rt.value_to_string(v).unwrap_or_default(),
        Err(e) => format!("ERROR {}", e.name),
    }
}

/// Literal de cadena JS.
fn serde(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            c if (c as u32) < 0x20 || (c as u32) > 0xFFFF => {
                let mut b = [0; 2];
                for u in c.encode_utf16(&mut b) {
                    o.push_str(&format!("\\u{u:04x}"));
                }
            }
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

#[test]
fn matches_the_reference_browser() {
    let mut rt = runtime();
    let known: HashSet<&str> = include_str!("intl/diferencias.txt").lines().filter(|l| !l.starts_with('#') && !l.is_empty()).collect();
    let report = std::env::var_os("RSM_INTL_INFORME").is_some();
    let (mut bad, mut stale, mut total) = (Vec::new(), Vec::new(), 0);
    for line in include_str!("intl/chrome.txt").lines() {
        let Some((expr, want)) = line.split_once('\t') else { continue };
        total += 1;
        let got = run(&mut rt, expr);
        if got == want {
            if known.contains(expr) {
                stale.push(expr);
            }
        } else if !known.contains(expr) {
            if report {
                println!("{expr}\n  nuestro: {got}\n  chrome:  {want}");
            }
            bad.push(expr);
        }
    }
    let n = rt.eval("CASES.length", "n").unwrap().as_number().unwrap() as usize;
    assert_eq!(n, total, "chrome.txt no corresponde a cases.js");
    assert!(bad.is_empty(), "{} de {total} casos difieren del navegador de referencia; el primero: {}", bad.len(), bad[0]);
    assert!(stale.is_empty(), "{} casos de diferencias.txt ya coinciden; el primero: {}", stale.len(), stale[0]);
}

fn ev(rt: &mut Runtime, src: &str) -> String {
    match rt.eval(src, "prueba") {
        Ok(v) => rt.value_to_string(v).unwrap_or_default(),
        Err(e) => format!("{}: {}", e.name, e.message),
    }
}

/// Cambios de hora de la regla europea alrededor de 2026, con `std` minutos de base.
fn europe(std: i32) -> Vec<(i64, i32)> {
    vec![
        (0, std),
        (1_743_296_400_000, std + 60),
        (1_761_440_400_000, std),
        (1_774_746_000_000, std + 60),
        (1_792_890_000_000, std),
        (1_806_195_600_000, std + 60),
        (1_824_944_400_000, std),
    ]
}

/// El nombre de zona sale de la tabla de `Date` y no dice mas que ella.
#[test]
fn local_zone_matches_date() {
    let mut rt = Runtime::new(Limits::default());
    let zone = "new Intl.DateTimeFormat().resolvedOptions().timeZone";
    assert_eq!(ev(&mut rt, zone), "UTC");
    rt.set_timezone(&europe(60));
    assert_eq!(ev(&mut rt, zone), "Europe/Madrid");
    // Verano e invierno coinciden con los campos locales de `Date`, y con la zona por su nombre.
    let same = "[0, 5].every(m => { const d = new Date(Date.UTC(2026, m, 15, 12)); const h = z => +new Intl.DateTimeFormat('es', { hour: 'numeric', timeZone: z }).format(d); return h() === d.getHours() && h('Europe/Paris') === d.getHours() && h('UTC') === 12 })";
    assert_eq!(ev(&mut rt, same), "true");
    rt.set_timezone(&[]);
    rt.set_timezone_offset(-180);
    assert_eq!(ev(&mut rt, zone), "America/Sao_Paulo");
    rt.set_timezone_offset(345);
    assert_eq!(ev(&mut rt, zone), "+05:45");
    rt.set_timezone(&[(0, 60), (1_770_000_000_000, 90), (1_780_000_000_000, 60)]);
    assert_eq!(ev(&mut rt, zone), "Etc/Unknown");
    assert_eq!(
        ev(&mut rt, "new Date(1775000000000).toLocaleTimeString('es') === new Date(1775000000000).toTimeString().slice(0, 8).replace(/^0/, '')"),
        "true"
    );
}

/// Lo que no se incluye se declara: idiomas sin datos, zonas desconocidas, otros calendarios.
#[test]
fn unsupported_data_is_declared() {
    let mut rt = Runtime::new(Limits::default());
    for (src, want) in [
        ("Intl.NumberFormat.supportedLocalesOf(['ja', 'es-AR', 'zh-TW', 'eu-ES', 'tlh']).join()", "es-AR,eu-ES"),
        ("new Intl.DateTimeFormat('ja').resolvedOptions().locale", "en-US"),
        ("new Intl.DateTimeFormat('es-AR').resolvedOptions().locale", "es-AR"),
        ("new Intl.DateTimeFormat('es', { timeZone: 'Asia/Kathmandu' })", "RangeError: Invalid time zone specified: Asia/Kathmandu"),
        ("new Intl.DateTimeFormat('es', { calendar: 'hebrew' }).resolvedOptions().calendar", "gregory"),
        ("new Intl.NumberFormat('es-u-nu-arab').resolvedOptions().numberingSystem", "latn"),
        ("typeof Intl.v8BreakIterator", "undefined"),
        ("new Intl.NumberFormat('gl', { style: 'currency', currency: 'EUR' }).format(12345.6)", "12.345,60\u{a0}\u{20ac}"),
        ("new Intl.DateTimeFormat('eu', { dateStyle: 'long', timeZone: 'UTC' }).format(0)", "1970(e)ko urtarrilaren 1(a)"),
    ] {
        assert_eq!(ev(&mut rt, src), want, "{src}");
    }
}

/// Entradas hostiles: ni panicos ni memoria sin limite.
#[test]
fn hostile_input() {
    let mut rt = Runtime::new(Limits { heap_bytes: 64 << 20, ..Limits::default() });
    rt.set_time_budget(Some(std::time::Duration::from_secs(5)));
    for src in [
        "new Intl.NumberFormat('es', { maximumFractionDigits: 100 }).format(5e-324).length > 0",
        "new Intl.NumberFormat('en').format('9'.repeat(1e6)).length > 0",
        "new Intl.NumberFormat('en').format('1e999999999999').length > 0",
        "new Intl.NumberFormat('en', { notation: 'compact' }).format(1e300).length > 0",
        "new Intl.DateTimeFormat('es', { dateStyle: 'full', era: undefined }).format(-8.64e15).length > 0",
        "new Intl.DateTimeFormat('es', { timeZone: '-23:59' }).formatRange(-8.64e15, 8.64e15).length > 0",
        "try { new Intl.Locale('a'.repeat(1e6)) } catch (e) { e.name === 'RangeError' }",
        "try { Intl.getCanonicalLocales('en-' + 'x-'.repeat(1e5)) } catch (e) { e.name === 'RangeError' }",
        "Array.from(new Intl.Segmenter('es', { granularity: 'word' }).segment('\\ud800\\udfff\\udc00 a\\ud83d')).length > 0",
        "new Intl.Collator('es').compare('\\ud800', '\\udc00') !== 0",
        "new Intl.DisplayNames('es', { type: 'language' }).of('en-US-u'.slice(0, 5)) !== ''",
    ] {
        assert_eq!(ev(&mut rt, src), "true", "{src}");
    }
}

/// Los objetos de `Intl` sobreviven al recolector en modo estricto.
#[test]
fn survives_gc_stress() {
    let mut rt = Runtime::new(Limits::default());
    rt.set_gc_stress(true);
    let src = "const f = new Intl.NumberFormat('es').format, c = new Intl.Collator('es').compare; \
               const s = []; for (const x of new Intl.Segmenter('es', { granularity: 'word' }).segment('uno dos')) s.push(x.segment); \
               [f(12345.5), ['ñ', 'o', 'n'].sort(c).join(''), s.join('|'), new Intl.ListFormat('es').format(new Set(['a', 'b'])), JSON.stringify(new Intl.DateTimeFormat('es', { timeZone: 'UTC' }).formatToParts(0)).length].join(';')";
    assert_eq!(ev(&mut rt, src), "12.345,5;nño;uno| |dos;a y b;150");
}

/// `Date.prototype.toString` y `toTimeString` terminan, como en Chrome, con el nombre largo de la
/// zona local en el idioma por defecto; `toDateString` no lo lleva.
#[test]
fn date_to_string_names_local_zone() {
    let mut rt = Runtime::new(Limits::default());
    assert_eq!(ev(&mut rt, "new Date(0).toString()"), "Thu Jan 01 1970 00:00:00 GMT+0000 (Coordinated Universal Time)");
    rt.set_timezone(&europe(60));
    rt.set_default_locale("es-ES");
    let winter = "new Date(Date.UTC(2026, 0, 15, 12)).toString()";
    assert_eq!(ev(&mut rt, winter), "Thu Jan 15 2026 13:00:00 GMT+0100 (hora estándar de Europa central)");
    assert_eq!(ev(&mut rt, "new Date(Date.UTC(2026, 6, 15, 12)).toTimeString()"), "14:00:00 GMT+0200 (hora de verano de Europa central)");
    assert_eq!(ev(&mut rt, "new Date(Date.UTC(2026, 6, 15, 12)).toDateString()"), "Wed Jul 15 2026");
    rt.set_default_locale("en-US");
    assert_eq!(ev(&mut rt, winter), "Thu Jan 15 2026 13:00:00 GMT+0100 (Central European Standard Time)");
    assert!(ev(&mut rt, "Date()").ends_with(')'));
    // Sin nombre en los datos: el desplazamiento.
    rt.set_timezone(&[]);
    rt.set_timezone_offset(345);
    assert_eq!(ev(&mut rt, "new Date(0).toTimeString()"), "05:45:00 GMT+0545 (GMT+05:45)");
    assert_eq!(ev(&mut rt, "new Date(NaN).toString()"), "Invalid Date");
}
