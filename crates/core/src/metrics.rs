//! PC 전체와 세션별 프로세스 CPU·메모리 사용량.

use std::{
    collections::{HashMap, HashSet},
    sync::atomic::AtomicBool,
};

use anyhow::{Context as _, Result, ensure};
use serde_json::json;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

const MIB: f64 = 1024.0 * 1024.0;
const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
const HIGH_HOST_PERCENT: f32 = 85.0;
const HIGH_HOST_MEM_PERCENT: u8 = 85;
const ELEVATED_HOST_PERCENT: f32 = 65.0;
const ELEVATED_HOST_MEM_PERCENT: u8 = 70;
const HIGH_SESSION_CPU: f32 = 100.0;
const HIGH_SESSION_MEM: u64 = 2 * 1024 * 1024 * 1024;

/// PC 전체 CPU·메모리 압박 수준.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum ResourcePressure {
    #[default]
    Normal,
    Elevated,
    High,
}

/// 자원 압박 수준에 따라 동시에 돌릴 수 있는 작업 세션 상한.
pub fn effective_session_limit(configured: usize, pressure: ResourcePressure) -> usize {
    let base = configured.max(1);
    match pressure {
        ResourcePressure::Normal => base,
        ResourcePressure::Elevated => (base / 2).max(2).min(base),
        ResourcePressure::High => 1,
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct HostMetrics {
    pub cpu_percent: f32,
    pub used_memory: u64,
    pub total_memory: u64,
    pub process_count: usize,
}

impl HostMetrics {
    pub fn memory_percent(&self) -> u8 {
        if self.total_memory == 0 {
            return 0;
        }
        let ratio = (self.used_memory as f64 / self.total_memory as f64) * 100.0;
        ratio.round().clamp(0.0, 100.0) as u8
    }

    pub fn high(&self) -> bool {
        self.cpu_percent >= HIGH_HOST_PERCENT || self.memory_percent() >= HIGH_HOST_MEM_PERCENT
    }

    pub fn pressure(&self) -> ResourcePressure {
        if self.total_memory == 0 && self.cpu_percent == 0.0 {
            return ResourcePressure::Normal;
        }
        if self.high() {
            ResourcePressure::High
        } else if self.cpu_percent >= ELEVATED_HOST_PERCENT
            || self.memory_percent() >= ELEVATED_HOST_MEM_PERCENT
        {
            ResourcePressure::Elevated
        } else {
            ResourcePressure::Normal
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ProcMetrics {
    pub cpu_percent: f32,
    pub memory_bytes: u64,
    pub process_count: usize,
    pub start_time: u64,
    pub run_time: u64,
}

impl ProcMetrics {
    pub fn high(&self) -> bool {
        self.cpu_percent >= HIGH_SESSION_CPU || self.memory_bytes >= HIGH_SESSION_MEM
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProcessEntry {
    pub pid: u32,
    pub name: String,
    pub cpu_percent: f32,
    pub memory_bytes: u64,
    pub start_time: u64,
    pub run_time: u64,
    /// 이 프로세스가 속한 Jihwi 세션 주소(있으면 표시·이동에 사용)
    pub session: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SystemSnapshot {
    pub host: HostMetrics,
    pub sessions: HashMap<String, ProcMetrics>,
    pub processes: Vec<ProcessEntry>,
}

/// `(pid, parent_pid, cpu_percent, memory_bytes, start_time, run_time)` 목록에서 세션 주소별 합계를 구한다.
/// 다른 세션으로 등록된 자손 PID는 중복 계산하지 않도록 거기서 탐색을 멈춘다.
#[allow(clippy::type_complexity)]
pub fn aggregate_sessions(
    procs: &[(u32, Option<u32>, f32, u64, u64, u64)],
    session_pids: &HashMap<u32, String>,
) -> HashMap<String, ProcMetrics> {
    let mut by_pid: HashMap<u32, (f32, u64, u64, u64)> = HashMap::with_capacity(procs.len());
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for &(pid, parent, cpu, mem, start_time, run_time) in procs {
        by_pid.insert(pid, (cpu.max(0.0), mem, start_time, run_time));
        if let Some(parent) = parent
            && parent != pid
        {
            children.entry(parent).or_default().push(pid);
        }
    }

    let mut totals: HashMap<String, ProcMetrics> = HashMap::new();
    for (&root, address) in session_pids {
        let Some(&(_, _, root_start, root_run)) = by_pid.get(&root) else {
            continue;
        };
        let mut stack = vec![root];
        let mut visited = HashSet::from([root]);
        let mut sum = ProcMetrics::default();
        while let Some(pid) = stack.pop() {
            if let Some(&(cpu, mem, _, _)) = by_pid.get(&pid) {
                sum.cpu_percent += cpu;
                sum.memory_bytes = sum.memory_bytes.saturating_add(mem);
                sum.process_count += 1;
            }
            if let Some(kids) = children.get(&pid) {
                for &kid in kids {
                    if session_pids.contains_key(&kid) && kid != root {
                        continue;
                    }
                    if visited.insert(kid) {
                        stack.push(kid);
                    }
                }
            }
        }
        let entry = totals.entry(address.clone()).or_default();
        entry.cpu_percent += sum.cpu_percent;
        entry.memory_bytes = entry.memory_bytes.saturating_add(sum.memory_bytes);
        entry.process_count += sum.process_count;
        if root_start > 0 && (entry.start_time == 0 || root_start < entry.start_time) {
            entry.start_time = root_start;
        }
        entry.run_time = entry.run_time.max(root_run);
    }
    totals
}

/// `(pid, parent_pid, name, cpu_percent, memory_bytes, start_time, run_time)` 목록을
/// 프로세스별 항목으로 바꾸고 각 프로세스를 가장 가까운 조상 세션에 연결한 뒤 CPU 내림차순으로 정렬한다.
#[allow(clippy::type_complexity)]
pub fn collect_processes(
    procs: &[(u32, Option<u32>, String, f32, u64, u64, u64)],
    session_pids: &HashMap<u32, String>,
) -> Vec<ProcessEntry> {
    let mut parents: HashMap<u32, Option<u32>> = HashMap::with_capacity(procs.len());
    for &(pid, parent, _, _, _, _, _) in procs {
        parents.insert(pid, parent);
    }

    let owner = |start: u32| -> Option<String> {
        let mut current = start;
        let mut visited = HashSet::from([start]);
        loop {
            if let Some(addr) = session_pids.get(&current) {
                return Some(addr.clone());
            }
            let next = parents.get(&current).copied().flatten()?;
            if !visited.insert(next) {
                return None;
            }
            current = next;
        }
    };

    let mut entries: Vec<ProcessEntry> = procs
        .iter()
        .map(
            |(pid, _, name, cpu, mem, start_time, run_time)| ProcessEntry {
                pid: *pid,
                name: name.clone(),
                cpu_percent: cpu.max(0.0),
                memory_bytes: *mem,
                start_time: *start_time,
                run_time: *run_time,
                session: owner(*pid),
            },
        )
        .collect();
    entries.sort_by(|a, b| {
        b.cpu_percent
            .total_cmp(&a.cpu_percent)
            .then_with(|| b.memory_bytes.cmp(&a.memory_bytes))
            .then_with(|| a.pid.cmp(&b.pid))
    });
    entries
}

pub fn format_duration(seconds: u64) -> String {
    if seconds < 60 {
        format!("{seconds}초")
    } else if seconds < 3600 {
        format!("{}분", seconds / 60)
    } else if seconds < 86_400 {
        let h = seconds / 3600;
        let m = (seconds % 3600) / 60;
        if m == 0 {
            format!("{h}시간")
        } else {
            format!("{h}시간 {m}분")
        }
    } else {
        let d = seconds / 86_400;
        let h = (seconds % 86_400) / 3600;
        if h == 0 {
            format!("{d}일")
        } else {
            format!("{d}일 {h}시간")
        }
    }
}

pub fn format_start_time_in(epoch_secs: u64, now_secs: i64, tz: &jiff::tz::TimeZone) -> String {
    if epoch_secs == 0 {
        return String::new();
    }
    let Ok(started_ts) = jiff::Timestamp::from_second(epoch_secs as i64) else {
        return String::new();
    };
    let Ok(now_ts) = jiff::Timestamp::from_second(now_secs) else {
        return String::new();
    };
    let started = started_ts.to_zoned(tz.clone());
    let now = now_ts.to_zoned(tz.clone());
    if started.date() == now.date() {
        format!("{:02}:{:02}", started.hour(), started.minute())
    } else {
        format!(
            "{:02}-{:02} {:02}:{:02}",
            started.month(),
            started.day(),
            started.hour(),
            started.minute()
        )
    }
}

pub fn format_start_time(epoch_secs: u64) -> String {
    format_start_time_in(
        epoch_secs,
        jiff::Timestamp::now().as_second(),
        &jiff::tz::TimeZone::system(),
    )
}

pub fn format_since(start_time: u64, run_time: u64) -> String {
    let start = format_start_time(start_time);
    let dur = format_duration(run_time);
    if start.is_empty() {
        format!("{dur}째")
    } else {
        format!("{start}부터 ({dur}째)")
    }
}

pub fn format_cpu(cpu: f32) -> String {
    let rounded = cpu.max(0.0).round() as u32;
    format!("{rounded}%")
}

pub fn format_bytes(bytes: u64) -> String {
    let bytes = bytes as f64;
    if bytes >= GIB - MIB / 2.0 {
        format!("{:.1}GB", bytes / GIB)
    } else {
        let mb = (bytes / MIB).round() as u64;
        format!("{mb}MB")
    }
}

pub fn format_memory_pair(used: u64, total: u64) -> String {
    if total == 0 {
        return "0MB".into();
    }
    if total as f64 >= GIB {
        let used_gb = used as f64 / GIB;
        let total_gb = total as f64 / GIB;
        let total_text = if (total_gb - total_gb.round()).abs() < 0.05 {
            format!("{:.0}", total_gb.round())
        } else {
            format!("{total_gb:.1}")
        };
        format!("{used_gb:.1}/{total_text}GB")
    } else {
        let used_mb = (used as f64 / MIB).round() as u64;
        let total_mb = (total as f64 / MIB).round() as u64;
        format!("{used_mb}/{total_mb}MB")
    }
}

pub struct Meter {
    system: System,
}

impl Meter {
    pub fn new() -> Result<Self> {
        let mut system = System::new().context("시스템 자원 정보를 읽을 수 없음")?;
        system.refresh_cpu_usage();
        system.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing().with_cpu(),
        );
        Ok(Self { system })
    }

    pub fn refresh(&mut self) {
        self.system.refresh_cpu_usage();
        self.system.refresh_memory();
        self.system.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing()
                .with_cpu()
                .with_memory()
                .with_environ(UpdateKind::OnlyIfNotSet)
                .with_cmd(UpdateKind::OnlyIfNotSet)
                .with_exe(UpdateKind::OnlyIfNotSet),
        );
    }

    pub fn procs(&self) -> crate::provider::process::Procs {
        crate::provider::process::extract_procs(&self.system)
    }

    pub fn snapshot(
        &self,
        session_pids: &HashMap<u32, String>,
        include_processes: bool,
    ) -> SystemSnapshot {
        let host = HostMetrics {
            cpu_percent: self.system.global_cpu_usage().max(0.0),
            used_memory: self.system.used_memory(),
            total_memory: self.system.total_memory(),
            process_count: self.system.processes().len(),
        };
        let slim: Vec<_> = self
            .system
            .processes()
            .iter()
            .map(|(pid, proc_)| {
                (
                    pid.as_u32(),
                    proc_.parent().map(Pid::as_u32),
                    proc_.cpu_usage(),
                    proc_.memory(),
                    proc_.start_time(),
                    proc_.run_time(),
                )
            })
            .collect();
        let sessions = aggregate_sessions(&slim, session_pids);
        let processes = if include_processes {
            let procs: Vec<_> = self
                .system
                .processes()
                .iter()
                .map(|(pid, proc_)| {
                    (
                        pid.as_u32(),
                        proc_.parent().map(Pid::as_u32),
                        proc_.name().to_string_lossy().into_owned(),
                        proc_.cpu_usage(),
                        proc_.memory(),
                        proc_.start_time(),
                        proc_.run_time(),
                    )
                })
                .collect();
            collect_processes(&procs, session_pids)
        } else {
            Vec::new()
        };
        SystemSnapshot {
            host,
            sessions,
            processes,
        }
    }

    pub fn sample(
        &mut self,
        session_pids: &HashMap<u32, String>,
        include_processes: bool,
    ) -> SystemSnapshot {
        self.refresh();
        self.snapshot(session_pids, include_processes)
    }
}

pub fn top_by_cpu_and_mem(
    entries: &[ProcessEntry],
    limit: usize,
) -> (Vec<ProcessEntry>, Vec<ProcessEntry>) {
    let mut by_cpu: Vec<ProcessEntry> = entries.to_vec();
    by_cpu.sort_by(|a, b| {
        b.cpu_percent
            .total_cmp(&a.cpu_percent)
            .then_with(|| b.memory_bytes.cmp(&a.memory_bytes))
            .then_with(|| a.pid.cmp(&b.pid))
    });
    by_cpu.truncate(limit);

    let mut by_mem: Vec<ProcessEntry> = entries.to_vec();
    by_mem.sort_by(|a, b| {
        b.memory_bytes
            .cmp(&a.memory_bytes)
            .then_with(|| b.cpu_percent.total_cmp(&a.cpu_percent))
            .then_with(|| a.pid.cmp(&b.pid))
    });
    by_mem.truncate(limit);

    (by_cpu, by_mem)
}

pub fn diagnose_prompt(
    host: HostMetrics,
    top_cpu: &[ProcessEntry],
    top_mem: &[ProcessEntry],
    sessions: &[(String, ProcMetrics)],
) -> String {
    let mut text = format!(
        "도구와 명령을 실행하지 말고 아래 숫자만 보고 CPU 또는 메모리 사용률이 높은 원인과 \
         바로 해볼 조치를 한국어로 2~3문장으로 짧게 요약하세요.\n\n\
         전체 PC: CPU {}, 메모리 {} ({}%), 프로세스 {}개\n",
        format_cpu(host.cpu_percent),
        format_memory_pair(host.used_memory, host.total_memory),
        host.memory_percent(),
        host.process_count
    );
    text.push_str("\nCPU 상위 프로세스:\n");
    for p in top_cpu {
        let tag = if p.session.is_some() { " (세션)" } else { "" };
        text.push_str(&format!(
            "- {} (PID {}{tag}): CPU {}, 메모리 {}\n",
            p.name,
            p.pid,
            format_cpu(p.cpu_percent),
            format_bytes(p.memory_bytes)
        ));
    }
    text.push_str("\n메모리 상위 프로세스:\n");
    for p in top_mem {
        let tag = if p.session.is_some() { " (세션)" } else { "" };
        text.push_str(&format!(
            "- {} (PID {}{tag}): 메모리 {}, CPU {}\n",
            p.name,
            p.pid,
            format_bytes(p.memory_bytes),
            format_cpu(p.cpu_percent)
        ));
    }
    if !sessions.is_empty() {
        text.push_str("\nJihwi 세션별 합계:\n");
        for (label, m) in sessions {
            text.push_str(&format!(
                "- {label}: CPU {}, 메모리 {}, 프로세스 {}개\n",
                format_cpu(m.cpu_percent),
                format_bytes(m.memory_bytes),
                m.process_count
            ));
        }
    }
    text
}

pub fn diagnose(
    request: &crate::planner::Request,
    prompt: &str,
    stop: &AtomicBool,
) -> Result<String> {
    let schema = json!({
        "type": "object",
        "properties": {"summary": {"type": "string"}},
        "required": ["summary"],
        "additionalProperties": false,
    });
    let answer = crate::planner::ask(request, prompt, &schema, stop)?;
    let summary = answer["summary"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .context("요약 답이 비어 있음")?;
    ensure!(summary.len() <= 2000, "요약 답이 너무 김");
    Ok(summary.to_owned())
}
