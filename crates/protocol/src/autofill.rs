//! Tipos del gestor de contrasenas y del autorrelleno.
//!
//! El renderer solo anuncia que campo tiene el foco y que se envio; nunca pide credenciales. El
//! navegador decide si rellena, con que y en que documento, segun el origen que el mismo fijo.

use crate::types::Rect;
use crate::{wire_struct, wire_unit_enum};

/// Longitud maxima (bytes) de un usuario, una contrasena o un dato de direccion.
pub const MAX_VALUE: usize = 1024;
/// Valores maximos de una orden de relleno.
pub const MAX_FILL_VALUES: usize = 16;

wire_unit_enum! {
    /// Papel de un campo de formulario.
    pub enum FieldRole {
        Username = 0, CurrentPassword = 1, NewPassword = 2, FullName = 3, GivenName = 4, FamilyName = 5,
        Email = 6, Tel = 7, Organization = 8, Street = 9, City = 10, Region = 11, PostalCode = 12, Country = 13,
    }
}

impl FieldRole {
    pub fn is_credential(self) -> bool {
        matches!(self, FieldRole::Username | FieldRole::CurrentPassword | FieldRole::NewPassword)
    }
    pub fn is_password(self) -> bool {
        matches!(self, FieldRole::CurrentPassword | FieldRole::NewPassword)
    }
}

wire_unit_enum! {
    pub enum FormKind { Login = 0, Signup = 1, Change = 2 }
}

wire_struct! {
    /// Campo con el foco que se puede rellenar.
    pub struct AutofillField {
        /// Lo elige el renderer; vuelve en la orden de relleno.
        pub id: u32,
        pub role: FieldRole,
        /// Caja del campo en pixeles fisicos de la superficie.
        pub rect: Rect,
        pub form: FormKind,
    }
}

wire_struct! {
    /// Formulario con contrasena a punto de enviarse.
    pub struct SubmittedForm {
        pub kind: FormKind,
        pub username: String,
        pub password: String,
        pub old_password: String,
    }
}

impl SubmittedForm {
    pub fn is_valid(&self) -> bool {
        let ok = |s: &str| s.len() <= MAX_VALUE && !s.chars().any(char::is_control);
        !self.password.is_empty() && ok(&self.username) && ok(&self.password) && ok(&self.old_password)
    }
}

/// Valores de una orden de relleno: sin repetir papeles, acotados y sin controles.
pub fn valid_fill(values: &[(FieldRole, String)]) -> bool {
    values.len() <= MAX_FILL_VALUES
        && values.iter().enumerate().all(|(i, (r, v))| v.len() <= MAX_VALUE && !v.chars().any(char::is_control) && !values[..i].iter().any(|(q, _)| q == r))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DecodeError, ToBrowser, ToRenderer};

    fn form(password: &str) -> SubmittedForm {
        SubmittedForm { kind: FormKind::Login, username: "ana".into(), password: password.into(), old_password: String::new() }
    }

    #[test]
    fn roundtrip() {
        let field = AutofillField { id: 7, role: FieldRole::CurrentPassword, rect: Rect::new(1, 2, 30, 20), form: FormKind::Login };
        for m in [
            ToBrowser::AutofillFocus { page: 1, doc: 2, field: Some(field) },
            ToBrowser::AutofillFocus { page: 1, doc: 2, field: None },
            ToBrowser::FormSubmitted { page: 1, doc: 2, form: form("secreta") },
        ] {
            assert_eq!(ToBrowser::decode(&m.encode()).unwrap(), m);
        }
        let fill =
            ToRenderer::AutofillFill { page: 1, doc: 2, field: 7, values: vec![(FieldRole::Username, "ana".into()), (FieldRole::CurrentPassword, "x".into())] };
        assert_eq!(ToRenderer::decode(&fill.encode()).unwrap(), fill);
    }

    #[test]
    fn hostile_values_are_rejected() {
        let bad = |m: ToBrowser| matches!(ToBrowser::decode(&m.encode()), Err(DecodeError::BadValue(_)));
        assert!(bad(ToBrowser::FormSubmitted { page: 1, doc: 2, form: form("") }));
        assert!(bad(ToBrowser::FormSubmitted { page: 1, doc: 2, form: form(&"x".repeat(MAX_VALUE + 1)) }));
        assert!(bad(ToBrowser::FormSubmitted { page: 1, doc: 2, form: form("a\u{0}b") }));
        let rect = Rect::new(0, 0, -5, 10);
        assert!(bad(ToBrowser::AutofillFocus {
            page: 1,
            doc: 2,
            field: Some(AutofillField { id: 1, role: FieldRole::Username, rect, form: FormKind::Login })
        }));
        assert!(!valid_fill(&[(FieldRole::Username, "a".into()), (FieldRole::Username, "b".into())]));
        assert!(!valid_fill(&vec![(FieldRole::Email, String::new()); MAX_FILL_VALUES + 1]));
    }
}
