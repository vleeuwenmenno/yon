//! Short test and shared HTTPS transfers for both mobile commands.
use anyhow::{Context, Result, ensure};
use attohttpc::body::{Body, BodyKind};
use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

const DOWN: u64 = 8_000_000;
const UP: u64 = 2_000_000;
const LIMIT: Duration = Duration::from_secs(30);

pub const TITLE: &str = "Cloudflare · up to 31 MB + overhead";
pub const STEPS: usize = 13;

// A small probe sizes the next three transfers for about three seconds on slow links.
fn sample_size(mbps: f64, maximum: u64) -> u64 {
    ((mbps * 375_000.) as u64).clamp(16_000, maximum)
}

fn median(values: &[f64]) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    sorted[sorted.len() / 2]
}

pub(super) fn jitter(times: &[f64]) -> f64 {
    times.windows(2).map(|p| (p[1] - p[0]).abs()).sum::<f64>() / (times.len() - 1) as f64
}

fn latency() -> Result<f64> {
    for addr in ("speed.cloudflare.com", 443).to_socket_addrs()?.take(4) {
        let start = Instant::now();
        if TcpStream::connect_timeout(&addr, Duration::from_secs(3)).is_ok() {
            return Ok(start.elapsed().as_secs_f64() * 1000.);
        }
    }
    anyhow::bail!("Cannot reach speed.cloudflare.com")
}

// Start after TLS negotiation. Count through the server's acknowledgement, not local buffering.
struct Upload<'a>(&'a mut Option<Instant>, &'a dyn Fn() -> bool, u64, &'a dyn Fn(u64));

// Check cancellation between network reads and writes, including during a slow transfer.
fn transfer(mut source: impl Read, mut target: impl Write, cancelled: &dyn Fn() -> bool, progress: &dyn Fn(u64)) -> io::Result<u64> {
    let mut buffer = [0; 32768];
    let mut total = 0;
    loop {
        if cancelled() {
            return Err(io::Error::other("Speed test stopped"));
        }
        let count = source.read(&mut buffer)?;
        if count == 0 {
            return Ok(total);
        }
        target.write_all(&buffer[..count])?;
        total += count as u64;
        progress(count as u64);
    }
}

impl Body for Upload<'_> {
    fn kind(&mut self) -> io::Result<BodyKind> {
        Ok(BodyKind::KnownLength(self.2))
    }
    fn write<W: Write>(&mut self, writer: W) -> io::Result<()> {
        *self.0 = Some(Instant::now());
        transfer(io::repeat(0).take(self.2), writer, self.1, self.3)?;
        Ok(())
    }
}

pub(super) fn upload(bytes: u64, cancelled: &dyn Fn() -> bool, progress: &dyn Fn(u64)) -> Result<f64> {
    let mut start = None;
    let response = attohttpc::post("https://speed.cloudflare.com/__up")
        .body(Upload(&mut start, cancelled, bytes, progress))
        .follow_redirects(false)
        .connect_timeout(Duration::from_secs(5))
        .read_timeout(Duration::from_secs(8))
        .timeout(LIMIT)
        .send()?
        .error_for_status()?;
    ensure!(response.is_success(), "Upload refused");
    Ok(bytes as f64 * 8e-6 / start.context("Upload did not start")?.elapsed().as_secs_f64())
}

pub(super) fn download(bytes: u64, cancelled: &dyn Fn() -> bool, progress: &dyn Fn(u64)) -> Result<f64> {
    let response = attohttpc::get(format!("https://speed.cloudflare.com/__down?bytes={bytes}"))
        .header("Accept-Encoding", "identity")
        .follow_redirects(false)
        .connect_timeout(Duration::from_secs(5))
        .read_timeout(Duration::from_secs(8))
        .timeout(LIMIT)
        .send()?
        .error_for_status()?;
    ensure!(response.is_success(), "Download refused");
    let start = Instant::now();
    let n = transfer(response.take(bytes + 1), io::sink(), cancelled, progress)?;
    ensure!(n == bytes, "Unexpected download size ({n} bytes)");
    Ok(bytes as f64 * 8e-6 / start.elapsed().as_secs_f64())
}

fn step(values: &mut Vec<f64>, cancelled: &dyn Fn() -> bool) -> Result<String> {
    ensure!(!cancelled(), "Speed test stopped");
    let index = values.len();
    let value = match index {
        0..=4 => latency()?,
        5 => download(128_000, cancelled, &|_| {}).context("Download probe failed")?,
        6..=8 => download(sample_size(values[5], DOWN), cancelled, &|_| {}).context("Download failed")?,
        9 => upload(64_000, cancelled, &|_| {}).context("Upload probe failed")?,
        10..=12 => upload(sample_size(values[9], UP), cancelled, &|_| {}).context("Upload failed")?,
        _ => anyhow::bail!("Speed test complete"),
    };
    ensure!(value.is_finite() && value > 0., "Invalid measurement");
    values.push(value);
    Ok(match index {
        0..=3 => format!("TCP   {}/5   {value:.1} ms", index + 1),
        4 => format!("TCP   5/5   {value:.1} ms\nMedian {:.1} ms   Jitter {:.1} ms", median(values), jitter(values)),
        5 => format!("Download · 3 × {} KB", sample_size(value, DOWN) / 1000),
        6..=8 => format!("Down  {}/3   {value:.2} Mbps", index - 5),
        9 => format!("Upload · 3 × {} KB", sample_size(value, UP) / 1000),
        _ => format!("Up    {}/3   {value:.2} Mbps", index - 9),
    })
}

fn summary(values: &[f64]) -> String {
    let varies = [&values[6..9], &values[10..13]].into_iter().any(|rates| {
        let low = rates.iter().copied().fold(f64::INFINITY, f64::min);
        rates.iter().any(|r| *r > 2. * low)
    });
    let warning = if varies { "\nRates varied by over 2×. Try again." } else { "" };
    format!(
        "Median · short HTTPS transfers\n  Down   {:.2} Mbps\n  Up     {:.2} Mbps\n  TCP    {:.1} ms   Jitter {:.1} ms{warning}",
        median(&values[6..9]),
        median(&values[10..13]),
        median(&values[..5]),
        jitter(&values[..5])
    )
}

pub fn quick(args: &[String], cancelled: &dyn Fn() -> bool, emit: &mut dyn FnMut(&str)) -> Result<()> {
    if args == ["--help"] || args == ["-h"] {
        emit("Usage: fast [--json]\nQuick TCP, download and upload test. Cloudflare · up to 31 MB plus overhead.");
        return Ok(());
    }
    ensure!(args.is_empty() || args == ["--json"], "Usage: fast [--json]");
    let json = !args.is_empty();
    if !json {
        emit(TITLE);
    }
    let mut values = Vec::new();
    for _ in 0..STEPS {
        let line = step(&mut values, cancelled)?;
        if !json {
            emit(&line);
        }
    }
    if json {
        emit(&serde_json::json!({"server":"Cloudflare","downloadSpeed":median(&values[6..9]),"uploadSpeed":median(&values[10..13]),"downloadUnit":"Mbps","uploadUnit":"Mbps","latencyMs":median(&values[..5]),"jitterMs":jitter(&values[..5]),"downloadedBytes":128_000+3*sample_size(values[5],DOWN),"uploadedBytes":64_000+3*sample_size(values[9],UP)}).to_string());
    } else {
        emit(&summary(&values));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scales_for_slow_links_and_caps_data() {
        assert_eq!(sample_size(0.1, DOWN), 37_500);
        assert_eq!(sample_size(1000., UP), UP);
    }
    #[test]
    fn stop_mid_transfer() {
        let polls = std::cell::Cell::new(0);
        let mut bytes = vec![];
        assert!(transfer(io::repeat(0).take(128_000), &mut bytes, &|| polls.replace(1) == 1, &|_| {}).is_err());
        assert_eq!(bytes.len(), 32768);
    }
    #[test]
    fn rates_exclude_outliers_and_jitter_uses_arrival_order() {
        let values = [10., 20., 10., 20., 10., 2., 100., 1., 101., 3., 999., 22., 23.];
        assert_eq!(
            summary(&values),
            "Median · short HTTPS transfers\n  Down   100.00 Mbps\n  Up     23.00 Mbps\n  TCP    10.0 ms   Jitter 10.0 ms\nRates varied by over 2×. Try again."
        );
        assert!(step(&mut values.to_vec(), &|| false).is_err());
    }
}
