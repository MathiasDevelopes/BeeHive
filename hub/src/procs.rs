//! Supervised child processes with bounded log buffers and restart back-off,
//! and the small ring of events the dashboard shows.

use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;
use serde::Serialize;
use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{Notify, mpsc, watch};

use crate::util::{lock, unix_now};

// ---- events ----

#[derive(Debug, Clone, Serialize)]
pub struct Event {
    pub seq: u64,
    pub time: f64,
    pub kind: String,
    #[serde(flatten)]
    pub data: Map<String, Value>,
}

/// A small ring of things worth showing in the control plane.
pub struct Events {
    ring: Mutex<(u64, VecDeque<Event>)>,
    size: usize,
}

impl Default for Events {
    fn default() -> Self {
        Events { ring: Mutex::new((0, VecDeque::new())), size: 500 }
    }
}

impl Events {
    /// Record one event. `data` is a JSON object (or `Value::Null` for none).
    pub fn add(&self, kind: &str, data: Value) {
        let data = match data {
            Value::Object(map) => map,
            _ => Map::new(),
        };
        let shown: Map<_, _> = data.iter().filter(|(k, _)| *k != "text").map(|(k, v)| (k.clone(), v.clone())).collect();
        let shown = Value::Object(shown).to_string();
        tracing::info!("event {kind} {shown}");
        let mut ring = lock(&self.ring);
        ring.0 += 1;
        let event = Event { seq: ring.0, time: unix_now(), kind: kind.to_string(), data };
        if ring.1.len() == self.size {
            ring.1.pop_front();
        }
        ring.1.push_back(event);
    }

    /// Events after `seq`, the newest `limit` of them.
    pub fn since(&self, seq: u64, limit: usize) -> Vec<Event> {
        let ring = lock(&self.ring);
        let newer: Vec<&Event> = ring.1.iter().filter(|e| e.seq > seq).collect();
        newer[newer.len().saturating_sub(limit)..].iter().map(|e| (*e).clone()).collect()
    }

    pub fn last_seq(&self) -> u64 {
        lock(&self.ring).1.back().map_or(0, |e| e.seq)
    }

    pub fn kinds(&self) -> Vec<String> {
        lock(&self.ring).1.iter().map(|e| e.kind.clone()).collect()
    }
}

// ---- supervised processes ----

/// Why restarting a process can't help, read from its own output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Halt {
    /// A short key the owner acts on, e.g. "incompatible".
    pub problem: &'static str,
    /// What the dashboard says.
    pub reason: &'static str,
}

/// Looks at one line of a child's output; `Some` stops restarts until the next `start()`.
pub type LineWatch = fn(&str) -> Option<Halt>;

#[derive(Default)]
struct State {
    argv: Vec<String>,
    env: BTreeMap<String, String>,
    cwd: Option<PathBuf>,
    want: bool,
    pid: Option<u32>,
    started: Option<Instant>,
    restarts: u32,
    halt: Option<Halt>,
    lines: VecDeque<String>,
    supervised: bool,
}

/// One child process. `want` says whether it should be running; its supervisor restarts it with back-off.
pub struct Managed {
    pub name: &'static str,
    events: Arc<Events>,
    restart: bool,
    max_backoff: Duration,
    log_lines: usize,
    watch: Option<LineWatch>,
    state: Mutex<State>,
    wake: Notify,
    running: watch::Sender<bool>,
    /// A child we talk with (`Managed::talking`): its output lines also go here...
    lines_out: Option<mpsc::Sender<String>>,
    /// ...and `send` writes lines to its stdin.
    input: Mutex<Option<ChildStdin>>,
    one_send: tokio::sync::Mutex<()>,
}

/// Longest output line kept; a child that prints without line ends can't grow the hub's memory.
const LINE_MAX: usize = 8 * 1024;

impl Managed {
    pub fn new(name: &'static str, events: Arc<Events>) -> Arc<Managed> {
        Managed::build(name, events, true, Duration::from_secs(60), None)
    }

    pub fn build(
        name: &'static str,
        events: Arc<Events>,
        restart: bool,
        max_backoff: Duration,
        watch: Option<LineWatch>,
    ) -> Arc<Managed> {
        Arc::new(Managed {
            name,
            events,
            restart,
            max_backoff,
            log_lines: 400,
            watch,
            state: Mutex::default(),
            wake: Notify::new(),
            running: watch::channel(false).0,
            lines_out: None,
            input: Mutex::default(),
            one_send: tokio::sync::Mutex::new(()),
        })
    }

    /// A child spoken to over stdin (`send`) that answers on stdout: its lines arrive on the receiver.
    pub fn talking(
        name: &'static str,
        events: Arc<Events>,
        max_backoff: Duration,
    ) -> (Arc<Managed>, mpsc::Receiver<String>) {
        let (tx, rx) = mpsc::channel(256);
        let mut managed = Arc::into_inner(Managed::build(name, events, true, max_backoff, None))
            .expect("a new Managed has one owner");
        managed.lines_out = Some(tx);
        (Arc::new(managed), rx)
    }

    /// One line to a `talking` child's stdin. False when it isn't running or didn't take it.
    pub async fn send(&self, line: &str) -> bool {
        let _one_at_a_time = self.one_send.lock().await;
        let Some(mut input) = lock(&self.input).take() else { return false };
        let line = format!("{line}\n");
        let write = input.write_all(line.as_bytes());
        let sent = matches!(tokio::time::timeout(Duration::from_secs(5), write).await, Ok(Ok(())));
        let mut slot = lock(&self.input);
        if sent && slot.is_none() {
            *slot = Some(input); // unless the child was restarted meanwhile
        }
        sent
    }

    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    pub fn configure(&self, argv: &[&str], env: BTreeMap<String, String>, cwd: Option<PathBuf>) {
        let mut s = self.state();
        s.argv = argv.iter().map(|a| a.to_string()).collect();
        s.env = env;
        s.cwd = cwd;
    }

    pub fn running(&self) -> bool {
        *self.running.borrow()
    }

    pub fn want(&self) -> bool {
        self.state().want
    }

    pub fn pid(&self) -> Option<u32> {
        self.state().pid.filter(|_| self.running())
    }

    pub fn argv(&self) -> Vec<String> {
        self.state().argv.clone()
    }

    pub fn env(&self) -> BTreeMap<String, String> {
        self.state().env.clone()
    }

    pub fn restarts(&self) -> u32 {
        self.state().restarts
    }

    pub fn started_at(&self) -> Option<Instant> {
        self.state().started
    }

    #[cfg(test)]
    pub fn set_started_at(&self, at: Instant) {
        self.state().started = Some(at);
    }

    pub fn halt(&self) -> Option<Halt> {
        self.state().halt
    }

    pub fn clear_halt(&self) {
        self.state().halt = None;
    }

    pub fn last_lines(&self, n: usize) -> Vec<String> {
        let s = self.state();
        s.lines.iter().skip(s.lines.len().saturating_sub(n)).cloned().collect()
    }

    pub fn any_line(&self, needle: &str) -> bool {
        self.state().lines.iter().any(|l| l.contains(needle))
    }

    /// Run it (again), clearing any halt. The process exists when this returns, unless it can't be started.
    pub async fn start(self: &Arc<Self>) {
        {
            let mut s = self.state();
            s.halt = None;
            s.want = true;
            if s.supervised {
                drop(s);
                self.wake.notify_one();
                return;
            }
            s.supervised = true;
        }
        match self.spawn() {
            Some(child) => {
                tokio::spawn(Arc::clone(self).supervise(child));
            }
            None => self.state().supervised = false,
        }
    }

    /// Stop it and keep it stopped: TERM to its process group, KILL after `grace`.
    pub async fn stop(&self) {
        self.state().want = false;
        self.wake.notify_one();
        self.terminate(Duration::from_secs(8)).await;
    }

    pub async fn restart_now(self: &Arc<Self>) {
        self.terminate(Duration::from_secs(8)).await;
        self.start().await;
    }

    async fn terminate(&self, grace: Duration) {
        let Some(pid) = self.pid() else { return };
        let group = Pid::from_raw(pid as i32);
        if killpg(group, Signal::SIGTERM).is_err() {
            return;
        }
        let mut running = self.running.subscribe();
        if tokio::time::timeout(grace, running.wait_for(|r| !r)).await.is_err() {
            let _ = killpg(group, Signal::SIGKILL);
            let _ = running.wait_for(|r| !r).await;
        }
    }

    /// Start the child in its own process group, with stdout and stderr in one pipe.
    fn spawn(self: &Arc<Self>) -> Option<Child> {
        let (argv, env, cwd) = {
            let s = self.state();
            (s.argv.clone(), s.env.clone(), s.cwd.clone())
        };
        let Some((program, args)) = argv.split_first() else {
            tracing::error!("{}: started before it was configured", self.name);
            self.state().want = false;
            return None;
        };
        let spawned = std::io::pipe().and_then(|(reader, writer)| {
            let mut cmd = Command::new(program);
            cmd.args(args)
                .env_clear()
                .envs(&env)
                .stdin(if self.lines_out.is_some() { Stdio::piped() } else { Stdio::null() })
                .stdout(writer.try_clone()?)
                .stderr(writer)
                .process_group(0) // its own group, so stop() reaches its children
                .kill_on_drop(true);
            if let Some(dir) = &cwd {
                cmd.current_dir(dir);
            }
            let mut child = cmd.spawn()?;
            drop(cmd); // closes our copies of the pipe's write end, so the pump sees the end
            *lock(&self.input) = child.stdin.take();
            let output = tokio::net::unix::pipe::Receiver::from_owned_fd(reader.into())?;
            Ok((child, output))
        });
        let (child, output) = match spawned {
            Ok(pair) => pair,
            Err(e) => {
                self.events.add("process.failed", json!({"process": self.name, "error": e.to_string()}));
                self.state().want = false;
                return None;
            }
        };
        let pid = child.id();
        {
            let mut s = self.state();
            s.pid = pid;
            s.started = Some(Instant::now());
        }
        self.running.send_replace(true);
        self.events.add("process.started", json!({"process": self.name, "pid": pid}));
        let me = Arc::clone(self);
        tokio::spawn(async move {
            let mut output = BufReader::new(output);
            while let Ok(Some(line)) = read_line_capped(&mut output, LINE_MAX).await {
                me.take_line(line);
            }
        });
        Some(child)
    }

    /// Wait for the child; start it again with back-off while it is wanted.
    async fn supervise(self: Arc<Self>, mut child: Child) {
        let mut backoff = Duration::from_secs(1);
        loop {
            let code = child.wait().await.ok().and_then(|status| status.code());
            let ran = self.started_at().map_or(Duration::ZERO, |at| at.elapsed());
            let ran_seconds = (ran.as_secs_f64() * 10.0).round() / 10.0;
            self.running.send_replace(false);
            self.events.add("process.exited", json!({"process": self.name, "code": code, "ran_seconds": ran_seconds}));
            if code != Some(0) && ran < Duration::from_secs(10) {
                // a process that dies at once says why in its last lines; without them the log only shows a loop
                let tail = self.last_lines(15);
                let tail = if tail.is_empty() { "(no output)".to_string() } else { tail.join("\n  ") };
                tracing::warn!("{} exited with {code:?} after {ran_seconds}s:\n  {tail}", self.name);
            }
            let halt = {
                let mut s = self.state();
                if s.halt.is_some() || !self.restart {
                    s.want = false;
                }
                s.halt
            };
            if let Some(h) = halt {
                self.events.add("process.halted", json!({"process": self.name, "reason": h.reason}));
            }
            if self.want() {
                // one that ran a while starts again at once; a crash loop slows down
                backoff = if ran > Duration::from_secs(120) {
                    Duration::from_secs(1)
                } else {
                    (backoff * 2).min(self.max_backoff)
                };
                self.state().restarts += 1;
                let _ = tokio::time::timeout(backoff, self.wake.notified()).await;
            }
            {
                // checked and cleared under one lock, so a start() racing this either sees us or starts its own
                let mut s = self.state();
                if !s.want {
                    s.supervised = false;
                    return;
                }
            }
            match self.spawn() {
                Some(next) => child = next,
                None => {
                    self.state().supervised = false;
                    return;
                }
            }
        }
    }

    fn take_line(&self, text: String) {
        if let Some(out) = &self.lines_out {
            let _ = out.try_send(text.clone()); // a reader that fell 256 lines behind loses lines, not memory
        }
        let halt = self.watch.and_then(|watch| watch(&text));
        let mut s = self.state();
        if halt.is_some() {
            s.halt = halt;
        }
        if s.lines.len() == self.log_lines {
            s.lines.pop_front();
        }
        s.lines.push_back(text);
    }
}

/// One line of output, at most `max` bytes (the rest of a longer line is dropped), without its line end.
pub async fn read_line_capped<R: AsyncBufRead + Unpin>(reader: &mut R, max: usize) -> std::io::Result<Option<String>> {
    let mut line = Vec::new();
    loop {
        let buf = reader.fill_buf().await?;
        if buf.is_empty() {
            return Ok((!line.is_empty()).then(|| String::from_utf8_lossy(&line).trim_end().to_string()));
        }
        let newline = buf.iter().position(|&b| b == b'\n');
        let chunk = &buf[..newline.unwrap_or(buf.len())];
        let room = max.saturating_sub(line.len());
        line.extend_from_slice(&chunk[..chunk.len().min(room)]);
        let used = newline.map_or(buf.len(), |i| i + 1);
        reader.consume(used);
        if newline.is_some() {
            return Ok(Some(String::from_utf8_lossy(&line).trim_end().to_string()));
        }
    }
}
