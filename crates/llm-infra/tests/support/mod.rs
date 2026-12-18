use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::Value;

pub enum Reply {
    Stream(String),
    Status(u16, Value),
    Hang(String),
}

pub struct Seen {
    pub headers: String,
    pub body: Value,
}

pub fn serve(replies: Vec<Reply>) -> (String, Arc<Mutex<Vec<Seen>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    thread::spawn(move || {
        for reply in replies {
            let Ok((stream, _)) = listener.accept() else {
                return;
            };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut headers = String::new();
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" || line.is_empty() {
                    break;
                }
                let lower = line.to_ascii_lowercase();
                if let Some(value) = lower.strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
                headers.push_str(&lower);
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            log.lock().unwrap().push(Seen {
                headers,
                body: serde_json::from_slice(&body).unwrap(),
            });
            let mut stream = stream;
            match reply {
                Reply::Stream(text) => {
                    write!(stream, "{}", sse_head()).unwrap();
                    stream.write_all(text.as_bytes()).unwrap();
                }
                Reply::Status(code, body) => {
                    let body = body.to_string();
                    write!(
                        stream,
                        "HTTP/1.1 {code} Error\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .unwrap();
                }
                Reply::Hang(text) => {
                    write!(stream, "{}", sse_head()).unwrap();
                    stream.write_all(text.as_bytes()).unwrap();
                    stream.flush().unwrap();
                    thread::sleep(Duration::from_secs(5));
                }
            }
        }
    });
    (url, seen)
}

fn sse_head() -> &'static str {
    "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n"
}
