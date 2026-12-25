//! The stage 2 exit measurement (T2-09): one command that runs the load
//! run and the one-region capacity ladder and writes a report.
//!
//! ```text
//! cargo run -p client --release --bin stage2-exit
//! ```
//!
//! How to run and read it: `docs/research/stage-2-exit-harness.md`.
//!
//! The load run starts the server as a second process of this binary
//! (`serve`), so tick times, memory and CPU time are the server's alone, and
//! tells it where the measured window begins and ends. The capacity ladder
//! runs the server's `region_load` example through cargo.

use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitCode, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use clap::{Parser, Subcommand};
use client::bots::{BotConfig, Report, run};
use server::metrics::{Percentiles, Process};

/// The exit criterion (roadmap, stage 2).
const EXIT_BOTS: usize = 200;
const EXIT_CORES: usize = 8;
const MAX_TICK_P99_MS: f64 = 25.0;
const MAX_KBIT: f64 = 50.0;
const MAX_NEARBY: usize = 20;
/// Below this the bot loop did not keep up and the server was under-loaded.
const MIN_BOT_TICK_RATE: f64 = 19.0;
/// The prefix of the server process's protocol lines.
const TAG: &str = "exit-server:";
const SEED: u64 = 7;
/// A quarter of the bots' group spacing (400 blocks).
const ARRIVED: f64 = 100.0;

#[derive(Parser, Debug)]
#[command(about = "Stage 2 exit measurement (T2-09)")]
struct Args {
    #[command(subcommand)]
    command: Option<Sub>,
    /// Bots in the load run (the exit criterion needs 200).
    #[arg(long, default_value_t = EXIT_BOTS)]
    count: usize,
    /// Groups of bots, far apart (at most 20 bots per group for the exit run).
    #[arg(long, default_value_t = 10)]
    groups: usize,
    /// Weights of walking, flying and building bots.
    #[arg(long, default_value = "8,0,2")]
    mix: String,
    /// Seconds after the last join before measuring (the groups travel).
    #[arg(long, default_value_t = 200)]
    warmup: u64,
    /// Measured seconds of each load run.
    #[arg(long, default_value_t = 120)]
    seconds: u64,
    /// Load runs (0 skips them).
    #[arg(long, default_value_t = 3)]
    runs: usize,
    /// Player counts for the one-region capacity ladder; it stops at the
    /// first count over the tick budget. `none` skips it.
    #[arg(long, default_value = "100,200,300,400,600")]
    capacity: String,
    /// Measured seconds of each capacity step.
    #[arg(long, default_value_t = 30)]
    capacity_seconds: u64,
    /// The report folder (default: `docs/research/stage-2-exit-<UTC date>`).
    #[arg(long, value_name = "DIR")]
    out: Option<PathBuf>,
    /// Columns the server generates voxel LOD sections ahead (default: the
    /// server's own; 0 turns it off, to see its share of the traffic).
    #[arg(long, value_name = "COLUMNS")]
    lod_ahead: Option<i32>,
    /// A note on the machine for the report (e.g. "desktop, idle" or "VM").
    #[arg(long, default_value = "")]
    label: String,
}

#[derive(Subcommand, Debug)]
enum Sub {
    /// The server process of a load run (started by the harness itself).
    Serve {
        /// The world folder.
        #[arg(long)]
        world: PathBuf,
        #[arg(long)]
        lod_ahead: Option<i32>,
    },
}

/// The server's numbers over the measured window.
#[derive(Clone, Debug, Default, PartialEq)]
struct Window {
    ticks: usize,
    p50: f64,
    p95: f64,
    p99: f64,
    max: f64,
    /// Fewest players seen in a tick of the window.
    players_min: u32,
    regions: u32,
    idle_mb: u64,
    memory_mb: u64,
    /// Average cores in use during the window (Linux only).
    cores: Option<f64>,
}

impl Window {
    fn line(&self) -> String {
        format!(
            "{TAG} window {} {} {} {} {} {} {} {} {} {}",
            self.ticks,
            self.p50,
            self.p95,
            self.p99,
            self.max,
            self.players_min,
            self.regions,
            self.idle_mb,
            self.memory_mb,
            self.cores.unwrap_or(-1.0)
        )
    }

    fn parse(line: &str) -> Option<Self> {
        let f: Vec<&str> = line
            .strip_prefix(TAG)?
            .trim()
            .strip_prefix("window")?
            .split_whitespace()
            .collect();
        let n = |i: usize| f.get(i)?.parse::<f64>().ok();
        Some(Self {
            ticks: n(0)? as usize,
            p50: n(1)?,
            p95: n(2)?,
            p99: n(3)?,
            max: n(4)?,
            players_min: n(5)? as u32,
            regions: n(6)? as u32,
            idle_mb: n(7)? as u64,
            memory_mb: n(8)? as u64,
            cores: n(9).filter(|c| *c >= 0.0),
        })
    }
}

/// One load run.
#[derive(Clone, Debug)]
struct LoadRun {
    server: Window,
    bots: Report,
}

impl LoadRun {
    /// Bots that received no column while measuring: the criterion's steady
    /// state is "no chunk streaming".
    fn steady(&self) -> Vec<f64> {
        let mut v: Vec<f64> = self
            .bots
            .bots
            .iter()
            .filter(|b| b.error.is_none() && b.columns == 0)
            .map(|b| b.rx_wire_kbit)
            .collect();
        v.sort_by(f64::total_cmp);
        v
    }

    fn over_bots(&self, f: impl Fn(&client::bots::BotReport) -> f64) -> Vec<f64> {
        let mut v: Vec<f64> = self
            .bots
            .bots
            .iter()
            .filter(|b| b.error.is_none())
            .map(f)
            .collect();
        v.sort_by(f64::total_cmp);
        v
    }
}

/// Nearest-rank percentile of a sorted list (0 when empty).
fn pct(v: &[f64], p: f64) -> f64 {
    v.get(((v.len().saturating_sub(1)) as f64 * p).round() as usize)
        .copied()
        .unwrap_or(0.0)
}

/// One line of the criteria table.
#[derive(Debug, PartialEq)]
struct Check {
    what: String,
    worst: String,
    pass: bool,
}

/// The criteria over all load runs (the worst run counts).
fn checks(runs: &[LoadRun], count: usize) -> Vec<Check> {
    // Homes are a spacing apart: within a quarter of it, two groups stay
    // more than half a spacing from each other.
    let worst = |f: &dyn Fn(&LoadRun) -> f64| runs.iter().map(f).fold(0.0, f64::max);
    let failed = worst(&|r| {
        let stopped = r.bots.bots.iter().filter(|b| b.error.is_some()).count();
        (r.bots.join_errors.len() + stopped) as f64
    });
    let players = runs.iter().map(|r| r.server.players_min).min().unwrap_or(0);
    let p99 = worst(&|r| r.server.p99);
    let wire = worst(&|r| pct(&r.steady(), 1.0));
    // Too few bots without streaming say nothing about the steady state.
    let steady = runs
        .iter()
        .map(|r| r.steady().len() * 100 / r.bots.bots.len().max(1))
        .min()
        .unwrap_or(0);
    let nearby = worst(&|r| pct(&r.over_bots(|b| b.others as f64), 1.0));
    let away = worst(&|r| pct(&r.over_bots(|b| b.from_home), 1.0));
    let rate = runs
        .iter()
        .map(|r| r.bots.tick_rate)
        .fold(f64::INFINITY, f64::min);
    let check = |what: String, worst: String, pass: bool| Check { what, worst, pass };
    vec![
        check(
            "every bot joined and stayed".into(),
            format!("{failed:.0} failed"),
            failed == 0.0,
        ),
        check(
            format!("{count} players in every measured tick"),
            format!("{players}"),
            players as usize >= count,
        ),
        check(
            format!("server tick p99 <= {MAX_TICK_P99_MS} ms"),
            format!("{p99:.2} ms"),
            p99 <= MAX_TICK_P99_MS,
        ),
        check(
            format!(
                "received per player <= {MAX_KBIT} kbit/s in steady state (with UDP/IP headers)"
            ),
            format!("{wire:.1} kbit/s (busiest of the {steady}% of bots without chunk streaming)"),
            steady >= 50 && wire <= MAX_KBIT,
        ),
        check(
            format!("<= {MAX_NEARBY} other players and entities in view"),
            format!("{nearby:.0}"),
            nearby <= MAX_NEARBY as f64,
        ),
        check(
            format!("groups apart (every bot within {ARRIVED:.0} blocks of its home)"),
            format!("{away:.0} blocks"),
            away <= ARRIVED,
        ),
        check(
            format!("bot loop kept up (>= {MIN_BOT_TICK_RATE} ticks/s)"),
            format!("{rate:.1}/s"),
            rate >= MIN_BOT_TICK_RATE,
        ),
    ]
}

/// One step of the capacity ladder.
#[derive(Clone, Debug, PartialEq)]
struct Step {
    players: usize,
    p50: f64,
    p99: f64,
}

/// The `tick:` line of the `region_load` example's output.
fn parse_tick_line(output: &str) -> Option<(f64, f64)> {
    let line = output
        .lines()
        .find(|l| l.trim_start().starts_with("tick:"))?;
    let value = |key: &str| {
        line.split(key)
            .nth(1)?
            .split_whitespace()
            .next()?
            .parse::<f64>()
            .ok()
    };
    Some((value("p50 ")?, value("p99 ")?))
}

fn capacity_text(steps: &[Step]) -> String {
    let ok = steps.iter().take_while(|s| s.p99 <= MAX_TICK_P99_MS).last();
    let over = steps.iter().find(|s| s.p99 > MAX_TICK_P99_MS);
    match (ok, over) {
        (Some(a), Some(b)) => format!(
            "between {} and {} players (p99 {:.2} and {:.2} ms)",
            a.players, b.players, a.p99, b.p99
        ),
        (Some(a), None) => format!("at least {} players (p99 {:.2} ms)", a.players, a.p99),
        (None, Some(b)) => format!("below {} players (p99 {:.2} ms)", b.players, b.p99),
        (None, None) => "not measured".into(),
    }
}

/// `YYYY-MM-DD` of a Unix time (UTC).
fn date(unix: u64) -> String {
    // Howard Hinnant's civil-from-days algorithm.
    let z = (unix / 86_400) as i64 + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// The workspace root (the harness is run from a source checkout).
fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// A folder that does not exist yet: `base`, else `base-2`, `base-3`, …
fn fresh(base: &Path) -> PathBuf {
    let mut dir = base.to_path_buf();
    let mut n = 1;
    while dir.exists() {
        n += 1;
        let mut name = base.as_os_str().to_owned();
        name.push(format!("-{n}"));
        dir = PathBuf::from(name);
    }
    dir
}

fn command_output(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program)
        .args(args)
        .current_dir(root())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn cpu_model() -> String {
    std::fs::read_to_string("/proc/cpuinfo")
        .ok()
        .and_then(|s| {
            let line = s.lines().find(|l| l.starts_with("model name"))?;
            Some(line.split(':').nth(1)?.trim().to_owned())
        })
        // Windows.
        .or_else(|| std::env::var("PROCESSOR_IDENTIFIER").ok())
        .unwrap_or_else(|| "unknown CPU".into())
}

fn cores() -> usize {
    std::thread::available_parallelism().map_or(0, |n| n.get())
}

fn serve(world_dir: PathBuf, lod_ahead: Option<i32>) -> Result<(), String> {
    let data = world::modset::source_build(world::modset::DEFAULT_BUILD)
        .map_err(|e| format!("build: {e}"))?;
    let mut config = server::ServerConfig::new(
        "127.0.0.1:0".parse().map_err(|e| format!("address: {e}"))?,
        auth::AdmissionPolicy {
            allow_offline: true,
        },
        world_dir,
        data,
    );
    config.seed = Some(SEED);
    if let Some(columns) = lod_ahead {
        config.voxel_lod_ahead = columns;
    }
    let server = server::Server::start(config).map_err(|e| format!("server: {e}"))?;
    let log = server.tick_log();
    let mb = |m: Option<u64>| m.map_or(0, |m| m / (1 << 20));
    let idle_mb = mb(Process::now().memory);
    println!("{TAG} ready {}", server.local_addr());
    let mut from = 0;
    let mut cpu_from = None;
    let mut since = std::time::Instant::now();
    for line in std::io::stdin().lock().lines() {
        match line.map_err(|e| e.to_string())?.trim() {
            "start" => {
                from = log.count();
                cpu_from = Process::now().cpu;
                since = std::time::Instant::now();
            }
            "end" => {
                let ticks = log.since(from);
                let times: Vec<Duration> = ticks.iter().map(|t| t.0).collect();
                let p = Percentiles::of(&times);
                let now = Process::now();
                let ms = |d: Duration| d.as_secs_f64() * 1e3;
                let window = Window {
                    ticks: p.count,
                    p50: ms(p.p50),
                    p95: ms(p.p95),
                    p99: ms(p.p99),
                    max: ms(p.max),
                    players_min: ticks.iter().map(|t| t.1).min().unwrap_or(0),
                    regions: log.regions(),
                    idle_mb,
                    memory_mb: mb(now.memory),
                    cores: now.cpu.zip(cpu_from).map(|(b, a)| {
                        (b.saturating_sub(a)).as_secs_f64()
                            / since.elapsed().as_secs_f64().max(1e-9)
                    }),
                };
                println!("{}", window.line());
            }
            "stop" => break,
            _ => {}
        }
    }
    server.shutdown();
    Ok(())
}

/// The server process of one load run.
struct ServerProcess {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl ServerProcess {
    fn start(world: &Path, lod_ahead: Option<i32>) -> Result<(Self, std::net::SocketAddr), String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let mut command = Command::new(exe);
        command.arg("serve").arg("--world").arg(world);
        if let Some(columns) = lod_ahead {
            command.arg(format!("--lod-ahead={columns}"));
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| format!("starting the server process: {e}"))?;
        let (Some(input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
            return Err("server process without pipes".into());
        };
        let mut server = Self {
            child,
            input,
            output: BufReader::new(output),
        };
        let line = server.read("ready")?;
        let addr = line
            .split_whitespace()
            .last()
            .and_then(|a| a.parse().ok())
            .ok_or_else(|| format!("bad address line: {line}"))?;
        Ok((server, addr))
    }

    fn send(&mut self, command: &str) {
        // A dead server shows up in the next `read`.
        let _ = writeln!(self.input, "{command}").and_then(|()| self.input.flush());
    }

    /// The next protocol line of the given kind.
    fn read(&mut self, kind: &str) -> Result<String, String> {
        let want = format!("{TAG} {kind}");
        loop {
            let mut line = String::new();
            match self.output.read_line(&mut line) {
                Ok(0) => return Err("the server process stopped".into()),
                Ok(_) if line.starts_with(&want) => return Ok(line.trim().to_owned()),
                Ok(_) => print!("{line}"),
                Err(e) => return Err(e.to_string()),
            }
        }
    }
}

impl Drop for ServerProcess {
    fn drop(&mut self) {
        self.send("stop");
        let _ = self.child.wait();
    }
}

fn load_run(args: &Args, mix: [u32; 3], dir: &Path, n: usize) -> Result<LoadRun, String> {
    let data = world::modset::source_build(world::modset::DEFAULT_BUILD)
        .map_err(|e| format!("build: {e}"))?;
    let world = std::env::temp_dir().join(format!("stage2-exit-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&world);
    let (mut server, addr) = ServerProcess::start(&world, args.lod_ahead)?;
    let mut config = BotConfig::new(addr, args.count, data);
    config.mix = mix;
    config.groups = args.groups;
    config.warmup = Duration::from_secs(args.warmup);
    config.measure = Duration::from_secs(args.seconds);
    let mut started = false;
    let mut last = String::new();
    let mut calls = 0u32;
    let report = run(&config, |playing, phase| {
        if phase == "measuring" && !started {
            server.send("start");
            started = true;
        }
        if phase == "done" {
            server.send("end");
        }
        // A line when the phase changes and every 30 s.
        if phase != last || calls % 30 == 0 {
            println!("run {n}: {playing} playing ({phase})");
            last = phase.into();
        }
        calls += 1;
    });
    if report.measured.is_zero() {
        return Err(format!(
            "run {n} measured nothing: {:?}",
            report.join_errors
        ));
    }
    let window = Window::parse(&server.read("window")?).ok_or("bad window line from the server")?;
    drop(server);
    let _ = std::fs::remove_dir_all(&world);
    let write = |name: String, text: String| {
        std::fs::write(dir.join(&name), text).map_err(|e| format!("writing {name}: {e}"))
    };
    write(format!("run-{n}-bots.txt"), report.summary())?;
    write(format!("run-{n}-bots.csv"), report.csv())?;
    Ok(LoadRun {
        server: window,
        bots: report,
    })
}

/// Runs `region_load` with one cluster at growing player counts.
fn capacity(counts: &[usize], seconds: u64, dir: &Path) -> Result<Vec<Step>, String> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let mut steps = Vec::new();
    for &players in counts {
        println!("capacity: {players} players in one region");
        let out = Command::new(&cargo)
            .current_dir(root())
            .args(["run", "--release", "-p", "server", "--example"])
            .args(["region_load", "--", &players.to_string(), "1"])
            .arg(seconds.to_string())
            .stderr(Stdio::inherit())
            .output()
            .map_err(|e| format!("running cargo: {e}"))?;
        let text = String::from_utf8_lossy(&out.stdout);
        let name = format!("capacity-{players}.txt");
        std::fs::write(dir.join(&name), text.as_bytes())
            .map_err(|e| format!("writing {name}: {e}"))?;
        let Some((p50, p99)) = parse_tick_line(&text).filter(|_| out.status.success()) else {
            return Err(format!("region_load failed at {players} players"));
        };
        println!("capacity: {players} players: tick p50 {p50:.2} ms, p99 {p99:.2} ms");
        steps.push(Step { players, p50, p99 });
        if p99 > MAX_TICK_P99_MS {
            break;
        }
    }
    Ok(steps)
}

fn summary(args: &Args, runs: &[LoadRun], steps: &[Step], started: u64) -> String {
    let mut s = String::new();
    let commit = command_output("git", &["rev-parse", "--short", "HEAD"])
        .unwrap_or_else(|| "unknown".into());
    let dirty = command_output("git", &["status", "--porcelain", "--untracked-files=no"])
        .is_some_and(|t| !t.is_empty());
    let rustc = command_output("rustc", &["--version"]).unwrap_or_else(|| "unknown".into());
    let _ = writeln!(s, "# Stage 2 exit measurement, {}\n", date(started));
    let _ = writeln!(
        s,
        "- Machine: {}, {} logical CPUs, {} {}{}{}",
        cpu_model(),
        cores(),
        std::env::consts::OS,
        std::env::consts::ARCH,
        if args.label.is_empty() { "" } else { ", " },
        args.label
    );
    let _ = writeln!(
        s,
        "- Commit {commit}{}; {rustc}; {} build",
        if dirty { " (modified)" } else { "" },
        if cfg!(debug_assertions) {
            "DEBUG (numbers not usable)"
        } else {
            "release"
        }
    );
    let _ = writeln!(
        s,
        "- Load: {} bots, {} groups, mix walk,fly,build = {}, warm-up {} s, {} s measured, \
         {} run(s); server and bots are two processes on this machine, over loopback",
        args.count,
        args.groups,
        args.mix,
        args.warmup,
        args.seconds,
        runs.len()
    );
    let _ = writeln!(
        s,
        "- Server voxel LOD generation ahead: {}",
        args.lod_ahead
            .map_or("default".into(), |c| format!("{c} columns"))
    );
    if !runs.is_empty() {
        let checks = checks(runs, args.count);
        let passed = checks.iter().all(|c| c.pass);
        let exit_shape = args.count >= EXIT_BOTS
            && runs.len() >= 3
            && !cfg!(debug_assertions)
            && cores() >= EXIT_CORES;
        let verdict = match (exit_shape, passed) {
            (false, true) => "TRIAL (not the exit shape); every check passed",
            (false, false) => "TRIAL (not the exit shape); some checks failed",
            (true, true) => "PASS",
            (true, false) => "FAIL",
        };
        let _ = writeln!(s, "\n## Verdict: {verdict}\n");
        let _ = writeln!(
            s,
            "The exit shape is at least {EXIT_BOTS} bots, 3 runs, {EXIT_CORES} logical CPUs, a release build.\n"
        );
        let _ = writeln!(s, "| Check | Worst run | Result |\n| --- | --- | --- |");
        for c in &checks {
            let _ = writeln!(
                s,
                "| {} | {} | {} |",
                c.what,
                c.worst,
                if c.pass { "pass" } else { "FAIL" }
            );
        }
        let _ = writeln!(s, "\n## Load runs\n");
        let _ = writeln!(
            s,
            "| Run | Tick p50 / p95 / p99 / max, ms | Ticks | Regions | Received p50 / p95 / max, kbit/s (payload) \
             | With headers, max, all / without streaming | Sent p50, kbit/s | Columns while measuring, total | Server memory idle / end, MB \
             | Server cores | Bot memory, MB |"
        );
        let _ = writeln!(s, "|{}", " --- |".repeat(11));
        for (i, r) in runs.iter().enumerate() {
            let rx = r.over_bots(|b| b.rx_kbit);
            let w = &r.server;
            let _ = writeln!(
                s,
                "| {} | {:.2} / {:.2} / {:.2} / {:.2} | {} | {} | {:.1} / {:.1} / {:.1} | {:.1} / {:.1} | {:.1} \
                 | {} | {} / {} | {} | {} |",
                i + 1,
                w.p50,
                w.p95,
                w.p99,
                w.max,
                w.ticks,
                w.regions,
                pct(&rx, 0.5),
                pct(&rx, 0.95),
                pct(&rx, 1.0),
                pct(&r.over_bots(|b| b.rx_wire_kbit), 1.0),
                pct(&r.steady(), 1.0),
                pct(&r.over_bots(|b| b.tx_kbit), 0.5),
                r.bots.bots.iter().map(|b| b.columns).sum::<u64>(),
                w.idle_mb,
                w.memory_mb,
                w.cores.map_or("n/a".into(), |c| format!("{c:.2}")),
                r.bots.memory.map_or(0, |m| m / (1 << 20)),
            );
        }
    }
    if !steps.is_empty() {
        let _ = writeln!(s, "\n## Capacity of one region\n");
        let _ = writeln!(
            s,
            "`region_load`: all players in one region and in view of each other, walking; \
             no network; {} s per step, 1 run.\n",
            args.capacity_seconds
        );
        let _ = writeln!(
            s,
            "| Players | Tick p50, ms | Tick p99, ms |\n| --- | --- | --- |"
        );
        for st in steps {
            let _ = writeln!(s, "| {} | {:.2} | {:.2} |", st.players, st.p50, st.p99);
        }
        let _ = writeln!(
            s,
            "\nCapacity at p99 <= {MAX_TICK_P99_MS} ms: {}.",
            capacity_text(steps)
        );
    }
    s
}

fn measure(args: &Args) -> Result<(), String> {
    let mix: Vec<u32> = args
        .mix
        .split(',')
        .filter_map(|v| v.trim().parse().ok())
        .collect();
    let mix: [u32; 3] = mix
        .try_into()
        .map_err(|_| "--mix needs three numbers, e.g. 8,0,2")?;
    let counts: Vec<usize> = if args.capacity == "none" {
        Vec::new()
    } else {
        args.capacity
            .split(',')
            .map(|v| v.trim().parse().map_err(|e| format!("--capacity {v}: {e}")))
            .collect::<Result<_, _>>()?
    };
    let started = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let dir = match &args.out {
        Some(d) => d.clone(),
        None => fresh(&root().join(format!("docs/research/stage-2-exit-{}", date(started)))),
    };
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut runs = Vec::new();
    for n in 1..=args.runs {
        let r = load_run(args, mix, &dir, n)?;
        println!(
            "run {n}: tick p99 {:.2} ms, received max {:.1} kbit/s",
            r.server.p99,
            pct(&r.over_bots(|b| b.rx_kbit), 1.0)
        );
        runs.push(r);
    }
    // Written before the ladder too, so a failure there keeps the load runs.
    let path = dir.join("summary.md");
    let write = |text: &str| std::fs::write(&path, text).map_err(|e| format!("summary: {e}"));
    write(&summary(args, &runs, &[], started))?;
    let steps = capacity(&counts, args.capacity_seconds, &dir)?;
    let text = summary(args, &runs, &steps, started);
    write(&text)?;
    println!("\n{text}\nwritten to {}", dir.display());
    Ok(())
}

fn main() -> ExitCode {
    let args = Args::parse();
    let result = match &args.command {
        Some(Sub::Serve { world, lod_ahead }) => serve(world.clone(), *lod_ahead),
        None => measure(&args),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use client::bots::BotReport;

    use super::*;

    fn load_run(p99: f64, wire: f64) -> LoadRun {
        LoadRun {
            server: Window {
                p99,
                players_min: 2,
                ..Window::default()
            },
            bots: Report {
                bots: vec![
                    BotReport {
                        rx_wire_kbit: wire,
                        others: 1,
                        from_home: 10.0,
                        ..BotReport::default()
                    };
                    2
                ],
                tick_rate: 20.0,
                ..Report::default()
            },
        }
    }

    #[test]
    fn the_worst_run_decides() {
        let good = load_run(8.0, 30.0);
        assert!(
            checks(std::slice::from_ref(&good), 2)
                .iter()
                .all(|c| c.pass)
        );
        let bad = checks(&[good, load_run(26.0, 51.0)], 2);
        let failed: Vec<&str> = bad
            .iter()
            .filter(|c| !c.pass)
            .map(|c| c.what.as_str())
            .collect();
        assert_eq!(failed.len(), 2, "{failed:?}");
        assert!(failed[0].contains("tick p99") && failed[1].contains("kbit/s"));
    }

    #[test]
    fn server_window_survives_the_pipe() {
        let w = Window {
            ticks: 2400,
            p50: 4.125,
            p95: 6.0,
            p99: 7.5,
            max: 20.0,
            players_min: 200,
            regions: 10,
            idle_mb: 90,
            memory_mb: 900,
            cores: None,
        };
        assert_eq!(Window::parse(&w.line()), Some(w));
    }

    #[test]
    fn capacity_from_the_ladder() {
        let out =
            "warm-up\n            tick: p50 13.20 ms, p95 24.70 ms, p99 25.70 ms, max 30.00 ms\n";
        assert_eq!(parse_tick_line(out), Some((13.2, 25.7)));
        let step = |players, p99| Step {
            players,
            p50: 1.0,
            p99,
        };
        assert!(
            capacity_text(&[step(100, 5.0), step(200, 26.0)]).starts_with("between 100 and 200")
        );
        assert!(capacity_text(&[step(100, 5.0)]).starts_with("at least 100"));
        assert!(capacity_text(&[step(100, 30.0)]).starts_with("below 100"));
    }

    #[test]
    fn dates() {
        assert_eq!(date(0), "1970-01-01");
        assert_eq!(date(951_782_400), "2000-02-29");
        assert_eq!(date(1_798_156_800), "2026-12-25");
    }
}
