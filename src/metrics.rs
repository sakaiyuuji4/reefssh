//! Read a Linux snapshot through a short-lived SSH exec channel. No remote
//! files are created, and counters use the remote clock, independent of RTT.
use crate::i18n::tr;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

// The light monitor runs only these two shell builtins. A marker separates
// the measurement from any messages printed by shell startup scripts.
pub const LIGHT: &str = r#"read -r l1 l5 l15 unused < /proc/loadavg &&
printf '__REEFSSH_LOAD__ %s %s %s\n' "$l1" "$l5" "$l15"
"#;

pub fn light_load(raw: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(raw).ok()?;
    let line = text
        .lines()
        .rev()
        .find_map(|s| s.strip_prefix("__REEFSSH_LOAD__ "))?;
    let mut values = line.split_ascii_whitespace();
    let mut load = [0.0_f64; 3];
    for n in &mut load {
        let field = values.next()?;
        if field.len() > 16 || !field.bytes().all(|c| c.is_ascii_digit() || c == b'.') {
            return None;
        }
        *n = field.parse().ok()?;
    }
    values
        .next()
        .is_none()
        .then(|| format!("{:.2} / {:.2} / {:.2}", load[0], load[1], load[2]))
}

// Read /proc rather than parsing locale- and version-dependent top output.
// The ordinary sidebar only reads executable names, never process arguments.
// Pipe the glob into awk so a large process count won't exceed exec's ARG_MAX.
const SYSTEM: &str = r#"export LC_ALL=C
read -r up unused < /proc/uptime || exit 1
read -r l1 l5 l15 unused < /proc/loadavg || exit 1
hz=$(getconf CLK_TCK 2>/dev/null) || hz=100
page=$(getconf PAGESIZE 2>/dev/null) || page=4096
printf '%s\n' '__RUST_SSH_METRICS_V1__'
printf 'time %s %s %s %s %s %s\n' "$up" "$l1" "$l5" "$l15" "$hz" "$page"
awk '$1=="cpu" || $1=="btime" {print}
     $1 ~ /^cpu[0-9]+$/ {cores++}
     $1 ~ /^(MemTotal|MemAvailable|MemFree|Buffers|Cached|SReclaimable|Shmem|SwapTotal|SwapFree):$/ {print}
     END {print "cores", cores+0}' /proc/stat /proc/meminfo
printf '%s\n' '[net]'
cat /proc/net/dev
printf '%s\n' '[df]'
"#;
const DISKS: &str = "df -Pk -l 2>/dev/null || df -Pk 2>/dev/null\n";
// The sidebar needs names, RSS and time deltas, not UIDs, /proc/*/status or
// command lines. Keep the same PID + start time key across view changes.
const SIDEBAR: &str = r#"printf '%s\n' '[proc]'
printf '%s\n' /proc/[0-9]*/stat | awk '
{
    file=$0
    ok=(getline line < file)
    close(file)
    if (ok<=0 || line !~ /^[0-9]+ \(.*\) . [0-9]+ /) next
    pid=substr(line,1,index(line," ")-1)
    tail=line
    sub(/^[0-9]+ \(.*\) /,"",tail)
    if (split(tail,f," ") < 22) next
    comm=substr(line,length(pid)+3,length(line)-length(pid)-length(tail)-4)
    gsub(/[[:cntrl:]]/,"?",comm)
    print pid,f[20],f[12],f[13],f[22],"?",f[1],comm
}' 2>/dev/null
"#;
const PROCESSES: &str = r#"printf '%s\n' '[proc3]'
printf '%s\n' /proc/[0-9]*/stat | awk '
BEGIN {
    while ((getline line < "/etc/passwd") > 0) {
        if (split(line,p,":") >= 3 && p[1] ~ /^[^[:space:]]+$/) names[p[3]]=p[1]
    }
    close("/etc/passwd")
}
{
    file=$0
    ok=(getline line < file)
    close(file)
    if (ok<=0 || line !~ /^[0-9]+ \(.*\) . [0-9]+ /) next
    pid=substr(line,1,index(line," ")-1)
    tail=line
    sub(/^[0-9]+ \(.*\) /,"",tail)
    # f[1] is stat field 3 (state); older kernels can omit field 39.
    count=split(tail,f," ")
    if (count < 22) next
    processor=(count>=37 ? f[37] : "?")
    comm=substr(line,length(pid)+3,length(line)-length(pid)-length(tail)-4)
    gsub(/[[:cntrl:]]/,"?",comm)
    sub(/stat$/,"status",file)
    user=uid="?"
    while ((getline line < file)>0) {
        if (line ~ /^Uid:/) {
            split(line,u," ")
            if (u[3] ~ /^[0-9]+$/) {
                uid=u[3]
                user=(uid in names ? names[uid] : uid)
            }
            break
        }
    }
    close(file)
    print pid,f[20],f[12],f[13],f[22],user,f[1],f[2],f[18],f[21],f[17],f[16],f[3],processor,f[8],f[10],uid,comm
}' 2>/dev/null
"#;

// One additional awk process, only while the detailed process view is open.
// Read stat *after* the arguments, so PID reuse can be detected against the
// earlier snapshot. A denied read or a vanishing process leaves a blank cell.
const DETAIL: &str = r#"HARBOR_DETAIL=1
printf '%s\n' '[cmdline]'
printf '%s\n' /proc/[0-9]*/cmdline | awk -v monitor="$$" '
{
    file=$0
    n=split(file,path,"/")
    pid=path[n-1]
    if (pid==monitor || pid !~ /^[0-9]+$/) next
    args=""
    while ((getline part < file)>0) {
        gsub(/[\t\r]/," ",part)
        gsub(/[[:cntrl:]]/,"\t",part)
        args=args (length(args) ? " " : "") substr(part,1,4097)
        if (length(args)>4096) break
    }
    close(file)
    if (!length(args)) next
    sub(/cmdline$/,"stat",file)
    ok=(getline info < file)
    close(file)
    if (ok<=0 || !sub(/^[0-9]+ \(.*\) /,"",info)) next
    if (split(info,f," ")<20) next
    if (length(args)>4096) args=substr(args,1,4096) "..."
    total+=length(args)+32
    if (total>3145728) exit
    print pid,f[20],args
}' 2>/dev/null
"#;

pub fn script(detailed: bool) -> String {
    let extra = if detailed { DETAIL } else { "" };
    format!("{SYSTEM}{DISKS}{PROCESSES}{extra}printf '%s\\n' '[end]'\n")
}

pub fn summary_script(network_only: bool) -> String {
    if network_only {
        format!("{SYSTEM}printf '%s\\n' '[proc]' '[end]'\n")
    } else {
        format!("{SYSTEM}{DISKS}{SIDEBAR}printf '%s\\n' '[end]'\n")
    }
}

fn secret_name(name: &str) -> bool {
    // Inspect the last one or two components without allocating a normalized
    // copy for every argument in every process.
    let mut parts = name.rsplit(['-', '_', '.']);
    let last = parts.next().unwrap_or_default();
    if last.eq_ignore_ascii_case("key") {
        return parts.next().is_some_and(|prefix| {
            prefix.eq_ignore_ascii_case("api") || prefix.eq_ignore_ascii_case("access")
        });
    }
    [
        "password",
        "passwd",
        "token",
        "secret",
        "apikey",
        "passphrase",
        "authorization",
    ]
    .into_iter()
    .any(|key| last.eq_ignore_ascii_case(key))
}

fn secret_header(arg: &str) -> Option<&str> {
    let (prefix, _) = arg.split_once(':')?;
    let name = prefix
        .strip_prefix("--header=")
        .or_else(|| prefix.strip_prefix("--proxy-header="))
        .or_else(|| prefix.strip_prefix("-H"))
        .unwrap_or(prefix)
        .trim();
    (!name.starts_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        && (secret_name(name) || name.eq_ignore_ascii_case("cookie")))
    .then_some(prefix)
}

#[derive(Clone, Copy)]
enum Client {
    Curl,
    Mysql,
}

impl Client {
    fn program(arg: &str) -> Option<Self> {
        let name = arg.rsplit('/').next()?;
        match name.strip_suffix(".exe").unwrap_or(name) {
            "curl" => Some(Self::Curl),
            "mysql" | "mysqladmin" | "mysqldump" | "mysqlcheck" | "mariadb" | "mariadb-dump"
            | "mariadb-admin" => Some(Self::Mysql),
            _ => None,
        }
    }

    // Return just the option, excluding an attached value. curl supports
    // grouped flags such as -sSu, while MySQL distinguishes -p from -P.
    fn credential_flag(self, arg: &str) -> Option<&str> {
        if arg.starts_with("--") {
            let name = arg.split_once('=').map_or(arg, |(name, _)| name);
            return match (self, name) {
                (Self::Curl, "--user" | "--proxy-user" | "--oauth2-bearer" | "--cookie")
                | (Self::Mysql, "--password1" | "--password2" | "--password3") => Some(name),
                _ => None,
            };
        }
        let flags = arg.strip_prefix('-')?;
        match self {
            Self::Curl => {
                let i = flags.find(['u', 'U', 'b'])?;
                Some(&arg[..i + 2])
            }
            Self::Mysql => flags.starts_with('p').then_some("-p"),
        }
    }
}

/// Best-effort filtering of common secret options, assignment arguments and
/// userinfo in connection URLs. Do not save the command to the session store.
fn display_command(raw: &str) -> Option<String> {
    let raw = &raw[..raw.floor_char_boundary(4100)];
    let clean: String = raw
        .chars()
        .map(|c| match c {
            '\0' | '\t' => '\t',
            '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => '?',
            _ if c.is_control() => ' ',
            _ => c,
        })
        .collect();
    let mut value = String::with_capacity(clean.len());
    let mut mask_next = false;
    let mut client = None;
    // Real /proc command lines retain argument boundaries as tabs. Keep
    // multi-word password values together even when they contain spaces.
    let delimited = clean.contains('\t');
    let separator = |c: char| {
        if delimited {
            c == '\t'
        } else {
            c.is_whitespace()
        }
    };
    for arg in clean.split(separator).filter(|s| !s.is_empty()) {
        if !value.is_empty() {
            value.push(' ');
        }
        if mask_next {
            mask_next = false;
            value.push_str("***");
        } else if let Some(header) = secret_header(arg) {
            value.push_str(header);
            value.push_str(": ***");
            if !delimited {
                break;
            }
        } else if let Some(flag) = client.and_then(|c: Client| c.credential_flag(arg)) {
            value.push_str(flag);
            if flag.len() == arg.len() {
                mask_next = true;
            } else if flag.starts_with("--") {
                value.push_str("=***");
            } else {
                value.push_str("***");
            }
        } else if let Some((key, _)) = arg.split_once('=').filter(|(key, _)| secret_name(key)) {
            value.push_str(key);
            value.push_str("=***");
        } else if secret_name(arg) {
            mask_next = true;
            value.push_str(arg);
        } else if arg.contains(char::is_whitespace)
            && (arg
                .split_whitespace()
                .any(|word| secret_name(word.split_once('=').map_or(word, |(key, _)| key)))
                || arg
                    .split_whitespace()
                    .any(|word| Client::program(word).is_some())
                    && !crate::store::recordable(arg.trim()))
        {
            // An interpreter (e.g. sh -c) may accept a whole command in one
            // argument. Be conservative rather than guessing its quoting.
            value.push_str("***");
        } else if let Some((scheme, rest)) = arg.split_once("://")
            && let Some((_, host)) = rest.rsplit_once('@')
        {
            value.push_str(scheme);
            value.push_str("://***@");
            value.push_str(host);
        } else {
            if client.is_none() {
                client = Client::program(arg);
            }
            value.push_str(arg);
        }
    }
    if value.len() > 4096 || raw.len() > 4096 {
        value.truncate(value.floor_char_boundary(4096));
        value.push('…');
    }
    (!value.trim().is_empty()).then_some(value)
}

#[derive(Default)]
pub struct Sampler {
    uptime: f64,
    boot: u64,
    total: u64,
    idle: u64,
    interfaces: HashMap<String, (u64, u64)>,
    // starttime distinguishes different processes assigned the same PID.
    ticks: HashMap<(u32, u64), u64>,
}

/// Take one whitespace-separated field, preserving embedded spaces in the
/// final field (mount point or process name).
fn word<'a>(s: &mut &'a str) -> Option<&'a str> {
    let rest = s.trim_start();
    if rest.is_empty() {
        return None;
    }
    let len = rest.find(char::is_whitespace).unwrap_or(rest.len());
    *s = &rest[len..];
    Some(&rest[..len])
}

fn disk(mut line: &str) -> Option<(&str, Value)> {
    // A source volume name may also contain whitespace. Locate the capacity
    // column, then take the three preceding numeric fields.
    let mut nums = [None; 3];
    while let Some(token) = word(&mut line) {
        if token.ends_with('%') || token == "-" {
            if let [Some(total), Some(used), Some(free)] = nums {
                let path = line.trim_start();
                if path.is_empty() || total == 0 {
                    return None;
                }
                return Some((
                    path,
                    json!({
                        "path":path, "total":total, "used":used, "free":free
                    }),
                ));
            }
        }
        nums.rotate_left(1);
        nums[2] = token
            .parse::<i64>()
            .ok()
            .map(|v| (v.max(0) as u64).saturating_mul(1024));
    }
    None
}

struct MiniProcess<'a> {
    pid: u32,
    start: u64,
    cpu: f64,
    rss: u64,
    command: &'a str,
}

// The sidebar shows at most seven rows. Select both ends of each sort key
// in linear time so changing its sort never requires a full process frame.
fn rankings(rows: &mut [MiniProcess<'_>]) -> Vec<Value> {
    const LIMIT: usize = 7;
    let mut selected = HashSet::new();
    let mut result = Vec::new();
    for key in ["cpu", "rss", "command"] {
        for desc in [false, true] {
            if rows.len() > LIMIT {
                rows.select_nth_unstable_by(LIMIT, |a, b| {
                    let order = match key {
                        "cpu" => a.cpu.total_cmp(&b.cpu),
                        "rss" => a.rss.cmp(&b.rss),
                        _ => a.command.cmp(b.command),
                    };
                    (if desc { order.reverse() } else { order }).then(a.pid.cmp(&b.pid))
                });
            }
            for p in rows.iter().take(LIMIT) {
                if selected.insert(p.pid) {
                    result.push(json!({
                        "pid":p.pid, "start":p.start, "cpu":p.cpu, "rss":p.rss, "command":p.command
                    }));
                }
            }
        }
    }
    result
}

impl Sampler {
    pub fn sample(&mut self, raw: &str) -> Result<Value, String> {
        self.parse(raw, false)
    }
    pub fn summary(&mut self, raw: &str) -> Result<Value, String> {
        self.parse(raw, true)
    }
    fn parse(&mut self, raw: &str, summary: bool) -> Result<Value, String> {
        let mut lines = raw.lines().skip_while(|s| *s != "__RUST_SSH_METRICS_V1__");
        lines.next().ok_or(tr(
            "未收到 Linux 监控数据，请检查 /proc 和 sh",
            "No Linux monitoring data. Check access to /proc and sh.",
        ))?;
        let mut fields = HashMap::new();
        for line in lines.by_ref().take_while(|s| *s != "[net]") {
            if let Some((key, value)) = line.split_once(char::is_whitespace) {
                fields.insert(key.trim_end_matches(':'), value.trim());
            }
        }
        let mut time = *fields
            .get("time")
            .ok_or(tr("缺少系统时间", "Missing system time"))?;
        let mut number = || {
            word(&mut time)
                .and_then(|v| v.parse::<f64>().ok())
                .filter(|v| v.is_finite() && *v >= 0.0)
                .ok_or(tr("系统时间或负载格式错误", "Invalid system time or load"))
        };
        let uptime = number()?;
        let load = [number()?, number()?, number()?];
        let hz = number()?;
        let page = number()? as u64;
        let counters: Vec<u64> = fields
            .get("cpu")
            .ok_or(tr("缺少 CPU 计数", "Missing CPU counters"))?
            .split_whitespace()
            // guest and guest_nice have already been counted in user and nice.
            .take(8)
            .map(str::parse)
            .collect::<Result<_, _>>()
            .map_err(|_| tr("CPU 计数格式错误", "Invalid CPU counters"))?;
        let field =
            |key: &str| -> Option<u64> { fields.get(key)?.split_whitespace().next()?.parse().ok() };
        let cores = field("cores").unwrap_or(0);
        let boot = field("btime").ok_or(tr("缺少系统启动时间", "Missing system boot time"))?;
        if counters.len() < 4 || cores == 0 || hz == 0.0 || page == 0 {
            return Err(tr("无效的 CPU 或系统参数", "Invalid CPU or system parameters").into());
        }
        let total = counters.iter().copied().fold(0_u64, u64::saturating_add);
        let idle = counters[3].saturating_add(counters.get(4).copied().unwrap_or(0));
        let mut next = Sampler {
            uptime,
            boot,
            total,
            idle,
            ..Self::default()
        };
        let elapsed = uptime - self.uptime;
        let comparable = self.boot == boot && elapsed > 0.0 && self.total > 0;
        let dt = total.saturating_sub(self.total);
        let cpu = if comparable && dt > 0 {
            100.0 * dt.saturating_sub(idle.saturating_sub(self.idle)) as f64 / dt as f64
        } else {
            0.0
        };

        let kb = |key: &str| field(key).unwrap_or(0).saturating_mul(1024);
        let memory = kb("MemTotal");
        if memory == 0 {
            return Err(tr("缺少物理内存信息", "Missing physical memory data").into());
        }
        let available = if fields.contains_key("MemAvailable") {
            kb("MemAvailable")
        } else {
            // Older kernels do not export MemAvailable.
            kb("MemFree")
                .saturating_add(kb("Buffers"))
                .saturating_add(kb("Cached"))
                .saturating_add(kb("SReclaimable"))
                .saturating_sub(kb("Shmem"))
        };
        let swap = kb("SwapTotal");

        let mut nets = Vec::new();
        for line in lines.by_ref().take_while(|s| *s != "[df]") {
            let Some((name, values)) = line.rsplit_once(':') else {
                continue;
            };
            let name = name.trim();
            let mut values = values.split_whitespace();
            let Some(rx) = values.next().and_then(|v| v.parse::<u64>().ok()) else {
                continue;
            };
            let Some(tx) = values.nth(7).and_then(|v| v.parse::<u64>().ok()) else {
                continue;
            };
            let (down, up) = match self.interfaces.get(name) {
                Some(&(r, t)) if comparable => (
                    rx.saturating_sub(r) as f64 / elapsed,
                    tx.saturating_sub(t) as f64 / elapsed,
                ),
                _ => (0.0, 0.0),
            };
            next.interfaces.insert(name.to_owned(), (rx, tx));
            nets.push(json!({"name":name, "rx":down, "tx":up, "rxTotal":rx, "txTotal":tx}));
        }
        let mut paths = HashSet::new();
        // Keep the final command field intact even when it contains spaces.
        let mut process_columns = 8;
        let disks: Vec<_> = lines
            .by_ref()
            .take_while(|s| {
                process_columns = match *s {
                    "[proc]" => 8,
                    "[proc2]" => 11,
                    "[proc3]" => 18,
                    _ => return true,
                };
                false
            })
            .filter_map(disk)
            .filter_map(|(path, row)| paths.insert(path).then_some(row))
            .collect();

        let mut processes: Vec<Value> = Vec::new();
        let mut mini: Vec<MiniProcess<'_>> = Vec::new();
        let mut by_identity: HashMap<(u32, u64), usize> = HashMap::new();
        let mut detailed = false;
        let mut complete = false;
        for line in lines {
            if line == "[end]" {
                complete = true;
                break;
            }
            if line == "[cmdline]" {
                // Until rankings runs, mini and processes share the same row order.
                if !summary && !detailed {
                    by_identity = mini
                        .iter()
                        .enumerate()
                        .map(|(index, p)| ((p.pid, p.start), index))
                        .collect();
                }
                detailed = true;
                continue;
            }
            // A process may disappear while /proc is being read.
            let mut parts = line.splitn(if detailed { 3 } else { process_columns }, ' ');
            let Some(pid) = parts.next().and_then(|v| v.parse::<u32>().ok()) else {
                continue;
            };
            let Some(start) = parts.next().and_then(|v| v.parse::<u64>().ok()) else {
                continue;
            };
            if detailed {
                if let (Some(&index), Some(raw)) = (by_identity.get(&(pid, start)), parts.next()) {
                    processes[index]["cmdline"] = json!(display_command(raw));
                }
                continue;
            }
            let Some(user_ticks) = parts.next().and_then(|v| v.parse::<u64>().ok()) else {
                continue;
            };
            let Some(sys_ticks) = parts.next().and_then(|v| v.parse::<u64>().ok()) else {
                continue;
            };
            let Some(pages) = parts.next().and_then(|v| v.parse::<u64>().ok()) else {
                continue;
            };
            let (Some(user), Some(state)) = (parts.next(), parts.next()) else {
                continue;
            };
            let (ppid, threads, vms) = if process_columns >= 11 {
                let mut number = || parts.next().and_then(|s| s.parse::<u64>().ok());
                (number(), number(), number())
            } else {
                (None, None, None)
            };
            let (nice, priority, pgid, processor, minflt, majflt, uid) = if process_columns >= 18 {
                // Both nice and the raw Linux scheduling priority can be negative.
                let nice = parts.next().and_then(|v| v.parse::<i32>().ok());
                let priority = parts.next().and_then(|v| v.parse::<i32>().ok());
                let mut number = || parts.next().and_then(|v| v.parse::<u64>().ok());
                (
                    nice,
                    priority,
                    number(),
                    number(),
                    number(),
                    number(),
                    number(),
                )
            } else {
                (None, None, None, None, None, None, None)
            };
            let Some(command) = parts.next() else {
                continue;
            };
            let rss = pages.saturating_mul(page);
            let ticks = user_ticks.saturating_add(sys_ticks);
            let old = self.ticks.get(&(pid, start)).copied().or_else(|| {
                // A process created during this interval began with zero ticks.
                ((start as f64) >= self.uptime * hz).then_some(0)
            });
            let pct = match old {
                Some(t) if comparable => (100.0 * ticks.saturating_sub(t) as f64 / (elapsed * hz))
                    .min(100.0 * cores as f64),
                _ => 0.0,
            };
            next.ticks.insert((pid, start), ticks);
            mini.push(MiniProcess {
                pid,
                start,
                cpu: pct,
                rss,
                command,
            });
            if summary {
                continue;
            }
            processes.push(json!({
                "pid":pid, "user":user, "cpu":pct, "rss":rss, "command":command,
                "start":start,"elapsed":(uptime-start as f64 / hz).max(0.0),
                "ppid":ppid,"threads":threads,"vms":vms,"cmdline":null,
                "nice":nice, "priority":priority, "pgid":pgid, "processor":processor,
                "minflt":minflt, "majflt":majflt, "uid":uid,
                "mem":100.0 * rss as f64 / memory as f64, "state":state, "time":ticks as f64 / hz
            }));
        }
        drop(by_identity);
        if !complete {
            return Err(tr("监控数据不完整", "Incomplete monitoring data").into());
        }
        *self = next;
        let mut data = json!({
            "boot":boot, "uptime":uptime, "load":load, "cpu":cpu, "cores":cores,
            "memory":{"used":memory.saturating_sub(available), "total":memory},
            "swap":{"used":swap.saturating_sub(kb("SwapFree")), "total":swap},
            "disks":disks, "nets":nets, "detailed":detailed && !summary,
            "summary":summary, "processCount":mini.len()
        });
        let top = Value::Array(rankings(&mut mini));
        if summary {
            data["processes"] = top;
        } else {
            data["top"] = top;
            data["processes"] = Value::Array(processes);
        }
        Ok(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn light_monitor_only_accepts_three_load_averages() {
        assert_eq!(
            light_load(b"banner\n__REEFSSH_LOAD__ 0.12 1.2 23.00\r\n").as_deref(),
            Some("0.12 / 1.20 / 23.00")
        );
        for invalid in [
            "0.12 1.2 2",
            "__REEFSSH_LOAD__ 1 2",
            "__REEFSSH_LOAD__ 1 2 3 4",
            "__REEFSSH_LOAD__ 1 -2 3",
            "__REEFSSH_LOAD__ 1 NaN 3",
            "__REEFSSH_LOAD__ 1 2 3.4.5",
        ] {
            assert!(light_load(invalid.as_bytes()).is_none());
        }
        assert_eq!(LIGHT.matches("/proc/").count(), 1);
        assert!(LIGHT.contains("/proc/loadavg"));
    }

    const RAW: &str = "login banner
__RUST_SSH_METRICS_V1__
time 10.50 0.1 1 2 100 4096
cpu 100 0 100 1800 10 0 0 0 90 30
cores 2
btime 1700000000
MemTotal: 102400 kB
MemAvailable: 60000 kB
SwapTotal: 1024 kB
SwapFree: 512 kB
[net]
Inter-| Receive | Transmit
 eth0: 1000 0 0 0 0 0 0 0 2000 0 0 0 0 0 0 0
 lo: 55 0 0 0 0 0 0 0 55 0 0 0 0 0 0 0
[df]
Filesystem 1024-blocks Used Available Capacity Mounted on
/dev/dm-0 1000 500 400 56% /
a disk 2000 1000 950 52% /mnt/a  b
[proc]
123 500 20 30 256 root R my (worker)
321 10 40 15 4 alice S sh
[end]
";

    #[test]
    fn argument_collection_is_opt_in_and_validates_process_identity() {
        assert!(!script(false).contains("/cmdline"));
        assert!(script(true).contains("HARBOR_DETAIL=1"));
        let extended = RAW
            .replace("[proc]", "[proc2]")
            .replace("root R my", "root R 1 4 9000000 my")
            .replace("alice S sh", "alice S 123 1 20000 sh");
        let mut sampler = Sampler::default();
        let plain = sampler.sample(&extended).unwrap();
        assert_eq!(plain["detailed"], false);
        assert!(plain["processes"][0]["cmdline"].is_null());
        let raw=extended.replace("[end]", "[cmdline]\n123 500 /bin/中文\t--token\tsecret value\t--port\t443\n321 11 wrong instance\n[end]");
        let details = sampler.sample(&raw).unwrap();
        let proc = &details["processes"][0];
        assert_eq!(details["detailed"], true);
        assert_eq!(details["boot"], 1700000000);
        assert_eq!(proc["elapsed"], 5.5);
        assert_eq!(proc["start"], 500);
        assert_eq!(proc["ppid"], 1);
        assert_eq!(proc["threads"], 4);
        assert_eq!(proc["vms"], 9000000);
        assert_eq!(proc["command"], "my (worker)");
        assert_eq!(proc["cmdline"], "/bin/中文 --token *** --port 443");
        assert!(details["processes"][1]["cmdline"].is_null());
        assert!(sampler.sample(&extended).unwrap()["processes"][0]["cmdline"].is_null());
    }

    #[test]
    fn command_lines_match_out_of_order_and_are_ignored_for_summaries() {
        let raw = RAW.replace(
            "[end]",
            "[cmdline]\n321 10 /bin/sh\n123 500 my-worker\n[end]",
        );
        let mut sampler = Sampler::default();
        let details = sampler.sample(&raw).unwrap();
        assert_eq!(details["processes"][0]["cmdline"], "my-worker");
        assert_eq!(details["processes"][1]["cmdline"], "/bin/sh");
        let summary = sampler.summary(&raw).unwrap();
        assert_eq!(summary["detailed"], false);
        assert_eq!(summary["processCount"], 2);
        for row in summary["processes"].as_array().unwrap() {
            assert!(row.get("cmdline").is_none());
        }
    }

    #[test]
    fn optional_process_columns_preserve_signed_values_and_missing_fields() {
        let extended = RAW
            .replace("[proc]", "[proc3]")
            .replace(
                "root R my",
                "root R 1 4 9000000 -5 15 123 0 5000000000 4 0 my",
            )
            .replace("alice S sh", "? S 123 1 20000 0 -51 123 ? 42 0 ? sh");
        let mut sampler = Sampler::default();
        for raw in [
            extended.clone(),
            extended.replace("[end]", "[cmdline]\n123 500 /bin/my-worker\n[end]"),
        ] {
            let data = sampler.sample(&raw).unwrap();
            let worker = &data["processes"][0];
            assert_eq!(worker["nice"], -5);
            assert_eq!(worker["priority"], 15);
            assert_eq!(worker["pgid"], 123);
            assert_eq!(worker["processor"], 0);
            assert_eq!(worker["minflt"], 5_000_000_000_u64);
            assert_eq!(worker["majflt"], 4);
            assert_eq!(worker["uid"], 0);
            assert_eq!(worker["command"], "my (worker)");
            let shell = &data["processes"][1];
            assert_eq!(shell["priority"], -51);
            assert!(shell["processor"].is_null());
            assert!(shell["uid"].is_null());
            assert_eq!(shell["command"], "sh");
        }
        let legacy = sampler.sample(RAW).unwrap();
        for key in [
            "nice",
            "priority",
            "pgid",
            "processor",
            "minflt",
            "majflt",
            "uid",
        ] {
            assert_eq!(legacy["processes"][0].get(key), Some(&Value::Null));
        }
    }

    #[test]
    fn process_arguments_mask_client_credentials_at_argument_boundaries() {
        for input in [
            "/usr/bin/curl\t--user\tdemo:TEST_ONLY",
            "/usr/bin/curl\t--user=demo:TEST_ONLY",
            "curl\t-u\tdemo:TEST_ONLY",
            "curl\t-uuser:TEST_ONLY",
            "curl\t-sSu\tuser:TEST_ONLY with spaces",
            "curl\t-Udemo:TEST_ONLY",
            "sudo /usr/bin/curl --proxy-user demo:TEST_ONLY",
            "mysql\t-pTEST_ONLY",
            "/usr/bin/mysql\t-p\tTEST_ONLY",
            "mariadb --password=TEST_ONLY",
            "mysqldump --password2=TEST_ONLY",
            "sh\t-c\t/usr/bin/curl -u demo:TEST_ONLY https://example.com",
        ] {
            let result = display_command(input).unwrap();
            assert!(!result.contains("TEST_ONLY"), "{result}");
            assert!(result.contains("***"));
        }
        assert_eq!(
            display_command("ssh -p 2222 dev").unwrap(),
            "ssh -p 2222 dev"
        );
        assert_eq!(
            display_command("mysql -P3307 -uroot").unwrap(),
            "mysql -P3307 -uroot"
        );
    }

    #[test]
    fn process_headers_hide_values_and_keep_unrelated_arguments() {
        for header in [
            "-H\tCookie: session=TEST_ONLY",
            "--proxy-header\tProxy-Authorization: Basic TEST_ONLY",
            "--header\tx-API-key:TEST_ONLY",
            "-H\tX-Auth-Token: TEST_ONLY",
            "-HCookie: session=TEST_ONLY",
            "--header=X-Api-Key: TEST_ONLY",
            "--proxy-header=Proxy-Authorization: Basic TEST_ONLY",
        ] {
            let input = format!("curl\t{header}\t-H\tAccept: text/plain\t--silent");
            let result = display_command(&input).unwrap();
            assert!(!result.contains("TEST_ONLY"));
            assert!(result.ends_with(": *** -H Accept: text/plain --silent"));
        }
        assert_eq!(
            display_command("curl -H Cookie: session=TEST_ONLY").as_deref(),
            Some("curl -H Cookie: ***")
        );
        assert_eq!(
            display_command("app\t--aws.access_KEY=TEST_ONLY\t--monkey\t中文").as_deref(),
            Some("app --aws.access_KEY=*** --monkey 中文")
        );
    }

    #[test]
    fn argument_display_is_bounded_and_masks_common_secrets() {
        assert_eq!(display_command(""), None);
        assert_eq!(display_command("  \t\0"), None);
        assert_eq!(
            display_command("node --password=hidden --API_KEY secret --port 80").unwrap(),
            "node --password=*** --API_KEY *** --port 80"
        );
        assert_eq!(
            display_command("client\0redis://user:pass@example.org\0--client-secret\0two words\0")
                .unwrap(),
            "client redis://***@example.org --client-secret ***"
        );
        assert_eq!(
            display_command("sh\t-c\techo --token secret").unwrap(),
            "sh -c ***"
        );
        assert_eq!(
            display_command("curl\t-H\tAuthorization: Bearer secret").unwrap(),
            "curl -H Authorization: ***"
        );
        let clipped = display_command(&"中".repeat(5000)).unwrap();
        assert!(clipped.ends_with('…') && clipped.len() <= 4099);
    }

    #[test]
    fn initial_snapshot() {
        let v = Sampler::default()
            .sample(&RAW.replace('\n', "\r\n"))
            .unwrap();
        assert_eq!(v["load"], json!([0.1, 1.0, 2.0]));
        assert_eq!(v["cores"], 2);
        assert_eq!(v["cpu"], 0.0);
        assert_eq!(v["memory"]["used"], 42400 * 1024);
        assert_eq!(v["swap"]["used"], 512 * 1024);
        assert_eq!(v["disks"][0]["free"], 400 * 1024);
        assert_eq!(v["disks"][1]["path"], "/mnt/a  b");
        assert_eq!(v["nets"][0]["txTotal"], 2000);
        assert_eq!(v["nets"][1]["name"], "lo");
        assert_eq!(v["processes"][0]["command"], "my (worker)");
        assert_eq!(v["processes"][0]["mem"], 1.0);
        assert_eq!(v["processes"][0]["rss"], 1048576);
        assert_eq!(v["processes"][0]["time"], 0.5);
    }

    #[test]
    fn deltas_use_remote_clock_and_survive_truncated_frame() {
        let mut sampler = Sampler::default();
        sampler.sample(RAW).unwrap();
        let newer = RAW
            .replace("10.50", "12.50")
            .replace("100 0 100 1800 10 0 0 0 90", "200 0 100 2050 60 0 0 0 190")
            .replace("eth0: 1000", "eth0: 3000")
            .replace("0 2000 0", "0 2500 0")
            .replace("500 20 30", "500 270 80")
            .replace("321 10 40", "321 1100 10");
        assert!(
            sampler
                .sample(newer.split("[end]").next().unwrap())
                .is_err()
        );
        let v = sampler.sample(&newer).unwrap();
        assert_eq!(v["cpu"], 25.0);
        assert_eq!(v["nets"][0]["rx"], 1000.0);
        assert_eq!(v["nets"][0]["tx"], 250.0);
        assert_eq!(v["processes"][0]["cpu"], 150.0);
        assert_eq!(v["processes"][1]["cpu"], 12.5);
    }

    #[test]
    fn resets_and_legacy_kernel() {
        let mut sampler = Sampler::default();
        assert!(sampler.sample("sh: cat: not found").is_err());
        sampler.sample(RAW).unwrap();
        let reset = RAW
            .replace("10.50", "11.50")
            .replace("eth0: 1000", "eth0: 1")
            .replace(
                "MemAvailable: 60000 kB",
                "MemFree: 100 kB\nCached: 200 kB\nShmem: 50 kB",
            );
        let v = sampler.sample(&reset).unwrap();
        assert_eq!(v["memory"]["used"], (102400 - 250) * 1024);
        assert_eq!(v["nets"][0]["rx"], 0.0);
        let reboot = RAW
            .replace("10.50", "50.00")
            .replace("1700000000", "1700000050");
        assert_eq!(sampler.sample(&reboot).unwrap()["nets"][0]["rx"], 0.0);
    }
}
