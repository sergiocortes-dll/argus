use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use agent::Approval;
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

pub(crate) const ADDR_VAR: &str = "ARGUS_APPROVAL";
pub(crate) const TOKEN_VAR: &str = "ARGUS_APPROVAL_TOKEN";

type Ask = Box<dyn FnMut(&Approval) -> bool + Send>;

pub(crate) struct Channel {
    pub addr: SocketAddr,
    pub token: String,
    stop: Arc<AtomicBool>,
    decided: Receiver<(Approval, bool)>,
}

impl Channel {
    pub(crate) fn open(ask: Ask) -> Result<Self> {
        let listener =
            TcpListener::bind("127.0.0.1:0").context("cannot open the approval channel")?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let token = token();
        let stop = Arc::new(AtomicBool::new(false));
        let (sender, decided) = channel();
        let ask = Arc::new(Mutex::new(ask));
        let expected = token.clone();
        let stopping = stop.clone();
        thread::Builder::new()
            .name("argus-approval".into())
            .spawn(move || {
                while !stopping.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let _ = answer(stream, &expected, &ask, &sender);
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(25));
                        }
                        Err(_) => break,
                    }
                }
            })?;
        Ok(Self {
            addr,
            token,
            stop,
            decided,
        })
    }

    pub(crate) fn env(&self) -> Vec<(String, String)> {
        vec![
            (ADDR_VAR.into(), self.addr.to_string()),
            (TOKEN_VAR.into(), self.token.clone()),
        ]
    }

    pub(crate) fn decisions(&self) -> Vec<(Approval, bool)> {
        self.decided.try_iter().collect()
    }
}

impl Drop for Channel {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn answer(
    stream: TcpStream,
    expected: &str,
    ask: &Mutex<Ask>,
    decided: &Sender<(Approval, bool)>,
) -> Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut line = String::new();
    BufReader::new(&stream).read_line(&mut line)?;
    let request: Value = serde_json::from_str(&line)?;
    let allowed = if request["token"].as_str() == Some(expected) {
        let approval = Approval {
            tool: request["tool"].as_str().unwrap_or("tool").to_string(),
            subject: request["subject"].as_str().unwrap_or_default().to_string(),
            preview: request["preview"].as_str().map(str::to_string),
        };
        let allowed = ask.lock().map(|mut ask| ask(&approval)).unwrap_or(false);
        let _ = decided.send((approval, allowed));
        allowed
    } else {
        false
    };
    let mut stream = stream;
    writeln!(stream, "{}", json!({ "allow": allowed }))?;
    Ok(())
}

fn token() -> String {
    use std::hash::{BuildHasher, Hasher};
    (0..3)
        .map(|i| {
            let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
            hasher.write_u64(i);
            hasher.write_u128(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos(),
            );
            format!("{:016x}", hasher.finish())
        })
        .collect()
}

pub(crate) fn ask(approval: &Approval) -> Result<bool> {
    let (Ok(addr), Ok(token)) = (std::env::var(ADDR_VAR), std::env::var(TOKEN_VAR)) else {
        bail!("no one to ask: this run is headless");
    };
    let addr: SocketAddr = addr.parse().context("bad approval address")?;
    if !addr.ip().is_loopback() {
        bail!("the approval channel must be local");
    }
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5))?;
    let request = json!({
        "token": token,
        "tool": approval.tool,
        "subject": approval.subject,
        "preview": approval.preview,
    });
    writeln!(stream, "{request}")?;
    let mut line = String::new();
    BufReader::new(&stream).read_line(&mut line)?;
    let reply: Value = serde_json::from_str(&line).context("bad approval reply")?;
    Ok(reply["allow"].as_bool().unwrap_or(false))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn send(channel: &Channel, token: &str, tool: &str) -> bool {
        let mut stream = TcpStream::connect(channel.addr).unwrap();
        writeln!(
            stream,
            "{}",
            json!({"token": token, "tool": tool, "subject": "s"})
        )
        .unwrap();
        let mut line = String::new();
        BufReader::new(&stream).read_line(&mut line).unwrap();
        serde_json::from_str::<Value>(&line).unwrap()["allow"]
            .as_bool()
            .unwrap()
    }

    #[test]
    fn answers_with_the_users_decision_and_refuses_bad_tokens() {
        let channel =
            Channel::open(Box::new(|approval: &Approval| approval.tool == "Bash")).unwrap();
        assert_eq!(channel.token.len(), 48);
        assert!(send(&channel, &channel.token.clone(), "Bash"));
        assert!(!send(&channel, &channel.token.clone(), "Write"));
        assert!(!send(&channel, "wrong", "Bash"));
        let decisions = channel.decisions();
        assert_eq!(decisions.len(), 2);
        assert_eq!(
            (decisions[0].0.tool.as_str(), decisions[0].1),
            ("Bash", true)
        );
    }
}
