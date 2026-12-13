//! The hub reads the honey counter off every account's game itself, the same way for every macro.
//!
//! One reader serves all accounts (`hub/reader/beehive-read.py`, RapidOCR from the image's
//! Python, which Fuzzy Macro uses for the same job). It runs only while an account plays. It takes
//! the picture from the account's capture service and returns the text it sees there; this module
//! says where the counter is and which number the text holds.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::config::Config;
use crate::events::Events;
use crate::procs::Managed;
use crate::util::lock;

/// The longest back-off of a crashing reader.
const MAX_BACKOFF: Duration = Duration::from_secs(120);

/// How long one read may take, the first one included (loading the reader takes a few seconds).
const READ_TIME: Duration = Duration::from_secs(15);

/// The honey counter: in the top bar, left of the middle. Bee Swarm Simulator lays its UI out
/// from the middle of the screen, so this holds at any width (the macros' own spot, 1080p UI).
pub fn region(width: u32) -> [u32; 4] {
    [(width / 2).saturating_sub(275), 26, 245, 36]
}

/// The honey in what the reader saw, as `123,456,789 (+1,234/sec)` reads: the digits of the
/// first number. The rate in brackets after it is not part of it, even when its "(+" is misread.
pub fn parse(text: &str) -> Option<u64> {
    let mut digits = String::new();
    for c in text.chars() {
        match c {
            '(' | '+' | '/' => break,
            c if c.is_whitespace() && !digits.is_empty() => break,
            c if c.is_ascii_digit() => digits.push(c),
            _ => {}
        }
    }
    digits.parse().ok().filter(|_| digits.len() <= 18)
}

pub struct Reader {
    pub proc: Arc<Managed>,
    /// Its answers. Taken out for a whole question and answer, so answers can't cross; a second
    /// read while one runs gets `None` (the hub reads one account at a time anyway).
    answers: Mutex<Option<mpsc::Receiver<String>>>,
    /// Why each account's last read failed, by its capture socket; gone once a read works.
    problems: Mutex<BTreeMap<PathBuf, String>>,
}

impl Reader {
    pub fn new(cfg: &Config, events: Arc<Events>) -> Reader {
        let (proc, answers) = Managed::talking("reader", events, MAX_BACKOFF);
        let mut env: BTreeMap<String, String> = cfg.child_env.clone();
        env.insert("PATH".into(), cfg.path.clone());
        env.insert("PYTHONUNBUFFERED".into(), "1".into());
        env.insert("PYTHONDONTWRITEBYTECODE".into(), "1".into());
        for var in ["OMP_NUM_THREADS", "OPENBLAS_NUM_THREADS", "MKL_NUM_THREADS", "OPENCV_FOR_THREADS_NUM"] {
            env.insert(var.into(), "1".into());
        }
        proc.configure(&[cfg.fuzzy_python.as_str(), cfg.reader.as_str()], env, None);
        Reader { proc, answers: Mutex::new(Some(answers)), problems: Mutex::default() }
    }

    /// The honey on an account's screen, or `None` when it can't be read now (`problem` says why).
    pub async fn honey(&self, capture: &Path, width: u32) -> Option<u64> {
        let text = self.read(capture, region(width)).await;
        let honey = text.as_deref().and_then(parse);
        if text.is_some() && honey.is_none() {
            self.note(capture, Err("it sees no number where the honey counter should be".into()));
        }
        honey
    }

    /// Why the honey on an account's screen could not be read last time, if it could not.
    pub fn problem(&self, capture: &Path) -> Option<String> {
        lock(&self.problems).get(capture).cloned()
    }

    /// Keep how a read went. A new problem is logged once, not every minute.
    fn note(&self, capture: &Path, result: Result<(), String>) {
        let mut problems = lock(&self.problems);
        match result {
            Ok(()) => {
                problems.remove(capture);
            }
            Err(problem) => {
                if problems.get(capture) != Some(&problem) {
                    tracing::warn!("reader: cannot read the honey of {}: {problem}", capture.display());
                    problems.insert(capture.to_path_buf(), problem);
                }
            }
        }
    }

    /// The text in a region of an account's screen. Starts the reader when it isn't running.
    pub async fn read(&self, capture: &Path, region: [u32; 4]) -> Option<String> {
        if !self.proc.want() {
            self.proc.start();
        }
        let starting = !self.proc.running();
        let mut answers = lock(&self.answers).take()?;
        let text = self.ask(&mut answers, capture, region).await;
        *lock(&self.answers) = Some(answers);
        if !(starting && text.is_err()) {
            self.note(capture, text.as_ref().map(|_| ()).map_err(Clone::clone)); // a reader still starting is no problem yet
        }
        text.ok()
    }

    async fn ask(
        &self,
        answers: &mut mpsc::Receiver<String>,
        capture: &Path,
        region: [u32; 4],
    ) -> Result<String, String> {
        while answers.try_recv().is_ok() {} // late answers to questions that timed out
        let question = json!({"capture": capture.display().to_string(), "region": region});
        if !self.proc.send(&question.to_string()).await {
            return Err("the reader is not running".into());
        }
        loop {
            let line = match tokio::time::timeout(READ_TIME, answers.recv()).await {
                Ok(Some(line)) => line,
                Ok(None) => return Err("the reader stopped".into()),
                Err(_) => return Err("the reader took too long".into()),
            };
            let Ok(answer) = serde_json::from_str::<Value>(&line) else { continue };
            if answer["ready"] == true {
                continue; // it has just started
            }
            if answer["ok"] != true {
                return Err(answer["error"].as_str().unwrap_or("the reader failed").chars().take(200).collect());
            }
            return Ok(answer["text"].as_str().unwrap_or_default().to_owned());
        }
    }

    pub async fn stop(&self) {
        if self.proc.want() {
            self.proc.stop().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::fake_program;

    #[test]
    fn the_counter_and_not_its_rate() {
        assert_eq!(parse("123,456,789 (+1,234/sec)"), Some(123_456_789));
        assert_eq!(parse("12.345.678 +533,110/sec)"), Some(12_345_678));
        assert_eq!(parse("1,000 533,110/sec"), Some(1000));
        assert_eq!(parse("Honey"), None);
        assert_eq!(parse(""), None);
        assert_eq!(parse("9999999999999999999999"), None);
        assert_eq!(region(1920), [685, 26, 245, 36]);
    }

    #[tokio::test]
    async fn asks_the_reader_one_question_at_a_time() {
        let tmp = tempfile::tempdir().unwrap();
        let mut cfg = Config::for_tests(tmp.path());
        // a stand-in reader: says it is ready, then answers each question with the region it was asked
        fake_program(
            tmp.path(),
            "fake-reader",
            r#"echo '{"ok": true, "ready": true}'
while read -r line; do
  case "$line" in
    *'"region":[685,26,245,36]'*) echo '{"ok": true, "text": "1,234,567 (+89/sec)"}' ;;
    *) echo '{"ok": false, "error": "no picture"}' ;;
  esac
done"#,
        );
        cfg.fuzzy_python = "sh".into();
        cfg.reader = tmp.path().join("bin/fake-reader").display().to_string();
        let reader = Reader::new(&cfg, Arc::new(Events::default()));
        let capture = tmp.path().join("capture.sock");
        let mut honey = None;
        for _ in 0..20 {
            // the first questions may come before the reader runs
            honey = reader.honey(&capture, 1920).await;
            if honey.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(honey, Some(1_234_567));
        assert_eq!(reader.problem(&capture), None);
        assert_eq!(reader.read(&capture, [0, 0, 1, 1]).await, None);
        assert_eq!(reader.problem(&capture).as_deref(), Some("no picture")); // shown on the Stats tab
        assert_eq!(reader.honey(&capture, 1920).await, Some(1_234_567));
        assert_eq!(reader.problem(&capture), None);
        reader.stop().await;
        assert!(!reader.proc.running());
    }
}
