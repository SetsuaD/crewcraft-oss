//! A real browser without a window, driven as a person uses it: it looks for a part of the page, reads it, clicks and types.
//! Chromium through its chromedriver, Firefox through the Marionette server it has built in. Both are given a made-up
//! camera and microphone of the browser's own.

use std::io::{BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use std::{fs, thread};

use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

const WAIT: Duration = Duration::from_secs(30);

enum Line {
    /// chromedriver's address, and its session.
    Driver(SocketAddr, String),
    Marionette(BufReader<TcpStream>),
}

pub struct Browser {
    pub name: String,
    process: Child,
    line: Line,
}

fn reach(address: SocketAddr) -> TcpStream {
    let until = Instant::now() + WAIT;
    loop {
        match TcpStream::connect(address) {
            Ok(stream) => return stream,
            Err(error) if Instant::now() > until => panic!("nothing answers at {address}: {error}"),
            Err(_) => thread::sleep(Duration::from_millis(50)),
        }
    }
}

fn http(address: SocketAddr, method: &str, path: &str, body: &Value) -> Value {
    let (mut stream, body) = (reach(address), if method == "GET" { String::new() } else { body.to_string() });
    let head = format!("{method} {path} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\nContent-Type: application/json\r\n");
    stream.write_all(format!("{head}Content-Length: {}\r\n\r\n{body}", body.len()).as_bytes()).unwrap();
    let mut answer = Vec::new();
    let mut part = [0; 65536];
    loop {
        let count = stream.read(&mut part).unwrap();
        answer.extend_from_slice(&part[..count]);
        let text = String::from_utf8_lossy(&answer);
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let length =
                head.lines().find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length:")?.trim().parse::<usize>().ok()).unwrap();
            if body.len() >= length {
                return serde_json::from_str(body).unwrap();
            }
        }
        assert!(count > 0, "chromedriver hung up");
    }
}

fn message(line: &mut BufReader<TcpStream>) -> Value {
    let mut length = 0;
    loop {
        let mut byte = [0];
        line.read_exact(&mut byte).unwrap();
        match byte[0] {
            b':' => break,
            digit => length = length * 10 + usize::from(digit - b'0'),
        }
    }
    let mut body = vec![0; length];
    line.read_exact(&mut body).unwrap();
    serde_json::from_slice(&body).unwrap()
}

impl Browser {
    pub fn start(name: &str, folder: &Path) -> Self {
        let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap().local_addr().unwrap();
        let log = || Stdio::from(fs::File::options().create(true).append(true).open(folder.join(format!("{name}.log"))).unwrap());
        let mut command = if name == "chromium" { Command::new("chromedriver") } else { Command::new("firefox-esr") };
        if name == "chromium" {
            command.arg(format!("--port={}", port.port()));
        } else {
            let profile = folder.join("profile");
            fs::create_dir_all(&profile).unwrap();
            let settings = [
                format!("\"marionette.port\", {}", port.port()),
                "\"media.navigator.streams.fake\", true".into(),
                "\"media.navigator.permission.disabled\", true".into(),
                "\"devtools.console.stdout.content\", true".into(),
            ];
            let settings: String = settings.iter().map(|one| format!("user_pref({one});\n")).collect();
            fs::write(profile.join("user.js"), settings).unwrap();
            command.args(["--headless", "--marionette", "--width", "1100", "--height", "900", "--profile"]).arg(&profile);
        }
        let process = command.stdout(log()).stderr(log()).spawn().unwrap();
        let line = if name == "chromium" {
            let args = [
                "--headless=new",
                "--no-sandbox",
                "--window-size=1100,1000",
                "--use-fake-device-for-media-stream",
                "--use-fake-ui-for-media-stream",
                "--auto-accept-this-tab-capture",
            ];
            let want = json!({ "acceptInsecureCerts": true, "goog:chromeOptions": { "args": args }, "goog:loggingPrefs": { "browser": "ALL" } });
            let made = http(port, "POST", "/session", &json!({ "capabilities": { "alwaysMatch": want } }));
            Line::Driver(port, made["value"]["sessionId"].as_str().unwrap_or_else(|| panic!("{made}")).to_owned())
        } else {
            let mut line = BufReader::new(reach(port));
            message(&mut line);
            Line::Marionette(line)
        };
        let mut browser = Self { name: name.to_owned(), process, line };
        if let Line::Marionette(_) = browser.line {
            browser.marionette("NewSession", &json!({ "acceptInsecureCerts": true }));
        }
        browser
    }

    fn marionette(&mut self, what: &str, about: &Value) -> Value {
        let Line::Marionette(line) = &mut self.line else { return Value::Null };
        let command = json!([0, 1, format!("WebDriver:{what}"), about]).to_string();
        line.get_mut().write_all(format!("{}:{command}", command.len()).as_bytes()).unwrap();
        let answer = message(line);
        assert!(answer[2].is_null(), "{} {what} {about}: {}", self.name, answer[2]);
        let answer = answer[3].clone();
        if answer.get("value").is_some() { answer["value"].clone() } else { answer }
    }

    fn driver(&self, method: &str, path: &str, about: &Value) -> Value {
        let Line::Driver(address, session) = &self.line else { return Value::Null };
        let answer = http(*address, method, &format!("/session/{session}/{path}"), about)["value"].clone();
        assert!(answer.get("error").is_none(), "{} {path} {about}: {}", self.name, answer["message"]);
        answer
    }

    fn is_marionette(&self) -> bool {
        matches!(self.line, Line::Marionette(_))
    }

    pub fn open(&mut self, url: &str) {
        let about = json!({ "url": url });
        if self.is_marionette() {
            self.marionette("Navigate", &about)
        } else {
            self.driver("POST", "url", &about)
        };
    }

    /// Everything `css` finds.
    fn find(&mut self, css: &str) -> Vec<String> {
        let about = json!({ "using": "css selector", "value": css });
        let found = if self.is_marionette() { self.marionette("FindElements", &about) } else { self.driver("POST", "elements", &about) };
        let parts = found.as_array().unwrap().iter();
        parts.map(|part| part.as_object().unwrap().values().next().unwrap().as_str().unwrap().to_owned()).collect()
    }

    /// Close the page as a person does, with its tab, and go on in a new one.
    pub fn close(&mut self) {
        let new = json!({ "type": "tab" });
        if self.is_marionette() {
            let tab = self.marionette("NewWindow", &new)["handle"].clone();
            self.marionette("CloseWindow", &json!({}));
            self.marionette("SwitchToWindow", &json!({ "handle": tab }));
        } else {
            let tab = self.driver("POST", "window/new", &new)["handle"].clone();
            self.driver("DELETE", "window", &json!({}));
            self.driver("POST", "window", &json!({ "handle": tab }));
        }
    }

    pub fn size(&mut self, width: u32, height: u32) {
        let about = json!({ "width": width, "height": height });
        if self.is_marionette() {
            self.marionette("SetWindowRect", &about)
        } else {
            self.driver("POST", "window/rect", &about)
        };
    }

    pub fn count(&mut self, css: &str) -> usize {
        self.find(css).len()
    }

    fn one(&mut self, css: &str) -> String {
        self.find(css).into_iter().next().unwrap_or_else(|| panic!("{} shows no {css}", self.name))
    }

    pub fn click(&mut self, css: &str) {
        let id = self.one(css);
        if self.is_marionette() {
            self.marionette("ElementClick", &json!({ "id": id }));
        } else {
            self.driver("POST", &format!("element/{id}/click"), &json!({}));
        }
    }

    pub fn write(&mut self, css: &str, text: &str) {
        let id = self.one(css);
        if self.is_marionette() {
            self.marionette("ElementSendKeys", &json!({ "id": id, "text": text }));
        } else {
            self.driver("POST", &format!("element/{id}/value"), &json!({ "text": text }));
        }
    }

    /// What the tab says.
    pub fn title(&mut self) -> String {
        let title = if self.is_marionette() { self.marionette("GetTitle", &json!({})) } else { self.driver("GET", "title", &Value::Null) };
        title.as_str().unwrap().to_owned()
    }

    /// What a person reads there.
    pub fn text(&mut self, css: &str) -> String {
        let id = self.one(css);
        let text = if self.is_marionette() {
            self.marionette("GetElementText", &json!({ "id": id }))
        } else {
            self.driver("GET", &format!("element/{id}/text"), &Value::Null)
        };
        text.as_str().unwrap().to_owned()
    }

    pub fn number(&mut self, css: &str, property: &str) -> f64 {
        let Some(id) = self.find(css).into_iter().next() else { return 0.0 };
        let value = if self.is_marionette() {
            self.marionette("GetElementProperty", &json!({ "id": id, "name": property }))
        } else {
            self.driver("GET", &format!("element/{id}/property/{property}"), &Value::Null)
        };
        value.as_f64().unwrap_or_default()
    }

    pub fn picture(&mut self, path: &Path) {
        let taken = if self.is_marionette() {
            self.marionette("TakeScreenshot", &json!({ "full": false }))
        } else {
            self.driver("GET", "screenshot", &Value::Null)
        };
        fs::write(path, STANDARD.decode(taken.as_str().unwrap()).unwrap()).unwrap();
    }

    /// What the page complained of, where the browser tells.
    pub fn complaints(&self) -> Vec<String> {
        if self.is_marionette() {
            return Vec::new();
        }
        let log = self.driver("POST", "se/log", &json!({ "type": "browser" }));
        log.as_array().unwrap().iter().map(|line| line["message"].as_str().unwrap_or_default().to_owned()).collect()
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        if let Line::Driver(address, session) = &self.line
            && !thread::panicking()
        {
            http(*address, "DELETE", &format!("/session/{session}"), &Value::Null);
        }
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}
