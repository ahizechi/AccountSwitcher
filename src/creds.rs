//! Saved accounts in Windows Credential Manager (generic credentials, encrypted by Windows for
//! the signed-in user and kept on this PC only). The nickname is in the target name, the Riot
//! username in UserName and the password, as UTF-16, in the credential blob. Nothing else is
//! stored anywhere.
//!
//! Windows hands back the password blob with every credential it returns, including when only
//! names are wanted. Every blob is wiped before its buffer is freed.
//!
//! Credential Manager can lose a write or a delete, or list nothing, when two processes use it
//! at the same moment. Every call here holds one lock shared by all copies of the app (and the
//! end-to-end tests, which save through this module), so they never overlap each other.

use windows::core::{w, HSTRING, PWSTR};
use windows::Win32::Foundation::{CloseHandle, ERROR_NOT_FOUND, FILETIME, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0};
use windows::Win32::Security::Credentials::{
    CredDeleteW, CredEnumerateW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_FLAGS, CRED_PERSIST_LOCAL_MACHINE,
    CRED_TYPE_GENERIC,
};
use windows::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};

use crate::{accounts, profile};

/// Held around each Credential Manager call. If the lock can't be had within a few seconds the
/// call goes ahead without it rather than leave the app stuck.
struct Lock(Option<HANDLE>);

impl Lock {
    fn take() -> Lock {
        unsafe {
            let Ok(h) = CreateMutexW(None, false, w!("Local\\AccountSwitcherCredentials")) else { return Lock(None) };
            let r = WaitForSingleObject(h, 5_000);
            if r == WAIT_OBJECT_0 || r == WAIT_ABANDONED {
                Lock(Some(h))
            } else {
                let _ = CloseHandle(h);
                Lock(None)
            }
        }
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        if let Some(h) = self.0 {
            unsafe {
                let _ = ReleaseMutex(h);
                let _ = CloseHandle(h);
            }
        }
    }
}

/// A password in memory. Overwritten with zeros when dropped.
pub struct Secret(Vec<u16>);

impl Secret {
    pub fn new(wide: Vec<u16>) -> Self {
        Secret(wide)
    }
    pub fn as_wide(&self) -> &[u16] {
        &self.0
    }
    pub fn len(&self) -> usize {
        self.0.len()
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

/// Zeroes memory in a way the optimizer keeps.
pub fn wipe<T: Copy + Default>(buf: &mut [T]) {
    for v in buf.iter_mut() {
        unsafe { std::ptr::write_volatile(v, T::default()) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

/// Zeroes a credential's password blob in place.
///
/// # Safety
/// `c.CredentialBlob` must point to `c.CredentialBlobSize` writable bytes, or be null.
unsafe fn wipe_blob(c: &CREDENTIALW) {
    if !c.CredentialBlob.is_null() && c.CredentialBlobSize > 0 {
        wipe(unsafe { std::slice::from_raw_parts_mut(c.CredentialBlob, c.CredentialBlobSize as usize) });
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub nickname: String,
    pub username: String,
}

/// One set of saved accounts. The app uses its profile's prefix; checks use their own.
pub struct Store {
    prefix: String,
}

impl Default for Store {
    fn default() -> Self {
        Store { prefix: profile::credential_prefix() }
    }
}

fn pwstr_to_string(p: PWSTR) -> String {
    if p.is_null() {
        String::new()
    } else {
        unsafe { p.to_string().unwrap_or_default() }
    }
}

/// The accounts among `creds` (sorted by nickname), wiping every password blob on the way.
///
/// # Safety
/// Every pointer must point to a valid credential whose blob satisfies `wipe_blob`.
unsafe fn read_accounts(prefix: &str, creds: &[*mut CREDENTIALW]) -> Vec<Account> {
    let mut out = Vec::new();
    for &p in creds {
        let c = unsafe { &*p };
        unsafe { wipe_blob(c) };
        if c.Type != CRED_TYPE_GENERIC {
            continue;
        }
        if let Some(nick) = accounts::nickname_from_target(prefix, &pwstr_to_string(c.TargetName)) {
            out.push(Account { nickname: nick.to_string(), username: pwstr_to_string(c.UserName) });
        }
    }
    out.sort_by_key(|a| a.nickname.to_lowercase());
    out
}

impl Store {
    pub fn with_prefix(prefix: &str) -> Self {
        Store { prefix: prefix.to_string() }
    }

    /// Saved accounts, sorted by nickname. An unreadable store reads as empty.
    pub fn list(&self) -> Vec<Account> {
        let filter = HSTRING::from(format!("{}*", self.prefix));
        let mut count = 0u32;
        let mut items: *mut *mut CREDENTIALW = std::ptr::null_mut();
        let _lock = Lock::take();
        if unsafe { CredEnumerateW(&filter, None, &mut count, &mut items) }.is_err() {
            return Vec::new();
        }
        unsafe {
            let out = read_accounts(&self.prefix, std::slice::from_raw_parts(items, count as usize));
            CredFree(items as *const _);
            out
        }
    }

    /// Creates or replaces the account named `nickname`.
    pub fn save(&self, nickname: &str, username: &str, password: &Secret) -> Result<(), String> {
        let mut target: Vec<u16> = accounts::target_for(&self.prefix, nickname).encode_utf16().chain(Some(0)).collect();
        let mut user: Vec<u16> = username.encode_utf16().chain(Some(0)).collect();
        let mut blob: Vec<u8> = password.as_wide().iter().flat_map(|c| c.to_le_bytes()).collect();
        let cred = CREDENTIALW {
            Flags: CRED_FLAGS(0),
            Type: CRED_TYPE_GENERIC,
            TargetName: PWSTR(target.as_mut_ptr()),
            Comment: PWSTR::null(),
            LastWritten: FILETIME::default(),
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            AttributeCount: 0,
            Attributes: std::ptr::null_mut(),
            TargetAlias: PWSTR::null(),
            UserName: PWSTR(user.as_mut_ptr()),
        };
        let r = {
            let _lock = Lock::take();
            unsafe { CredWriteW(&cred, 0) }
        };
        wipe(&mut blob);
        r.map_err(|e| format!("Windows couldn't save the account ({}).", e.code()))
    }

    /// Saves under the new nickname first, then removes the old one, so a failure never loses
    /// the account. `password` None keeps the saved password.
    pub fn update(&self, old: &str, nickname: &str, username: &str, password: Option<&Secret>) -> Result<(), String> {
        let kept;
        let password = match password {
            Some(p) => p,
            None => {
                kept = self.password(old).ok_or("The saved password for this account couldn't be read.")?;
                if kept.is_empty() {
                    return Err(accounts::Invalid::PasswordEmpty.message().into());
                }
                &kept
            }
        };
        if old != nickname && old.to_lowercase() == nickname.to_lowercase() {
            return self.recase(old, nickname, username, password);
        }
        self.save(nickname, username, password)?;
        if old != nickname {
            self.delete(old)?;
        }
        Ok(())
    }

    /// A rename that changes only the case. Credential Manager writes "DAILY" as a second
    /// credential beside "Daily" but reads and deletes whichever of the two it finds first, so
    /// saving first and then deleting the old name could delete the new one. The old credential
    /// goes first instead, and is put back if the new one can't be saved.
    fn recase(&self, old: &str, nickname: &str, username: &str, password: &Secret) -> Result<(), String> {
        let restore = (self.username(old), self.password(old));
        self.delete(old)?;
        match self.save(nickname, username, password) {
            Ok(()) => Ok(()),
            Err(e) => {
                if let (Some(user), Some(pw)) = restore {
                    let _ = self.save(old, &user, &pw);
                }
                Err(e)
            }
        }
    }

    /// Reads one credential and hands it to `f`, wiping its blob before it is freed.
    fn read<R>(&self, nickname: &str, f: impl FnOnce(&CREDENTIALW) -> R) -> Option<R> {
        let target = HSTRING::from(accounts::target_for(&self.prefix, nickname));
        let mut p: *mut CREDENTIALW = std::ptr::null_mut();
        let _lock = Lock::take();
        unsafe {
            CredReadW(&target, CRED_TYPE_GENERIC, None, &mut p).ok()?;
            let c = &*p;
            let r = f(c);
            wipe_blob(c);
            CredFree(p as *const _);
            Some(r)
        }
    }

    /// The account's password, or None when the account isn't saved. Empty when it was saved
    /// without one, which only another program does (Windows' own Credential Manager, say).
    pub fn password(&self, nickname: &str) -> Option<Secret> {
        self.read(nickname, |c| {
            // Windows gives no blob at all for an empty password.
            if c.CredentialBlob.is_null() {
                return Secret(Vec::new());
            }
            let bytes = unsafe { std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize) };
            Secret(bytes.as_chunks::<2>().0.iter().map(|b| u16::from_le_bytes(*b)).collect())
        })
    }

    /// The account's Riot username, or None when it isn't saved.
    pub fn username(&self, nickname: &str) -> Option<String> {
        self.read(nickname, |c| pwstr_to_string(c.UserName))
    }

    pub fn delete(&self, nickname: &str) -> Result<(), String> {
        let target = HSTRING::from(accounts::target_for(&self.prefix, nickname));
        let _lock = Lock::take();
        match unsafe { CredDeleteW(&target, CRED_TYPE_GENERIC, None) } {
            Ok(()) => Ok(()),
            Err(e) if e.code() == ERROR_NOT_FOUND.to_hresult() => Ok(()),
            Err(e) => Err(format!("Windows couldn't remove the account ({}).", e.code())),
        }
    }
}

// unit: what is left in Windows' buffer after listing can't be seen from outside the process.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listing_accounts_wipes_every_password_windows_returns() {
        let prefix = "AccountSwitcher:";
        let mut target: Vec<u16> = "AccountSwitcher:Daily".encode_utf16().chain(Some(0)).collect();
        let mut user: Vec<u16> = "sample-user".encode_utf16().chain(Some(0)).collect();
        let mut other: Vec<u16> = "git:https://example.com".encode_utf16().chain(Some(0)).collect();
        let mut blobs = [vec![0x41u8; 24], vec![0x42u8; 16]];
        let mut cred = |name: &mut Vec<u16>, blob: &mut Vec<u8>| CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: PWSTR(name.as_mut_ptr()),
            UserName: PWSTR(user.as_mut_ptr()),
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob.as_mut_ptr(),
            ..Default::default()
        };
        let [a, b] = &mut blobs;
        let mut ours = cred(&mut target, a);
        let mut foreign = cred(&mut other, b);
        let list = unsafe { read_accounts(prefix, &[&mut ours as *mut _, &mut foreign as *mut _]) };
        assert_eq!(list, vec![Account { nickname: "Daily".into(), username: "sample-user".into() }]);
        assert!(blobs.iter().all(|b| b.iter().all(|&x| x == 0)), "a password was left in the buffer");
    }
}
