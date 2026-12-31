//! 2FA codes (RFC 6238).

use totp_rs::{Algorithm, Secret, TOTP};
use zeroize::Zeroizing;

/// The messages never carry the input or the library's error, which can quote the secret.
#[derive(Debug, PartialEq, thiserror::Error)]
pub enum TotpError {
    #[error("this entry has no TOTP secret")]
    Missing,
    #[error("bad otpauth URI")]
    BadUri,
    #[error("bad base32 TOTP secret")]
    BadSecret,
    #[error("system clock error")]
    Clock,
}

/// The code at `unix` seconds, from an otpauth:// URI or a bare base32 secret.
pub fn code_at(spec: &str, unix: i64) -> Result<String, TotpError> {
    let spec = spec.trim();
    if spec.is_empty() {
        return Err(TotpError::Missing);
    }
    let unix = u64::try_from(unix).map_err(|_| TotpError::Clock)?;
    let totp = if spec.starts_with("otpauth://") {
        // The library panics on a URI with nothing where "totp" goes.
        if !spec.starts_with("otpauth://totp") {
            return Err(TotpError::BadUri);
        }
        TOTP::from_url_unchecked(spec).map_err(|_| TotpError::BadUri)?
    } else {
        // Built in one buffer, big enough never to move and leave a copy behind.
        let mut encoded = Zeroizing::new(String::with_capacity(spec.len() * 3));
        encoded.extend(spec.chars().filter(|&c| c != ' ').flat_map(char::to_uppercase));
        // `Secret` takes the buffer itself and wipes it on drop.
        let secret = Secret::Encoded(std::mem::take(&mut *encoded));
        let bytes = secret.to_bytes().map_err(|_| TotpError::BadSecret)?;
        TOTP::new_unchecked(Algorithm::SHA1, 6, 1, 30, bytes, None, String::new())
    };
    // The unchecked URI parser lets through values that would crash the code maths.
    if totp.step == 0 || !(1..=9).contains(&totp.digits) {
        return Err(TotpError::BadUri);
    }
    Ok(totp.generate(unix))
}

#[cfg(test)]
mod tests {
    use super::*;

    const RFC: &str = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";

    #[test]
    fn rfc6238_vector() {
        assert_eq!(code_at(RFC, 59).unwrap(), "287082");
    }

    #[test]
    fn totp_from_secret_and_uri() {
        let code = code_at("JBSWY3DPEHPK3PXP", 1_700_000_000).unwrap();
        assert_eq!(code.len(), 6);
        let uri = "otpauth://totp/Test:me?secret=JBSWY3DPEHPK3PXP&issuer=Test";
        assert_eq!(code_at(uri, 1_700_000_000).unwrap(), code);
        // Spaces and lower case, as sites often show secrets.
        assert_eq!(code_at(" jbsw y3dp ehpk 3pxp ", 1_700_000_000).unwrap(), code);
    }

    #[test]
    fn bad_input_is_an_error_without_the_secret() {
        for spec in [
            "",
            "   ",
            "not-base32-zebra!",
            "otpauth:///a?secret=JBSWY3DPEHPK3PXP",
            "otpauth://",
            "otpauth://totp/a?secret=zebra189",
            "otpauth://totp/a?secret=JBSWY3DPEHPK3PXP&period=0",
            "otpauth://totp/a?secret=JBSWY3DPEHPK3PXP&digits=40",
        ] {
            let err = code_at(spec, 59).unwrap_err();
            let shown = format!("{err} {err:?}").to_lowercase();
            assert!(!shown.contains("zebra") && !shown.contains("jbsw"), "{shown}");
        }
        assert!(code_at(RFC, -1).is_err());
    }
}
