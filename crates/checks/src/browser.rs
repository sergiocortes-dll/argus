use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use agent_infra::Background;
use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use serde_json::{Value, json};
use tungstenite::{Message, WebSocket};

const CALL: Duration = Duration::from_secs(30);
// The first page of a browser that just started can take long on a busy computer.
const FIRST_PAGE: Duration = Duration::from_secs(120);
const POLL: Duration = Duration::from_millis(50);
const HELPERS: &str = include_str!("page.js");

pub fn find_browser() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("ARGUS_BROWSER") {
        return Some(PathBuf::from(path)).filter(|path| path.is_file());
    }
    let mut found = Vec::new();
    if cfg!(windows) {
        for var in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
            let Some(base) = std::env::var_os(var).map(PathBuf::from) else {
                continue;
            };
            found.push(base.join("Google/Chrome/Application/chrome.exe"));
            found.push(base.join("Microsoft/Edge/Application/msedge.exe"));
        }
        found.sort_by_key(|path| path.ends_with("msedge.exe"));
    } else if cfg!(target_os = "macos") {
        for app in ["Google Chrome", "Microsoft Edge", "Chromium"] {
            found.push(format!("/Applications/{app}.app/Contents/MacOS/{app}").into());
        }
    } else {
        let names = [
            "google-chrome",
            "google-chrome-stable",
            "chromium",
            "chromium-browser",
            "microsoft-edge",
        ];
        let path = std::env::var_os("PATH").unwrap_or_default();
        let dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
        for name in names {
            found.extend(dirs.iter().map(|dir| dir.join(name)));
        }
    }
    found.into_iter().find(|path| path.is_file())
}

pub struct Browser {
    socket: WebSocket<TcpStream>,
    next: u64,
    events: Vec<Value>,
    process: Option<Background>,
    profile: PathBuf,
}

impl Browser {
    pub fn start(program: &Path) -> Result<Self> {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let number = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let name = format!("argus-browser-{}-{number}", std::process::id());
        let profile = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&profile);
        std::fs::create_dir_all(&profile)?;
        let mut cmd = std::process::Command::new(program);
        cmd.args([
            "--headless=new",
            "--remote-debugging-port=0",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-background-networking",
            "--disable-component-update",
            "--disable-extensions",
            "--disable-sync",
            "--mute-audio",
            "--hide-scrollbars",
            "--use-mock-keychain",
            "--password-store=basic",
        ]);
        cmd.arg(format!("--user-data-dir={}", profile.display()));
        cmd.arg("about:blank");
        let log = profile.join("argus.log");
        let mut process = Background::start(cmd, &log)
            .with_context(|| format!("cannot start {}", program.display()))?;
        let started = Instant::now();
        let ports = profile.join("DevToolsActivePort");
        let (port, path) = loop {
            let text = std::fs::read_to_string(&ports).unwrap_or_default();
            let mut lines = text.lines();
            if let (Some(port), Some(path)) = (lines.next(), lines.next()) {
                break (port.trim().parse::<u16>()?, path.trim().to_string());
            }
            if process.ended() || started.elapsed() > FIRST_PAGE {
                let log = std::fs::read_to_string(&log).unwrap_or_default();
                let tail: Vec<&str> = log.lines().rev().take(5).collect();
                bail!("the browser did not start: {}", tail.join(" / "));
            }
            std::thread::sleep(POLL);
        };
        let stream = TcpStream::connect(("127.0.0.1", port))?;
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(FIRST_PAGE))?;
        let url = format!("ws://127.0.0.1:{port}{path}");
        let (socket, _) = tungstenite::client(url, stream)
            .map_err(|error| anyhow!("cannot talk to the browser: {error}"))?;
        Ok(Self {
            socket,
            next: 0,
            events: Vec::new(),
            process: Some(process),
            profile,
        })
    }

    fn call(&mut self, session: Option<&str>, method: &str, params: Value) -> Result<Value> {
        self.next += 1;
        let id = self.next;
        let mut message = json!({"id": id, "method": method, "params": params});
        if let Some(session) = session {
            message["sessionId"] = session.into();
        }
        self.socket.send(Message::text(message.to_string()))?;
        let started = Instant::now();
        loop {
            if started.elapsed() > FIRST_PAGE {
                bail!("{method}: the browser did not answer");
            }
            let message = match self.socket.read() {
                Ok(message) => message,
                Err(error) => bail!("{method}: the browser stopped answering: {error}"),
            };
            let Message::Text(text) = message else {
                continue;
            };
            let value: Value = serde_json::from_str(&text)?;
            if value["id"] == id {
                if let Some(error) = value.get("error") {
                    let text = error["message"].as_str().unwrap_or("failed");
                    bail!("{method}: {text}");
                }
                return Ok(value["result"].clone());
            }
            if value["method"] == "Page.javascriptDialogOpening" {
                self.next += 1;
                let mut accept = json!({"id": self.next, "method": "Page.handleJavaScriptDialog", "params": {"accept": true}});
                accept["sessionId"] = value["sessionId"].clone();
                self.socket.send(Message::text(accept.to_string()))?;
            }
            if value.get("method").is_some() {
                self.events.push(value);
            }
        }
    }

    pub fn page(&mut self, base: &str, web: &crate::Web) -> Result<Page<'_>> {
        let context = self.call(None, "Target.createBrowserContext", json!({}))?;
        let context = context["browserContextId"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let target = self.call(
            None,
            "Target.createTarget",
            json!({"url": "about:blank", "browserContextId": context}),
        )?;
        let attached = self.call(
            None,
            "Target.attachToTarget",
            json!({"targetId": target["targetId"], "flatten": true}),
        )?;
        let session = attached["sessionId"]
            .as_str()
            .context("the browser gave no session")?
            .to_string();
        self.events.clear();
        let mut page = Page {
            browser: self,
            context,
            session,
            base: base.trim_end_matches('/').to_string(),
            errors: Vec::new(),
            status: None,
            patience: Duration::from_secs(web.wait_secs),
        };
        for domain in ["Page", "Runtime", "Network"] {
            page.call(&format!("{domain}.enable"), json!({}))?;
        }
        page.size(web.width, web.height)?;
        page.browser.socket.get_ref().set_read_timeout(Some(CALL))?;
        Ok(page)
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        self.process = None;
        for _ in 0..20 {
            if std::fs::remove_dir_all(&self.profile).is_ok() || !self.profile.exists() {
                break;
            }
            std::thread::sleep(POLL);
        }
    }
}

pub struct Page<'a> {
    browser: &'a mut Browser,
    context: String,
    session: String,
    base: String,
    pub errors: Vec<String>,
    status: Option<i64>,
    patience: Duration,
}

impl Drop for Page<'_> {
    fn drop(&mut self) {
        let params = json!({"browserContextId": self.context});
        let _ = self
            .browser
            .call(None, "Target.disposeBrowserContext", params);
    }
}

impl Page<'_> {
    fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        let result = self
            .browser
            .call(Some(self.session.as_str()), method, params);
        for event in std::mem::take(&mut self.browser.events) {
            if event["sessionId"] != self.session.as_str() {
                continue;
            }
            let params = &event["params"];
            match event["method"].as_str() {
                Some("Runtime.exceptionThrown") => {
                    let details = &params["exceptionDetails"];
                    let text = details["exception"]["description"]
                        .as_str()
                        .or(details["text"].as_str())
                        .unwrap_or("an exception");
                    self.errors
                        .push(text.lines().take(3).collect::<Vec<_>>().join(" "));
                }
                Some("Network.responseReceived") if params["type"] == "Document" => {
                    self.status = params["response"]["status"].as_i64();
                }
                _ => {}
            }
        }
        result
    }

    fn eval(&mut self, expression: &str) -> Result<Value> {
        let expression = format!("(() => {{ {HELPERS}\nreturn {expression}; }})()");
        let params = json!({"expression": expression, "returnByValue": true});
        let result = self.call("Runtime.evaluate", params)?;
        if let Some(details) = result.get("exceptionDetails") {
            let text = details["exception"]["description"].as_str();
            bail!(
                "{}",
                text.and_then(|t| t.lines().next()).unwrap_or("it failed")
            );
        }
        Ok(result["result"]["value"].clone())
    }

    // Repeats until `done` accepts the value; a page that is loading makes some calls fail.
    fn until(&mut self, expression: &str, done: impl Fn(&Value) -> bool) -> Result<Value> {
        let started = Instant::now();
        loop {
            let value = self.eval(expression);
            match value {
                Ok(value) if done(&value) => return Ok(value),
                other if started.elapsed() > self.patience => return other,
                _ => std::thread::sleep(POLL),
            }
        }
    }

    pub fn size(&mut self, width: u32, height: u32) -> Result<()> {
        let params =
            json!({"width": width, "height": height, "deviceScaleFactor": 1, "mobile": false});
        self.call("Emulation.setDeviceMetricsOverride", params)?;
        Ok(())
    }

    pub fn open(&mut self, path: &str) -> Result<()> {
        self.status = None;
        let url = format!("{}{path}", self.base);
        let went = self.call("Page.navigate", json!({"url": url}))?;
        if let Some(error) = went["errorText"].as_str().filter(|e| !e.is_empty()) {
            bail!("{url} did not open: {error}");
        }
        let started = Instant::now();
        while self
            .eval("document.readyState")
            .map_or(true, |s| s != "complete")
        {
            if started.elapsed() > CALL {
                bail!("{url} did not finish loading");
            }
            std::thread::sleep(POLL);
        }
        match self.status {
            Some(status) if status >= 400 => bail!("{url} answered {status}"),
            _ => Ok(()),
        }
    }

    fn click_at(&mut self, target: &str, only: &str) -> Result<()> {
        let (target_js, only_js) = (json!(target), json!(only));
        let ready = |v: &Value| v.get("x").is_some();
        let found = self.until(&format!("point({target_js}, {only_js})"), ready)?;
        if let Some(error) = found["error"].as_str() {
            bail!("{error}");
        }
        let (Some(x), Some(y)) = (found["x"].as_f64(), found["y"].as_f64()) else {
            bail!("nothing visible is called {target:?}");
        };
        for (kind, count) in [("mouseMoved", 0), ("mousePressed", 1), ("mouseReleased", 1)] {
            let button = if count == 0 { "none" } else { "left" };
            let params =
                json!({"type": kind, "x": x, "y": y, "button": button, "clickCount": count});
            self.call("Input.dispatchMouseEvent", params)?;
        }
        Ok(())
    }

    pub fn click(&mut self, target: &str) -> Result<()> {
        self.click_at(target, "")
    }

    pub fn fill(&mut self, field: &str, value: &str) -> Result<()> {
        const FIELD: &str = "input:not([type=hidden]),textarea,[contenteditable='']";
        self.click_at(field, &format!("{FIELD},[contenteditable=true]"))?;
        let ready = self.eval(&format!("prepare({}, {})", json!(field), json!(value)))?;
        match ready.as_str() {
            Some("done") => Ok(()),
            Some(_) if value.is_empty() => self.press("Backspace"),
            Some(_) => self.type_text(value),
            None => bail!("no field is called {field:?}"),
        }
    }

    pub fn choose(&mut self, field: &str, value: &str) -> Result<()> {
        let expression = format!("choose({}, {})", json!(field), json!(value));
        let found = self.until(&expression, |v| v.is_object() && v.get("error").is_none())?;
        match (found.is_null(), found["error"].as_str()) {
            (true, _) => bail!("no list is called {field:?}"),
            (_, Some(error)) => bail!("cannot choose {value:?} in {field:?}: {error}"),
            _ => Ok(()),
        }
    }

    pub fn type_text(&mut self, text: &str) -> Result<()> {
        self.call("Input.insertText", json!({"text": text}))?;
        Ok(())
    }

    pub fn press(&mut self, combo: &str) -> Result<()> {
        let key = key(combo)?;
        for kind in ["keyDown", "keyUp"] {
            let mut params = json!({
                "type": kind, "key": key.name, "code": key.code,
                "windowsVirtualKeyCode": key.number, "modifiers": key.modifiers,
            });
            if kind == "keyDown"
                && let Some(text) = &key.text
            {
                params["text"] = text.as_str().into();
            }
            self.call("Input.dispatchKeyEvent", params)?;
        }
        Ok(())
    }

    pub fn expect(&mut self, text: &str, present: bool) -> Result<()> {
        let expression = format!("shown().includes(flat({}))", json!(text));
        let result = self.until(&expression, |v| v == present)?;
        match (result == present, present) {
            (true, _) => Ok(()),
            (_, true) => bail!("the page does not say {text:?}"),
            (_, false) => bail!("the page still says {text:?}"),
        }
    }

    pub fn expect_at(&mut self, target: &str, text: &str) -> Result<()> {
        let wanted = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let found = self.until(&format!("read({})", json!(target)), |v| v == &wanted)?;
        match found.as_str() {
            Some(found) if found == wanted => Ok(()),
            Some(found) => bail!("{target} says {found:?}, not {wanted:?}"),
            None => bail!("nothing visible is called {target:?}"),
        }
    }

    pub fn shot(&mut self, path: &Path) -> Result<()> {
        let result = self.call("Page.captureScreenshot", json!({"format": "png"}))?;
        let data = result["data"]
            .as_str()
            .context("the browser gave no picture")?;
        std::fs::write(
            path,
            base64::engine::general_purpose::STANDARD.decode(data)?,
        )?;
        Ok(())
    }

    pub fn describe(&mut self) -> String {
        let shown = self.eval("shown()").unwrap_or_default();
        let shown: String = shown
            .as_str()
            .unwrap_or_default()
            .chars()
            .take(800)
            .collect();
        let controls = self.eval("controls().join(', ')").unwrap_or_default();
        format!(
            "The page says: {}\nControls on it: {}",
            if shown.is_empty() {
                "(nothing)"
            } else {
                &shown
            },
            controls
                .as_str()
                .filter(|c| !c.is_empty())
                .unwrap_or("(none)")
        )
    }
}

pub struct Key {
    name: String,
    code: String,
    number: u32,
    text: Option<String>,
    modifiers: u32,
}

pub fn key(combo: &str) -> Result<Key> {
    let mut parts: Vec<&str> = combo.split('+').map(str::trim).collect();
    let name = parts.pop().unwrap_or_default();
    let mut modifiers = 0;
    for part in parts {
        modifiers |= match part.to_ascii_lowercase().as_str() {
            "alt" => 1,
            "ctrl" | "control" => 2,
            "cmd" | "meta" => 4,
            "shift" => 8,
            _ => bail!("unknown key {combo:?}"),
        };
    }
    let known = [
        ("Enter", 13),
        ("Tab", 9),
        ("Escape", 27),
        ("Backspace", 8),
        ("Delete", 46),
        ("ArrowLeft", 37),
        ("ArrowUp", 38),
        ("ArrowRight", 39),
        ("ArrowDown", 40),
        ("Home", 36),
        ("End", 35),
        ("PageUp", 33),
        ("PageDown", 34),
        ("Space", 32),
    ];
    if let Some((name, number)) = known.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)) {
        return Ok(Key {
            name: if *name == "Space" { " " } else { name }.into(),
            code: (*name).into(),
            number: *number,
            text: match *name {
                "Enter" => Some("\r".into()),
                "Space" => Some(" ".into()),
                _ => None,
            },
            modifiers,
        });
    }
    let mut chars = name.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) if c.is_ascii_alphanumeric() => {
            let upper = c.to_ascii_uppercase();
            let prefix = if c.is_ascii_digit() { "Digit" } else { "Key" };
            Ok(Key {
                name: c.to_string(),
                code: format!("{prefix}{upper}"),
                number: upper as u32,
                text: (modifiers & 7 == 0).then(|| c.to_string()),
                modifiers,
            })
        }
        _ => bail!("unknown key {combo:?}"),
    }
}
