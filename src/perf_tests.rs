//! Offline measurements for tests/performance.cjs. Nothing here is built into
//! the application. No connection, credentials or system process data needed.
use crate::metrics::{self, Sampler};
use serde_json::{Value, json};
use std::{fmt::Write, time::Instant};

fn sample_text(mode: &str, rows: usize, frame: usize) -> String {
    if mode == "background" || mode == "low" {
        return "__REEFSSH_LOAD__ 0.21 0.38 0.49\n".into();
    }
    let mut out = format!(
        "__RUST_SSH_METRICS_V1__\ntime {} 0.21 0.38 0.49 100 4096\ncpu {} 0 1000 {} 10 0 0 0\n\
         cores 4\nbtime 1700000000\nMemTotal: 8192000 kB\nMemAvailable: 5931000 kB\n\
         SwapTotal: 1024000 kB\nSwapFree: 1000000 kB\n[net]\n\
         eth0: {} 0 0 0 0 0 0 0 {} 0 0 0 0 0 0 0\n[df]\n",
        123456 + frame * 2,
        5000 + frame * 80,
        10000 + frame * 720,
        400000 + 1024 * frame,
        600000 + 2048 * frame
    );
    if mode == "network" {
        out.push_str("[proc]\n[end]\n");
        return out;
    }
    out.push_str("/dev/root 4096000 1024000 3072000 25% /\n");
    let summary = mode == "summary";
    out.push_str(if summary { "[proc]\n" } else { "[proc3]\n" });
    for i in 0..rows {
        let pid = 10000 + i;
        let start = 1000000 + i;
        let rss = 1000 + i * 331 % 9000;
        let user_ticks = 1000 + frame * (i % 13);
        let command = i * 49 % 1000;
        if summary {
            writeln!(
                out,
                "{pid} {start} {user_ticks} 123 {rss} ? S worker-{command:03}"
            )
            .unwrap();
        } else {
            writeln!(out, "{pid} {start} {user_ticks} 123 {rss} app S 1 3 67108864 0 20 42 2 123 0 1000 worker-{command:03}").unwrap();
        }
    }
    if mode == "detail" {
        out.push_str("[cmdline]\n");
        for i in 0..rows {
            writeln!(
                out,
                "{} {} /usr/bin/worker\t--config\t/etc/example.toml\t--pool\t{}",
                10000 + i,
                1000000 + i,
                i % 17
            )
            .unwrap();
        }
    }
    out.push_str("[end]\n");
    out
}

fn event(sampler: &mut Sampler, mode: &str, raw: &[u8], frame: usize) -> Value {
    let mut result = if matches!(mode, "low" | "background") {
        json!({"type":"lightMetrics","load":metrics::light_load(raw).unwrap(),"latency":15})
    } else {
        let text = String::from_utf8_lossy(raw);
        let mut data = if matches!(mode, "summary" | "network") {
            sampler.summary(&text).unwrap()
        } else {
            sampler.sample(&text).unwrap()
        };
        data["latency"] = json!(15);
        let mut result = json!({"type":"metrics"});
        result["data"] = data;
        result
    };
    result["id"] = json!(1);
    result["frame"] = json!(frame);
    result["monitor"] = json!(if mode == "detail" { "full" } else { mode });
    result
}

fn encode(data: &Value) -> String {
    // Same double encoding as the main application event handler.
    let s = serde_json::to_string(&data.to_string()).unwrap();
    format!("window.receive(JSON.parse({s}))")
}

// Query this test process alone after the timed loop. The Windows peak
// includes the test runner, allocator and synthetic input buffers.
fn peak_working_set() -> Option<u64> {
    #[cfg(windows)]
    {
        use std::{os::windows::process::CommandExt, path::PathBuf, process};
        let ps = PathBuf::from(std::env::var_os("SystemRoot")?)
            .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        let output = process::Command::new(ps)
            .args(["-NoProfile", "-NonInteractive", "-Command"])
            .arg(format!(
                "(Get-Process -Id {}).PeakWorkingSet64",
                process::id()
            ))
            .creation_flags(0x08000000)
            .output()
            .ok()?;
        String::from_utf8(output.stdout).ok()?.trim().parse().ok()
    }
    #[cfg(not(windows))]
    None
}

#[test]
fn monitor_payloads() {
    let selected = std::env::var("REEF_MONITOR_BENCH").ok();
    let mut modes = vec![
        ("summary", 128),
        ("full", 128),
        ("detail", 128),
        ("network", 0),
        ("background", 0),
        ("low", 0),
    ];
    if let Some(arg) = &selected {
        let (mode, n) = arg.split_once(':').unwrap();
        assert!(modes.iter().any(|(m, _)| *m == mode));
        let rows = n.parse::<usize>().unwrap();
        assert!(rows <= 10000);
        modes = vec![(mode, rows)];
    }
    for (mode, rows) in modes {
        let mut sampler = Sampler::default();
        let rounds = if selected.is_some() { 11 } else { 1 };
        // Warm up the counters so CPU and network deltas can be computed.
        let first = sample_text(mode, rows, 0);
        let warmup = event(&mut sampler, mode, first.as_bytes(), 1);
        std::hint::black_box(encode(&warmup));
        drop((first, warmup));
        let mut times = Vec::new();
        let mut bytes = Vec::new();
        let mut ipc = Vec::new();
        let mut displayed = 0;
        for frame in 1..=rounds {
            let raw = sample_text(mode, rows, frame);
            let start = Instant::now();
            let data = event(&mut sampler, mode, raw.as_bytes(), frame + 1);
            let payload = encode(&data);
            times.push(start.elapsed().as_nanos() as u64);
            bytes.push(raw.len());
            ipc.push(payload.len());
            if let Some(items) = data["data"]["processes"].as_array() {
                displayed = items.len();
                assert_eq!(data["data"]["processCount"], rows);
                if mode == "summary" {
                    assert!(displayed > 0 && displayed <= 42);
                    assert!(items.iter().all(|p| p.get("cmdline").is_none()));
                } else {
                    assert_eq!(displayed, rows);
                }
            } else {
                assert!(matches!(mode, "low" | "background"));
            }
        }
        if selected.is_some() {
            bytes.sort_unstable();
            times.sort_unstable();
            ipc.sort_unstable();
            let mid = rounds / 2;
            let stats = json!({"mode":mode,"processes":rows,"returned":displayed,
                "rounds":rounds,"raw_bytes":bytes[mid],"ipc_bytes":ipc[mid],
                "peak_working_set_bytes":peak_working_set(),
                "median_us":times[mid] as f64/1e3,"max_us":times[rounds-1] as f64/1e3});
            println!("REEF_BENCH {stats}");
        }
    }
}
