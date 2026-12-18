use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::Path;

use anyhow::{Context, Result};

pub(crate) fn start(repos: &[(&str, &Path)]) -> Result<String> {
    let values: Vec<_> = repos
        .iter()
        .map(|(name, path)| {
            serde_json::json!({
                "slug": name,
                "mainbranch": {"name": "main"},
                "links": {"clone": [{"name": "https", "href": path.display().to_string()}]},
            })
        })
        .collect();
    let body = serde_json::json!({ "values": values }).to_string();
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base = format!("http://{}", listener.local_addr()?);
    std::thread::Builder::new()
        .name("argus-fake-provider".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut reader = BufReader::new(&stream);
                let mut line = String::new();
                while reader.read_line(&mut line).is_ok_and(|n| n > 0) && line.trim() != "" {
                    line.clear();
                }
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = (&stream).write_all(reply.as_bytes());
            }
        })
        .context("cannot start the fake provider")?;
    Ok(base)
}
