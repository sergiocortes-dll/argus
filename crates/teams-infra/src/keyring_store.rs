use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use teams_application::{Credential, Credentials, Renewal};

#[derive(Default)]
pub struct Keyring;

#[derive(Serialize, Deserialize)]
struct Stored {
    user: Option<String>,
    token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    refresh_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expires_at: Option<u64>,
}

fn entry(key: &str) -> Result<keyring::Entry> {
    let (service, user) = key
        .split_once('/')
        .with_context(|| format!("credential key {key:?} has no service part"))?;
    keyring::Entry::new(service, user).with_context(|| format!("cannot open the {key} credential"))
}

fn encode(credential: &Credential) -> String {
    serde_json::to_string(&Stored {
        user: credential.user.clone(),
        token: credential.token.clone(),
        refresh_token: credential.renewal.as_ref().map(|r| r.token.clone()),
        expires_at: credential.renewal.as_ref().map(|r| r.expires_at),
    })
    .unwrap_or_default()
}

fn decode(secret: &str) -> Result<Credential> {
    let stored: Stored =
        serde_json::from_str(secret).context("the stored credential is not readable")?;
    Ok(Credential {
        user: stored.user,
        token: stored.token,
        renewal: stored
            .refresh_token
            .zip(stored.expires_at)
            .map(|(token, expires_at)| Renewal { token, expires_at }),
    })
}

impl Credentials for Keyring {
    fn get(&self, key: &str) -> Result<Option<Credential>> {
        match entry(key)?.get_password() {
            Ok(secret) => decode(&secret).map(Some),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(e).with_context(|| format!("cannot read the {key} credential")),
        }
    }

    fn set(&self, key: &str, credential: &Credential) -> Result<()> {
        entry(key)?
            .set_password(&encode(credential))
            .with_context(|| format!("cannot store the {key} credential"))
    }

    fn delete(&self, key: &str) -> Result<()> {
        match entry(key)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e).with_context(|| format!("cannot delete the {key} credential")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_round_trip_through_their_encoding() {
        let credential = Credential {
            user: Some("me@tekus.co".into()),
            token: "a:b\"c".into(),
            renewal: None,
        };
        assert_eq!(decode(&encode(&credential)).unwrap(), credential);
        let expiring = Credential {
            renewal: Some(Renewal {
                token: "r".into(),
                expires_at: 7,
            }),
            ..credential
        };
        assert_eq!(decode(&encode(&expiring)).unwrap(), expiring);
        assert!(
            decode(r#"{"user":null,"token":"t"}"#)
                .unwrap()
                .renewal
                .is_none()
        );
        assert!(decode("plain-token").is_err());
    }

    #[test]
    #[ignore = "writes to the OS credential store"]
    fn the_os_keyring_stores_reads_and_deletes() {
        let key = format!("argus-test/{}/github", std::process::id());
        let credential = Credential {
            user: None,
            token: "tok".into(),
            renewal: None,
        };
        Keyring.set(&key, &credential).unwrap();
        assert_eq!(Keyring.get(&key).unwrap(), Some(credential));
        Keyring.delete(&key).unwrap();
        assert_eq!(Keyring.get(&key).unwrap(), None);
        Keyring.delete(&key).unwrap();
    }
}
