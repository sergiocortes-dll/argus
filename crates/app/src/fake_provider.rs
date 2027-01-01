use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use serde_json::{Value, json};

// One pull request at most, with what people and Argus wrote on it.
#[derive(Default)]
pub(crate) struct Pull {
    text: Option<(Value, Value)>,
    comments: Vec<Value>,
}

pub(crate) struct Fake {
    pub base: String,
    pull: Arc<Mutex<Pull>>,
}

impl Fake {
    pub(crate) fn comment(&self, text: &str) {
        if let Ok(mut pull) = self.pull.lock() {
            pull.add("Ana", json!({"content": {"raw": text}}));
        }
    }

    pub(crate) fn has(&self, text: &str) -> bool {
        self.pull.lock().is_ok_and(|pull| {
            let bodies = pull.comments.iter();
            let mut bodies = bodies.filter_map(|comment| comment["content"]["raw"].as_str());
            bodies.any(|body| body.contains(text))
        })
    }
}

impl Pull {
    fn add(&mut self, author: &str, mut comment: Value) {
        comment["id"] = (self.comments.len() + 1).into();
        comment["user"] = json!({"display_name": author});
        self.comments.push(comment);
    }

    fn json(&self) -> Value {
        let (title, description) = self.text.clone().unwrap_or_default();
        json!({
            "title": title,
            "description": description,
            "state": "OPEN",
            "updated_on": "",
            "comment_count": self.comments.len(),
            "source": {"commit": {"hash": "abc1"}},
            "links": {"html": {"href": "https://bitbucket.org/acme/src/pull-requests/1"}},
        })
    }

    fn answer(&mut self, method: &str, path: &str, body: &Value, all: &Value) -> Value {
        let path = path.split('?').next().unwrap_or_default();
        let parts: Vec<&str> = path.trim_matches('/').split('/').skip(2).collect();
        match (method, parts.as_slice()) {
            ("POST" | "PUT", [_, "pullrequests"] | [_, "pullrequests", _]) => {
                self.text = Some((body["title"].clone(), body["description"].clone()));
                self.json()
            }
            ("GET", [_, "pullrequests"]) => {
                let open: Vec<Value> = self.text.iter().map(|_| self.json()).collect();
                json!({ "values": open })
            }
            ("GET", [_, "pullrequests", _]) => self.json(),
            ("POST", [_, "pullrequests", _, "comments"]) => {
                self.add("Argus", body.clone());
                json!({})
            }
            ("GET", [_, "pullrequests", _, "comments"]) => json!({ "values": self.comments }),
            ("GET", [_, "commit", _, "statuses"]) => {
                json!({"values": [{"name": "build", "state": "SUCCESSFUL"}]})
            }
            ("GET", [_]) => json!({"is_private": true}),
            _ => all.clone(),
        }
    }
}

pub(crate) fn start(repos: &[(&str, &Path)]) -> Result<Fake> {
    let values: Vec<_> = repos
        .iter()
        .map(|(name, path)| {
            json!({
                "slug": name,
                "mainbranch": {"name": "main"},
                "links": {"clone": [{"name": "https", "href": path.display().to_string()}]},
            })
        })
        .collect();
    let all = json!({ "values": values });
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base = format!("http://{}", listener.local_addr()?);
    let pull = Arc::new(Mutex::new(Pull::default()));
    let shared = pull.clone();
    std::thread::Builder::new()
        .name("argus-fake-provider".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut reader = BufReader::new(&stream);
                let (mut first, mut line, mut length) = (String::new(), String::new(), 0);
                while reader.read_line(&mut line).is_ok_and(|n| n > 0) && line.trim() != "" {
                    let header = line.to_ascii_lowercase();
                    if let Some(value) = header.strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap_or_default();
                    }
                    if first.is_empty() {
                        first.clone_from(&line);
                    }
                    line.clear();
                }
                let mut body = vec![0; length];
                let _ = reader.read_exact(&mut body);
                let body = serde_json::from_slice(&body).unwrap_or_default();
                let mut words = first.split_whitespace();
                let (method, path) = (words.next(), words.next());
                let Ok(mut pull) = shared.lock() else { break };
                let (method, path) = (method.unwrap_or_default(), path.unwrap_or_default());
                let body = pull.answer(method, path, &body, &all).to_string();
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = (&stream).write_all(reply.as_bytes());
            }
        })
        .context("cannot start the fake provider")?;
    Ok(Fake { base, pull })
}
