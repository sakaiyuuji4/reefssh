//! Optional Linux service managers. Each request uses its own SSH exec channel.
//! Only normalized, displayable fields leave the server, as one JSON object per line.
use anyhow::{Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;

// No implicit daemon start on an idle account. The socket and PID checks also
// cover stale state after a reboot. Do not read the daemon's environment.
const PM2: &str = r#"command -v pm2 >/dev/null 2>&1 || exit 127
command -v node >/dev/null 2>&1 || exit 126
pm_home=${PM2_HOME:-"$HOME/.pm2"}
[ -S "$pm_home/rpc.sock" ] && [ -r "$pm_home/pm2.pid" ] || exit 70
pid=
IFS= read -r pid < "$pm_home/pm2.pid" || [ -n "$pid" ] || exit 70
case "$pid" in ""|0*|*[!0-9]*) exit 70 ;; esac
kill -0 "$pid" 2>/dev/null || exit 70

pm_rows() {
    (pm2 jlist </dev/null 2>/dev/null && printf '\n__OK__') | node -e '
try {
    const raw = require("fs").readFileSync(0, "utf8");
    if (!raw.endsWith("\n__OK__")) process.exit(72);
    const rows = JSON.parse(raw.slice(0, -7));
    if (!Array.isArray(rows)) process.exit(72);
    const [action, id, expected] = process.argv.slice(1);
    if (action !== "list") {
        const matching = rows.filter(p => String(p.pm_id) === id);
        if (matching.length !== 1 ||
            matching[0].name !== Buffer.from(expected, "base64").toString("utf8")) {
            process.exit(71);
        }
        if (action === "start" && !["stopped", "errored"].includes(matching[0].pm2_env.status)) {
            process.exit(71);
        }
    } else {
        const now = Date.now();
        const text = v => typeof v === "string" ? v : "";
        const n = v => Number.isFinite(v) && v >= 0 ? v : 0;
        for (const p of rows) {
            const e = p.pm2_env || {}, m = p.monit || {};
            const since = n(e.pm_uptime);
            process.stdout.write(JSON.stringify({
                id: String(p.pm_id), name: text(p.name), state: text(e.status),
                detail: text(e.exec_mode), image: text(e.pm_exec_path), pid: n(p.pid),
                cpu: n(m.cpu), rss: n(m.memory), restarts: n(e.restart_time),
                uptime: since && e.status === "online" ? Math.max(0, Math.floor((now-since)/1000)) : 0
            }) + "\n");
        }
    }
} catch (_) { process.exit(72); }
' "$@" 2>/dev/null
}
"#;

const DOCKER: &str = r#"command -v docker >/dev/null 2>&1 || exit 127
docker_rows() {
    docker ps -a --no-trunc --format '{"id":{{json .ID}},"name":{{json .Names}},"state":{{json .State}},"detail":{{json .Status}},"image":{{json .Image}},"ports":{{json .Ports}}}' </dev/null 2>/dev/null
}
"#;

fn valid_id(tool: &str, id: &str) -> bool {
    match tool {
        "pm2" => id.parse::<u32>().is_ok_and(|n| n.to_string() == id),
        "docker" => id.len() == 64 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
        _ => false,
    }
}

fn valid_name(tool: &str, name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 1024
        && !name.chars().any(char::is_control)
        && (tool != "docker"
            || (name.as_bytes()[0].is_ascii_alphanumeric()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))))
}

pub fn script(tool: &str, action: &str, target: &str, name: &str) -> Result<String> {
    let (setup, list) = match tool {
        "pm2" => (PM2, "pm_rows list"),
        "docker" => (DOCKER, "docker_rows"),
        _ => bail!("未知组件"),
    };
    ensure!(
        matches!(action, "list" | "start" | "stop" | "restart"),
        "未知组件操作"
    );
    let mut out = format!("# REEF_COMPONENT {tool} {action}\n{setup}");
    if action == "list" {
        out.push_str(&format!("{list} || exit 72\n"));
        return Ok(out);
    }
    ensure!(valid_id(tool, target), "组件 ID 无效，请刷新列表");
    ensure!(valid_name(tool, name), "组件名称无效，请刷新列表");
    if tool == "pm2" {
        // Never pass a script name to PM2. Restart by numeric ID also starts
        // stopped entries, without interpreting the ID as a filesystem path.
        let verb = if action == "stop" { "stop" } else { "restart" };
        let expected = STANDARD.encode(name);
        out.push_str(&format!(
            "pm_rows {action} {target} '{expected}' || exit $?\npm2 {verb} {target} </dev/null >/dev/null 2>&1 || exit 73\n"
        ));
    } else {
        // Compare both full ID and current name. POSIX printf decodes octal
        // bytes without interpolating a name into shell source.
        use std::fmt::Write;
        let mut encoded = String::new();
        for byte in name.bytes() {
            write!(encoded, "\\0{byte:03o}")?;
        }
        out.push_str(&format!(
            "actual=$(docker inspect --type container --format '{{{{.Id}}}} {{{{.Name}}}}' {target} </dev/null 2>/dev/null) || exit 71\n\
             expected=$(printf '%b' '{encoded}')\n\
             [ \"$actual\" = \"{target} /$expected\" ] || exit 71\n\
             docker {action} {target} </dev/null >/dev/null 2>&1 || exit 73\n"
        ));
    }
    out.push_str(&format!("{list} || exit 74\n"));
    Ok(out)
}

#[derive(Deserialize)]
struct Row {
    id: String,
    name: String,
    state: String,
    detail: String,
    image: String,
    ports: Option<String>,
    pid: Option<u32>,
    cpu: Option<f64>,
    rss: Option<u64>,
    restarts: Option<u64>,
    uptime: Option<u64>,
}

pub fn parse(tool: &str, stdout: &[u8]) -> Result<Vec<Value>> {
    ensure!(matches!(tool, "docker" | "pm2"), "未知组件");
    let mut rows = Vec::new();
    let mut seen = HashSet::new();
    for line in stdout.split(|b| *b == b'\n') {
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        // Neither errors nor replies should include any unexpected raw fields.
        let r: Row =
            serde_json::from_slice(line).map_err(|_| anyhow::anyhow!("组件列表格式异常"))?;
        ensure!(
            valid_id(tool, &r.id) && valid_name(tool, &r.name) && seen.insert(r.id.clone()),
            "组件标识异常，请刷新列表"
        );
        let mut row =
            json!({"id":r.id, "name":r.name, "state":r.state, "image":r.image, "detail":r.detail});
        if tool == "docker" {
            row["ports"] = json!(r.ports.unwrap_or_default());
        } else {
            row["pid"] = json!(r.pid.unwrap_or_default());
            row["cpu"] = json!(r.cpu.unwrap_or_default().max(0.));
            row["rss"] = json!(r.rss.unwrap_or_default());
            row["restarts"] = json!(r.restarts.unwrap_or_default());
            row["uptime"] = json!(r.uptime.unwrap_or_default());
        }
        rows.push(row);
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROW: &str = r#"{"id":"0","name":"网页","state":"online","detail":"fork_mode","image":"/srv/app.js","pid":55,"cpu":1.2,"rss":88000,"restarts":3,"uptime":824,"unexpected":"private"}"#;

    #[test]
    fn lists_are_read_only_and_project_only_allowed_fields() {
        let pm = script("pm2", "list", "", "").unwrap();
        assert!(pm.starts_with("# REEF_COMPONENT pm2 list\n"));
        assert!(pm.contains("pm2.pid") && pm.contains("rpc.sock"));
        assert!(!pm.contains("pm2 restart") && !pm.contains("pm2 start"));
        assert!(!pm.contains("process.env"));
        let docker = script("docker", "list", "", "").unwrap();
        assert!(docker.contains("docker ps -a --no-trunc --format"));
        assert!(!docker.contains(".Command") && !docker.contains(".Labels"));
        assert!(parse("docker", b"").unwrap().is_empty());
        let rows = parse("pm2", format!("{ROW}\r\n").as_bytes()).unwrap();
        assert_eq!(rows[0]["name"], "网页");
        assert_eq!(rows[0]["pid"], 55);
        assert_eq!(rows[0]["cpu"], 1.2);
        assert_eq!(rows[0]["rss"], 88000);
        assert_eq!(rows[0]["uptime"], 824);
        assert_eq!(rows[0]["restarts"], 3);
        assert!(rows[0].get("unexpected").is_none());
        assert!(rows[0].get("ports").is_none());
        let id = "a9".repeat(32);
        let row = json!({
            "id":id, "name":"frontend.1", "state":"running", "detail":"Up 2 hours",
            "image":"nginx:alpine", "ports":"0.0.0.0:8080->80/tcp", "pid":123
        });
        let rows = parse("docker", row.to_string().as_bytes()).unwrap();
        assert_eq!(rows[0]["id"], id);
        assert_eq!(rows[0]["ports"], row["ports"]);
        assert!(rows[0].get("pid").is_none());
    }

    #[test]
    fn invalid_targets_or_ambiguous_rows_are_rejected() {
        assert!(script("other", "list", "", "").is_err());
        assert!(script("pm2", "delete", "0", "api").is_err());
        for id in ["", "00", "42 ", "-1", "+1", "all", "2;3", "4294967296"] {
            assert!(script("pm2", "restart", id, "api").is_err());
        }
        for id in ["a".repeat(12), "x".repeat(64), "a".repeat(65)] {
            assert!(script("docker", "restart", &id, "api").is_err());
        }
        assert!(script("pm2", "stop", "1", "").is_err());
        assert!(script("docker", "stop", &"a".repeat(64), "bad container").is_err());
        assert!(parse("pm2", format!("{ROW}\n{ROW}").as_bytes()).is_err());
        assert!(parse("docker", ROW.as_bytes()).is_err());
        assert!(
            !parse("pm2", b"private raw log")
                .unwrap_err()
                .to_string()
                .contains("private")
        );
    }

    #[test]
    fn mutations_verify_identity_before_execution_and_refresh_afterwards() {
        let name = "Alice's 项目 (一) $main";
        let id = "af".repeat(32);
        for action in ["start", "stop", "restart"] {
            let pm = script("pm2", action, "list", name);
            assert!(pm.is_err());
            let pm = script("pm2", action, "15", name).unwrap();
            assert!(!pm.contains(name));
            let check = pm.find(&STANDARD.encode(name)).unwrap();
            let verb = if action == "stop" { "stop" } else { "restart" };
            let change = pm.find(&format!("pm2 {verb} 15 ")).unwrap();
            assert!(check < change && change < pm.rfind("pm_rows list").unwrap());
            let docker = script("docker", action, &id, "api-v2").unwrap();
            assert!(docker.contains("{{.Id}} {{.Name}}"));
            assert!(!docker.contains("api-v2"));
            let change = docker.find(&format!("docker {action} {id} ")).unwrap();
            assert!(docker.find("docker inspect").unwrap() < change);
            assert!(change < docker.rfind("docker_rows || exit 74").unwrap());
        }
    }
}
