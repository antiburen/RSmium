//! Declaraciones FFI propias de CNG (bcrypt) y DPAPI (crypt32).

use std::ffi::c_void;

pub type NtStatus = i32;
pub type BcryptHandle = *mut c_void;

pub const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;
pub const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;

#[repr(C)]
pub struct DataBlob {
    pub cb_data: u32,
    pub pb_data: *mut u8,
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
