// Pone los nombres globales del area como accesores que cargan `streams.js` al primer uso.
(function (load, names) {
'use strict';
const g = globalThis, dp = Object.defineProperty;
for (let i = 0; i < names.length; i++) {
  const n = names[i];
  dp(g, n, { get() { return load().classes[n]; }, set(value) { dp(g, n, { __proto__: null, value, writable: true, enumerable: false, configurable: true }); }, enumerable: false, configurable: true });
}
})
