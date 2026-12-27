//! DPAPI for the current Windows account. No machine-wide keys or interactive prompts.
use crate::i18n::tr;
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use std::{ffi::c_void, ptr, slice};
use zeroize::{Zeroize, Zeroizing};

const CRYPTPROTECT_UI_FORBIDDEN: u32 = 1;
const MAX_PASSWORD_BYTES: usize = 16 * 1024;
const MAX_ENCODED_BYTES: usize = 128 * 1024;

#[repr(C)]
struct Blob {
    len: u32,
    bytes: *mut u8,
}

#[link(name = "crypt32")]
unsafe extern "system" {
    fn CryptProtectData(
        input: *const Blob,
        description: *const u16,
        entropy: *const Blob,
        reserved: *const c_void,
        prompt: *const c_void,
        flags: u32,
        output: *mut Blob,
    ) -> i32;
    fn CryptUnprotectData(
        input: *const Blob,
        description: *mut *mut u16,
        entropy: *const Blob,
        reserved: *const c_void,
        prompt: *const c_void,
        flags: u32,
        output: *mut Blob,
    ) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LocalFree(memory: *mut c_void) -> *mut c_void;
}

// Only the DPAPI output uses LocalAlloc. Input blobs borrow their Rust buffers.
struct Output(Blob);

impl Output {
    fn bytes(&self) -> &[u8] {
        // SAFETY: protect() only returns a successful nonempty DPAPI allocation.
        // The borrowed slice cannot outlive its owner or overlap the wipe in Drop.
        unsafe { slice::from_raw_parts(self.0.bytes, self.0.len as usize) }
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        if !self.0.bytes.is_null() {
            // SAFETY: this wrapper uniquely owns the buffer returned by DPAPI.
            // Wipe plaintext on all exit paths, including UTF-8 conversion failure.
            unsafe {
                slice::from_raw_parts_mut(self.0.bytes, self.0.len as usize).zeroize();
                LocalFree(self.0.bytes.cast());
            }
        }
    }
}

fn protect(scope: &[u8], input: &[u8], encrypt: bool) -> Result<Output> {
    ensure!(
        !scope.is_empty(),
        tr(
            "缺少密码对应的连接标识",
            "Missing connection identifier for the password"
        )
    );
    ensure!(
        !input.is_empty(),
        tr(
            "密码或保存的密文为空",
            "Password or encrypted data is empty"
        )
    );
    let borrow = |bytes: &[u8]| -> Result<Blob> {
        Ok(Blob {
            len: u32::try_from(bytes.len()).context(tr(
                "密码或连接标识过长",
                "Password or connection identifier too long",
            ))?,
            bytes: bytes.as_ptr().cast_mut(),
        })
    };
    let source = borrow(input)?;
    let entropy = borrow(scope)?;
    let mut result = Output(Blob {
        len: 0,
        bytes: ptr::null_mut(),
    });
    // SAFETY: DPAPI treats the two input buffers as read-only and uses them
    // synchronously. Both slices remain alive for the entire call. A null
    // description on decryption means no second allocation needs freeing.
    let success = unsafe {
        if encrypt {
            CryptProtectData(
                &source,
                ptr::null(),
                &entropy,
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut result.0,
            )
        } else {
            CryptUnprotectData(
                &source,
                ptr::null_mut(),
                &entropy,
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut result.0,
            )
        }
    };
    ensure!(
        success != 0 && !result.0.bytes.is_null() && result.0.len != 0,
        if encrypt {
            tr(
                "Windows 无法为当前用户加密密码，请检查用户配置文件",
                "Windows could not encrypt the password for this user. Check your Windows profile.",
            )
        } else {
            tr(
                "当前 Windows 用户无法解密此连接保存的密码，请重新输入",
                "This Windows account cannot decrypt the saved password. Enter it again.",
            )
        }
    );
    Ok(result)
}

pub(super) fn seal(scope: &[u8], password: &str) -> Result<String> {
    ensure!(
        password.len() <= MAX_PASSWORD_BYTES,
        tr(
            "密码超过 16 KiB，无法保存",
            "Passwords larger than 16 KiB cannot be saved"
        )
    );
    let encrypted = protect(scope, password.as_bytes(), true)?;
    let encoded = STANDARD.encode(encrypted.bytes());
    ensure!(
        encoded.len() <= MAX_ENCODED_BYTES,
        tr(
            "密码密文过长，无法保存",
            "Encrypted password is too large to save"
        )
    );
    Ok(encoded)
}

pub(super) fn unseal(scope: &[u8], blob: &str) -> Result<Zeroizing<String>> {
    ensure!(
        blob.len() <= MAX_ENCODED_BYTES,
        tr("保存的密码密文过长", "Saved password data is too large")
    );
    let encrypted = Zeroizing::new(STANDARD.decode(blob).context(tr(
        "保存的密码密文格式错误",
        "Invalid encrypted password format",
    ))?);
    let decrypted = protect(scope, &encrypted, false)?;
    ensure!(
        decrypted.bytes().len() <= MAX_PASSWORD_BYTES,
        tr("保存的密码超过 16 KiB", "Saved password exceeds 16 KiB")
    );
    let text = std::str::from_utf8(decrypted.bytes()).context(tr(
        "保存的密码不是有效的 UTF-8 文本",
        "Saved password is not valid UTF-8",
    ))?;
    Ok(Zeroizing::new(text.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dpapi_round_trip_requires_the_same_scope_and_an_intact_blob() {
        let scope = b"fixture-a";
        let password = "  DPAPI synthetic \u{1f41a} 密码  ";
        let blob = seal(scope, password).unwrap();
        let restored = unseal(scope, &blob).unwrap();
        assert!(restored.as_str() == password);
        assert!(unseal(b"fixture-b", &blob).is_err());
        let mut damaged = STANDARD.decode(blob).unwrap();
        *damaged.last_mut().unwrap() ^= 1;
        assert!(unseal(scope, &STANDARD.encode(damaged)).is_err());
    }

    #[test]
    fn dpapi_rejects_missing_bindings_and_malformed_input() {
        assert!(seal(b"", "fixture").is_err());
        assert!(seal(b"fixture", "").is_err());
        assert!(seal(b"fixture", &"A".repeat(MAX_PASSWORD_BYTES + 1)).is_err());
        assert!(unseal(b"fixture", "").is_err());
        assert!(unseal(b"fixture", "**").is_err());
        assert!(unseal(b"fixture", &"A".repeat(MAX_ENCODED_BYTES + 1)).is_err());
    }
}
