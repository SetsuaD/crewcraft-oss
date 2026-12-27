//! Passing on what people say about the app (task T506): to the service that `feedback.toml` in the data directory names.
//!
//! Owns: that file's format, the form one report is sent as (docs/SERVER.md section 4), what the service's answer means
//! for the person, how many reports one person may send, and the health check of the service. Nothing is kept on this
//! server: a report either arrived there or the person is told that it did not. Called by: `main` (`load`),
//! `stored_device_auth` (a signed-in person's report), `health`. Calls: `crewcraft-https`, `identity_config` (the files
//! that settings name).
//!
//! ```toml
//! [feedback]
//! url = "https://feedback.example.org/submit"
//! project = "crewcraft"                # optional: what the service calls this app; this is the default
//! ca-bundle = "feedback-ca.pem"        # optional: trust only these CAs (default: public roots)
//! client-certificate = "feedback-client.pem"   # optional, with client-key: mutual TLS
//! client-key = "feedback-client.key"
//! bearer-token-file = "feedback.token"         # optional: sent as `Authorization: Bearer`
//! ```

use std::collections::BTreeMap;
use std::io;
use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use crewcraft_https::{Client, Error};
use crewcraft_proto::feedback::{Answer, Feedback, Kind, MAX_ANSWER, Severity};
use crewcraft_strict_toml as toml;
use rand_core::{OsRng, RngCore};
use zeroize::Zeroizing;

use crate::identity_config::{MAX_FILE_BYTES, bad, client_files, file_name, https_client, https_url, invalid, read_settings, read_token};

/// The settings file's name in the data directory.
pub const FEEDBACK_FILE: &str = "feedback.toml";
/// How many reports of one person are passed on in an hour.
pub const MAX_AN_HOUR: usize = 10;
const HOUR_MS: u64 = 3_600_000;
/// How long the service may take to connect, and for each read and write. The person waits for it.
const PATIENCE: Duration = Duration::from_secs(6);
const MAX_BODY: usize = 16 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeedbackConfig {
    pub url: String,
    pub project: String,
    pub ca_bundle: Option<String>,
    pub client_certificate: Option<(String, String)>,
    pub bearer_token_file: Option<String>,
}

/// Read `feedback.toml`.
pub fn parse(text: &str) -> Result<FeedbackConfig, toml::Error> {
    let doc = toml::parse(text, MAX_FILE_BYTES)?;
    doc.check_sections(&["feedback"], &[])?;
    let section = doc.require("feedback")?;
    section.check_keys("feedback", &["url", "project", "ca-bundle", "client-certificate", "client-key", "bearer-token-file"])?;
    let project = match section.opt_str("project")? {
        None => "crewcraft",
        Some((name, _)) if (1..=64).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)) => name,
        Some((_, line)) => return Err(bad(line, "project", "1 to 64 letters, digits, dots, hyphens or underscores")),
    };
    Ok(FeedbackConfig {
        url: https_url(section, "feedback", "url")?,
        project: project.to_owned(),
        ca_bundle: file_name(section, "ca-bundle")?,
        client_certificate: client_files(section)?,
        bearer_token_file: file_name(section, "bearer-token-file")?,
    })
}

/// Where feedback goes. It has no `Debug`, so the token cannot end up in a log.
pub struct FeedbackDesk {
    client: Client,
    url: String,
    project: String,
    authorization: Option<Zeroizing<String>>,
    /// When each person's reports of the last hour were passed on.
    sent: Mutex<BTreeMap<String, Vec<u64>>>,
    /// Why the service refused this server the last time a report was passed on, until one is taken.
    refused: Mutex<Option<u16>>,
}

/// Where the data directory `dir` says feedback goes, or `None` without `feedback.toml`.
pub fn load(dir: &Path) -> io::Result<Option<FeedbackDesk>> {
    let Some(text) = read_settings(dir, FEEDBACK_FILE)? else { return Ok(None) };
    let config = parse(&text).map_err(|e| invalid(format!("{FEEDBACK_FILE}: {e}")))?;
    let client = https_client(dir, FEEDBACK_FILE, &config.ca_bundle, &config.client_certificate)?;
    let token = config.bearer_token_file.as_ref().map(|name| read_token(dir, FEEDBACK_FILE, name)).transpose()?;
    Ok(Some(FeedbackDesk {
        client: client.with_limits(PATIENCE, MAX_BODY),
        url: config.url,
        project: config.project,
        authorization: token.map(|token| Zeroizing::new(format!("Bearer {}", token.as_str()))),
        sent: Mutex::default(),
        refused: Mutex::default(),
    }))
}

impl FeedbackDesk {
    /// Pass on what `person` says. It takes as long as the service does: call it with no lock held.
    pub fn pass_on(&self, person: &str, feedback: &Feedback, now_ms: u64) -> Answer {
        if !self.may_send(person, now_ms) {
            return Answer::TooMany;
        }
        let mut mark = [0; 16];
        OsRng.fill_bytes(&mut mark);
        let boundary = format!("crewcraft-{:032x}", u128::from_be_bytes(mark));
        let body = form(&self.project, &boundary, feedback);
        let mut headers = self.headers();
        headers.push(("X-Feedback-User", person));
        let answer = match self.client.post_with(&self.url, &format!("multipart/form-data; boundary={boundary}"), &headers, &body) {
            Ok(response) => {
                self.set_refused(matches!(response.status, 401 | 403).then_some(response.status));
                understood(response.status, &response.body)
            }
            Err(error) => Err(error.to_string()),
        };
        match answer {
            Ok(answer) => {
                if answer != Answer::TooMany {
                    self.sent.lock().unwrap_or_else(PoisonError::into_inner).entry(person.to_owned()).or_default().push(now_ms);
                }
                answer
            }
            Err(why) => {
                // Says what is wrong with the service, never who wrote or what.
                eprintln!("crewcraft-server: feedback was not passed on ({FEEDBACK_FILE}): {why}");
                Answer::Unreachable
            }
        }
    }

    /// Whether the service can be reached and lets this server in. It is asked for the address without a report, so an
    /// answer that only says that this is no way to ask will do.
    pub fn check(&self) -> Result<(), String> {
        if let Some(status) = *self.refused.lock().unwrap_or_else(PoisonError::into_inner) {
            return Err(format!("it refused the last report with status {status}: the token or certificate in {FEEDBACK_FILE} is not accepted"));
        }
        match self.client.get_with(&self.url, &self.headers()) {
            Ok(response) if matches!(response.status, 401 | 403) || response.status >= 500 => {
                Err(format!("it answered with status {}", response.status))
            }
            Ok(_) | Err(Error::TooLarge) => Ok(()),
            Err(error) => Err(error.to_string()),
        }
    }

    fn headers(&self) -> Vec<(&str, &str)> {
        self.authorization.iter().map(|value| ("Authorization", value.as_str())).collect()
    }

    fn set_refused(&self, status: Option<u16>) {
        *self.refused.lock().unwrap_or_else(PoisonError::into_inner) = status;
    }

    fn may_send(&self, person: &str, now_ms: u64) -> bool {
        let mut sent = self.sent.lock().unwrap_or_else(PoisonError::into_inner);
        sent.retain(|_, times| {
            times.retain(|time| now_ms.saturating_sub(*time) < HOUR_MS);
            !times.is_empty()
        });
        sent.get(person).is_none_or(|times| times.len() < MAX_AN_HOUR)
    }
}

/// What the service's answer means for the person, or, for whoever runs this server, why it was no answer.
fn understood(status: u16, body: &[u8]) -> Result<Answer, String> {
    match status {
        200..=299 => {
            let doc = serde_json::from_slice::<serde_json::Value>(body).unwrap_or_default();
            Ok(Answer::Taken { number: shown(doc["report_id"].as_str().unwrap_or_default()) })
        }
        429 => Ok(Answer::TooMany),
        400 | 413 | 422 => Ok(Answer::Refused { why: shown(&String::from_utf8_lossy(body)) }),
        _ => Err(format!("it answered with status {status}")),
    }
}

/// `text` from the service as one line that fits the answer.
fn shown(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut shown = String::new();
    for character in line.chars().filter(|character| !character.is_control() && !crewcraft_proto::room_details::hidden(*character)) {
        if shown.len() + character.len_utf8() > MAX_ANSWER {
            break;
        }
        shown.push(character);
    }
    shown
}

/// One report as `multipart/form-data`.
fn form(project: &str, boundary: &str, feedback: &Feedback) -> Vec<u8> {
    let (kind, severity) = match feedback.kind {
        Kind::Idea => ("feature", "low"),
        Kind::Problem(Severity::Little) => ("bug", "low"),
        Kind::Problem(Severity::Annoying) => ("bug", "medium"),
        Kind::Problem(Severity::StopsMe) => ("bug", "high"),
        Kind::Problem(Severity::StopsAll) => ("bug", "critical"),
    };
    let fields = [
        ("project", project),
        ("kind", kind),
        ("severity", severity),
        ("title", &feedback.title),
        ("description", &feedback.details),
        ("app_route", &feedback.place),
        ("agent_version", &feedback.version),
        ("os", &feedback.platform),
    ];
    let mut form = Vec::with_capacity(feedback.picture.len() + feedback.details.len() + 2048);
    for (name, value) in fields.into_iter().filter(|(_, value)| !value.is_empty()) {
        form.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").as_bytes());
    }
    if !feedback.picture.is_empty() {
        let head = "Content-Disposition: form-data; name=\"screenshot\"; filename=\"screenshot.png\"\r\nContent-Type: image/png";
        form.extend_from_slice(format!("--{boundary}\r\n{head}\r\n\r\n").as_bytes());
        form.extend_from_slice(&feedback.picture);
        form.extend_from_slice(b"\r\n");
    }
    form.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    form
}
