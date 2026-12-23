//! Declaraciones FFI propias de SSPI/Schannel (secur32) y de CryptoAPI (crypt32)
//! necesarias para el cliente TLS y la validacion de certificados.

#![allow(non_snake_case, non_camel_case_types, dead_code, clippy::upper_case_acronyms)]

use std::ffi::c_void;

pub type SECURITY_STATUS = i32;

#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct SecHandle {
    pub dwLower: usize,
    pub dwUpper: usize,
}

impl SecHandle {
    pub fn is_null(&self) -> bool {
        self.dwLower == 0 && self.dwUpper == 0
    }
}

#[repr(C)]
pub struct SecBuffer {
    pub cbBuffer: u32,
    pub BufferType: u32,
    pub pvBuffer: *mut c_void,
}

#[repr(C)]
pub struct SecBufferDesc {
    pub ulVersion: u32,
    pub cBuffers: u32,
    pub pBuffers: *mut SecBuffer,
}

#[repr(C)]
pub struct TLS_PARAMETERS {
    pub cAlpnIds: u32,
    pub rgstrAlpnIds: *mut c_void,
    pub grbitDisabledProtocols: u32,
    pub cDisabledCrypto: u32,
    pub pDisabledCrypto: *mut c_void,
    pub dwFlags: u32,
}

#[repr(C)]
pub struct SCH_CREDENTIALS {
    pub dwVersion: u32,
    pub dwCredFormat: u32,
    pub cCreds: u32,
    pub paCred: *mut *const c_void,
    pub hRootStore: *mut c_void,
    pub cMappers: u32,
    pub aphMappers: *mut *mut c_void,
    pub dwSessionLifespan: u32,
    pub dwFlags: u32,
    pub cTlsParameters: u32,
    pub pTlsParameters: *mut TLS_PARAMETERS,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct SecPkgContext_StreamSizes {
    pub cbHeader: u32,
    pub cbTrailer: u32,
    pub cbMaximumMessage: u32,
    pub cBuffers: u32,
    pub cbBlockSize: u32,
}

#[repr(C)]
#[derive(Default)]
pub struct SecPkgContext_ConnectionInfo {
    pub dwProtocol: u32,
    pub aiCipher: u32,
    pub dwCipherStrength: u32,
    pub aiHash: u32,
    pub dwHashStrength: u32,
    pub aiExch: u32,
    pub dwExchStrength: u32,
}

pub const SZ_ALG_MAX_SIZE: usize = 64;

#[repr(C)]
pub struct SecPkgContext_CipherInfo {
    pub dwVersion: u32,
    pub dwProtocol: u32,
    pub dwCipherSuite: u32,
    pub dwBaseCipherSuite: u32,
    pub szCipherSuite: [u16; SZ_ALG_MAX_SIZE],
    pub szCipher: [u16; SZ_ALG_MAX_SIZE],
    pub dwCipherLen: u32,
    pub dwCipherBlockLen: u32,
    pub szHash: [u16; SZ_ALG_MAX_SIZE],
    pub dwHashLen: u32,
    pub szExchange: [u16; SZ_ALG_MAX_SIZE],
    pub dwMinExchangeLen: u32,
    pub dwMaxExchangeLen: u32,
    pub szCertificate: [u16; SZ_ALG_MAX_SIZE],
    pub dwKeyType: u32,
}

#[repr(C)]
pub struct SecPkgContext_ApplicationProtocol {
    pub ProtoNegoStatus: u32,
    pub ProtoNegoExt: u32,
    pub ProtocolIdSize: u8,
    pub ProtocolId: [u8; 255],
}

// Estados.
pub const SEC_E_OK: i32 = 0;
pub const SEC_I_CONTINUE_NEEDED: i32 = 0x0009_0312;
pub const SEC_I_CONTEXT_EXPIRED: i32 = 0x0009_0317;
pub const SEC_I_INCOMPLETE_CREDENTIALS: i32 = 0x0009_0320;
pub const SEC_I_RENEGOTIATE: i32 = 0x0009_0321;
pub const SEC_E_INCOMPLETE_MESSAGE: i32 = 0x8009_0318_u32 as i32;
pub const SEC_E_CONTEXT_EXPIRED: i32 = 0x8009_0317_u32 as i32;

// Tipos de buffer.
pub const SECBUFFER_VERSION: u32 = 0;
pub const SECBUFFER_EMPTY: u32 = 0;
pub const SECBUFFER_DATA: u32 = 1;
pub const SECBUFFER_TOKEN: u32 = 2;
pub const SECBUFFER_EXTRA: u32 = 5;
pub const SECBUFFER_STREAM_TRAILER: u32 = 6;
pub const SECBUFFER_STREAM_HEADER: u32 = 7;
pub const SECBUFFER_ALERT: u32 = 17;
pub const SECBUFFER_APPLICATION_PROTOCOLS: u32 = 18;

pub const SEC_APPLICATION_PROTOCOL_NEGOTIATION_EXT_ALPN: i32 = 2;
pub const SEC_APPLICATION_PROTOCOL_NEGOTIATION_STATUS_SUCCESS: u32 = 1;

// Credenciales.
pub const SECPKG_CRED_OUTBOUND: u32 = 2;
pub const SCH_CREDENTIALS_VERSION: u32 = 5;
pub const SCH_CRED_MANUAL_CRED_VALIDATION: u32 = 0x0000_0008;
pub const SCH_CRED_NO_DEFAULT_CREDS: u32 = 0x0000_0010;
pub const SCH_CRED_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT: u32 = 0x0000_0400;
pub const SCH_USE_STRONG_CRYPTO: u32 = 0x0040_0000;

pub const SP_PROT_TLS1_2_CLIENT: u32 = 0x0000_0800;
pub const SP_PROT_TLS1_2_SERVER: u32 = 0x0000_0400;
pub const SP_PROT_TLS1_3_CLIENT: u32 = 0x0000_2000;
pub const SP_PROT_TLS1_3_SERVER: u32 = 0x0000_1000;

// Peticiones de contexto.
pub const ISC_REQ_REPLAY_DETECT: u32 = 0x0000_0004;
pub const ISC_REQ_SEQUENCE_DETECT: u32 = 0x0000_0008;
pub const ISC_REQ_CONFIDENTIALITY: u32 = 0x0000_0010;
pub const ISC_REQ_ALLOCATE_MEMORY: u32 = 0x0000_0100;
pub const ISC_REQ_EXTENDED_ERROR: u32 = 0x0000_4000;
pub const ISC_REQ_STREAM: u32 = 0x0000_8000;

// Atributos.
pub const SECPKG_ATTR_STREAM_SIZES: u32 = 4;
pub const SECPKG_ATTR_APPLICATION_PROTOCOL: u32 = 35;
pub const SECPKG_ATTR_REMOTE_CERT_CONTEXT: u32 = 0x53;
pub const SECPKG_ATTR_CONNECTION_INFO: u32 = 0x5a;
pub const SECPKG_ATTR_CIPHER_INFO: u32 = 0x64;

pub const SCHANNEL_SHUTDOWN: u32 = 1;

#[link(name = "secur32")]
unsafe extern "system" {
    pub fn AcquireCredentialsHandleW(
        pszPrincipal: *const u16,
        pszPackage: *const u16,
        fCredentialUse: u32,
        pvLogonId: *mut c_void,
        pAuthData: *mut c_void,
        pGetKeyFn: *mut c_void,
        pvGetKeyArgument: *mut c_void,
        phCredential: *mut SecHandle,
        ptsExpiry: *mut i64,
    ) -> SECURITY_STATUS;
    pub fn FreeCredentialsHandle(phCredential: *mut SecHandle) -> SECURITY_STATUS;
    pub fn InitializeSecurityContextW(
        phCredential: *mut SecHandle,
        phContext: *mut SecHandle,
        pszTargetName: *const u16,
        fContextReq: u32,
        Reserved1: u32,
        TargetDataRep: u32,
        pInput: *mut SecBufferDesc,
        Reserved2: u32,
        phNewContext: *mut SecHandle,
        pOutput: *mut SecBufferDesc,
        pfContextAttr: *mut u32,
        ptsExpiry: *mut i64,
    ) -> SECURITY_STATUS;
    pub fn DeleteSecurityContext(phContext: *mut SecHandle) -> SECURITY_STATUS;
    pub fn FreeContextBuffer(pvContextBuffer: *mut c_void) -> SECURITY_STATUS;
    pub fn QueryContextAttributesW(phContext: *mut SecHandle, ulAttribute: u32, pBuffer: *mut c_void) -> SECURITY_STATUS;
    pub fn EncryptMessage(phContext: *mut SecHandle, fQOP: u32, pMessage: *mut SecBufferDesc, MessageSeqNo: u32) -> SECURITY_STATUS;
    pub fn DecryptMessage(phContext: *mut SecHandle, pMessage: *mut SecBufferDesc, MessageSeqNo: u32, pfQOP: *mut u32) -> SECURITY_STATUS;
    pub fn ApplyControlToken(phContext: *mut SecHandle, pInput: *mut SecBufferDesc) -> SECURITY_STATUS;
}

// ---- CryptoAPI: certificados y cadenas ----

#[repr(C)]
pub struct CRYPT_BLOB {
    pub cbData: u32,
    pub pbData: *mut u8,
}

#[repr(C)]
pub struct CRYPT_ALGORITHM_IDENTIFIER {
    pub pszObjId: *mut u8,
    pub Parameters: CRYPT_BLOB,
}

#[repr(C)]
pub struct CRYPT_BIT_BLOB {
    pub cbData: u32,
    pub pbData: *mut u8,
    pub cUnusedBits: u32,
}

#[repr(C)]
pub struct CERT_PUBLIC_KEY_INFO {
    pub Algorithm: CRYPT_ALGORITHM_IDENTIFIER,
    pub PublicKey: CRYPT_BIT_BLOB,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FILETIME {
    pub dwLowDateTime: u32,
    pub dwHighDateTime: u32,
}

#[repr(C)]
pub struct CERT_INFO {
    pub dwVersion: u32,
    pub SerialNumber: CRYPT_BLOB,
    pub SignatureAlgorithm: CRYPT_ALGORITHM_IDENTIFIER,
    pub Issuer: CRYPT_BLOB,
    pub NotBefore: FILETIME,
    pub NotAfter: FILETIME,
    pub Subject: CRYPT_BLOB,
    pub SubjectPublicKeyInfo: CERT_PUBLIC_KEY_INFO,
    pub IssuerUniqueId: CRYPT_BIT_BLOB,
    pub SubjectUniqueId: CRYPT_BIT_BLOB,
    pub cExtension: u32,
    pub rgExtension: *mut c_void,
}

#[repr(C)]
pub struct CERT_CONTEXT {
    pub dwCertEncodingType: u32,
    pub pbCertEncoded: *mut u8,
    pub cbCertEncoded: u32,
    pub pCertInfo: *mut CERT_INFO,
    pub hCertStore: *mut c_void,
}

#[repr(C)]
pub struct CERT_ENHKEY_USAGE {
    pub cUsageIdentifier: u32,
    pub rgpszUsageIdentifier: *mut *const u8,
}

#[repr(C)]
pub struct CERT_USAGE_MATCH {
    pub dwType: u32,
    pub Usage: CERT_ENHKEY_USAGE,
}

#[repr(C)]
pub struct CERT_CHAIN_PARA {
    pub cbSize: u32,
    pub RequestedUsage: CERT_USAGE_MATCH,
    pub RequestedIssuancePolicy: CERT_USAGE_MATCH,
    pub dwUrlRetrievalTimeout: u32,
    pub fCheckRevocationFreshnessTime: i32,
    pub dwRevocationFreshnessTime: u32,
    pub pftCacheResync: *mut FILETIME,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CERT_TRUST_STATUS {
    pub dwErrorStatus: u32,
    pub dwInfoStatus: u32,
}

#[repr(C)]
pub struct CERT_CHAIN_ELEMENT {
    pub cbSize: u32,
    pub pCertContext: *const CERT_CONTEXT,
    pub TrustStatus: CERT_TRUST_STATUS,
    pub pRevocationInfo: *mut c_void,
    pub pIssuanceUsage: *mut c_void,
    pub pApplicationUsage: *mut c_void,
    pub pwszExtendedErrorInfo: *const u16,
}

#[repr(C)]
pub struct CERT_SIMPLE_CHAIN {
    pub cbSize: u32,
    pub TrustStatus: CERT_TRUST_STATUS,
    pub cElement: u32,
    pub rgpElement: *const *const CERT_CHAIN_ELEMENT,
    pub pTrustListInfo: *mut c_void,
    pub fHasRevocationFreshnessTime: i32,
    pub dwRevocationFreshnessTime: u32,
}

#[repr(C)]
pub struct CERT_CHAIN_CONTEXT {
    pub cbSize: u32,
    pub TrustStatus: CERT_TRUST_STATUS,
    pub cChain: u32,
    pub rgpChain: *const *const CERT_SIMPLE_CHAIN,
    // Campos posteriores no usados.
}

#[repr(C)]
pub struct SSL_EXTRA_CERT_CHAIN_POLICY_PARA {
    pub cbSize: u32,
    pub dwAuthType: u32,
    pub fdwChecks: u32,
    pub pwszServerName: *const u16,
}

#[repr(C)]
pub struct CERT_CHAIN_POLICY_PARA {
    pub cbSize: u32,
    pub dwFlags: u32,
    pub pvExtraPolicyPara: *mut c_void,
}

#[repr(C)]
pub struct CERT_CHAIN_POLICY_STATUS {
    pub cbSize: u32,
    pub dwError: u32,
    pub lChainIndex: i32,
    pub lElementIndex: i32,
    pub pvExtraPolicyStatus: *mut c_void,
}

pub const USAGE_MATCH_TYPE_AND: u32 = 0;
pub const CERT_CHAIN_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT: u32 = 0x4000_0000;
pub const CERT_CHAIN_REVOCATION_ACCUMULATIVE_TIMEOUT: u32 = 0x0800_0000;
pub const CERT_CHAIN_CACHE_END_CERT: u32 = 0x0000_0001;
pub const CERT_CHAIN_DISABLE_AUTH_ROOT_AUTO_UPDATE: u32 = 0x0000_0100;
pub const CERT_CHAIN_DISABLE_AIA: u32 = 0x0000_2000;
pub const CERT_CHAIN_REVOCATION_CHECK_CACHE_ONLY: u32 = 0x8000_0000;

pub const CERT_TRUST_IS_NOT_TIME_VALID: u32 = 0x0000_0001;
pub const CERT_TRUST_IS_REVOKED: u32 = 0x0000_0004;
pub const CERT_TRUST_REVOCATION_STATUS_UNKNOWN: u32 = 0x0000_0040;
pub const CERT_TRUST_IS_OFFLINE_REVOCATION: u32 = 0x0100_0000;

pub const CERT_CHAIN_POLICY_SSL: usize = 4;
pub const AUTHTYPE_SERVER: u32 = 2;
pub const SECURITY_FLAG_IGNORE_REVOCATION: u32 = 0x0000_0080;
pub const CERT_CHAIN_POLICY_IGNORE_ALL_REV_UNKNOWN_FLAGS: u32 = 0x0000_0F00;

pub const CERT_E_EXPIRED: u32 = 0x800B_0101;
pub const CERT_E_UNTRUSTEDROOT: u32 = 0x800B_0109;
pub const CERT_E_CHAINING: u32 = 0x800B_010A;
pub const CERT_E_REVOKED: u32 = 0x800B_010C;
pub const CERT_E_CN_NO_MATCH: u32 = 0x800B_010F;
pub const CRYPT_E_REVOKED: u32 = 0x8009_2010;
pub const CRYPT_E_NO_REVOCATION_CHECK: u32 = 0x8009_2012;
pub const CRYPT_E_REVOCATION_OFFLINE: u32 = 0x8009_2013;

pub const CERT_NAME_RDN_TYPE: u32 = 2;
pub const CERT_NAME_DNS_TYPE: u32 = 6;
pub const CERT_NAME_ISSUER_FLAG: u32 = 0x1;
pub const CERT_NAME_SEARCH_ALL_NAMES_FLAG: u32 = 0x2;
pub const CERT_X500_NAME_STR: u32 = 3;
pub const CERT_STORE_PROV_MEMORY: usize = 2;
pub const X509_ASN_ENCODING: u32 = 0x1;
pub const PKCS_7_ASN_ENCODING: u32 = 0x10000;
pub const CERT_STORE_ADD_ALWAYS: u32 = 4;

#[link(name = "crypt32")]
unsafe extern "system" {
    pub fn CertFreeCertificateContext(pCertContext: *const CERT_CONTEXT) -> i32;
    pub fn CertOpenStore(lpszStoreProvider: usize, dwEncodingType: u32, hCryptProv: usize, dwFlags: u32, pvPara: *const c_void) -> *mut c_void;
    pub fn CertCloseStore(hCertStore: *mut c_void, dwFlags: u32) -> i32;
    pub fn CertAddEncodedCertificateToStore(
        hCertStore: *mut c_void,
        dwCertEncodingType: u32,
        pbCertEncoded: *const u8,
        cbCertEncoded: u32,
        dwAddDisposition: u32,
        ppCertContext: *mut *const CERT_CONTEXT,
    ) -> i32;
    pub fn CertGetCertificateChain(
        hChainEngine: *mut c_void,
        pCertContext: *const CERT_CONTEXT,
        pTime: *const FILETIME,
        hAdditionalStore: *mut c_void,
        pChainPara: *const CERT_CHAIN_PARA,
        dwFlags: u32,
        pvReserved: *mut c_void,
        ppChainContext: *mut *const CERT_CHAIN_CONTEXT,
    ) -> i32;
    pub fn CertFreeCertificateChain(pChainContext: *const CERT_CHAIN_CONTEXT);
    pub fn CertVerifyCertificateChainPolicy(
        pszPolicyOID: usize,
        pChainContext: *const CERT_CHAIN_CONTEXT,
        pPolicyPara: *const CERT_CHAIN_POLICY_PARA,
        pPolicyStatus: *mut CERT_CHAIN_POLICY_STATUS,
    ) -> i32;
    pub fn CertGetNameStringW(
        pCertContext: *const CERT_CONTEXT,
        dwType: u32,
        dwFlags: u32,
        pvTypePara: *const c_void,
        pszNameString: *mut u16,
        cchNameString: u32,
    ) -> u32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    pub fn GetLastError() -> u32;
}
