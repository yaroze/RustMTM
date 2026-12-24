//! Per-user secrets: encrypted with a random key that only the user's login
//! keychain holds. Used for AI provider API keys.

use std::ffi::{c_char, c_int, c_void};

use crate::{Error, Result};

const SERVICE: &str = "RustMTM";
const ACCOUNT: &str = "Secrets key";
const KEY: usize = 32;
const IV: usize = 16;
const MAC: usize = 32;

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    fn SecKeychainFindGenericPassword(
        keychain: *const c_void,
        service_len: u32,
        service: *const c_char,
        account_len: u32,
        account: *const c_char,
        len: *mut u32,
        data: *mut *mut c_void,
        item: *mut *mut c_void,
    ) -> c_int;
    fn SecKeychainAddGenericPassword(
        keychain: *const c_void,
        service_len: u32,
        service: *const c_char,
        account_len: u32,
        account: *const c_char,
        len: u32,
        data: *const c_void,
        item: *mut *mut c_void,
    ) -> c_int;
    fn SecKeychainItemFreeContent(attributes: *mut c_void, data: *mut c_void) -> c_int;
}

unsafe extern "C" {
    fn CCCrypt(
        operation: u32,
        algorithm: u32,
        options: u32,
        key: *const u8,
        key_len: usize,
        iv: *const u8,
        input: *const u8,
        input_len: usize,
        output: *mut u8,
        output_len: usize,
        moved: *mut usize,
    ) -> c_int;
    fn CCHmac(
        algorithm: u32,
        key: *const u8,
        key_len: usize,
        data: *const u8,
        len: usize,
        out: *mut u8,
    );
    fn arc4random_buf(buf: *mut u8, len: usize);
}

/// `errSecItemNotFound`.
const NOT_FOUND: c_int = -25300;

fn random<const N: usize>() -> [u8; N] {
    let mut out = [0; N];
    // SAFETY: room for `N` bytes; it cannot fail.
    unsafe { arc4random_buf(out.as_mut_ptr(), N) };
    out
}

fn hmac(key: &[u8], data: &[u8]) -> [u8; MAC] {
    const SHA256: u32 = 2;
    let mut out = [0; MAC];
    // SAFETY: slices with their lengths, and room for a SHA-256 result.
    unsafe {
        CCHmac(
            SHA256,
            key.as_ptr(),
            key.len(),
            data.as_ptr(),
            data.len(),
            out.as_mut_ptr(),
        );
    }
    out
}

/// AES-256-CBC with PKCS#7 padding.
fn aes(encrypt: bool, key: &[u8; KEY], iv: &[u8], input: &[u8]) -> Result<Vec<u8>> {
    let mut out = vec![0; input.len() + 16];
    let mut moved = 0;
    // SAFETY: key and IV have the lengths AES-256 takes; the output has
    // room for the input and one block.
    let r = unsafe {
        CCCrypt(
            u32::from(!encrypt),
            0,
            1,
            key.as_ptr(),
            KEY,
            iv.as_ptr(),
            input.as_ptr(),
            input.len(),
            out.as_mut_ptr(),
            out.len(),
            &mut moved,
        )
    };
    if r != 0 {
        return Err(Error::Nt {
            call: "CCCrypt",
            status: r as u32,
        });
    }
    out.truncate(moved);
    Ok(out)
}

/// The keychain's key, made on first use when `create`.
fn master(create: bool) -> Result<[u8; KEY]> {
    let mut len = 0;
    let mut data = std::ptr::null_mut();
    // SAFETY: names with their lengths; the data is freed below.
    let r = unsafe {
        SecKeychainFindGenericPassword(
            std::ptr::null(),
            SERVICE.len() as u32,
            SERVICE.as_ptr().cast(),
            ACCOUNT.len() as u32,
            ACCOUNT.as_ptr().cast(),
            &mut len,
            &mut data,
            std::ptr::null_mut(),
        )
    };
    if r == 0 {
        // SAFETY: `len` bytes at `data`, copied before they are freed.
        let copy = unsafe {
            let copy =
                <[u8; KEY]>::try_from(std::slice::from_raw_parts(data.cast::<u8>(), len as usize));
            SecKeychainItemFreeContent(std::ptr::null_mut(), data);
            copy
        };
        return copy.map_err(|_| Error::Nt {
            call: "keychain key",
            status: len,
        });
    }
    if r != NOT_FOUND || !create {
        return Err(Error::Nt {
            call: "SecKeychainFindGenericPassword",
            status: r as u32,
        });
    }
    let key = random::<KEY>();
    // SAFETY: names and data with their lengths.
    let r = unsafe {
        SecKeychainAddGenericPassword(
            std::ptr::null(),
            SERVICE.len() as u32,
            SERVICE.as_ptr().cast(),
            ACCOUNT.len() as u32,
            ACCOUNT.as_ptr().cast(),
            KEY as u32,
            key.as_ptr().cast(),
            std::ptr::null_mut(),
        )
    };
    if r == 0 {
        Ok(key)
    } else {
        Err(Error::Nt {
            call: "SecKeychainAddGenericPassword",
            status: r as u32,
        })
    }
}

/// Keys for encryption and authentication, bound to `entropy`.
fn derive(master: &[u8; KEY], entropy: &[u8]) -> ([u8; KEY], [u8; KEY]) {
    let of = |purpose: &[u8]| hmac(master, &[purpose, entropy].concat());
    (of(b"encrypt:"), of(b"authenticate:"))
}

fn seal(master: &[u8; KEY], secret: &[u8], entropy: &[u8]) -> Result<Vec<u8>> {
    let (key, mac) = derive(master, entropy);
    let mut out = random::<IV>().to_vec();
    let text = aes(true, &key, &out, secret)?;
    out.extend(text);
    let tag = hmac(&mac, &out);
    out.extend(tag);
    Ok(out)
}

fn open(master: &[u8; KEY], sealed: &[u8], entropy: &[u8]) -> Result<Vec<u8>> {
    let refused = || Error::Nt {
        call: "opening a secret",
        status: 0,
    };
    let (body, tag) = sealed
        .split_at_checked(sealed.len().wrapping_sub(MAC))
        .filter(|(body, _)| body.len() > IV)
        .ok_or_else(refused)?;
    let (key, mac) = derive(master, entropy);
    let differs = hmac(&mac, body)
        .iter()
        .zip(tag)
        .fold(0, |d, (a, b)| d | (a ^ b));
    if differs != 0 {
        return Err(refused());
    }
    let (iv, text) = body.split_at(IV);
    aes(false, &key, iv, text)
}

/// Seals `secret` for the current user. `entropy` must be given again to
/// open it, so a secret sealed for one purpose cannot be opened by code
/// asking for another.
pub fn protect(secret: &[u8], entropy: &[u8]) -> Result<Vec<u8>> {
    seal(&master(true)?, secret, entropy)
}

/// Opens what [`protect`] sealed with the same `entropy`, for the same user.
pub fn unprotect(sealed: &[u8], entropy: &[u8]) -> Result<Vec<u8>> {
    open(&master(false)?, sealed, entropy)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Without the keychain, which would ask the developer for a password.
    #[test]
    fn opens_only_what_it_sealed() {
        let master = random::<KEY>();
        let sealed = seal(&master, b"sk-secret", b"purpose").unwrap();
        assert!(!sealed.windows(9).any(|w| w == b"sk-secret"));
        assert_eq!(open(&master, &sealed, b"purpose").unwrap(), b"sk-secret");
        assert!(open(&master, &sealed, b"other").is_err());
        assert!(open(&random(), &sealed, b"purpose").is_err());
        let mut changed = sealed.clone();
        changed[20] ^= 1;
        assert!(open(&master, &changed, b"purpose").is_err());
        assert!(open(&master, &sealed[..10], b"purpose").is_err());
        assert_ne!(seal(&master, b"sk-secret", b"purpose").unwrap(), sealed);
    }
}
