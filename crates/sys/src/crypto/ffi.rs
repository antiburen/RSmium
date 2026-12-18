//! Declaraciones FFI propias de CNG (bcrypt) y DPAPI (crypt32).

use std::ffi::c_void;

pub type NtStatus = i32;
pub type BcryptHandle = *mut c_void;

pub const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;
pub const BCRYPT_ALG_HANDLE_HMAC_FLAG: u32 = 0x0000_0008;
pub const _BCRYPT_BLOCK_PADDING: u32 = 0x0000_0001;
pub const BCRYPT_PAD_PKCS1: u32 = 0x0000_0002;
pub const BCRYPT_PAD_OAEP: u32 = 0x0000_0004;
pub const BCRYPT_PAD_PSS: u32 = 0x0000_0008;
pub const BCRYPT_AUTH_MODE_INFO_VERSION: u32 = 1;
pub const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;

#[repr(C)]
pub struct DataBlob {
    pub cb_data: u32,
    pub pb_data: *mut u8,
}

/// `BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO`.
#[repr(C)]
pub struct AuthInfo {
    pub cb_size: u32,
    pub dw_info_version: u32,
    pub pb_nonce: *mut u8,
    pub cb_nonce: u32,
    pub pb_auth_data: *mut u8,
    pub cb_auth_data: u32,
    pub pb_tag: *mut u8,
    pub cb_tag: u32,
    pub pb_mac_context: *mut u8,
    pub cb_mac_context: u32,
    pub cb_aad: u32,
    pub cb_data: u64,
    pub dw_flags: u32,
}

/// `BCRYPT_PKCS1_PADDING_INFO`.
#[repr(C)]
pub struct Pkcs1Info {
    pub psz_alg_id: *const u16,
}

/// `BCRYPT_PSS_PADDING_INFO`.
#[repr(C)]
pub struct PssInfo {
    pub psz_alg_id: *const u16,
    pub cb_salt: u32,
}

/// `BCRYPT_OAEP_PADDING_INFO`.
#[repr(C)]
pub struct OaepInfo {
    pub psz_alg_id: *const u16,
    pub pb_label: *mut u8,
    pub cb_label: u32,
}

#[link(name = "bcrypt")]
unsafe extern "system" {
    pub fn BCryptGenRandom(
        h_algorithm: BcryptHandle,
        pb_buffer: *mut u8,
        cb_buffer: u32,
        dw_flags: u32,
    ) -> NtStatus;
    pub fn BCryptOpenAlgorithmProvider(
        ph_algorithm: *mut BcryptHandle,
        psz_alg_id: *const u16,
        psz_implementation: *const u16,
        dw_flags: u32,
    ) -> NtStatus;
    pub fn BCryptCreateHash(
        h_algorithm: BcryptHandle,
        ph_hash: *mut BcryptHandle,
        pb_hash_object: *mut u8,
        cb_hash_object: u32,
        pb_secret: *const u8,
        cb_secret: u32,
        dw_flags: u32,
    ) -> NtStatus;
    pub fn BCryptHashData(
        h_hash: BcryptHandle,
        pb_input: *const u8,
        cb_input: u32,
        dw_flags: u32,
    ) -> NtStatus;
    pub fn BCryptFinishHash(
        h_hash: BcryptHandle,
        pb_output: *mut u8,
        cb_output: u32,
        dw_flags: u32,
    ) -> NtStatus;
    pub fn BCryptDestroyHash(h_hash: BcryptHandle) -> NtStatus;
    pub fn BCryptCloseAlgorithmProvider(h_algorithm: BcryptHandle, dw_flags: u32) -> NtStatus;
    pub fn BCryptSetProperty(
        h_object: BcryptHandle,
        psz_property: *const u16,
        pb_input: *const u8,
        cb_input: u32,
        dw_flags: u32,
    ) -> NtStatus;
    pub fn BCryptGenerateSymmetricKey(
        h_algorithm: BcryptHandle,
        ph_key: *mut BcryptHandle,
        pb_key_object: *mut u8,
        cb_key_object: u32,
        pb_secret: *const u8,
        cb_secret: u32,
        dw_flags: u32,
    ) -> NtStatus;
    pub fn BCryptEncrypt(
        h_key: BcryptHandle,
        pb_input: *const u8,
        cb_input: u32,
        p_padding_info: *mut c_void,
        pb_iv: *mut u8,
        cb_iv: u32,
        pb_output: *mut u8,
        cb_output: u32,
        pcb_result: *mut u32,
        dw_flags: u32,
    ) -> NtStatus;
    pub fn BCryptDecrypt(
        h_key: BcryptHandle,
        pb_input: *const u8,
        cb_input: u32,
        p_padding_info: *mut c_void,
        pb_iv: *mut u8,
        cb_iv: u32,
        pb_output: *mut u8,
        cb_output: u32,
        pcb_result: *mut u32,
        dw_flags: u32,
    ) -> NtStatus;
    pub fn BCryptDestroyKey(h_key: BcryptHandle) -> NtStatus;
    pub fn BCryptImportKeyPair(
        h_algorithm: BcryptHandle,
        h_import_key: BcryptHandle,
        psz_blob_type: *const u16,
        ph_key: *mut BcryptHandle,
        pb_input: *const u8,
        cb_input: u32,
        dw_flags: u32,
    ) -> NtStatus;
    pub fn BCryptExportKey(
        h_key: BcryptHandle,
        h_export_key: BcryptHandle,
        psz_blob_type: *const u16,
        pb_output: *mut u8,
        cb_output: u32,
        pcb_result: *mut u32,
        dw_flags: u32,
    ) -> NtStatus;
    pub fn BCryptGenerateKeyPair(
        h_algorithm: BcryptHandle,
        ph_key: *mut BcryptHandle,
        dw_length: u32,
        dw_flags: u32,
    ) -> NtStatus;
    pub fn BCryptFinalizeKeyPair(h_key: BcryptHandle, dw_flags: u32) -> NtStatus;
    pub fn BCryptSignHash(
        h_key: BcryptHandle,
        p_padding_info: *mut c_void,
        pb_input: *const u8,
        cb_input: u32,
        pb_output: *mut u8,
        cb_output: u32,
        pcb_result: *mut u32,
        dw_flags: u32,
    ) -> NtStatus;
    pub fn BCryptVerifySignature(
        h_key: BcryptHandle,
        p_padding_info: *mut c_void,
        pb_hash: *const u8,
        cb_hash: u32,
        pb_signature: *const u8,
        cb_signature: u32,
        dw_flags: u32,
    ) -> NtStatus;
    pub fn BCryptSecretAgreement(
        h_priv_key: BcryptHandle,
        h_pub_key: BcryptHandle,
        ph_agreed_secret: *mut BcryptHandle,
        dw_flags: u32,
    ) -> NtStatus;
    pub fn BCryptDeriveKey(
        h_shared_secret: BcryptHandle,
        pwsz_kdf: *const u16,
        p_parameter_list: *mut c_void,
        pb_derived_key: *mut u8,
        cb_derived_key: u32,
        pcb_result: *mut u32,
        dw_flags: u32,
    ) -> NtStatus;
    pub fn BCryptDestroySecret(h_secret: BcryptHandle) -> NtStatus;
    pub fn BCryptDeriveKeyPBKDF2(
        h_prf: BcryptHandle,
        pb_password: *const u8,
        cb_password: u32,
        pb_salt: *const u8,
        cb_salt: u32,
        c_iterations: u64,
        pb_derived_key: *mut u8,
        cb_derived_key: u32,
        dw_flags: u32,
    ) -> NtStatus;
}

#[link(name = "crypt32")]
unsafe extern "system" {
    pub fn CryptProtectData(
        p_data_in: *const DataBlob,
        sz_data_descr: *const u16,
        p_optional_entropy: *const DataBlob,
        pv_reserved: *mut c_void,
        p_prompt_struct: *mut c_void,
        dw_flags: u32,
        p_data_out: *mut DataBlob,
    ) -> i32;
    pub fn CryptUnprotectData(
        p_data_in: *const DataBlob,
        ppsz_data_descr: *mut *mut u16,
        p_optional_entropy: *const DataBlob,
        pv_reserved: *mut c_void,
        p_prompt_struct: *mut c_void,
        dw_flags: u32,
        p_data_out: *mut DataBlob,
    ) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    pub fn LocalFree(h_mem: *mut c_void) -> *mut c_void;
    pub fn GetLastError() -> u32;
}
