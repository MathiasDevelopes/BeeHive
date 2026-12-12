//! The small ring of events each account keeps, which the dashboard shows.

use std::collections::VecDeque;
use std::sync::Mutex;

use serde::Serialize;
use serde_json::{Map, Value};

use crate::util::{lock, unix_now};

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
        let event = Event { seq: ring.0, time: unix_now(), kind: kind.to_owned(), data };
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
