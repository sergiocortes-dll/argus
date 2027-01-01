use std::time::Duration;

use anyhow::{Context, Result, bail};
use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

pub(crate) enum Auth<'a> {
    Basic(&'a str, &'a str),
    Bearer(&'a str),
}

pub(crate) struct Response {
    pub status: u16,
    pub body: String,
    pub link: Option<String>,
}

pub(crate) struct Http {
    agent: Agent,
}

impl Http {
    pub fn new() -> Self {
        let tls = TlsConfig::builder()
            .provider(TlsProvider::NativeTls)
            .root_certs(RootCerts::PlatformVerifier)
            .build();
        let agent = Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(30)))
            .http_status_as_error(false)
            .user_agent("argus")
            .tls_config(tls)
            .build()
            .into();
        Self { agent }
    }

    pub fn get(&self, url: &str, auth: &Auth<'_>, headers: &[(&str, &str)]) -> Result<Response> {
        let mut request = self.agent.get(url);
        if let Some(value) = authorization(auth) {
            request = request.header("Authorization", &value);
        }
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let response = request
            .call()
            .with_context(|| format!("cannot reach {}", origin(url)))?;
        read(response)
    }

    pub fn post_form(
        &self,
        url: &str,
        headers: &[(&str, &str)],
        fields: &[(&str, &str)],
    ) -> Result<Response> {
        let body = fields
            .iter()
            .map(|(k, v)| format!("{}={}", form_encode(k), form_encode(v)))
            .collect::<Vec<_>>()
            .join("&");
        let mut request = self
            .agent
            .post(url)
            .header("Content-Type", "application/x-www-form-urlencoded");
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let response = request
            .send(body)
            .with_context(|| format!("cannot reach {}", origin(url)))?;
        read(response)
    }

    pub fn send_json(
        &self,
        method: &str,
        url: &str,
        auth: &Auth<'_>,
        headers: &[(&str, &str)],
        body: &serde_json::Value,
    ) -> Result<Response> {
        let request = match method {
            "PATCH" => self.agent.patch(url),
            "PUT" => self.agent.put(url),
            _ => self.agent.post(url),
        };
        let mut request = request.header("Content-Type", "application/json");
        if let Some(value) = authorization(auth) {
            request = request.header("Authorization", &value);
        }
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let response = request
            .send(body.to_string())
            .with_context(|| format!("cannot reach {}", origin(url)))?;
        read(response)
    }
}

pub(crate) fn form_encode(value: &str) -> String {
    value
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn authorization(auth: &Auth<'_>) -> Option<String> {
    match auth {
        Auth::Basic(user, token) => Some(format!("Basic {}", base64(&format!("{user}:{token}")))),
        Auth::Bearer(token) => Some(format!("Bearer {token}")),
    }
}

fn read(mut response: ureq::http::Response<ureq::Body>) -> Result<Response> {
    let link = response
        .headers()
        .get("link")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    Ok(Response {
        status: response.status().as_u16(),
        body: response.body_mut().read_to_string()?,
        link,
    })
}

pub(crate) fn origin(url: &str) -> &str {
    let start = url.find("://").map_or(0, |i| i + 3);
    let end = url[start..].find('/').map_or(url.len(), |i| start + i);
    &url[..end]
}

pub(crate) fn same_origin(base: &str, url: &str) -> bool {
    origin(base).eq_ignore_ascii_case(origin(url))
}

pub(crate) fn check_workspace(workspace: &str) -> Result<()> {
    let valid = !workspace.is_empty()
        && workspace.chars().any(|c| c != '.')
        && workspace
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if !valid {
        bail!("{workspace:?} is not a valid workspace name");
    }
    Ok(())
}

pub(crate) fn strip_userinfo(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    format!("{scheme}://{host}/{path}")
}

fn base64(text: &str) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in text.as_bytes().chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, &b)| n | u32::from(b) << (16 - 8 * i));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(TABLE[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
pub(crate) mod server {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::mpsc::{Receiver, channel};
    use std::thread;

    pub struct Reply {
        pub status: u16,
        pub headers: Vec<(String, String)>,
        pub body: String,
    }

    pub fn ok(body: &str) -> Reply {
        Reply {
            status: 200,
            headers: Vec::new(),
            body: body.to_owned(),
        }
    }

    pub fn status(status: u16) -> Reply {
        Reply {
            status,
            headers: Vec::new(),
            body: "{}".into(),
        }
    }

    pub struct Request {
        pub line: String,
        pub authorization: String,
        pub body: String,
    }

    pub fn serve(replies: impl FnOnce(&str) -> Vec<Reply>) -> (String, Receiver<Request>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let replies = replies(&base);
        let (tx, rx) = channel();
        thread::spawn(move || {
            for reply in replies {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request = Request {
                    line: String::new(),
                    authorization: String::new(),
                    body: String::new(),
                };
                let mut length = 0;
                reader.read_line(&mut request.line).unwrap();
                request.line = request.line.trim().to_owned();
                loop {
                    let mut header = String::new();
                    reader.read_line(&mut header).unwrap();
                    if header.trim().is_empty() {
                        break;
                    }
                    if let Some((name, value)) = header.split_once(':') {
                        if name.eq_ignore_ascii_case("authorization") {
                            request.authorization = value.trim().to_owned();
                        } else if name.eq_ignore_ascii_case("content-length") {
                            length = value.trim().parse().unwrap_or(0);
                        }
                    }
                }
                let mut body = vec![0; length];
                std::io::Read::read_exact(&mut reader, &mut body).unwrap();
                request.body = String::from_utf8_lossy(&body).into_owned();
                let mut head = format!(
                    "HTTP/1.1 {} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
                    reply.status,
                    reply.body.len()
                );
                for (name, value) in &reply.headers {
                    head.push_str(&format!("{name}: {value}\r\n"));
                }
                head.push_str("\r\n");
                stream.write_all(head.as_bytes()).unwrap();
                stream.write_all(reply.body.as_bytes()).unwrap();
                let _ = tx.send(request);
            }
        });
        (base, rx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_the_standard_alphabet_and_padding() {
        assert_eq!(base64("me@tekus.co:tok"), "bWVAdGVrdXMuY286dG9r");
        assert_eq!(base64("a"), "YQ==");
        assert_eq!(base64("ab"), "YWI=");
        assert_eq!(base64(""), "");
    }

    #[test]
    fn origins_compare_scheme_and_host_only() {
        assert_eq!(
            origin("https://api.github.com/user?x=1"),
            "https://api.github.com"
        );
        assert!(same_origin(
            "https://api.github.com",
            "https://API.github.com/a"
        ));
        assert!(!same_origin(
            "https://api.github.com",
            "https://evil.example/a"
        ));
        assert!(!same_origin(
            "https://api.github.com",
            "https://api.github.com.evil.example/a"
        ));
    }

    #[test]
    fn userinfo_is_removed_from_clone_urls() {
        assert_eq!(
            strip_userinfo("https://me@bitbucket.org/tekusco/ark_db.git"),
            "https://bitbucket.org/tekusco/ark_db.git"
        );
        assert_eq!(
            strip_userinfo("https://github.com/a/b.git"),
            "https://github.com/a/b.git"
        );
    }

    #[test]
    fn workspaces_cannot_inject_paths_or_queries() {
        assert!(check_workspace("tekusco").is_ok());
        assert!(check_workspace("my-org_1.x").is_ok());
        for bad in ["", "a/b", "a?b", "a b", "../x", "a#b", ".."] {
            assert!(check_workspace(bad).is_err(), "{bad}");
        }
    }
}
