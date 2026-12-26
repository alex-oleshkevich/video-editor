use keyring::{Entry, Error};

const SERVICE: &str = "video-editor";
const ACCOUNT: &str = "openrouter";

#[derive(Clone)]
pub struct ApiKey(String);

impl ApiKey {
    /// `None` for what cannot be a key: empty, or with a space or a line break inside.
    pub fn new(text: &str) -> Option<Self> {
        let text = text.trim();
        let is_key = !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_graphic());
        is_key.then(|| Self(text.to_owned()))
    }

    pub(crate) fn secret(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for ApiKey {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("ApiKey")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum KeyError {
    #[error("this computer has no keychain that the app can use")]
    NoKeychain,
    #[error("the keychain refused")]
    Failed,
}

// The error of the library can carry the stored bytes, so none of it goes further.
fn hidden(error: Error) -> KeyError {
    match error {
        Error::NoDefaultStore | Error::NoStorageAccess(_) | Error::PlatformFailure(_) => {
            KeyError::NoKeychain
        }
        _ => KeyError::Failed,
    }
}

fn entry() -> Result<Entry, KeyError> {
    Entry::new(SERVICE, ACCOUNT).map_err(hidden)
}

// These three block: call them off the UI thread.

pub fn save_key(key: &ApiKey) -> Result<(), KeyError> {
    entry()?.set_password(key.secret()).map_err(hidden)
}

pub fn read_key() -> Result<Option<ApiKey>, KeyError> {
    match entry()?.get_password() {
        Ok(text) => Ok(ApiKey::new(&text)),
        Err(Error::NoEntry) => Ok(None),
        Err(error) => Err(hidden(error)),
    }
}

pub fn delete_key() -> Result<(), KeyError> {
    match entry()?.delete_credential() {
        Ok(()) | Err(Error::NoEntry) => Ok(()),
        Err(error) => Err(hidden(error)),
    }
}
