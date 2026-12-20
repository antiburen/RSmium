//! Contador de trabajo del parser y del serializador: cuantos pasos dieron (caracteres
//! consumidos, elementos recorridos de las pilas, iteraciones de sus bucles). Con el, las
//! pruebas comprueban que el coste crece en linea con la entrada sin cronometrar (NORMAS,
//! regla 9). Solo existe con la caracteristica `contador` (la activan las pruebas del crate);
//! sin ella no cuesta nada.

#[cfg(feature = "contador")]
thread_local! {
    static WORK: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Suma `n` pasos.
#[inline(always)]
pub(crate) fn add(n: usize) {
    #[cfg(feature = "contador")]
    WORK.with(|w| w.set(w.get() + n as u64));
    #[cfg(not(feature = "contador"))]
    let _ = n;
}

/// Un paso por elemento recorrido de `v`.
#[inline(always)]
pub(crate) fn counted<T>(v: &[T]) -> Counted<'_, T> {
    Counted(v.iter())
}

/// Recorrido de un trozo que cuenta un paso por elemento (ver [`counted`]).
#[derive(Clone)]
pub(crate) struct Counted<'a, T>(std::slice::Iter<'a, T>);

impl<'a, T> Iterator for Counted<'a, T> {
    type Item = &'a T;
    #[inline(always)]
    fn next(&mut self) -> Option<&'a T> {
        let x = self.0.next();
        add(x.is_some() as usize);
        x
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        self.0.size_hint()
    }
}

impl<'a, T> DoubleEndedIterator for Counted<'a, T> {
    #[inline(always)]
    fn next_back(&mut self) -> Option<&'a T> {
        let x = self.0.next_back();
        add(x.is_some() as usize);
        x
    }
}

impl<T> ExactSizeIterator for Counted<'_, T> {}

/// Pasos dados en este hilo desde la llamada anterior.
#[cfg(feature = "contador")]
pub fn take() -> u64 {
    WORK.with(|w| w.replace(0))
}
