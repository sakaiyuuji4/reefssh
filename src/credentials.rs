//! Remember SSH passwords only for saved password profiles and verified host keys.
use crate::i18n::tr;
use crate::{
    connection::{Emit, Storage},
    store::{Profile, Settings, Store},
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use zeroize::Zeroizing;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as platform;
#[cfg(any(test, target_os = "macos"))]
mod macos;
#[cfg(target_os = "macos")]
use macos as platform;

#[cfg(not(any(windows, target_os = "macos")))]
mod platform {
    use super::*;
    pub(super) fn seal(_: &[u8], _: &str) -> Result<String> {
        anyhow::bail!(tr(
            "当前平台不支持记住密码",
            "This platform does not support saving passwords"
        ))
    }
    pub(super) fn unseal(_: &[u8], _: &str) -> Result<Zeroizing<String>> {
        anyhow::bail!(tr(
            "当前平台不支持读取密码",
            "This platform does not support reading saved passwords"
        ))
    }
}

impl Settings {
    // Never expose even the encrypted envelopes to the UI.
    pub fn saved_passwords(&self) -> Vec<&str> {
        self.encrypted_passwords
            .keys()
            .map(String::as_str)
            .collect()
    }
    pub fn password_event(&self) -> Value {
        json!({"type":"savedPasswords","savedPasswords":self.saved_passwords()})
    }
    pub fn forget_endpoint(&mut self, endpoint: &str) {
        for p in &self.profiles {
            if p.endpoint() == endpoint {
                self.encrypted_passwords.remove(&p.id());
            }
        }
    }
}

impl Store {
    fn password_epoch(&self, account: &str) -> Option<u64> {
        let mut matches = self.data.profiles.iter().filter(|p| p.id() == account);
        let profile = matches.next()?;
        (profile.uses_password() && matches.next().is_none()).then(|| {
            self.password_epochs
                .get(account)
                .copied()
                .unwrap_or_default()
        })
    }

    pub fn invalidate_password(&mut self, account: &str) {
        let epoch = self.password_epochs.entry(account.to_owned()).or_default();
        *epoch = epoch.wrapping_add(1);
    }

    pub fn forget_password(&mut self, account: &str) -> Result<()> {
        // Even a failed disk cleanup must revoke earlier save requests.
        self.invalidate_password(account);
        if self.data.encrypted_passwords.contains_key(account) {
            self.change(|data| {
                data.encrypted_passwords.remove(account);
            })?;
        }
        Ok(())
    }
}

// Bind consent at dispatch, before any handshake, prompt delivery or authentication.
// This ticket carries no credential. An unsaved profile cannot acquire permission
// later merely because the same account is added while the request is in flight.
pub(crate) struct PasswordGrant {
    account: String,
    epoch: Option<u64>,
}

impl PasswordGrant {
    pub fn capture(storage: &Storage, account: &str) -> Self {
        Self {
            account: account.to_owned(),
            epoch: storage.lock().unwrap().password_epoch(account),
        }
    }

    pub fn allows(&self, record: &Credential) -> bool {
        self.account == record.account && self.epoch == Some(record.epoch)
    }
}

// Re-check the profile after any asynchronous keychain operation. A stale
// login must not resurrect a removed password or replace a newer one.
pub(crate) struct Credential {
    account: String,
    endpoint: String,
    fingerprint: String,
    epoch: u64,
    previous: Option<String>,
}

impl Credential {
    pub fn snapshot(storage: &Storage, p: &Profile, fingerprint: &str) -> Option<Self> {
        if !p.uses_password() {
            return None;
        }
        let db = storage.lock().unwrap();
        let account = p.id();
        let endpoint = p.endpoint();
        if db.data.hosts.get(&endpoint)? != fingerprint {
            return None;
        }
        Some(Self {
            epoch: db.password_epoch(&account)?,
            previous: db.data.encrypted_passwords.get(&account).cloned(),
            account,
            endpoint,
            fingerprint: fingerprint.to_owned(),
        })
    }

    fn current(&self, db: &Store) -> bool {
        db.password_epoch(&self.account) == Some(self.epoch)
            && db.data.hosts.get(&self.endpoint) == Some(&self.fingerprint)
            && db.data.encrypted_passwords.get(&self.account) == self.previous.as_ref()
    }

    fn scope(&self) -> Vec<u8> {
        format!(
            "ReefSSH/password/v1\0{}\0{}",
            self.account, self.fingerprint
        )
        .into_bytes()
    }

    pub async fn load(&self, storage: &Storage) -> Result<Option<Zeroizing<String>>> {
        let Some(blob) = self.previous.clone() else {
            return Ok(None);
        };
        if !self.current(&storage.lock().unwrap()) {
            return Ok(None);
        }
        let scope = self.scope();
        let value = tokio::task::spawn_blocking(move || platform::unseal(&scope, &blob)).await??;
        Ok(self.current(&storage.lock().unwrap()).then_some(value))
    }

    pub fn rejected(&self, storage: &Storage, emit: &Emit) -> Result<()> {
        let mut db = storage.lock().unwrap();
        if self.current(&db) {
            db.forget_password(&self.account)?;
            emit(db.data.password_event());
        }
        Ok(())
    }

    pub async fn save(
        &self,
        storage: &Storage,
        emit: &Emit,
        value: Zeroizing<String>,
    ) -> Result<()> {
        ensure!(
            !value.is_empty() && value.len() <= 16 * 1024,
            tr("密码为空或过长", "Password is empty or too long")
        );
        ensure!(
            self.current(&storage.lock().unwrap()),
            tr("连接或凭据已变化", "Connection or credentials changed")
        );
        let scope = self.scope();
        let sealed = tokio::task::spawn_blocking(move || platform::seal(&scope, &value)).await??;
        let mut db = storage.lock().unwrap();
        ensure!(
            self.current(&db),
            tr("连接或凭据已变化", "Connection or credentials changed")
        );
        db.change(|settings| {
            settings
                .encrypted_passwords
                .insert(self.account.clone(), sealed);
        })
        .context(tr("无法保存凭据", "Could not save credentials"))?;
        db.invalidate_password(&self.account);
        emit(db.data.password_event());
        Ok(())
    }
}
