use super::*;

/// Un microfono, `cameras` camaras y una salida.
fn devices(cameras: u32) -> Vec<Device> {
    let device = |kind, id: &str, label: &str, default| Device { kind, system_id: id.into(), label: label.into(), group: String::new(), default };
    let mut out = vec![device(DeviceKind::AudioInput, "micro-1", "Microfono de prueba", true)];
    for i in 1..=cameras {
        out.push(device(DeviceKind::VideoInput, &format!("camara-{i}"), &format!("Camara de prueba {i}"), i == 1));
    }
    out.push(device(DeviceKind::AudioOutput, "altavoz-1", "Altavoces de prueba", true));
    out
}

fn key(n: u8) -> IdKey {
    IdKey::new([n; 32])
}

fn shown(v: &[MediaDevice]) -> Vec<(DeviceKind, &str)> {
    v.iter().map(|d| (d.kind, d.label.as_str())).collect()
}

const SITE: &str = "https://a.example";

#[test]
fn without_permission_one_blank_entry_per_class() {
    let v = view(&devices(3), false, false, &key(1), SITE);
    assert_eq!(shown(&v), [(DeviceKind::AudioInput, ""), (DeviceKind::VideoInput, ""), (DeviceKind::AudioOutput, "")]);
    assert!(v.iter().all(|d| d.id.is_empty() && d.group.is_empty()));
    let v = view(&devices(0), false, false, &key(1), SITE);
    assert_eq!(shown(&v), [(DeviceKind::AudioInput, ""), (DeviceKind::AudioOutput, "")]);
}

#[test]
fn each_permission_exposes_only_its_classes() {
    let v = view(&devices(1), true, false, &key(1), SITE);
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
    let v = view(&devices(2), false, true, &key(1), SITE);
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
    let id = |k: u8, origin: &str| {
        let v = view(&devices(1), false, true, &key(k), origin);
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

#[test]
fn the_microphone_asked_for_by_identifier_or_the_default_one() {
    let mic = |id: &str, default| Device { kind: DeviceKind::AudioInput, system_id: id.into(), label: id.into(), group: String::new(), default };
    let devices = [mic("a", false), mic("b", true)];
    let id = |system: &str| {
        let v = view(&devices, true, false, &key(1), SITE);
        v.into_iter().find(|d| d.label == system).map(|d| d.id).unwrap_or_default()
    };
    let chosen = |exact: &str, ideal: &str| choose(&devices, exact, ideal, &key(1), SITE).map(|d| d.system_id.clone());
    assert_eq!(chosen("", ""), Ok("b".into()));
    assert_eq!(chosen("default", ""), Ok("b".into()));
    assert_eq!(chosen(&id("a"), ""), Ok("a".into()));
    assert_eq!(chosen("", &id("a")), Ok("a".into()));
    assert_eq!(chosen("", "nadie"), Ok("b".into()));
    assert_eq!(chosen("nadie", &id("a")), Err(CaptureError::Overconstrained));
    // El de otro sitio no vale aqui.
    let other = choose(&devices, &id("a"), "", &key(1), "https://b.example");
    assert_eq!(other.map(|d| d.system_id.clone()), Err(CaptureError::Overconstrained));
    assert_eq!(choose(&[], "", "", &key(1), SITE).err(), Some(CaptureError::NotFound));
}
