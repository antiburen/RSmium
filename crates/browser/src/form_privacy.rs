//! Lo escrito en formularios que no llega al disco aunque se recuerde en memoria: numeros de
//! tarjeta que la pagina no marca (y con ellos su formulario entero: caducidad, codigo) y los
//! campos que por su nombre son un codigo de tarjeta o un IBAN.

use rsm_host::frame_forms::FrameForm;
use rsm_protocol::{FormState, SavedControl};
use std::collections::HashSet;

/// De 13 a 19 digitos, con o sin espacios y guiones, que cumplen Luhn.
fn card_number(value: &str) -> bool {
    let mut digits = Vec::new();
    for c in value.chars() {
        match c.to_digit(10) {
            Some(d) if digits.len() < 19 => digits.push(d),
            None if c == '-' || c.is_whitespace() => {}
            _ => return false,
        }
    }
    let sum: u32 = digits.iter().rev().enumerate().map(|(i, &d)| if i % 2 == 1 { d * 2 / 10 + d * 2 % 10 } else { d }).sum();
    digits.len() >= 13 && sum.is_multiple_of(10)
}

fn pays(c: &SavedControl) -> bool {
    c.values.iter().any(|v| card_number(v))
}

/// Lo que de una pagina se puede escribir en disco: lo del documento de la pestana (camino vacio) y
/// lo de cada marco. Con un numero de tarjeta en cualquiera de ellos, de los marcos no va nada, ni
/// los campos sueltos del de arriba.
pub(crate) fn page_for_disk(top: Option<&FormState>, frames: &[FrameForm]) -> Vec<(Vec<u32>, FormState)> {
    let paid = !frames.is_empty() && top.into_iter().chain(frames.iter().map(|f| &f.form)).any(|f| f.controls.iter().any(pays));
    let top = top.map(|f| (Vec::new(), for_disk(f, paid)));
    let frames = frames.iter().filter(|_| !paid).map(|f| (f.path.clone(), for_disk(&f.form, false)));
    top.into_iter().chain(frames).collect()
}

/// Lo que de `form` se puede escribir en disco; `paid`: hay un pago en otro documento de la pagina.
fn for_disk(form: &FormState, paid: bool) -> FormState {
    let paying: HashSet<&str> = form.controls.iter().filter(|c| pays(c)).map(|c| c.form.as_str()).collect();
    // Los componentes con sombra (su firma empieza por el anfitrion) y los campos sueltos pueden ser
    // trozos de un mismo pago aunque su firma no sea la misma: con un numero en uno, no va ninguno.
    let loose = |f: &str| f.starts_with('<') || f.ends_with("No owner");
    let spread = paid || paying.iter().any(|f| loose(f));
    let kept = |c: &&SavedControl| !c.card_code && !paying.contains(c.form.as_str()) && !(spread && loose(&c.form));
    let controls = form.controls.iter().filter(kept).cloned().collect();
    FormState { url: form.url.clone(), controls }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn card_numbers_and_what_goes_with_them_stay_off_the_disk() {
        for card in ["4111111111111111", "4111 1111 1111 1111", "4111-1111-1111-1111", "378282246310005", "4222222222222"] {
            assert!(card_number(card), "{card}");
        }
        // Que no cumple Luhn, corto, largo o con algo mas.
        for other in ["4111111111111112", "411111111111", "41111111111111111115", "tarjeta 4111111111111111", "", "600 123 456"] {
            assert!(!card_number(other), "{other}");
        }
        let control = |form: &str, value: &str, card_code: bool| {
            let (name, kind, values) = (String::new(), "text".into(), vec![value.into()]);
            SavedControl { form: form.into(), name, kind, nth: 0, values, card_code }
        };
        let form = FormState {
            url: "https://a.test/".into(),
            controls: vec![
                control("pago", "4111 1111 1111 1111", false),
                control("pago", "12/30", false),
                control("pago", "123", false),
                control("otro", "Ana", false),
                control("otro", "123", true),
            ],
        };
        let kept: Vec<String> = for_disk(&form, false).controls.into_iter().flat_map(|c| c.values).collect();
        assert_eq!(kept, ["Ana"]);
        // Un componente con sombra suele ser un campo de un formulario mayor: con un numero de tarjeta
        // en alguno, no va ninguno de los sueltos ni de los de sombra.
        let form = FormState {
            url: "https://a.test/".into(),
            controls: vec![
                control("<x-numero> No owner", "4111 1111 1111 1111", false),
                control("<x-caducidad> No owner", "12/30", false),
                control("<x-pago> https://a.test/p [n ] #0", "123", false),
                control("No owner", "456", false),
                control("https://a.test/otro [a ] #0", "Ana", false),
            ],
        };
        let kept: Vec<String> = for_disk(&form, false).controls.into_iter().flat_map(|c| c.values).collect();
        assert_eq!(kept, ["Ana"]);
        // Con un numero de tarjeta en cualquier documento, de los marcos no va nada a disco, ni
        // los campos sueltos del de arriba; sin el, va todo.
        let page = |control: SavedControl| FormState { url: "https://a.test/".into(), controls: vec![control] };
        let top = page(control("No owner", "Ana", false));
        for (value, kept) in [("Eva", vec!["Ana", "Eva"]), ("4111 1111 1111 1111", vec![])] {
            let frames = [FrameForm { path: vec![0], form: page(control("No owner", value, false)) }];
            let got: Vec<String> = page_for_disk(Some(&top), &frames).into_iter().flat_map(|f| f.1.controls).flat_map(|c| c.values).collect();
            assert_eq!(got, kept);
        }
    }
}
