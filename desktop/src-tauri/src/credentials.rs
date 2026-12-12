use std::process::Stdio;

use keyring::{Entry, Error};
use serde::de::DeserializeOwned;
use serde_json::json;
use tokio::io::AsyncWriteExt;

const SERVICE: &str = "com.eviq.desktop";
const UNAVAILABLE: &str = "The OS keychain is unavailable or locked. Unlock it, or enter a key for this session only.";

async fn with_entry<T: Send + 'static>(
    provider: &'static str,
    f: impl FnOnce(&Entry) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(move || f(&Entry::new(SERVICE, provider).map_err(|_| UNAVAILABLE)?)).await.map_err(|_| UNAVAILABLE)?
}

fn password(entry: &Entry) -> Result<Option<String>, String> {
    match entry.get_password() {
        Ok(key) => Ok(Some(key)),
        Err(Error::NoEntry) => Ok(None),
        Err(_) => Err(UNAVAILABLE.into()),
    }
}

pub async fn load(provider: &'static str) -> Result<Option<String>, String> {
    with_entry(provider, password).await
}

fn store(entry: &Entry, key: &str, migrate: bool) -> Result<(), String> {
    if migrate && password(entry)?.is_some_and(|current| current != key) {
        return Err("A different key is already saved. Forget it before moving the CLI key.".into());
    }
    entry.set_password(key).map_err(|_| UNAVAILABLE)?;
    if password(entry)?.as_deref() != Some(key) {
        return Err("The OS keychain could not verify the saved key.".into());
    }
    Ok(())
}

pub async fn save(provider: &'static str, key: String, migrate: bool) -> Result<(), String> {
    with_entry(provider, move |entry| store(entry, &key, migrate)).await
}

pub async fn forget(provider: &'static str) -> Result<(), String> {
    with_entry(provider, |entry| match entry.delete_credential() {
        Ok(()) | Err(Error::NoEntry) => Ok(()),
        Err(_) => Err(UNAVAILABLE.into()),
    })
    .await
}

pub async fn legacy<T: DeserializeOwned>(provider: &str, action: &str, key: Option<&str>) -> Result<T, String> {
    let failed = "Could not access the legacy Eviq CLI credentials.";
    let mut child = super::core_sidecar()?
        .arg("desktop-legacy-key")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| failed)?;
    let input = format!("{}\n", json!({"provider":provider,"action":action,"key":key}));
    child.stdin.take().ok_or(failed)?.write_all(input.as_bytes()).await.map_err(|_| failed)?;
    let output = child.wait_with_output().await.map_err(|_| failed)?;
    if !output.status.success() {
        return Err(failed.into());
    }
    serde_json::from_slice(&output.stdout).map_err(|_| failed.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migration_does_not_replace_a_different_keychain_entry() {
        let entry = Entry::new_with_credential(Box::new(keyring::mock::MockCredential::default()));
        assert!(password(&entry).unwrap().is_none());
        store(&entry, "first", true).unwrap();
        store(&entry, "first", true).unwrap();
        assert!(store(&entry, "second", true).is_err());
        assert_eq!(password(&entry).unwrap().as_deref(), Some("first"));
        store(&entry, "second", false).unwrap();
        assert_eq!(password(&entry).unwrap().as_deref(), Some("second"));
    }
}
