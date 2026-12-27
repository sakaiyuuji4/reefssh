use std::borrow::Cow;
use std::cmp::Ordering;
use std::sync::OnceLock;

use serde::Deserialize;
use serde_json::Value;

pub(super) type Field = &'static str;
pub(super) type Identity = (u64, u64, u64);

pub(super) const FIELDS: &[(Field, &str, u16)] = &[
    ("pid", "PID", 86),
    ("command", "进程名", 166),
    ("user", "用户", 108),
    ("cpu", "CPU %", 83),
    ("mem", "内存 %", 90),
    ("rss", "常驻内存", 104),
    ("state", "状态", 92),
    ("time", "CPU 时间", 105),
    ("note", "备注", 160),
    ("cmdline", "命令行", 312),
    ("ppid", "父 PID", 83),
    ("threads", "线程数", 82),
    ("elapsed", "运行时长", 106),
    ("vms", "虚拟内存", 104),
    ("priority", "优先级", 85),
    ("nice", "Nice 值", 84),
    ("processor", "CPU 核心", 96),
    ("uid", "UID", 75),
    ("pgid", "进程组 ID", 100),
    ("minflt", "次缺页", 100),
    ("majflt", "主缺页", 100),
];

pub(super) const NETWORK: &[(Field, &str, u16)] = &[
    ("name", "网络接口", 186),
    ("rx", "接收速率", 124),
    ("tx", "发送速率", 124),
    ("rxTotal", "累计接收", 124),
    ("txTotal", "累计发送", 124),
];

pub(super) const STATES: &[(&str, &str)] = &[
    ("", "全部状态"),
    ("R", "运行中"),
    ("S", "休眠"),
    ("D", "等待 I/O"),
    ("I", "空闲"),
    ("T", "已暂停"),
    ("t", "正在跟踪"),
    ("Z", "僵尸"),
    ("X", "已退出"),
    ("P", "已挂起"),
    ("noted", "有备注"),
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
                if let Some(&(key, _, _)) = FIELDS.iter().find(|&&(name, _, _)| col == name)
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
        } else if FIELDS.iter().any(|&(key, ..)| key == field) {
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
            "未启用".into()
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
                        .find(|(s, _)| self.state == *s)
                        .map_or(self.state.as_str(), |(_, label)| *label),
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
