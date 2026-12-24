use super::fake::Fake;
use super::*;

fn key(n: u8) -> IdKey {
    IdKey::new([n; 32])
}

fn shown(v: &[MediaDevice]) -> Vec<(DeviceKind, &str)> {
    v.iter().map(|d| (d.kind, d.label.as_str())).collect()
}

const SITE: &str = "https://a.example";

#[test]
fn without_permission_one_blank_entry_per_class() {
    let fake = Fake::default();
    fake.simulate_cameras(3);
    let v = view(&fake.devices(), false, false, &key(1), SITE);
    assert_eq!(shown(&v), [(DeviceKind::AudioInput, ""), (DeviceKind::VideoInput, ""), (DeviceKind::AudioOutput, "")]);
    assert!(v.iter().all(|d| d.id.is_empty() && d.group.is_empty()));
    fake.simulate_cameras(0);
    let v = view(&fake.devices(), false, false, &key(1), SITE);
    assert_eq!(shown(&v), [(DeviceKind::AudioInput, ""), (DeviceKind::AudioOutput, "")]);
}

#[test]
fn each_permission_exposes_only_its_classes() {
    let fake = Fake::default();
    let v = view(&fake.devices(), true, false, &key(1), SITE);
    assert_eq!(
        shown(&v),
        [
            (DeviceKind::AudioInput, "Default - Microfono de prueba"),
            (DeviceKind::AudioInput, "Microfono de prueba"),
            (DeviceKind::VideoInput, ""),
            (DeviceKind::AudioOutput, "Default - Altavoces de prueba"),
            (DeviceKind::AudioOutput, "Altavoces de prueba"),
        ]
    );
    assert_eq!((v[0].id.as_str(), v[1].id.len(), &v[0].group), ("default", 64, &v[1].group));
    fake.simulate_cameras(2);
    let v = view(&fake.devices(), false, true, &key(1), SITE);
    assert_eq!(
        shown(&v),
        [
            (DeviceKind::AudioInput, ""),
            (DeviceKind::VideoInput, "Camara de prueba 1"),
            (DeviceKind::VideoInput, "Camara de prueba 2"),
            (DeviceKind::AudioOutput, ""),
        ]
    );
}

#[test]
fn identifiers_depend_on_site_and_key() {
    let fake = Fake::default();
    let id = |k: u8, origin: &str| {
        let v = view(&fake.devices(), false, true, &key(k), origin);
        v.into_iter().find(|d| d.kind == DeviceKind::VideoInput).map(|d| (d.id, d.group)).unwrap_or_default()
    };
    let (first, group) = id(1, SITE);
    assert_eq!(first.len(), 64);
    assert!(first.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_ne!(first, group);
    assert_eq!(id(1, SITE), (first.clone(), group));
    assert_ne!(id(1, "https://b.example").0, first);
    assert_ne!(id(2, SITE).0, first);
    assert_ne!(IdKey::random().map(|k| k.bytes()), IdKey::random().map(|k| k.bytes()));
}

#[test]
fn long_names_and_long_lists_are_cut() {
    let many: Vec<Device> = (0..100)
        .map(|i| Device { kind: DeviceKind::VideoInput, system_id: i.to_string(), label: "ñ".repeat(400), group: "g".into(), default: false })
        .collect();
    let v = view(&many, true, true, &key(1), SITE);
    assert_eq!(v.len(), MAX_DEVICES);
    assert!(v.iter().all(|d| d.is_valid()));
}
