//! Compilar en el hilo que ejecuta no puede desbordar su pila: ni con fuentes muy anidados ni
//! cuando se hace al fondo de una recursion (`eval`, `new Function`, funciones aplazadas).

#![forbid(unsafe_code)]

use rsm_js::{Limits, Runtime};

/// Recorre hasta el fondo de una recursion por una funcion de la biblioteca (que si gasta pila
/// del hilo, al contrario que las llamadas entre funciones) y alli compila lo mas hondo que hay.
const SCRIPT: &str = r#"
const veces = 20000;
const anidado = (abre, medio, cierra) => abre.repeat(veces) + medio + cierra.repeat(veces);
const fuentes = [
  'x = /' + anidado('(', 'a', ')') + '/;',
  'x = /' + anidado('(?=', 'a', ')') + '/;',
  'x = ' + 'class extends '.repeat(veces) + 'a' + ' {}'.repeat(veces) + ';',
  anidado('(function(){', '', '})') + ';',
  anidado('(class { m() {', '', '} })') + ';',
  'x = ' + anidado('`${', '1', '}`') + ';',
  'var f = ' + 'x=>'.repeat(veces) + '1;',
  'x = a' + '.b'.repeat(veces) + ';',
  'x = a' + '()'.repeat(veces) + ';',
  // Grande y poco anidado: con pila se compila aqui; al fondo, en otro hilo.
  'var y = 0;' + 'y = y + 1;'.repeat(veces),
];
let alto = 0;
function baja(n, en, hacer) {
  if (n === en) return hacer();
  return [0].map(() => { if (n + 1 > alto) alto = n + 1; return baja(n + 1, en, hacer); })[0];
}
try { baja(0, -1, null) } catch (e) { if (!(e instanceof RangeError)) throw e }
const fondo = alto;
let compilados = 0, rechazados = 0;
for (const atras of [2, 3, 4, 6, 10, 20, 40, fondo >> 2, fondo >> 1]) {
  for (const fuente of fuentes) {
    try {
      baja(0, fondo - atras, () => new Function(fuente));
      baja(0, fondo - atras, () => (0, eval)(fuente));
      compilados++;
    } catch (e) {
      if (!(e instanceof RangeError || e instanceof SyntaxError)) throw e;
      rechazados++;
    }
  }
}
`${fondo > 20} ${compilados > 0} ${rechazados > 0}`
"#;

fn run_on(stack: usize) {
    std::thread::Builder::new()
        .stack_size(stack)
        .spawn(|| {
            let mut rt = Runtime::new(Limits::default());
            let v = rt.eval(SCRIPT, "pila.js").unwrap();
            assert_eq!(rt.value_to_string(v).unwrap(), "true true true");
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn en_una_pila_menor_que_la_del_hilo_principal() {
    // El hilo principal tiene 1 MiB. Con 768 KiB la recursion entra, pero en lo que sobra al
    // fondo no cabe el analisis mas hondo: sin mirar la pila gastada, la prueba desborda.
    run_on(768 << 10);
}

#[test]
fn en_la_pila_de_un_worker() {
    run_on(4 << 20);
}

#[test]
fn una_herencia_encadenada_sin_fin_da_error() {
    // Ni el hilo de pila amplia aguanta una recursion sin contar.
    let mut rt = Runtime::new(Limits::default());
    let src = "const n = 400000; try { new Function('x = ' + 'class extends '.repeat(n) + 'a' + ' {}'.repeat(n)); 'compilado' } catch (e) { e.name }";
    let v = rt.eval(src, "herencia.js").unwrap();
    let name = rt.value_to_string(v).unwrap();
    assert!(name == "RangeError" || name == "SyntaxError", "{name}");
}
