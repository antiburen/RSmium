# rsm-js-base

Base del motor JavaScript: el valor de 8 bytes (NaN-boxing sin `unsafe`) con sus identificadores y
claves de propiedad, cadenas Latin-1/UTF-16, conversion entre numeros y texto (`Number.prototype.toString`,
`toFixed`, `toExponential`...), enteros grandes de `BigInt` y tablas de Unicode (categorias, mayusculas,
normalizacion). Salio de `rsm-js` (docs/DIVISION-DE-CRATES.md); los integradores siguen usando `rsm-js`.

## Dependencias permitidas
Ninguna (solo `std`).

## Interfaz publica
- `value::Value`, reexportado como `rsm_js::Value`.
- El resto es interno de rsm-js (`#[doc(hidden)]`): identificadores del heap, `PropKey`, `Str`,
  `Big`, `numconv`, `unicode` y la macro `ids!`.

## Invariantes de seguridad
- Un `Value` es un indice comprobado, no un puntero: uno caducado o fabricado no compromete la
  memoria, como mucho se refiere a otro objeto.
- Las conversiones y la aritmetica de `BigInt` estan acotadas (`MAX_LIMBS`); nunca un panico por
  entrada de la pagina.

## Como probarlo
`cargo test -p rsm-js-base`; las pruebas de integracion y test262 siguen en `rsm-js`.

## Archivos clave
`src/value.rs`, `src/strings.rs`, `src/numconv.rs`, `src/bigint.rs`, `src/unicode.rs`. Generado:
`src/unicode_data.rs`.
