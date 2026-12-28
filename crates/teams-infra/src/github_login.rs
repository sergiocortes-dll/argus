use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use crate::http::{Auth, Http};

pub const GITHUB_SCOPE: &str = "repo";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceCode {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub interval: u64,
    pub expires_in: u64,
}

#[derive(Debug, PartialEq, Eq)]
enum Poll {
    Pending,
    SlowDown,
    Token(String),
}

pub struct GitHubLogin {
    http: Http,
    web: String,
    api: String,
    client_id: String,
}

const ACCEPT: [(&str, &str); 1] = [("Accept", "application/json")];

impl GitHubLogin {
    pub fn new(client_id: &str) -> Self {
        Self::with_urls(client_id, "https://github.com", "https://api.github.com")
    }

    pub fn with_urls(client_id: &str, web: &str, api: &str) -> Self {
        Self {
            http: Http::new(),
            web: web.trim_end_matches('/').to_owned(),
            api: api.trim_end_matches('/').to_owned(),
            client_id: client_id.trim().to_owned(),
        }
    }

    pub fn start(&self) -> Result<DeviceCode> {
        if self.client_id.is_empty() {
            bail!(
                "this build has no GitHub sign-in app; set ARGUS_GITHUB_CLIENT_ID or connect with a token"
            );
        }
        let body = json!({"client_id": self.client_id, "scope": GITHUB_SCOPE});
        let response = self.http.post_json(
            &format!("{}/login/device/code", self.web),
            &Auth::None,
            &ACCEPT,
            &body,
        )?;
        let answer: Value = serde_json::from_str(&response.body).unwrap_or(Value::Null);
        if !(200..300).contains(&response.status) || answer.get("error").is_some() {
            bail!(
                "GitHub refused to start the sign-in ({}): {}",
                response.status,
                answer["error_description"]
                    .as_str()
                    .unwrap_or("check that the app has device flow enabled")
            );
        }
        let text = |key: &str| {
            answer[key]
                .as_str()
                .map(str::to_owned)
                .with_context(|| format!("GitHub sent no {key}"))
        };
        Ok(DeviceCode {
            device_code: text("device_code")?,
            user_code: text("user_code")?,
            verification_uri: text("verification_uri")?,
            interval: answer["interval"].as_u64().unwrap_or(5).max(1),
            expires_in: answer["expires_in"].as_u64().unwrap_or(900),
        })
    }

    fn poll(&self, code: &DeviceCode) -> Result<Poll> {
        let body = json!({
            "client_id": self.client_id,
            "device_code": code.device_code,
            "grant_type": "urn:ietf:params:oauth:grant-type:device_code",
        });
        let response = self.http.post_json(
            &format!("{}/login/oauth/access_token", self.web),
            &Auth::None,
            &ACCEPT,
            &body,
        )?;
        let answer: Value =
            serde_json::from_str(&response.body).context("unexpected GitHub answer")?;
        if let Some(token) = answer["access_token"].as_str() {
            return Ok(Poll::Token(token.to_owned()));
        }
        match answer["error"].as_str().unwrap_or_default() {
            "authorization_pending" => Ok(Poll::Pending),
            "slow_down" => Ok(Poll::SlowDown),
            "access_denied" => bail!("the sign-in was cancelled on GitHub"),
            "expired_token" => bail!("the code expired; start the sign-in again"),
            other => bail!("GitHub sign-in failed: {other}"),
        }
    }

    pub fn wait(&self, code: &DeviceCode, cancelled: &dyn Fn() -> bool) -> Result<String> {
        let deadline = Instant::now() + Duration::from_secs(code.expires_in);
        let mut interval = Duration::from_secs(code.interval);
        loop {
            let until = Instant::now() + interval;
            while Instant::now() < until {
                if cancelled() {
                    bail!("the sign-in was cancelled");
                }
                std::thread::sleep(Duration::from_millis(100).min(interval));
            }
            if Instant::now() > deadline {
                bail!("the code expired; start the sign-in again");
            }
            match self.poll(code)? {
                Poll::Token(token) => return Ok(token),
                Poll::SlowDown => interval += Duration::from_secs(5),
                Poll::Pending => {}
            }
        }
    }

    pub fn login(&self, token: &str) -> Result<String> {
        let response = self.http.get(
            &format!("{}/user", self.api),
            &Auth::Bearer(token),
            &[
                ("Accept", "application/vnd.github+json"),
                ("X-GitHub-Api-Version", "2022-11-28"),
            ],
        )?;
        if !(200..300).contains(&response.status) {
            bail!("GitHub did not accept the new token ({})", response.status);
        }
        let user: Value =
            serde_json::from_str(&response.body).context("unexpected GitHub answer")?;
        user["login"]
            .as_str()
            .map(str::to_owned)
            .context("GitHub sent no login")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::server::{Reply, serve};

    fn ok(body: &str) -> Reply {
        Reply {
            status: 200,
            headers: Vec::new(),
            body: body.into(),
        }
    }

    #[test]
    fn device_flow_waits_for_the_user_then_reads_the_login() {
        let (base, requests) = serve(|_| {
            vec![
                ok(
                    r#"{"device_code":"dc","user_code":"ABCD-1234","verification_uri":"https://github.com/login/device","interval":1,"expires_in":60}"#,
                ),
                ok(r#"{"error":"authorization_pending"}"#),
                ok(r#"{"access_token":"gho_x","token_type":"bearer","scope":"repo"}"#),
                ok(r#"{"login":"octo"}"#),
            ]
        });
        let login = GitHubLogin::with_urls("cid", &base, &base);
        let code = login.start().unwrap();
        assert_eq!(code.user_code, "ABCD-1234");
        let sent = requests.recv().unwrap();
        assert_eq!(sent.line, "POST /login/device/code HTTP/1.1");
        assert_eq!(
            serde_json::from_str::<Value>(&sent.body).unwrap(),
            json!({"client_id": "cid", "scope": "repo"})
        );
        let token = login.wait(&code, &|| false).unwrap();
        assert_eq!(token, "gho_x");
        assert_eq!(login.login(&token).unwrap(), "octo");
    }

    #[test]
    fn denial_cancel_and_missing_app_are_errors() {
        assert!(GitHubLogin::new("").start().is_err());
        let (base, _) = serve(|_| vec![ok(r#"{"error":"access_denied"}"#)]);
        let login = GitHubLogin::with_urls("cid", &base, &base);
        let code = DeviceCode {
            device_code: "dc".into(),
            user_code: "u".into(),
            verification_uri: "v".into(),
            interval: 1,
            expires_in: 60,
        };
        assert!(
            format!("{:#}", login.wait(&code, &|| false).unwrap_err())
                .contains("cancelled on GitHub")
        );
        assert!(format!("{:#}", login.wait(&code, &|| true).unwrap_err()).contains("cancelled"));
    }
}
