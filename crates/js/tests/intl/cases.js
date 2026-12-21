// Casos de `Intl` que se comparan con un navegador de referencia. Cada caso es una expresion
// que se evalua tal cual; `chrome.txt` guarda, linea a linea, la expresion y su resultado en
// JSON. Para regenerarlo: abrir `tools/intl_expected.html` en Chrome o Edge sin interfaz
// (`--headless --dump-dom`) y guardar el contenido del elemento <pre>.
var CASES = (function () {
  var out = [];
  // Sin gallego ni euskera: el navegador de referencia no trae sus datos y responde en otro idioma.
  var L = ["es", "es-MX", "es-419", "en", "en-GB", "fr", "de", "it", "pt", "pt-PT", "ca"];
  var q = JSON.stringify;
  function each(list, f) { for (var i = 0; i < list.length; i++) f(list[i]); }

  // ---- numeros ----
  var NUM = "[0,1,-1.5,1234.5678,1234567.891,0.000123,987654321,12345,-0.4,NaN]";
  var NOPT = [
    {}, { style: "percent" }, { style: "percent", maximumFractionDigits: 1 },
    { style: "currency", currency: "EUR" }, { style: "currency", currency: "USD" }, { style: "currency", currency: "JPY" },
    { style: "currency", currency: "USD", currencyDisplay: "code" }, { style: "currency", currency: "USD", currencyDisplay: "name" },
    { style: "currency", currency: "USD", currencyDisplay: "narrowSymbol" }, { style: "currency", currency: "USD", currencySign: "accounting" },
    { notation: "compact" }, { notation: "compact", compactDisplay: "long" }, { notation: "scientific" }, { notation: "engineering" },
    { style: "unit", unit: "kilometer-per-hour" }, { style: "unit", unit: "liter", unitDisplay: "long" },
    { style: "unit", unit: "byte", unitDisplay: "narrow" }, { style: "unit", unit: "day", unitDisplay: "long" }, { style: "unit", unit: "celsius" },
    { style: "unit", unit: "kilobyte-per-second" }, { style: "unit", unit: "mile-per-gallon", unitDisplay: "long" },
    { minimumFractionDigits: 2 }, { maximumSignificantDigits: 3 }, { signDisplay: "always" },
    { signDisplay: "exceptZero", style: "currency", currency: "EUR" }, { useGrouping: false }, { useGrouping: "always" },
    { notation: "compact", style: "currency", currency: "EUR" }, { minimumIntegerDigits: 3 },
    { roundingIncrement: 5, maximumFractionDigits: 2, minimumFractionDigits: 2 }, { roundingMode: "floor", maximumFractionDigits: 0 },
    { style: "currency", currency: "MXN" }, { style: "currency", currency: "GBP", currencyDisplay: "name" },
  ];
  each(L, function (l) {
    each(NOPT, function (o) { out.push(NUM + ".map(v => new Intl.NumberFormat(" + q(l) + ", " + q(o) + ").format(v))"); });
  });
  each(["es", "en", "fr", "de"], function (l) {
    each([{}, { style: "currency", currency: "USD" }, { notation: "compact" }, { style: "unit", unit: "kilometer-per-hour" }, { style: "percent", signDisplay: "always" }, { notation: "scientific" }, { style: "currency", currency: "EUR", currencyDisplay: "name" }], function (o) {
      out.push("[-1234.5,0.25,1500000].map(v => new Intl.NumberFormat(" + q(l) + ", " + q(o) + ").formatToParts(v))");
    });
  });
  each(["es", "en", "pt-PT", "fr", "de", "ca"], function (l) {
    each([{}, { style: "currency", currency: "USD", maximumFractionDigits: 0 }, { style: "currency", currency: "EUR", signDisplay: "always" }, { style: "unit", unit: "kilometer" }, { style: "percent" }, { notation: "compact" }], function (o) {
      out.push("[[3,5],[2.9,3.1],[-5,-3],[1000,1000000],[0.03,0.05]].map(p => new Intl.NumberFormat(" + q(l) + ", " + q(o) + ").formatRange(p[0], p[1]))");
    });
  });
  out.push("new Intl.NumberFormat('en', {style:'currency',currency:'USD'}).formatRangeToParts(3, 5)");
  out.push("new Intl.NumberFormat('es', {style:'unit',unit:'meter'}).formatRangeToParts(3, 5)");
  out.push("[(1234.5).toLocaleString('es'), (1234.5).toLocaleString('de', {style:'currency',currency:'EUR'}), (123456789n).toLocaleString('fr'), (0.5).toLocaleString('en', {style:'percent'}), new Intl.NumberFormat('en').format('123456789012345678901234567890.125'), new Intl.NumberFormat('es', {maximumFractionDigits: 0}).format(12345678901234567890n)]");
  out.push("['es','en','en-GB','es-MX','pt-PT','de'].map(l => { var o = new Intl.NumberFormat(l, {style:'currency',currency:'JPY'}).resolvedOptions(); delete o.locale; return o })");

  // ---- fechas ----
  var DATES = "[Date.UTC(2026,11,16,15,4,5,123),Date.UTC(2024,0,5,0,30,0),Date.UTC(2023,6,31,12,0,0),Date.UTC(1999,1,28,23,59,59)]";
  var DOPT = [
    {}, { dateStyle: "full" }, { dateStyle: "long" }, { dateStyle: "medium" }, { dateStyle: "short" },
    { timeStyle: "full" }, { timeStyle: "long" }, { timeStyle: "medium" }, { timeStyle: "short" },
    { dateStyle: "medium", timeStyle: "short" }, { dateStyle: "full", timeStyle: "long" }, { dateStyle: "long", timeStyle: "medium" }, { dateStyle: "short", timeStyle: "short" },
    { year: "numeric", month: "long", day: "numeric" }, { weekday: "long", year: "numeric", month: "long", day: "numeric" },
    { month: "short", day: "numeric" }, { year: "numeric", month: "short" }, { year: "2-digit", month: "2-digit", day: "2-digit" },
    { hour: "numeric", minute: "2-digit" }, { hour: "2-digit", minute: "2-digit", second: "2-digit" }, { hour: "numeric", hour12: true },
    { hour: "numeric", minute: "numeric", hour12: false }, { weekday: "short" }, { month: "long" }, { year: "numeric" },
    { era: "short", year: "numeric" }, { month: "narrow" }, { weekday: "short", hour: "numeric" }, { month: "long", year: "numeric" },
    { year: "numeric", month: "numeric", day: "numeric", hour: "numeric", minute: "numeric", second: "numeric" },
    { month: "long", day: "numeric", hour: "numeric", minute: "2-digit" }, { timeZoneName: "short" }, { hour: "numeric", timeZoneName: "long" },
    { timeZoneName: "shortOffset" }, { hour: "numeric", timeZoneName: "longOffset" },
    { hour: "numeric", minute: "numeric", second: "numeric", fractionalSecondDigits: 2 }, { hour: "numeric", dayPeriod: "long" },
    { hourCycle: "h23", hour: "2-digit", minute: "2-digit" }, { dateStyle: "short", timeStyle: "short", hourCycle: "h12" },
    { weekday: "long", month: "long", day: "numeric" }, { weekday: "short", month: "short", day: "numeric", year: "numeric" }, { minute: "2-digit", second: "2-digit" },
  ];
  each(L, function (l) {
    each(DOPT, function (o) {
      var oo = JSON.parse(q(o)); oo.timeZone = "UTC";
      out.push(DATES + ".map(v => new Intl.DateTimeFormat(" + q(l) + ", " + q(oo) + ").format(v))");
    });
  });
  each(["es", "en", "fr"], function (l) {
    each(["Europe/Madrid", "America/New_York", "Asia/Tokyo", "+05:30", "Europe/London"], function (tz) {
      each([{ dateStyle: "medium", timeStyle: "long" }, { timeStyle: "full" }, { hour: "numeric", timeZoneName: "shortGeneric" }, { hour: "numeric", timeZoneName: "longGeneric" }], function (o) {
        var oo = JSON.parse(q(o)); oo.timeZone = tz;
        out.push(DATES + ".map(v => new Intl.DateTimeFormat(" + q(l) + ", " + q(oo) + ").format(v))");
      });
    });
  });
  each(["es", "en", "de"], function (l) {
    each([{ dateStyle: "long", timeStyle: "short" }, { weekday: "short", hour: "numeric", minute: "numeric" }, { era: "long", year: "numeric", month: "short", day: "numeric" }, { hour: "numeric", minute: "numeric", second: "numeric", fractionalSecondDigits: 3, timeZoneName: "short" }], function (o) {
      var oo = JSON.parse(q(o)); oo.timeZone = "UTC";
      out.push("new Intl.DateTimeFormat(" + q(l) + ", " + q(oo) + ").formatToParts(Date.UTC(2026,11,16,15,4,5,123))");
    });
  });
  each(L, function (l) {
    out.push("(d => [d.toLocaleString(" + q(l) + ", {timeZone:'UTC'}), d.toLocaleDateString(" + q(l) + ", {timeZone:'UTC'}), d.toLocaleTimeString(" + q(l) + ", {timeZone:'UTC'}), d.toLocaleDateString(" + q(l) + ", {timeZone:'UTC', weekday:'long'}), d.toLocaleTimeString(" + q(l) + ", {timeZone:'UTC', hour:'2-digit', minute:'2-digit'})])(new Date(Date.UTC(2026,11,16,15,4,5)))");
    out.push("(o => [o.hourCycle, o.hour12, o.hour, o.minute, o.calendar, o.numberingSystem, o.timeZone])(new Intl.DateTimeFormat(" + q(l) + ", {hour:'numeric', minute:'numeric', timeZone:'UTC'}).resolvedOptions())");
  });
  var RANGES = "[[Date.UTC(2026,11,16,9,4),Date.UTC(2026,11,16,10,30)],[Date.UTC(2026,11,16,9,4),Date.UTC(2026,11,16,15,30)],[Date.UTC(2026,11,16,9,4),Date.UTC(2026,11,18,9,4)],[Date.UTC(2026,10,16,9,4),Date.UTC(2026,11,25,9,4)],[Date.UTC(2025,10,16,9,4),Date.UTC(2026,11,25,10,4)],[Date.UTC(2026,11,16,9,4),Date.UTC(2026,11,16,9,4)]]";
  each(L, function (l) {
    each([{ dateStyle: "medium" }, { dateStyle: "long" }, { dateStyle: "short" }, { dateStyle: "short", timeStyle: "short" }, { year: "numeric", month: "short", day: "numeric" }, { hour: "numeric", minute: "numeric" }, { month: "long", year: "numeric" }, { month: "numeric", day: "numeric" }, { weekday: "short", month: "short", day: "numeric" }, { year: "numeric", month: "long", day: "numeric", hour: "numeric", minute: "numeric" }], function (o) {
      var oo = JSON.parse(q(o)); oo.timeZone = "UTC";
      out.push(RANGES + ".map(p => new Intl.DateTimeFormat(" + q(l) + ", " + q(oo) + ").formatRange(p[0], p[1]))");
    });
  });
  each(["es", "en"], function (l) {
    out.push("new Intl.DateTimeFormat(" + q(l) + ", {dateStyle:'medium', timeZone:'UTC'}).formatRangeToParts(Date.UTC(2026,11,16), Date.UTC(2026,11,18))");
    out.push("new Intl.DateTimeFormat(" + q(l) + ", {hour:'numeric', minute:'numeric', timeZone:'UTC'}).formatRangeToParts(Date.UTC(2026,11,16,9,4), Date.UTC(2026,11,16,10,30))");
  });

  // ---- plurales, tiempos relativos, listas ----
  each(L, function (l) {
    out.push("[0,1,2,3,5,11,21,1.5,1000000,0.5].map(v => new Intl.PluralRules(" + q(l) + ").select(v))");
    out.push("[0,1,2,3,4,8,11,21,22,23,80,101].map(v => new Intl.PluralRules(" + q(l) + ", {type:'ordinal'}).select(v))");
    out.push("[new Intl.PluralRules(" + q(l) + ").resolvedOptions().pluralCategories, new Intl.PluralRules(" + q(l) + ", {type:'ordinal'}).resolvedOptions().pluralCategories, new Intl.PluralRules(" + q(l) + ").selectRange(1, 5), new Intl.PluralRules(" + q(l) + ").selectRange(0, 1)]");
    each(["long", "short", "narrow"], function (s) {
      each(["always", "auto"], function (n) {
        out.push("['second','minute','hour','day','week','month','quarter','year'].map(u => [-2,-1,0,1,2,5,-5,1.5,1000].map(v => new Intl.RelativeTimeFormat(" + q(l) + ", " + q({ style: s, numeric: n }) + ").format(v, u)))");
      });
    });
    each(["conjunction", "disjunction", "unit"], function (t) {
      each(["long", "short", "narrow"], function (s) {
        out.push("[[],['a'],['a','b'],['a','b','c'],['a','b','c','d'],['padres','hijos'],['uno','otro'],['x','8'],['a','iglesia'],['a','hielo'],['siete','ocho'],['x','11']].map(v => new Intl.ListFormat(" + q(l) + ", " + q({ type: t, style: s }) + ").format(v))");
      });
    });
    each(["long", "short", "narrow"], function (s) {
      out.push("['US','ES','GB','DE','FR','MX','JP','BR','419','CN','IN','HK'].map(c => new Intl.DisplayNames(" + q(l) + ", {type:'region', style:" + q(s) + "}).of(c))");
      out.push("['USD','EUR','JPY','GBP','MXN','BRL'].map(c => new Intl.DisplayNames(" + q(l) + ", {type:'currency', style:" + q(s) + "}).of(c))");
      out.push("['era','year','quarter','month','weekOfYear','weekday','day','dayPeriod','hour','minute','second','timeZoneName'].map(c => new Intl.DisplayNames(" + q(l) + ", {type:'dateTimeField', style:" + q(s) + "}).of(c))");
    });
    out.push("['es','en','en-US','en-GB','es-419','es-MX','es-ES','pt-BR','pt-PT','fr-CA','zh-Hans','zh-Hant','de','ca','eu','gl','ja','ar','ru','zh-Hans-CN','en-Latn-US'].map(c => new Intl.DisplayNames(" + q(l) + ", {type:'language'}).of(c))");
    out.push("['es-MX','en-US','pt-BR','zh-Hant-TW'].map(c => new Intl.DisplayNames(" + q(l) + ", {type:'language', languageDisplay:'standard'}).of(c))");
    out.push("['Latn','Cyrl','Arab','Hans','Hant','Grek'].map(c => new Intl.DisplayNames(" + q(l) + ", {type:'script'}).of(c))");
    out.push("['gregory','buddhist','islamic','hebrew','japanese'].map(c => new Intl.DisplayNames(" + q(l) + ", {type:'calendar'}).of(c))");
  });
  out.push("new Intl.RelativeTimeFormat('es', {numeric:'auto'}).formatToParts(-3, 'day')");
  out.push("new Intl.RelativeTimeFormat('en').formatToParts(1234.5, 'hours')");
  out.push("new Intl.ListFormat('en').formatToParts(['a','b','c'])");

  // ---- colacion ----
  var WORDS = "['z','a','ñ','n','o','á','A','Z','ä','e','é','E','10','9','2','cote','côte','coté','côté','Ñandú','nube','ñu','nz','_a','-b',' c','ç','c','d','ch','ll','lm','ß','ss','st','æ','ae','af','Ω','α','я','а','','a b','ab','a-b','résumé','resume','Resume']";
  each(L, function (l) {
    each([{}, { numeric: true }, { sensitivity: "base" }, { caseFirst: "upper" }, { ignorePunctuation: true }], function (o) {
      out.push(WORDS + ".sort(new Intl.Collator(" + q(l) + ", " + q(o) + ").compare)");
    });
    out.push("[['a','A'],['a','á'],['a','b'],['ñ','n'],['ñ','o'],['a','a\\u0301'],['á','a\\u0301'],['x10','x9'],['','a']].map(p => ['base','accent','case','variant'].map(s => new Intl.Collator(" + q(l) + ", {sensitivity:s}).compare(p[0], p[1])))");
    out.push("[['a','B'],['ñ','o'],['é','f'],['Z','a'],['10','9']].map(p => p[0].localeCompare(p[1], " + q(l) + "))");
  });

  // ---- segmentacion ----
  var TEXTS = ["Hola, ¿qué tal? Bien (creo). Vale el Sr. López... fin", "can't stop 3,5 km/h a_b é 🇪🇸🇫🇷 👨‍👩‍👧 ok", "Mr. Smith went to Washington. He said: \"Hi!\" Then left.", "uno  dos\ttres\r\ncuatro"];
  each(["grapheme", "word", "sentence"], function (g) {
    each(TEXTS, function (t) {
      out.push("Array.from(new Intl.Segmenter('es', {granularity:" + q(g) + "}).segment(" + q(t) + "), s => s.isWordLike === undefined ? s.segment : [s.segment, s.isWordLike])");
    });
  });
  out.push("(s => [s.containing(0).segment, s.containing(5).index, s.containing(7).segment, s.containing(99)])(new Intl.Segmenter('en', {granularity:'word'}).segment('Hello, world!'))");

  // ---- etiquetas ----
  out.push("Intl.getCanonicalLocales(['EN-us','es-latn-es','iw','cmn-Hans-CN','en-u-kn-true','sr-latn-rs-u-ca-islamicc','de-1996-x-priv'])");
  out.push("['es','en','zh-TW','pt','und-US','sr','ca-ES','en-Latn-GB','eu'].map(t => [new Intl.Locale(t).maximize().toString(), new Intl.Locale(t).minimize().toString()])");
  out.push("(l => [l.language, l.script, l.region, l.calendar, l.hourCycle, l.numeric, l.baseName, l.toString()])(new Intl.Locale('es-Latn-ES-u-ca-gregory-hc-h23-kn', {numberingSystem:'latn'}))");
  out.push("['I','İ','ß','ǆ','straße'].map(s => [s.toLocaleUpperCase('es'), s.toLocaleLowerCase('es')])");
  // Nombres de unidad y de moneda con notacion cientifica o compacta: la forma del numero entero.
  out.push("[1,1e4,1000,0.001].map(v => [new Intl.NumberFormat('en', {style:'unit',unit:'bit',unitDisplay:'long',notation:'scientific'}).format(v), new Intl.NumberFormat('en', {style:'unit',unit:'bit',unitDisplay:'long',notation:'compact'}).format(v), new Intl.NumberFormat('en', {style:'currency',currency:'USD',currencyDisplay:'name',notation:'engineering'}).format(v)])");
  // Plural del nombre de moneda sin forma `many`, exponentes negativos y enteros de mas de 15 cifras.
  out.push("[0.5,1,2,2000000,1e21].map(v => new Intl.NumberFormat(\"es\", {\"notation\":\"compact\",\"style\":\"currency\",\"currency\":\"EUR\",\"currencyDisplay\":\"name\"}).format(v))");
  out.push("[0.5,1,2,2000000,1e21].map(v => new Intl.NumberFormat(\"es\", {\"notation\":\"compact\",\"compactDisplay\":\"long\",\"style\":\"currency\",\"currency\":\"USD\",\"currencyDisplay\":\"name\"}).format(v))");
  out.push("[0.5,1,1.5,2,1e6,2e6,1e21].map(v => new Intl.NumberFormat(\"fr\", {\"notation\":\"scientific\",\"style\":\"unit\",\"unit\":\"kilometer\",\"unitDisplay\":\"long\"}).format(v))");
  out.push("[0.5,1,1.5,2,1e6,2e6,1e21].map(v => new Intl.NumberFormat(\"fr\", {\"style\":\"unit\",\"unit\":\"kilometer\",\"unitDisplay\":\"long\"}).format(v))");
  out.push("[0.5,1,2,1e6,1e21].map(v => new Intl.NumberFormat(\"fr\", {\"notation\":\"engineering\",\"style\":\"currency\",\"currency\":\"EUR\",\"currencyDisplay\":\"name\"}).format(v))");
  out.push("[0.5,1,2,1e6,1e21].map(v => new Intl.PluralRules(\"fr\").select(v))");
  out.push("[0.5,1,2,2000000,1e21].map(v => new Intl.NumberFormat(\"it\", {\"notation\":\"compact\",\"style\":\"currency\",\"currency\":\"EUR\",\"currencyDisplay\":\"name\"}).format(v))");
  out.push("[1e14,1e15,1e16,1e17,1e18,1e19,2e15,1234567890123456789].map(v => new Intl.PluralRules(\"fr\").select(v))");
  out.push("[1e15,1e16,1e17,1e18,1e19,1e21].map(v => new Intl.NumberFormat(\"fr\", {\"style\":\"unit\",\"unit\":\"kilometer\",\"unitDisplay\":\"long\"}).format(v))");
  out.push("[0.5,1,2,1e21].map(v => new Intl.NumberFormat(\"pt-PT\", {\"notation\":\"scientific\",\"style\":\"unit\",\"unit\":\"meter\",\"unitDisplay\":\"long\"}).format(v))");
  return out;
})();
