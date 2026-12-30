//! Random password generator.

use zeroize::Zeroizing;

#[derive(Debug, thiserror::Error)]
pub enum GenerateError {
    #[error("length must be between 8 and 256")]
    Length,
    #[error("random generator failed: {0}")]
    Random(getrandom::Error),
}

/// Letters and digits without the look-alikes (I, O, l, 0, 1), plus symbols if asked.
pub fn generate(len: usize, symbols: bool) -> Result<String, GenerateError> {
    const ALNUM: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789";
    const SYMS: &[u8] = b"!@#$%^&*-_=+?";
    if !(8..=256).contains(&len) {
        return Err(GenerateError::Length);
    }
    let mut set = ALNUM.to_vec();
    if symbols {
        set.extend_from_slice(SYMS);
    }
    // Rejection sampling so every character is equally likely.
    let limit = 256 - (256 % set.len());
    let mut out = String::with_capacity(len);
    let mut buf = Zeroizing::new([0u8; 64]);
    while out.len() < len {
        getrandom::fill(buf.as_mut()).map_err(GenerateError::Random)?;
        for &b in buf.iter() {
            if (b as usize) < limit && out.len() < len {
                out.push(set[b as usize % set.len()] as char);
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_passwords() {
        let p = generate(32, false).unwrap();
        assert_eq!(p.len(), 32);
        assert!(p.chars().all(|c| c.is_ascii_alphanumeric()));
        assert!(generate(256, true).unwrap().chars().any(|c| !c.is_ascii_alphanumeric()));
        assert_eq!(generate(8, true).unwrap().len(), 8);
        assert!(generate(4, true).is_err());
        assert!(generate(7, true).is_err() && generate(257, true).is_err());
    }
}
