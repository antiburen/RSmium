//! Traduccion entre los tipos de autorrelleno del motor y los del protocolo.

use rsm_engine::autofill as a;
use rsm_protocol::Rect;
use rsm_protocol::autofill as p;

pub fn role_out(r: a::Role) -> p::FieldRole {
    use a::Role as R;
    use p::FieldRole as F;
    match r {
        R::Username => F::Username,
        R::CurrentPassword => F::CurrentPassword,
        R::NewPassword => F::NewPassword,
        R::FullName => F::FullName,
        R::GivenName => F::GivenName,
        R::FamilyName => F::FamilyName,
        R::Email => F::Email,
        R::Tel => F::Tel,
        R::Organization => F::Organization,
        R::Street => F::Street,
        R::City => F::City,
        R::Region => F::Region,
        R::PostalCode => F::PostalCode,
        R::Country => F::Country,
    }
}

pub fn role_in(r: p::FieldRole) -> a::Role {
    use a::Role as R;
    use p::FieldRole as F;
    match r {
        F::Username => R::Username,
        F::CurrentPassword => R::CurrentPassword,
        F::NewPassword => R::NewPassword,
        F::FullName => R::FullName,
        F::GivenName => R::GivenName,
        F::FamilyName => R::FamilyName,
        F::Email => R::Email,
        F::Tel => R::Tel,
        F::Organization => R::Organization,
        F::Street => R::Street,
        F::City => R::City,
        F::Region => R::Region,
        F::PostalCode => R::PostalCode,
        F::Country => R::Country,
    }
}

fn kind_out(k: a::FormKind) -> p::FormKind {
    match k {
        a::FormKind::Login => p::FormKind::Login,
        a::FormKind::Signup => p::FormKind::Signup,
        a::FormKind::Change => p::FormKind::Change,
    }
}

pub fn field_out(f: a::FocusedField) -> Option<p::AutofillField> {
    let rect = Rect::new(f.rect.x, f.rect.y, f.rect.w, f.rect.h);
    rect.is_sane().then(|| p::AutofillField { id: f.id, role: role_out(f.role), rect, form: kind_out(f.form) })
}

pub fn submitted_out(s: a::Submitted) -> Option<p::SubmittedForm> {
    let f = p::SubmittedForm { kind: kind_out(s.kind), username: s.username, password: s.password, old_password: s.old_password };
    f.is_valid().then_some(f)
}

pub fn values_in(values: &[(p::FieldRole, String)]) -> Vec<(a::Role, String)> {
    values.iter().map(|(r, v)| (role_in(*r), v.clone())).collect()
}
