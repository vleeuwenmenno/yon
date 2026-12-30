//! `fsrsh-demo time HOST`: what a single command costs over SSH, and over a direct connection as a service would offer it.
use crate::{hex, net::{self, ToClient, ToServer}, screen::{self, Frame, Screen}};
use anyhow::{Context, Result, bail};
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use quinn::{Connection, SendStream};
use std::{collections::BTreeMap, net::SocketAddr, process::{Command, Stdio}, time::{Duration, Instant}};

/// The session's screens as this connection receives them.
struct Watch { conn: Connection, seen: BTreeMap<u64, Screen> }
impl Watch {
    async fn until(&mut self, text: &str) -> Result<()> {
        loop {
            let b = tokio::select! { d = self.conn.read_datagram() => d?.to_vec(), u = self.conn.accept_uni() => u?.read_to_end(8 << 20).await? };
            let f: Frame = screen::unpack(&b)?;
            if f.base != 0 && !self.seen.contains_key(&f.base) { continue }
            let s = screen::patch(self.seen.get(&f.base), &f); let _ = self.conn.send_datagram(f.id.to_be_bytes().to_vec().into());
            let found = s.rows.iter().any(|r| r.iter().map(|c| c.c).collect::<String>().trim_end() == text);
            self.seen.insert(f.id, s); if found { return Ok(()) }
        }
    }
}
async fn ask(tx: &mut SendStream, at: &mut u64, line: String) -> Result<()> { let n = line.len() as u64; net::send(tx, &ToServer::Input { at: *at, bytes: line.into_bytes() }).await?; *at += n; Ok(()) }
fn show(what: &str, mut v: Vec<f64>, rtt: f64) { v.sort_by(f64::total_cmp); let m = v[v.len() / 2]; println!("{what:<46} {m:>6.0} ms   {:>4.1} round trips   ({:.0} to {:.0})", m / rtt, v[0], v[v.len() - 1]) }

pub fn run(ssh: Vec<String>, host: String, addr: Option<String>, cmd: Vec<String>, n: usize) -> Result<i32> {
    let cmd = if cmd.is_empty() { "true".into() } else { cmd.join(" ") }; let n = n.max(1);
    let mut plain = vec![];
    for _ in 0..n.min(5) {
        let t = Instant::now();
        let o = Command::new(&ssh[0]).args(&ssh[1..]).args(["-T", "-o", "BatchMode=yes", "-o", "ConnectTimeout=20", "-o", "ControlPath=none", &host, &cmd]).stdin(Stdio::null()).stdout(Stdio::null()).output().context("ssh")?;
        if o.status.code() == Some(255) { bail!("ssh: {}", String::from_utf8_lossy(&o.stderr).trim()) }
        plain.push(t.elapsed().as_secs_f64() * 1e3);
    }
    let key = Ed25519KeyPair::generate()?;
    let args = format!("{} {} 100 24 0 {}", hex(key.public_key().as_ref()), addr.unwrap_or("auto".into()), hex(b"/bin/sh"));
    crate::bootstrap(&ssh, &host, &args)?; // may have to copy the program first; that session is not used
    let t = Instant::now(); let (sock, cert): (SocketAddr, Vec<u8>) = crate::bootstrap(&ssh, &host, &args)?; let boot = t.elapsed().as_secs_f64() * 1e3;
    std::thread::sleep(Duration::from_secs(2)); // the test shell must be up; a new session holds input until then
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
    rt.block_on(async {
        let (mut at, mut keys, mut new, mut open, mut rtt, mut failed, mut bytes) = (0u64, vec![], vec![], vec![], f64::MAX, 0, 0u64);
        for i in 0..n {
            let one = async {
                let t = Instant::now();
                let (conn, mut tx, mut rx) = net::dial(&net::endpoint(cert.clone(), sock.is_ipv6())?, sock, &key).await?; let k = t.elapsed();
                // Login proof and command leave together: nothing waits for the login to be confirmed.
                net::send(&mut tx, &ToServer::Hello { lines: u64::MAX / 2 }).await?;
                let mut w = Watch { conn: conn.clone(), seen: BTreeMap::new() };
                tokio::spawn(async move { while net::recv::<ToClient>(&mut rx).await.is_ok() {} });
                ask(&mut tx, &mut at, format!("{cmd}; echo new-$((1000+{i}))\r")).await?; w.until(&format!("new-{}", 1000 + i)).await?; let c = t.elapsed();
                let s = conn.stats(); let b = s.udp_tx.bytes + s.udp_rx.bytes + 28 * (s.udp_tx.datagrams + s.udp_rx.datagrams);
                tokio::time::sleep(Duration::from_millis(300)).await;
                let t = Instant::now(); ask(&mut tx, &mut at, format!("{cmd}; echo old-$((1000+{i}))\r")).await?; w.until(&format!("old-{}", 1000 + i)).await?; let o = t.elapsed();
                let r = conn.stats().path.rtt;
                if i + 1 == n { ask(&mut tx, &mut at, "exit\r".into()).await?; tokio::time::sleep(r + Duration::from_millis(200)).await }
                conn.close(0u8.into(), b"bye"); tokio::time::sleep(Duration::from_millis(20)).await;
                anyhow::Ok((k, c, o, r, b))
            };
            match tokio::time::timeout(Duration::from_secs(20), one).await {
                Ok(Ok((k, c, o, r, b))) => { let ms = |d: Duration| d.as_secs_f64() * 1e3; keys.push(ms(k)); new.push(ms(c)); open.push(ms(o)); rtt = rtt.min(ms(r)); bytes += b }
                _ => { failed += 1; if failed > 2 { bail!("no direct connection to {sock}: is UDP blocked?") } }
            }
        }
        println!("{host}: `{cmd}`, {n} times, round trip {rtt:.0} ms\n");
        show("SSH, new connection", plain, rtt);
        show("demo today, starting through SSH", vec![boot], rtt);
        show("direct, new connection, as with a service", new, rtt);
        show("  of which key exchange and server's identity", keys, rtt);
        show("direct, connection already open", open, rtt);
        println!("\n{:.1} KB per new direct connection{}", bytes as f64 / 1024. / (n - failed) as f64, if failed > 0 { format!("; {failed} FAILED") } else { String::new() });
        Ok(0)
    })
}
