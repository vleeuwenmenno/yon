//! Sustained HTTPS goodput. Parallel requests share one clock and one byte budget.
//! Only completed bodies count toward the result, including the response to each POST.
use super::speed;
use anyhow::{Context, Result, ensure};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::{
    Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
};
use std::thread;
use std::time::{Duration, Instant};

const HELP: &str = "Usage: speedtest [--seconds 3..60] [--mb 1..2000]
Each direction runs for 15 s or 250 MB by default.
Three parallel HTTPS transfers to Cloudflare.
In-flight requests may finish after the timer.
Use fast for a short test (31 MB maximum).";
const MB: u64 = 1_000_000;
const CHANNELS: usize = 3;
#[derive(Clone, Copy)]
struct Plan {
    seconds: u64,
    limit: u64,
}
impl Plan {
    fn parse(args: &[String]) -> Result<Self> {
        let mut plan = Self { seconds: 15, limit: 250 * MB };
        for pair in args.chunks(2) {
            let n = pair.get(1).and_then(|v| v.parse::<u64>().ok()).context(HELP)?;
            match pair[0].as_str() {
                "--seconds" if (3..=60).contains(&n) => plan.seconds = n,
                "--mb" if (1..=2000).contains(&n) => plan.limit = n * MB,
                _ => anyhow::bail!(HELP),
            }
        }
        Ok(plan)
    }
}

fn probe(addr: SocketAddr) -> Result<f64> {
    let start = Instant::now();
    TcpStream::connect_timeout(&addr, Duration::from_secs(2))?;
    Ok(start.elapsed().as_secs_f64() * 1000.)
}
fn percentile(times: &[f64], p: usize) -> f64 {
    let mut sorted = times.to_vec();
    sorted.sort_by(f64::total_cmp);
    if p == 50 && sorted.len().is_multiple_of(2) {
        return (sorted[sorted.len() / 2 - 1] + sorted[sorted.len() / 2]) / 2.;
    }
    sorted[(p * sorted.len()).div_ceil(100) - 1]
}
fn rate(bytes: u64, time: Duration) -> f64 {
    bytes as f64 * 8e-6 / time.as_secs_f64().max(1e-6)
}
fn bar(fraction: f64) -> String {
    let n = (fraction.clamp(0., 1.) * 24.) as usize;
    format!("{}{}", "━".repeat(n), "·".repeat(24 - n))
}
fn graph(values: &[f64]) -> String {
    let values = &values[values.len().saturating_sub(28)..];
    let peak = values.iter().copied().fold(0.001, f64::max);
    let chars = ['·', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    values.iter().map(|n| chars[(n / peak * 8.).round() as usize]).collect()
}
fn latency(times: &[f64]) -> String {
    if times.is_empty() {
        return "waiting".into();
    }
    format!("{:.1} ms   p95 {:.1} ms", percentile(times, 50), percentile(times, 95))
}
struct Load {
    reserved: AtomicU64,
    live: AtomicU64,
    done: AtomicBool,
    probes: Mutex<Vec<f64>>,
    failure: Mutex<Option<String>>,
}
impl Load {
    fn reserve(&self, wanted: u64, limit: u64) -> u64 {
        let used = self.reserved.try_update(Relaxed, Relaxed, |n| Some((n + wanted).min(limit))).unwrap();
        wanted.min(limit - used)
    }
}
type Transfer = fn(u64, &dyn Fn() -> bool, &dyn Fn(u64)) -> Result<f64>;

fn next_size(mbps: f64, remaining: f64, previous: u64, upload: bool) -> u64 {
    // Use body speed so repeated handshakes cannot shrink requests on distant links.
    let target = remaining.min(if upload { 2. } else { 4. });
    ((mbps * 125_000. * target) as u64).clamp(16_000, (previous * 8).min(if upload { 8 * MB } else { 24 * MB }))
}

struct ResultRow {
    mbps: f64,
    bytes: u64,
    elapsed: Duration,
    requests: u64,
    loaded: Vec<f64>,
    trace: Vec<f64>,
}
impl ResultRow {
    fn summary(&self, name: &str, plan: Plan) -> String {
        let secs = self.elapsed.as_secs_f64();
        let reason = if self.bytes == plan.limit { " · cap" } else { "" };
        format!(
            "{name}  {:.2} Mbps\n  {:.2} MB · {secs:.1} s · {} transfers{reason}\n  {}\n  TCP  {}",
            self.mbps,
            self.bytes as f64 / 1e6,
            self.requests,
            graph(&self.trace),
            latency(&self.loaded)
        )
    }
}
struct Test<'a> {
    plan: Plan,
    address: SocketAddr,
    idle: Vec<f64>,
    cancelled: &'a (dyn Fn() -> bool + Sync),
}
impl Test<'_> {
    fn worker(&self, start: Instant, load: &Load, upload: bool, send: Transfer) -> Result<(u64, u64, Duration)> {
        let mut wanted = 64_000;
        let mut retried = false;
        let (mut bytes, mut requests, mut elapsed) = (0, 0, Duration::ZERO);
        let stopped = || (self.cancelled)() || load.done.load(Relaxed);
        while !stopped() && start.elapsed().as_secs() < self.plan.seconds {
            let n = load.reserve(wanted, self.plan.limit);
            if n == 0 {
                break;
            }

            let started = std::cell::Cell::new(false);
            let progress = |chunk| {
                started.set(true);
                load.live.fetch_add(chunk, Relaxed);
            };
            // Retry one failed upload connection per worker only before body progress.
            let body_rate = send(n, &stopped, &progress)
                .or_else(|err| {
                    if !upload || started.get() || retried || stopped() || start.elapsed().as_secs() >= self.plan.seconds {
                        return Err(err);
                    }
                    retried = true;
                    thread::sleep(Duration::from_millis(400));
                    if stopped() || start.elapsed().as_secs() >= self.plan.seconds {
                        return Err(err);
                    }
                    send(n, &stopped, &progress)
                })
                .inspect_err(|err| {
                    load.failure.lock().unwrap().get_or_insert_with(|| err.to_string());
                    load.done.store(true, Relaxed);
                })?;
            elapsed = start.elapsed();
            requests += 1;
            bytes += n;
            let remaining = self.plan.seconds as f64 - elapsed.as_secs_f64();
            if remaining < 0.25 {
                break;
            }
            wanted = next_size(body_rate, remaining, n, upload);
        }
        Ok((bytes, requests, elapsed))
    }
    fn phase(&self, upload: bool, previous: &str, display: &mut dyn FnMut(String)) -> Result<ResultRow> {
        let plan = self.plan;
        let name = if upload { "UPLOAD" } else { "DOWNLOAD" };
        let load = Load { reserved: 0.into(), live: 0.into(), done: false.into(), failure: Mutex::default(), probes: Mutex::default() };
        let start = Instant::now();
        let mut trace = Vec::new();
        let mut last = (Duration::ZERO, 0);
        let mut live_rate = 0.;
        thread::scope(|scope| {
            let jobs: Vec<_> =
                (0..CHANNELS).map(|_| scope.spawn(|| self.worker(start, &load, upload, if upload { speed::upload } else { speed::download }))).collect();
            scope.spawn(|| {
                while !load.done.load(Relaxed) && !(self.cancelled)() {
                    if let Ok(ms) = probe(self.address)
                        && !load.done.load(Relaxed)
                    {
                        load.probes.lock().unwrap().push(ms);
                    }
                    for _ in 0..10 {
                        if load.done.load(Relaxed) || (self.cancelled)() {
                            return;
                        }
                        thread::sleep(Duration::from_millis(50));
                    }
                }
            });
            while !load.done.load(Relaxed) && jobs.iter().any(|j| !j.is_finished()) && !(self.cancelled)() {
                let elapsed = start.elapsed();
                let secs = elapsed.as_secs_f64();
                let bytes = load.live.load(Relaxed);
                if elapsed - last.0 >= Duration::from_millis(500) {
                    live_rate = rate(bytes - last.1, elapsed - last.0);
                    trace.push(live_rate);
                    last = (elapsed, bytes);
                }
                if trace.is_empty() {
                    live_rate = rate(bytes, elapsed);
                }
                let progress = (secs / plan.seconds as f64).max(bytes as f64 / plan.limit as f64);
                let loaded = latency(&load.probes.lock().unwrap());
                let state = if progress >= 1. { "Finishing" } else { name };
                display(format!(
                    "YON  /  SPEEDTEST     Cloudflare\nTCP idle  {}\n{previous}\n{state}    {live_rate:.2} Mbps live\n{}\n{}\n{secs:.1} / {} s    {:.1} / {} MB\nTCP busy  {loaded}\n\n3 streams  ·  Ctrl-C to stop",
                    latency(&self.idle),
                    graph(&trace),
                    bar(progress),
                    plan.seconds,
                    bytes as f64 / 1e6,
                    plan.limit / MB
                ));
                thread::sleep(Duration::from_millis(200));
            }
            load.done.store(true, Relaxed);
            ensure!(!(self.cancelled)(), "Stopped");
            if let Some(message) = load.failure.lock().unwrap().take() {
                anyhow::bail!(message);
            }
            let mut row = ResultRow { mbps: 0., bytes: 0, requests: 0, elapsed: Duration::ZERO, trace, loaded: load.probes.lock().unwrap().clone() };
            for job in jobs {
                let (n, count, time) = job.join().map_err(|_| anyhow::anyhow!("Transfer worker stopped"))??;
                // Sum stream goodput. A slow final acknowledgement must not add
                // idle time to the two streams that already finished.
                row.mbps += rate(n, time);
                row.bytes += n;
                row.requests += count;
                row.elapsed = row.elapsed.max(time);
            }
            ensure!(row.bytes > 0, "No data transferred");
            if row.elapsed > last.0 {
                row.trace.push(rate(row.bytes - last.1, row.elapsed - last.0));
            }
            Ok(row)
        })
    }
}

pub fn run(args: &[String], cancelled: &(dyn Fn() -> bool + Sync), display: &mut dyn FnMut(String), emit: &mut dyn FnMut(&str)) -> Result<()> {
    if args == ["--help"] || args == ["-h"] {
        emit(HELP);
        return Ok(());
    }
    let plan = Plan::parse(args)?;
    let title = format!("YON  /  SPEEDTEST     Cloudflare\n{} s or {} MB each way · 3 streams", plan.seconds, plan.limit / MB);
    for left in (1..=3).rev() {
        display(format!("{title}\n\nUp to {} MB plus overhead\nStarting in {left} s · Ctrl-C to stop", plan.limit * 2 / MB));
        for _ in 0..10 {
            ensure!(!cancelled(), "Stopped");
            thread::sleep(Duration::from_millis(100));
        }
    }
    ensure!(!cancelled(), "Stopped");
    display(format!("{title}\n\nResolving speed.cloudflare.com…\nCtrl-C to stop"));
    let address = ("speed.cloudflare.com", 443).to_socket_addrs()?.take(4).find(|a| !cancelled() && probe(*a).is_ok()).context("Cannot reach Cloudflare")?;
    let mut test = Test { plan, address, idle: Vec::new(), cancelled };
    for i in 0..10 {
        ensure!(!cancelled(), "Stopped");
        test.idle.push(probe(address)?);
        display(format!("{title}\n\nIDLE LATENCY    {}/10\n{}\n{}\n\nCtrl-C to stop", i + 1, bar((i + 1) as f64 / 10.), latency(&test.idle)));
        thread::sleep(Duration::from_millis(150));
    }
    let idle = format!("TCP idle  {}\nJitter    {:.1} ms", latency(&test.idle), speed::jitter(&test.idle));
    let down = test.phase(false, "", display).map_err(|e| anyhow::anyhow!("Download failed · {e}"))?;
    let first = down.summary("↓ Down", plan);
    display(format!("{title}\n{first}\n\nPreparing upload…"));
    for _ in 0..10 {
        ensure!(!cancelled(), "Stopped");
        thread::sleep(Duration::from_millis(100));
    }
    let up = test.phase(true, &format!("↓ Down    {:.2} Mbps\n", down.mbps), display);
    emit(&format!("{title}\n{idle}\n\n{first}"));
    let up = up.map_err(|e| anyhow::anyhow!("Upload failed · {e}"))?;
    emit(&format!("\n{}\n\nTotal {:.2} MB · HTTPS payload", up.summary("↑ Up  ", plan), (down.bytes + up.bytes) as f64 / 1e6));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn budget_shared_and_timing() {
        let load = Load { reserved: 0.into(), live: 0.into(), done: false.into(), failure: Mutex::default(), probes: Mutex::default() };
        assert_eq!(load.reserve(600, 1000), 600);
        assert_eq!(load.reserve(600, 1000), 400);
        assert_eq!(load.reserve(600, 1000), 0);
        assert_eq!(rate(3 * MB, Duration::from_millis(1500)), 16.);
        assert_eq!(percentile(&[1., 3., 5., 2., 4.], 95), 5.);
        assert_eq!(graph(&[0., 1., 2.]), "·▄█");
    }
    #[test]
    fn sizing_and_failure_stop() {
        assert_eq!(next_size(8., 10., 64_000, false), 512_000);
        assert_eq!(next_size(8., 0.5, MB, true), 500_000);
        let test = Test { plan: Plan { seconds: 3, limit: MB }, address: "127.0.0.1:1".parse().unwrap(), idle: vec![], cancelled: &|| false };
        let load = Load { reserved: 0.into(), live: 0.into(), done: false.into(), failure: Mutex::default(), probes: Mutex::default() };
        assert!(test.worker(Instant::now(), &load, false, |_, _, _| anyhow::bail!("reset")).is_err());
        assert!(load.done.load(Relaxed));
        assert_eq!(test.worker(Instant::now(), &load, false, |_, _, _| panic!()).unwrap().0, 0);
    }
    #[test]
    fn delayed_transfers_respect_the_clock() {
        let test = Test { plan: Plan { seconds: 1, limit: 250 * MB }, address: "127.0.0.1:1".parse().unwrap(), idle: vec![], cancelled: &|| false };
        let load = Load { reserved: 0.into(), live: 0.into(), done: false.into(), failure: Mutex::default(), probes: Mutex::default() };
        let (bytes, _, elapsed) = test
            .worker(Instant::now(), &load, false, |n, _, progress| {
                thread::sleep(Duration::from_millis(100));
                progress(n);
                Ok(8.)
            })
            .unwrap();
        assert!(elapsed >= Duration::from_millis(750));
        assert_eq!(bytes, load.live.load(Relaxed));
        assert!(bytes < test.plan.limit);
    }
    #[test]
    fn bounded_options() {
        for arg in ["0", "2001", "-1", "bad"] {
            assert!(Plan::parse(&["--mb".into(), arg.into()]).is_err());
        }
        assert!(Plan::parse(&["--seconds".into(), "61".into()]).is_err());
        let p = Plan::parse(&["--mb".into(), "5".into(), "--seconds".into(), "3".into()]).unwrap();
        assert_eq!((p.limit, p.seconds), (5 * MB, 3));
    }
}
