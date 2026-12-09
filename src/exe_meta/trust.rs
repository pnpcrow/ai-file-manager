//! Map a `WinVerifyTrust` status to the preview sentence.
//!
//! The numeric values are the public HRESULTs. Keeping them here lets every
//! platform test the wording without linking wintrust.dll.

use super::{TrustFail, Verify};

pub const TRUST_E_NOSIGNATURE: i32 = 0x800B0100u32 as i32;
pub const TRUST_E_PROVIDER_UNKNOWN: i32 = 0x800B0001u32 as i32;
pub const CRYPT_E_FILE_ERROR: i32 = 0x80092003u32 as i32;
pub const TRUST_E_BAD_DIGEST: i32 = 0x80096010u32 as i32;
pub const TRUST_E_CERT_SIGNATURE: i32 = 0x80096004u32 as i32;
pub const NTE_BAD_SIGNATURE: i32 = 0x80090006u32 as i32;
pub const CERT_E_UNTRUSTEDROOT: i32 = 0x800B0109u32 as i32;
pub const CERT_E_UNTRUSTEDCA: i32 = 0x800B0112u32 as i32;
pub const CERT_E_EXPIRED: i32 = 0x800B0101u32 as i32;
pub const CERT_E_CHAINING: i32 = 0x800B010Au32 as i32;
pub const TRUST_E_EXPLICIT_DISTRUST: i32 = 0x800B0111u32 as i32;
pub const TRUST_E_SUBJECT_NOT_TRUSTED: i32 = 0x800B0004u32 as i32;
/// The wording test pins this HRESULT to the generic failure. Revocation was
/// not requested, so it is not its own sentence.
#[allow(dead_code)]
pub const CERT_E_REVOKED: i32 = 0x800B010Cu32 as i32;

pub(crate) fn classify(status: i32) -> Verify {
    if status == 0 {
        return Verify::Trusted;
    }
    match status {
        TRUST_E_NOSIGNATURE | TRUST_E_PROVIDER_UNKNOWN | CRYPT_E_FILE_ERROR => Verify::Unchecked,
        TRUST_E_BAD_DIGEST | TRUST_E_CERT_SIGNATURE | NTE_BAD_SIGNATURE => {
            Verify::Failed(TrustFail::Mismatch)
        }
        CERT_E_UNTRUSTEDROOT | CERT_E_UNTRUSTEDCA => Verify::Failed(TrustFail::UntrustedRoot),
        CERT_E_EXPIRED => Verify::Failed(TrustFail::Expired),
        CERT_E_CHAINING => Verify::Failed(TrustFail::Chain),
        TRUST_E_EXPLICIT_DISTRUST | TRUST_E_SUBJECT_NOT_TRUSTED => {
            Verify::Failed(TrustFail::Distrusted)
        }
        _ => Verify::Failed(TrustFail::Other),
    }
}
