use super::*;
use std::mem::{offset_of, size_of};

// Numeros sacados compilando `webauthn.h` (x64): si no cuadran, Windows leeria basura.
#[test]
fn structures_match_the_c_header() {
    assert_eq!(
        [size_of::<RpEntity>(), size_of::<UserEntity>(), size_of::<ClientData>(), size_of::<CoseParam>(), size_of::<CoseParams>()],
        [32, 40, 24, 24, 16]
    );
    assert_eq!(
        [size_of::<PlainCredential>(), size_of::<PlainCredentials>(), size_of::<CredentialEx>(), size_of::<CredentialList>(), size_of::<Extensions>()],
        [24, 16, 32, 16, 16]
    );
    type M = MakeOptions;
    assert_eq!([offset_of!(M, credentials), offset_of!(M, extensions), offset_of!(M, attachment), offset_of!(M, require_resident_key)], [8, 24, 40, 44]);
    assert_eq!([offset_of!(M, user_verification), offset_of!(M, attestation), offset_of!(M, flags), offset_of!(M, cancellation_id)], [48, 52, 56, 64]);
    assert_eq!(
        [offset_of!(M, exclude), offset_of!(M, enterprise_attestation), offset_of!(M, prefer_resident_key), offset_of!(M, private_mode)],
        [72, 80, 88, 92]
    );
    type G = GetOptions;
    assert_eq!(
        [offset_of!(G, attachment), offset_of!(G, user_verification), offset_of!(G, flags), offset_of!(G, u2f_app_id), offset_of!(G, cancellation_id)],
        [40, 44, 48, 56, 72]
    );
    assert_eq!(
        [offset_of!(G, allow), offset_of!(G, large_blob_operation), offset_of!(G, large_blob), offset_of!(G, hmac_salts), offset_of!(G, private_mode)],
        [80, 88, 96, 104, 112]
    );
    type A = RawAttestation;
    assert_eq!([offset_of!(A, format), offset_of!(A, auth_data), offset_of!(A, statement), offset_of!(A, object), offset_of!(A, id)], [8, 24, 40, 72, 88]);
    assert_eq!(
        [offset_of!(A, used_transport), offset_of!(A, resident_key), offset_of!(A, unsigned), offset_of!(A, hmac_secret), offset_of!(A, transports)],
        [112, 124, 136, 144, 156]
    );
    type R = RawAssertion;
    assert_eq!(
        [offset_of!(R, auth_data), offset_of!(R, signature), offset_of!(R, credential), offset_of!(R, user_id), offset_of!(R, used_transport)],
        [8, 24, 32, 64, 120]
    );
}

#[test]
fn option_versions_follow_the_api_version() {
    assert_eq!([1, 2, 3, 4, 9].map(make_options_version), [3, 3, 4, 5, 5]);
    assert_eq!([1, 2, 3, 4, 9].map(get_options_version), [4, 4, 5, 6, 6]);
}

#[test]
fn a_private_profile_on_an_old_system_only_gets_external_keys() {
    let mut req = MakeRequest {
        rp_id: String::new(),
        rp_name: String::new(),
        user_id: Vec::new(),
        user_name: String::new(),
        user_display_name: String::new(),
        algorithms: Vec::new(),
        client_data_json: Vec::new(),
        timeout_ms: 0,
        attachment: Attachment::Platform,
        resident_key: Requirement::Discouraged,
        user_verification: Requirement::Preferred,
        attestation: Conveyance::None,
        exclude: Vec::new(),
        private_mode: true,
    };
    assert_eq!(attachment(3, &req), 2);
    assert_eq!(attachment(4, &req), 1);
    req.private_mode = false;
    assert_eq!(attachment(3, &req), 1);
}

#[test]
fn windows_errors_become_the_classes_of_the_header() {
    assert_eq!(failure(0x8009_000Fu32 as i32), Failure::InvalidState);
    assert_eq!(failure(0x8009_0036u32 as i32), Failure::NotAllowed);
    assert_eq!(failure(0x8007_04C7u32 as i32), Failure::NotAllowed);
    assert_eq!(failure(0x8009_0027u32 as i32), Failure::NotSupported);
    assert_eq!(failure(0x8009_0023u32 as i32), Failure::Constraint);
    assert_eq!(failure(-1), Failure::Unknown);
}

/// No muestra nada: sin ventana el proveedor no llega a llamar al sistema.
#[test]
fn without_an_owner_window_no_dialog_is_ever_shown() {
    let Some(provider) = WindowsAuthenticator::load() else { return };
    let _ = provider.platform_available(false);
    let get = GetRequest {
        rp_id: "example.test".into(),
        client_data_json: b"{}".to_vec(),
        timeout_ms: 1,
        allow: Vec::new(),
        user_verification: Requirement::Preferred,
        private_mode: false,
    };
    assert_eq!(provider.get_assertion(Owner::NONE, &get, &Cancel::default()), Err(Failure::NotAllowed));
}

#[test]
fn the_cancellation_is_repeated_with_growing_pauses_while_the_call_runs() {
    let running = AtomicBool::new(true);
    let aborts = std::cell::Cell::new(0);
    let mut pauses = Vec::new();
    insist(
        &running,
        || aborts.set(aborts.get() + 1),
        |d| {
            pauses.push(d.as_millis());
            running.store(pauses.len() < 8, Ordering::SeqCst);
        },
    );
    assert_eq!(aborts.get(), 8);
    assert_eq!(pauses, [100, 200, 400, 800, 1600, 2000, 2000, 2000]);
}

#[test]
fn the_cancellation_gives_up_long_after_the_longest_timeout() {
    let mut total = Duration::ZERO;
    insist(&AtomicBool::new(true), || (), |d| total += d);
    assert!(total > Duration::from_secs(15 * 60));
}
