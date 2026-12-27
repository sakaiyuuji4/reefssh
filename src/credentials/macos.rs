//! A single login Keychain item protects all locally stored SSH passwords.
//! Each envelope is version || nonce || ciphertext || tag, authenticated to its profile.
use crate::i18n::tr;
use anyhow::{Result, anyhow, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, MAX_TAG_LEN, NONCE_LEN, Nonce, UnboundKey};
use zeroize::Zeroizing;

const VERSION: u8 = 1;
const HEADER: usize = 1 + NONCE_LEN;
const MAX_PASSWORD: usize = 16 * 1024;
const KEY_BYTES: usize = 32;

fn random(bytes: &mut [u8]) -> Result<()> {
    getrandom::fill(bytes).map_err(|_| {
        anyhow!(tr(
            "系统无法生成安全随机数",
            "The system could not generate secure random data"
        ))
    })
}

#[cfg(not(test))]
fn master_key(create: bool) -> Result<Zeroizing<Vec<u8>>> {
    use std::{ffi::c_void, ptr, slice};
    use zeroize::Zeroize;

    const SERVICE: &[u8] = b"ReefSSH";
    const ACCOUNT: &[u8] = b"ssh-password-master-key-v1";
    const NOT_FOUND: i32 = -25300;
    const DUPLICATE: i32 = -25299;

    #[link(name = "Security", kind = "framework")]
    unsafe extern "C" {
        fn SecKeychainFindGenericPassword(
            keychain: *const c_void,
            service_len: u32,
            service: *const u8,
            account_len: u32,
            account: *const u8,
            length: *mut u32,
            data: *mut *mut c_void,
            item: *mut *mut c_void,
        ) -> i32;
        fn SecKeychainAddGenericPassword(
            keychain: *mut c_void,
            service_len: u32,
            service: *const u8,
            account_len: u32,
            account: *const u8,
            length: u32,
            data: *const c_void,
            item: *mut *mut c_void,
        ) -> i32;
        fn SecKeychainItemFreeContent(attributes: *mut c_void, data: *mut c_void) -> i32;
    }

    let mut key = Zeroizing::new(vec![0u8; KEY_BYTES]);
    let mut length = 0;
    let mut data = ptr::null_mut();
    // SAFETY: Security.framework accepts length-delimited names. Null keychain
    // selects the user's default search list and no item reference is requested.
    let status = unsafe {
        SecKeychainFindGenericPassword(
            ptr::null(),
            SERVICE.len() as u32,
            SERVICE.as_ptr(),
            ACCOUNT.len() as u32,
            ACCOUNT.as_ptr(),
            &mut length,
            &mut data,
            ptr::null_mut(),
        )
    };
    if status == NOT_FOUND && create {
        random(&mut key)?;
        // SAFETY: All input buffers remain live for the synchronous Keychain call.
        let added = unsafe {
            SecKeychainAddGenericPassword(
                ptr::null_mut(),
                SERVICE.len() as u32,
                SERVICE.as_ptr(),
                ACCOUNT.len() as u32,
                ACCOUNT.as_ptr(),
                key.len() as u32,
                key.as_ptr().cast(),
                ptr::null_mut(),
            )
        };
        if added == DUPLICATE {
            // Another instance won the first-use race. Never overwrite its key.
            return master_key(false);
        }
        ensure!(
            added == 0,
            crate::trf!(
                "无法在钥匙串中创建 ReefSSH 密钥（{added}）",
                "Could not create a ReefSSH key in Keychain ({added})"
            )
        );
        return Ok(key);
    }
    ensure!(
        status == 0 && !data.is_null(),
        crate::trf!(
            "无法读取 ReefSSH 钥匙串密钥（{status}）",
            "Could not read the ReefSSH key from Keychain ({status})"
        )
    );
    // SAFETY: On success the caller owns exactly length bytes until FreeContent.
    // Clear the OS-provided copy even for a malformed item, then release it once.
    unsafe {
        let bytes = slice::from_raw_parts_mut(data.cast::<u8>(), length as usize);
        if bytes.len() == KEY_BYTES {
            key.copy_from_slice(bytes);
        }
        bytes.zeroize();
        SecKeychainItemFreeContent(ptr::null_mut(), data);
    }
    ensure!(
        length as usize == KEY_BYTES,
        tr(
            "钥匙串中的 ReefSSH 密钥长度无效",
            "Invalid length for the ReefSSH key in Keychain"
        )
    );
    Ok(key)
}

// Compile the Keychain calls out of test binaries, including loopback tests.
#[cfg(test)]
fn master_key(_: bool) -> Result<Zeroizing<Vec<u8>>> {
    use std::sync::LazyLock;
    static KEY: LazyLock<Zeroizing<Vec<u8>>> = LazyLock::new(|| {
        let mut key = Zeroizing::new(vec![0u8; KEY_BYTES]);
        random(&mut key).expect("test key generation");
        key
    });
    Ok(KEY.clone())
}

fn cipher(create: bool) -> Result<LessSafeKey> {
    let key = master_key(create)?;
    UnboundKey::new(&AES_256_GCM, &key)
        .map(LessSafeKey::new)
        .map_err(|_| {
            anyhow!(tr(
                "无法初始化密码加密",
                "Could not initialize password encryption"
            ))
        })
}

pub(super) fn seal(scope: &[u8], password: &str) -> Result<String> {
    ensure!(
        (1..=MAX_PASSWORD).contains(&password.len()),
        tr("密码长度无效", "Invalid password length")
    );
    let mut nonce = [0u8; NONCE_LEN];
    random(&mut nonce)?;
    let mut data = Zeroizing::new(Vec::with_capacity(HEADER + password.len() + MAX_TAG_LEN));
    data.push(VERSION);
    data.extend_from_slice(&nonce);
    data.extend_from_slice(password.as_bytes());
    let tag = cipher(true)?
        .seal_in_place_separate_tag(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(scope),
            &mut data[HEADER..],
        )
        .map_err(|_| anyhow!(tr("密码加密失败", "Could not encrypt the password")))?;
    data.extend_from_slice(tag.as_ref());
    Ok(STANDARD.encode(&data[..]))
}

pub(super) fn unseal(scope: &[u8], blob: &str) -> Result<Zeroizing<String>> {
    let invalid = || {
        anyhow!(tr(
            "无法解密保存的密码，请重新输入",
            "Could not decrypt the saved password. Enter it again."
        ))
    };
    ensure!(
        blob.len() <= 128 * 1024,
        tr("密码密文过长", "Encrypted password too large")
    );
    let mut data = Zeroizing::new(STANDARD.decode(blob).map_err(|_| invalid())?);
    let overhead = HEADER + AES_256_GCM.tag_len();
    ensure!(
        data.len() > overhead && data.len() <= overhead + MAX_PASSWORD && data[0] == VERSION,
        tr("密码密文格式无效", "Invalid encrypted password format")
    );
    let nonce = Nonce::try_assume_unique_for_key(&data[1..HEADER]).map_err(|_| invalid())?;
    let plain = cipher(false)?
        .open_in_place(nonce, Aad::from(scope), &mut data[HEADER..])
        .map_err(|_| invalid())?;
    Ok(Zeroizing::new(
        std::str::from_utf8(plain)
            .map_err(|_| invalid())?
            .to_owned(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_envelopes_are_randomized_and_bound_to_the_profile() -> Result<()> {
        let password = "示例\0🪸";
        let blob = seal(b"a", password)?;
        assert_eq!(&*unseal(b"a", &blob)?, password);
        assert_ne!(seal(b"a", password)?, blob);
        assert!(unseal(b"b", &blob).is_err());
        let mut raw = STANDARD.decode(blob)?;
        for i in [0, 1, HEADER, raw.len() - 1] {
            raw[i] ^= 1;
            assert!(unseal(b"a", &STANDARD.encode(&raw)).is_err());
            raw[i] ^= 1;
        }
        assert!(unseal(b"a", "AA==").is_err());
        assert!(unseal(b"a", "!").is_err());
        assert!(seal(b"a", "").is_err());
        assert!(seal(b"a", &"x".repeat(MAX_PASSWORD + 1)).is_err());
        Ok(())
    }
}
