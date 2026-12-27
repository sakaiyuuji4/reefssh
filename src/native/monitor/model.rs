use std::borrow::Cow;
use std::cmp::Ordering;
use std::sync::OnceLock;

use crate::i18n::{english, tr};
use serde::Deserialize;
use serde_json::Value;

pub(super) type Field = &'static str;
pub(super) type Identity = (u64, u64, u64);

#[derive(Copy, Clone)]
pub(super) struct ColumnSpec(pub Field, &'static str, &'static str, u16);

impl ColumnSpec {
    pub fn label(self) -> &'static str {
        tr(self.1, self.2)
    }

    pub fn layout(self) -> (Field, &'static str, u16) {
        let width = if english() {
            match self.0 {
                "state" | "ppid" | "threads" | "mem" => 106,
                "minflt" | "majflt" | "pgid" | "vms" | "rss" => 124,
                _ => self.3,
            }
        } else {
            self.3
        };
        (self.0, self.label(), width)
    }
}

pub(super) const FIELDS: &[ColumnSpec] = &[
    ColumnSpec("pid", "PID", "PID", 86),
    ColumnSpec("command", "进程名", "Process", 166),
    ColumnSpec("user", "用户", "User", 108),
    ColumnSpec("cpu", "CPU %", "CPU %", 83),
    ColumnSpec("mem", "内存 %", "Memory %", 90),
    ColumnSpec("rss", "常驻内存", "Resident RAM", 104),
    ColumnSpec("state", "状态", "State", 92),
    ColumnSpec("time", "CPU 时间", "CPU time", 105),
    ColumnSpec("note", "备注", "Note", 160),
    ColumnSpec("cmdline", "命令行", "Command line", 312),
    ColumnSpec("ppid", "父 PID", "Parent PID", 83),
    ColumnSpec("threads", "线程数", "Threads", 82),
    ColumnSpec("elapsed", "运行时长", "Elapsed", 106),
    ColumnSpec("vms", "虚拟内存", "Virtual memory", 104),
    ColumnSpec("priority", "优先级", "Priority", 85),
    ColumnSpec("nice", "Nice 值", "Nice", 84),
    ColumnSpec("processor", "CPU 核心", "CPU core", 96),
    ColumnSpec("uid", "UID", "UID", 75),
    ColumnSpec("pgid", "进程组 ID", "Process group", 100),
    ColumnSpec("minflt", "次缺页", "Minor faults", 100),
    ColumnSpec("majflt", "主缺页", "Major faults", 100),
];

pub(super) const NETWORK: &[ColumnSpec] = &[
    ColumnSpec("name", "网络接口", "Interface", 186),
    ColumnSpec("rx", "接收速率", "Receive rate", 124),
    ColumnSpec("tx", "发送速率", "Send rate", 124),
    ColumnSpec("rxTotal", "累计接收", "Total received", 124),
    ColumnSpec("txTotal", "累计发送", "Total sent", 124),
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct StateFilter(pub &'static str, &'static str, &'static str);

impl StateFilter {
    fn label(self) -> &'static str {
        tr(self.1, self.2)
    }
}

impl std::fmt::Display for StateFilter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

pub(super) const STATES: &[StateFilter] = &[
    StateFilter("", "全部状态", "All states"),
    StateFilter("R", "运行中", "Running"),
    StateFilter("S", "休眠", "Sleeping"),
    StateFilter("D", "等待 I/O", "I/O wait"),
    StateFilter("I", "空闲", "Idle"),
    StateFilter("T", "已暂停", "Stopped"),
    StateFilter("t", "正在跟踪", "Tracing"),
    StateFilter("Z", "僵尸", "Zombie"),
    StateFilter("X", "已退出", "Exited"),
    StateFilter("P", "已挂起", "Parked"),
    StateFilter("noted", "有备注", "With notes"),
];

const NORMAL: &[Field] = &[
    "pid", "command", "user", "cpu", "mem", "rss", "state", "time", "note",
];
const MANAGER: &[Field] = &[
    "command", "pid", "state", "user", "cpu", "rss", "note", "cmdline",
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Sort {
    pub field: Field,
    pub descending: bool,
}

impl Default for Sort {
    fn default() -> Self {
        Self {
            field: "cpu",
            descending: true,
        }
    }
}

impl Sort {
    pub fn change(&mut self, field: Field) {
        self.descending = if self.field == field {
            !self.descending
        } else {
            !matches!(
                field,
                "pid" | "command" | "user" | "name" | "note" | "state" | "cmdline"
            )
        };
        self.field = field;
    }

    pub fn compare<T: PartialOrd>(&self, a: Option<T>, b: Option<T>) -> Ordering {
        match (a, b) {
            (Some(a), Some(b)) => {
                let cmp = a.partial_cmp(&b).unwrap_or(Ordering::Equal);
                if self.descending { cmp.reverse() } else { cmp }
            }
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            _ => Ordering::Equal,
        }
    }
}

#[derive(Default, Debug)]
pub(super) struct Table {
    pub columns: Vec<Field>,
    pub sort: Sort,
    pub query: String,
    pub state: &'static str,
    pub order: Vec<usize>,
    pub scroll: f32,
}

impl Table {
    pub fn new(manager: bool) -> Self {
        let mut table = Self::default();
        table.reset_columns(manager);
        table
    }

    pub fn reset_columns(&mut self, manager: bool) {
        self.columns = if manager { MANAGER } else { NORMAL }.to_vec();
        self.fix_sort();
    }

    pub fn load(&mut self, value: &Value, manager: bool) {
        let mut keys = Vec::new();
        if let Some(columns) = value.as_array() {
            for col in columns {
                if let Some(&ColumnSpec(key, ..)) = FIELDS.iter().find(|spec| col == spec.0)
                    && !keys.contains(&key)
                {
                    keys.push(key);
                }
            }
        }
        if keys.is_empty() {
            self.reset_columns(manager);
        } else {
            self.columns = keys;
            self.fix_sort();
        }
    }

    pub fn toggle(&mut self, field: Field) {
        if self.columns.contains(&field) {
            if self.columns.len() > 1 {
                self.columns.retain(|&item| item != field);
            }
        } else if FIELDS.iter().any(|spec| spec.0 == field) {
            self.columns.push(field);
        }
        self.fix_sort();
    }

    fn fix_sort(&mut self) {
        if !self.columns.contains(&self.sort.field) {
            self.sort.change(if self.columns.contains(&"cpu") {
                "cpu"
            } else {
                self.columns[0]
            });
        }
    }

    pub fn rebuild(&mut self, frame: &Frame) {
        self.order.clear();
        if frame.summary {
            return;
        }
        let query = self.query.trim().to_lowercase();
        let rows = &frame.processes;
        if query.is_empty() && self.state.is_empty() {
            self.order.extend(0..rows.len());
        } else {
            let numeric = !query.is_empty() && query.bytes().all(|b| b.is_ascii_digit());
            self.order
                .extend(rows.iter().enumerate().filter_map(|(i, p)| {
                    let matched = match self.state {
                        "" => true,
                        "noted" => !p.note.is_empty(),
                        state => p.state == state,
                    };
                    (matched && p.matches(&query, numeric)).then_some(i)
                }));
        }
        self.order
            .sort_unstable_by(|&a, &b| rows[a].compare(&rows[b], self.sort));
    }
}

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(super) struct Capacity {
    pub used: u64,
    pub total: u64,
    pub path: String,
    pub free: u64,
}

impl Capacity {
    pub fn percent(&self) -> f64 {
        100.0 * self.used as f64 / self.total.max(1) as f64
    }

    pub fn label(&self) -> String {
        if self.total == 0 {
            tr("未启用", "Disabled").into()
        } else {
            format!("{} / {}", bytes(self.used as f64), bytes(self.total as f64))
        }
    }
}

#[derive(Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Network {
    pub name: String,
    pub rx: f64,
    pub tx: f64,
    pub rx_total: u64,
    pub tx_total: u64,
}

impl Network {
    pub fn compare(&self, b: &Self, s: Sort) -> Ordering {
        let order = match s.field {
            "rx" => s.compare(Some(self.rx), Some(b.rx)),
            "tx" => s.compare(Some(self.tx), Some(b.tx)),
            "rxTotal" => s.compare(Some(self.rx_total), Some(b.rx_total)),
            "txTotal" => s.compare(Some(self.tx_total), Some(b.tx_total)),
            _ => s.compare(Some(&self.name), Some(&b.name)),
        };
        order.then_with(|| self.name.cmp(&b.name))
    }
}

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(super) struct Process {
    pub pid: u64,
    pub start: Option<u64>,
    pub command: String,
    pub user: String,
    pub state: String,
    pub cpu: f64,
    pub mem: f64,
    pub rss: u64,
    pub elapsed: f64,
    pub time: f64,
    pub cmdline: Option<String>,
    pub ppid: Option<u64>,
    pub threads: Option<u64>,
    pub vms: Option<u64>,
    pub priority: Option<i32>,
    pub nice: Option<i32>,
    pub processor: Option<u64>,
    pub uid: Option<u64>,
    pub pgid: Option<u64>,
    pub minflt: Option<u64>,
    pub majflt: Option<u64>,
    #[serde(skip)]
    pub note: String,
}

impl Process {
    pub fn identity(&self, boot: u64) -> Identity {
        (boot, self.pid, self.start.unwrap_or(u64::MAX))
    }

    fn matches(&self, q: &str, numeric: bool) -> bool {
        if q.is_empty() {
            return true;
        }
        let contains = |s: &str| {
            if q.len() <= 16 && s.is_ascii() {
                s.as_bytes()
                    .windows(q.len())
                    .any(|w| w.eq_ignore_ascii_case(q.as_bytes()))
            } else {
                s.to_lowercase().contains(q)
            }
        };
        (numeric && self.pid.to_string().contains(q))
            || contains(&self.command)
            || contains(&self.user)
            || contains(&self.note)
            || self.cmdline.as_deref().is_some_and(contains)
    }

    pub fn compare(&self, b: &Self, s: Sort) -> Ordering {
        let order = match s.field {
            "command" => s.compare(Some(&self.command), Some(&b.command)),
            "user" => s.compare(Some(&self.user), Some(&b.user)),
            "state" => s.compare(Some(&self.state), Some(&b.state)),
            "note" => s.compare(Some(&self.note), Some(&b.note)),
            "cmdline" => s.compare(self.cmdline.as_ref(), b.cmdline.as_ref()),
            "cpu" => s.compare(Some(self.cpu), Some(b.cpu)),
            "mem" => s.compare(Some(self.mem), Some(b.mem)),
            "rss" => s.compare(Some(self.rss), Some(b.rss)),
            "elapsed" => s.compare(Some(self.elapsed), Some(b.elapsed)),
            "time" => s.compare(Some(self.time), Some(b.time)),
            "ppid" => s.compare(self.ppid, b.ppid),
            "threads" => s.compare(self.threads, b.threads),
            "vms" => s.compare(self.vms, b.vms),
            "priority" => s.compare(self.priority, b.priority),
            "nice" => s.compare(self.nice, b.nice),
            "processor" => s.compare(self.processor, b.processor),
            "uid" => s.compare(self.uid, b.uid),
            "pgid" => s.compare(self.pgid, b.pgid),
            "minflt" => s.compare(self.minflt, b.minflt),
            "majflt" => s.compare(self.majflt, b.majflt),
            _ => s.compare(Some(self.pid), Some(b.pid)),
        };
        order.then_with(|| self.pid.cmp(&b.pid))
    }

    pub fn cell(&self, field: Field) -> Cow<'_, str> {
        Cow::Owned(match field {
            "command" => return Cow::Borrowed(&self.command),
            "user" => return Cow::Borrowed(&self.user),
            "state" => {
                return Cow::Borrowed(
                    STATES
                        .iter()
                        .find(|s| self.state == s.0)
                        .map_or(self.state.as_str(), |s| s.label()),
                );
            }
            "note" => return Cow::Borrowed(&self.note),
            "cmdline" => return Cow::Borrowed(self.cmdline.as_deref().unwrap_or("—")),
            "cpu" => format!("{:.1}", self.cpu),
            "mem" => format!("{:.1}", self.mem),
            "rss" => bytes(self.rss as f64),
            "vms" => self.vms.map_or_else(|| "—".into(), |v| bytes(v as f64)),
            "elapsed" => duration(self.elapsed),
            "time" => duration(self.time),
            "ppid" => optional(self.ppid),
            "threads" => optional(self.threads),
            "priority" => optional(self.priority),
            "nice" => optional(self.nice),
            "processor" => optional(self.processor),
            "uid" => optional(self.uid),
            "pgid" => optional(self.pgid),
            "minflt" => optional(self.minflt),
            "majflt" => optional(self.majflt),
            _ => self.pid.to_string(),
        })
    }
}

fn optional<T: ToString>(value: Option<T>) -> String {
    value.map_or_else(|| "—".into(), |v| v.to_string())
}

pub(super) fn bytes(mut value: f64) -> String {
    let mut unit = "B";
    for next in ["K", "M", "G", "T", "P", "E"] {
        if value < 1024.0 {
            break;
        }
        value /= 1024.0;
        unit = next;
    }
    if value >= 100.0 || value.fract() < 0.05 {
        format!("{value:.0}{unit}")
    } else {
        format!("{value:.1}{unit}")
    }
}

fn duration(value: f64) -> String {
    let t = value as u64;
    format!("{:02}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60)
}

#[derive(Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Frame {
    pub boot: u64,
    pub uptime: f64,
    pub load: [f64; 3],
    pub cpu: f64,
    pub cores: u64,
    pub latency: f64,
    pub memory: Capacity,
    pub swap: Capacity,
    pub disks: Vec<Capacity>,
    pub nets: Vec<Network>,
    pub processes: Vec<Process>,
    pub top: Vec<Process>,
    pub process_count: usize,
    pub summary: bool,
    pub detailed: bool,
    #[serde(skip)]
    pub totals: OnceLock<(usize, u64)>,
}

impl Frame {
    pub fn totals(&self) -> (usize, u64) {
        *self.totals.get_or_init(|| {
            self.processes
                .iter()
                .fold((0, 0_u64), |(running, threads), p| {
                    (
                        running + usize::from(p.state == "R"),
                        threads.saturating_add(p.threads.unwrap_or_default()),
                    )
                })
        })
    }

    pub fn mini(&self) -> &[Process] {
        if self.top.is_empty() {
            &self.processes
        } else {
            &self.top
        }
    }

    pub fn trim(&mut self) {
        self.summary = true;
        self.detailed = false;
        self.processes = std::mem::take(&mut self.top);
        self.totals.take();
    }

    pub fn redact(&mut self) {
        self.detailed = false;
        for p in &mut self.processes {
            p.cmdline = None
        }
    }
}
