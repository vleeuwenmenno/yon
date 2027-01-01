//! Each step fits one mobile worker request. No server, URL or payload comes from the terminal.
use anyhow::{Context, Result, ensure};
use attohttpc::body::{Body, BodyKind};
use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

const DOWN: u64 = 8_000_000;
const UP: u64 = 2_000_000;
const LIMIT: Duration = Duration::from_secs(30);

#[cfg(target_os = "android")]
pub const TITLE: &str = "Cloudflare · single stream · 30 MB + overhead";
pub const STEPS: usize = 11;

fn median(values: &[f64]) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    sorted[sorted.len() / 2]
}

fn jitter(times: &[f64]) -> f64 {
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
struct Upload<'a>(&'a mut Option<Instant>, &'a dyn Fn() -> bool);

// Check cancellation between network reads and writes, including during a slow transfer.
fn transfer(mut source: impl Read, mut target: impl Write, cancelled: &dyn Fn() -> bool) -> io::Result<u64> {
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
    }
}

impl Body for Upload<'_> {
    fn kind(&mut self) -> io::Result<BodyKind> {
        Ok(BodyKind::KnownLength(UP))
    }
    fn write<W: Write>(&mut self, writer: W) -> io::Result<()> {
        *self.0 = Some(Instant::now());
        transfer(io::repeat(0).take(UP), writer, self.1)?;
        Ok(())
    }
}

fn upload(cancelled: &dyn Fn() -> bool) -> Result<f64> {
    let mut start = None;
    let response = attohttpc::post("https://speed.cloudflare.com/__up")
        .body(Upload(&mut start, cancelled))
        .follow_redirects(false)
        .timeout(LIMIT)
        .send()?
        .error_for_status()?;
    ensure!(response.is_success(), "Upload refused");
    Ok(UP as f64 * 8e-6 / start.context("Upload did not start")?.elapsed().as_secs_f64())
}

fn download(cancelled: &dyn Fn() -> bool) -> Result<f64> {
    let response = attohttpc::get(format!("https://speed.cloudflare.com/__down?bytes={DOWN}"))
        .header("Accept-Encoding", "identity")
        .follow_redirects(false)
        .timeout(LIMIT)
        .send()?
        .error_for_status()?;
    ensure!(response.is_success(), "Download refused");
    let start = Instant::now();
    let n = transfer(response.take(DOWN + 1), io::sink(), cancelled)?;
    ensure!(n == DOWN, "Unexpected download size ({n} bytes)");
    Ok(DOWN as f64 * 8e-6 / start.elapsed().as_secs_f64())
}

pub fn step(values: &mut Vec<f64>, cancelled: &dyn Fn() -> bool) -> Result<String> {
    ensure!(!cancelled(), "Speed test stopped");
    let index = values.len();
    let value = match index {
        0..=4 => latency()?,
        5..=7 => download(cancelled).context("Download failed")?,
        8..=10 => upload(cancelled).context("Upload failed")?,
        _ => anyhow::bail!("Speed test complete"),
    };
    ensure!(value.is_finite() && value > 0., "Invalid measurement");
    values.push(value);
    Ok(match index {
        0..=3 => format!("TCP   {}/5   {value:.1} ms", index + 1),
        4 => format!("TCP   5/5   {value:.1} ms\nMedian {:.1} ms   Jitter {:.1} ms", median(values), jitter(values)),
        5..=7 => format!("Down  {}/3   {value:.2} Mbps", index - 4),
        _ => format!("Up    {}/3   {value:.2} Mbps", index - 7),
    })
}

pub fn summary(values: &[f64]) -> String {
    let varies = values[5..11].as_chunks::<3>().0.iter().any(|rates| {
        let low = rates.iter().copied().fold(f64::INFINITY, f64::min);
        rates.iter().any(|r| *r > 2. * low)
    });
    let warning = if varies { "\nRates varied by over 2×. Try again." } else { "" };
    format!(
        "Median · Cloudflare\n  Down   {:.2} Mbps\n  Up     {:.2} Mbps\n  TCP    {:.1} ms   Jitter {:.1} ms{warning}",
        median(&values[5..8]),
        median(&values[8..11]),
        median(&values[..5]),
        jitter(&values[..5])
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stop_mid_transfer() {
        let polls = std::cell::Cell::new(0);
        let mut bytes = vec![];
        assert!(transfer(io::repeat(0).take(128_000), &mut bytes, &|| polls.replace(1) == 1).is_err());
        assert_eq!(bytes.len(), 32768);
    }
    #[test]
    fn rates_exclude_outliers_and_jitter_uses_arrival_order() {
        let values = [10., 20., 10., 20., 10., 100., 1., 101., 999., 22., 23.];
        assert_eq!(
            summary(&values),
            "Median · Cloudflare\n  Down   100.00 Mbps\n  Up     23.00 Mbps\n  TCP    10.0 ms   Jitter 10.0 ms\nRates varied by over 2×. Try again."
        );
        assert!(step(&mut values.to_vec(), &|| false).is_err());
    }
}
