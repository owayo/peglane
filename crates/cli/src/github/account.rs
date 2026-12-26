//! 認証情報は Peglane のホームごとに OS に保存し、設定やボードのイベントには含めない。
use super::{Auth, Client, viewer};
use anyhow::{Context, Result, anyhow, bail, ensure};
use keyring_core::{CredentialStore, Entry, Error};
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::{Arc, RwLock},
};
use zeroize::Zeroizing;

const STORE_ERROR: &str = "Cannot access the OS credential store for Peglane";
const BUSY: &str = "A GitHub operation is in progress. Try again shortly.";

fn native_store() -> keyring_core::Result<Arc<CredentialStore>> {
    // 旧版と同じ Windows 資格情報マネージャーと macOS キーチェーンを使う。
    #[cfg(windows)]
    return Ok(windows_native_keyring_store::Store::new()?);
    #[cfg(target_os = "macos")]
    return Ok(apple_native_keyring_store::keychain::Store::new()?);
    #[cfg(not(any(windows, target_os = "macos")))]
    Err(Error::NoDefaultStore)
}

pub struct Account {
    entry: Result<Entry>,
    current: RwLock<Result<Option<Client>>>,
}

impl Account {
    pub fn open(home: &Path) -> Self {
        let id = blake3::hash(home.as_os_str().as_encoded_bytes()).to_hex();
        let entry = native_store()
            .and_then(|store| Entry::new_in_store(&store, "Peglane GitHub", &id))
            .map_err(|_| anyhow!(STORE_ERROR));
        Self::new(entry)
    }

    fn new(entry: Result<Entry>) -> Self {
        let current = entry
            .as_ref()
            .map_err(|_| anyhow!(STORE_ERROR))
            .and_then(load);
        Self {
            entry,
            current: RwLock::new(current),
        }
    }

    pub fn status(&self) -> Value {
        match &*self.current.read().unwrap() {
            Ok(Some(client)) => json!({"login":client.login,"method":client.auth.method()}),
            Ok(None) => json!({}),
            Err(_) => json!({"store_error":true}),
        }
    }

    pub fn is_connected(&self) -> bool {
        matches!(&*self.current.read().unwrap(), Ok(Some(_)))
    }

    pub fn with_client<T>(&self, read: impl FnOnce(&Client) -> Result<T>) -> Result<T> {
        let guard = self.current.read().unwrap();
        let client = guard
            .as_ref()
            .map_err(|_| anyhow!(STORE_ERROR))?
            .as_ref()
            .context("Connect GitHub in Peglane Settings first")?;
        read(client)
    }

    pub fn connect(&self, params: &Value) -> Result<()> {
        let auth = match params["method"].as_str() {
            Some("gh") if params.get("token").is_none() => Auth::Gh,
            Some("pat") => {
                let token = params["token"]
                    .as_str()
                    .context("Missing GitHub token")?
                    .trim();
                ensure!(
                    !token.is_empty()
                        && token.len() <= 1024
                        && token.bytes().all(|c| c.is_ascii_graphic()),
                    "Invalid GitHub token"
                );
                Auth::Pat(Zeroizing::new(token.to_owned()))
            }
            _ => bail!("Choose GitHub CLI or a personal access token"),
        };
        self.verify_and_save(auth, |client| {
            client.post("query Viewer { viewer { login } }", &json!({}))
        })
    }

    fn verify_and_save(
        &self,
        auth: Auth,
        verify: impl FnOnce(&Client) -> Result<Value>,
    ) -> Result<()> {
        let mut client = Client {
            auth,
            login: String::new(),
        };
        let reply = verify(&client)?;
        client.login = viewer(&reply)?.to_owned();
        ensure!(
            !client.login.chars().any(char::is_control),
            "Invalid GitHub login"
        );
        let mut current = self.current.try_write().map_err(|_| anyhow!(BUSY))?;
        // 一度の書き込みで古いトークンも置き換える。gh では方式と確認済みのログイン名だけを保つ。
        let secret = Zeroizing::new(match &client.auth {
            Auth::Gh => format!("gh\n{}", client.login),
            Auth::Pat(token) => format!("pat\n{}\n{}", client.login, token.as_str()),
        });
        self.entry
            .as_ref()
            .map_err(|_| anyhow!(STORE_ERROR))?
            .set_password(&secret)
            .map_err(|_| anyhow!(STORE_ERROR))?;
        *current = Ok(Some(client));
        Ok(())
    }

    pub fn disconnect(&self) -> Result<()> {
        let mut current = self.current.try_write().map_err(|_| anyhow!(BUSY))?;
        match self
            .entry
            .as_ref()
            .map_err(|_| anyhow!(STORE_ERROR))?
            .delete_credential()
        {
            Ok(()) | Err(Error::NoEntry) => *current = Ok(None),
            Err(_) => bail!(STORE_ERROR),
        }
        Ok(())
    }
}

fn load(entry: &Entry) -> Result<Option<Client>> {
    let secret = match entry.get_password() {
        Ok(secret) => Zeroizing::new(secret),
        Err(Error::NoEntry) => return Ok(None),
        Err(_) => bail!(STORE_ERROR),
    };
    let mut parts = secret.split('\n');
    let method = parts.next();
    let login = parts
        .next()
        .filter(|login| !login.is_empty())
        .context(STORE_ERROR)?;
    let auth = match (method, parts.next()) {
        (Some("gh"), None) => Auth::Gh,
        (Some("pat"), Some(token)) if !token.is_empty() && parts.next().is_none() => {
            Auth::Pat(Zeroizing::new(token.to_owned()))
        }
        _ => bail!(STORE_ERROR),
    };
    Ok(Some(Client {
        login: login.to_owned(),
        auth,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_verified_credentials_replace_the_stored_account() -> Result<()> {
        let store: Arc<CredentialStore> = keyring_core::mock::Store::new()?;
        let entry = Entry::new_in_store(&store, "Peglane test", "sample")?;
        let account = Account::new(Ok(entry));
        assert_eq!(account.status(), json!({}));
        let viewer = json!({"data":{"viewer":{"login":"sample"}}});
        for invalid in [
            json!({}),
            json!({"method":"gh","token":"test-only"}),
            json!({"method":"pat","token":""}),
        ] {
            assert!(account.connect(&invalid).is_err());
        }
        account.verify_and_save(Auth::Pat(Zeroizing::new("test-only".into())), |_| {
            Ok(viewer)
        })?;
        assert_eq!(account.status(), json!({"login":"sample","method":"pat"}));
        assert!(
            account
                .verify_and_save(Auth::Gh, |_| Ok(json!({"errors":[{}]})))
                .is_err()
        );
        let restored = Account::new(account.entry);
        restored.with_client(|c| {
            assert!(matches!(&c.auth, Auth::Pat(token) if token.as_str() == "test-only"));
            assert!(restored.disconnect().is_err());
            Ok(())
        })?;
        restored.verify_and_save(Auth::Gh, |_| {
            Ok(json!({"data":{"viewer":{"login":"other"}}}))
        })?;
        assert_eq!(
            restored.entry.as_ref().unwrap().get_password()?,
            "gh\nother"
        );
        let cli = Account::new(restored.entry);
        assert_eq!(cli.status(), json!({"login":"other","method":"gh"}));
        cli.with_client(|c| {
            assert!(matches!(c.auth, Auth::Gh));
            Ok(())
        })?;
        cli.disconnect()?;
        assert!(cli.with_client(|_| Ok(())).is_err());
        assert_eq!(Account::new(cli.entry).status(), json!({}));
        Ok(())
    }
}
