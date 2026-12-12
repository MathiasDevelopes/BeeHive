//! Resource use of the container (cgroup v2 or v1) and of the processes in it.

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::{LazyLock, Mutex};
use std::time::Instant;

use nix::unistd::{SysconfVar, sysconf};
use serde_json::{Map, Value, json};

use crate::util::{lock, round};

const CGROUP: &str = "/sys/fs/cgroup";

static PAGE: LazyLock<u64> =
    LazyLock::new(|| sysconf(SysconfVar::PAGE_SIZE).ok().flatten().and_then(|v| u64::try_from(v).ok()).unwrap_or(4096));
static TICKS: LazyLock<f64> = LazyLock::new(|| sysconf(SysconfVar::CLK_TCK).ok().flatten().map_or(100.0, |v| v as f64));

fn read(path: impl AsRef<Path>) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_owned())
}

fn int(path: impl AsRef<Path>) -> Option<u64> {
    read(path)?.parse().ok()
}

#[derive(Default)]
pub struct Stats {
    /// (when, usage in µs) at the last look, for a rate.
    last_cpu: Mutex<Option<(Instant, u64)>>,
    /// pid -> (when, ticks)
    last_proc: Mutex<HashMap<u32, (Instant, u64)>>,
}

struct Cgroup {
    memory_bytes: Option<u64>,
    memory_limit_bytes: Option<u64>,
    pids: Option<u64>,
    cpu_limit_cores: Option<f64>,
    cpu_usage_usec: Option<u64>,
}

impl Stats {
    /// Usage and limits of this container's cgroup (v2, or v1 on older hosts).
    pub fn container(&self) -> Value {
        let root = Path::new(CGROUP);
        let raw = if root.join("cgroup.controllers").exists() { cgroup_v2(root) } else { cgroup_v1(root) };
        let mut out = Map::new();
        let mut put = |k: &str, v: Option<Value>| {
            if let Some(v) = v {
                out.insert(k.into(), v);
            }
        };
        put("memory_bytes", raw.memory_bytes.map(Value::from));
        put("memory_limit_bytes", raw.memory_limit_bytes.map(Value::from));
        put("pids", raw.pids.map(Value::from));
        put("cpu_limit_cores", raw.cpu_limit_cores.map(Value::from));
        if let Some(usage) = raw.cpu_usage_usec {
            let now = Instant::now();
            let mut last = lock(&self.last_cpu);
            if let Some((at, before)) = *last {
                let seconds = now.duration_since(at).as_secs_f64();
                if seconds > 0.0 {
                    let cores = usage.saturating_sub(before) as f64 / 1e6 / seconds;
                    put("cpu_cores_used", Some(round(cores, 2).into()));
                }
            }
            *last = Some((now, usage));
        }
        Value::Object(out)
    }

    /// RSS and CPU of a process and all its descendants.
    pub fn process(&self, pid: u32) -> Value {
        let (ticks, rss, processes) = usage(pid);
        let mut out = json!({"rss_bytes": rss, "processes": processes});
        let now = Instant::now();
        let mut last = lock(&self.last_proc);
        if let Some((at, before)) = last.get(&pid) {
            let seconds = now.duration_since(*at).as_secs_f64();
            if seconds > 0.0 {
                let cores = ticks.saturating_sub(*before) as f64 / *TICKS / seconds;
                out["cpu_cores_used"] = round(cores, 2).into();
            }
        }
        last.insert(pid, (now, ticks));
        out
    }
}

/// CPU ticks used so far, RSS and the number of processes, of a process and all its descendants.
fn usage(pid: u32) -> (u64, u64, usize) {
    let family = descendants(pid);
    let (mut rss, mut ticks) = (0u64, 0u64);
    for p in &family {
        let (Some(stat), Some(statm)) = (read(format!("/proc/{p}/stat")), read(format!("/proc/{p}/statm"))) else {
            continue;
        };
        let fields = after_comm(&stat);
        // utime + stime
        ticks += fields.get(11).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
        ticks += fields.get(12).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
        rss += statm.split_whitespace().nth(1).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0) * *PAGE;
    }
    (ticks, rss, family.len())
}

/// CPU seconds used so far and memory now, of these processes and their descendants.
pub fn cpu_and_memory(pids: impl IntoIterator<Item = u32>) -> (f64, u64) {
    pids.into_iter().map(usage).fold((0.0, 0), |(cpu, rss), (t, r, _)| (cpu + t as f64 / *TICKS, rss + r))
}

/// The fields of /proc/<pid>/stat after the command name, which may itself hold spaces and parentheses.
fn after_comm(stat: &str) -> Vec<&str> {
    stat.rsplit_once(')').map_or_default(|(_, rest)| rest.split_whitespace().collect())
}

fn cgroup_v2(root: &Path) -> Cgroup {
    let usage = read(root.join("cpu.stat"))
        .and_then(|stat| stat.lines().find_map(|l| l.strip_prefix("usage_usec ").and_then(|v| v.trim().parse().ok())));
    let cpu_max = read(root.join("cpu.max")).unwrap_or_else(|| "max".into());
    let cpu_limit_cores = match cpu_max.split_whitespace().collect::<Vec<_>>()[..] {
        [quota, period] if quota != "max" => match (quota.parse::<f64>(), period.parse::<f64>()) {
            (Ok(q), Ok(p)) if p > 0.0 => Some(round(q / p, 2)),
            _ => None,
        },
        _ => None,
    };
    Cgroup {
        memory_bytes: int(root.join("memory.current")),
        memory_limit_bytes: int(root.join("memory.max")), // "max" doesn't parse: no limit
        pids: int(root.join("pids.current")),
        cpu_limit_cores,
        cpu_usage_usec: usage,
    }
}

fn cgroup_v1(root: &Path) -> Cgroup {
    let quota: Option<i64> = read(root.join("cpu/cpu.cfs_quota_us")).and_then(|v| v.parse().ok());
    let period = int(root.join("cpu/cpu.cfs_period_us"));
    let limit = int(root.join("memory/memory.limit_in_bytes"));
    Cgroup {
        memory_bytes: int(root.join("memory/memory.usage_in_bytes")),
        memory_limit_bytes: limit.filter(|l| *l < 1 << 60), // "unlimited" is a huge number
        pids: int(root.join("pids/pids.current")),
        cpu_limit_cores: match (quota, period) {
            (Some(q), Some(p)) if q > 0 && p > 0 => Some(round(q as f64 / p as f64, 2)),
            _ => None,
        },
        cpu_usage_usec: int(root.join("cpuacct/cpuacct.usage")).map(|ns| ns / 1000),
    }
}

fn descendants(root: u32) -> Vec<u32> {
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for entry in fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else { continue };
        let Some(stat) = read(format!("/proc/{pid}/stat")) else { continue };
        if let Some(ppid) = after_comm(&stat).get(1).and_then(|v| v.parse::<u32>().ok()) {
            children.entry(ppid).or_default().push(pid);
        }
    }
    let (mut found, mut stack) = (Vec::new(), vec![root]);
    while let Some(pid) = stack.pop() {
        found.push(pid);
        stack.extend(children.get(&pid).into_iter().flatten());
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_process_has_memory() {
        let stats = Stats::default();
        let me = stats.process(std::process::id());
        assert!(me["rss_bytes"].as_u64().unwrap() > 0);
        assert!(me["processes"].as_u64().unwrap() >= 1);
        assert!(stats.process(std::process::id()).get("cpu_cores_used").is_some());
    }

    #[test]
    fn comm_with_spaces_and_parentheses() {
        assert_eq!(after_comm("12 (a b) c) S 1 2")[..3], ["S", "1", "2"]);
    }
}
