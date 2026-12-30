//! Throwaway experiment, not product code. Client and server share one process, so one clock.
//! Run inside a shaped network namespace: see `poc/run.sh transport`.
use anyhow::{Context, Result, bail, ensure};
use aws_lc_rs::signature::{ED25519, Ed25519KeyPair, KeyPair, UnparsedPublicKey};
use quinn::{Connection, Endpoint, IdleTimeout, TransportConfig, congestion};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, aws_lc_rs as lc};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use std::{net::SocketAddr, sync::{Arc, Mutex, atomic::{AtomicU64, Ordering::SeqCst}}, time::Duration};
use tokio::{sync::watch, time::{Instant, sleep, sleep_until, timeout}};

const LOCAL: &str = "127.0.0.1:4433";
const SCREEN: usize = 3000; // about one compressed first paint
fn ms(n: u64) -> Duration { Duration::from_millis(n) }

fn provider(pq: bool) -> Arc<CryptoProvider> {
    let group = if pq { lc::kx_group::X25519MLKEM768 } else { lc::kx_group::X25519 };
    Arc::new(CryptoProvider { kx_groups: vec![group], ..lc::default_provider() })
}

/// known_hosts in miniature: the certificate must be exactly the pinned one.
#[derive(Debug)]
struct Pinned(CertificateDer<'static>, Arc<CryptoProvider>);
impl ServerCertVerifier for Pinned {
    fn verify_server_cert(&self, c: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], _: UnixTime) -> Result<ServerCertVerified, rustls::Error> {
        if *c == self.0 { Ok(ServerCertVerified::assertion()) } else { Err(rustls::Error::General("server key changed".into())) }
    }
    fn verify_tls12_signature(&self, _: &[u8], _: &CertificateDer<'_>, _: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> { Err(rustls::Error::General("no TLS 1.2".into())) }
    fn verify_tls13_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(m, c, d, &self.1.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> { self.1.signature_verification_algorithms.supported_schemes() }
}

#[derive(Clone, Copy)]
struct Tune { idle: u64, keep: u64, dgram_buf: usize, window: Option<u32>, bbr: bool }
const BASE: Tune = Tune { idle: 60_000, keep: 25_000, dgram_buf: 1 << 20, window: None, bbr: false };
impl Tune {
    fn cfg(self) -> Arc<TransportConfig> {
        let mut t = TransportConfig::default();
        t.max_idle_timeout(Some(IdleTimeout::try_from(ms(self.idle)).unwrap())).keep_alive_interval(Some(ms(self.keep))).datagram_send_buffer_size(self.dgram_buf)
            .mtu_discovery_config(None); // probing for bigger packets costs several KB per connection
        if let Some(w) = self.window { t.send_window(w as u64).stream_receive_window(w.into()); }
        if self.bbr { t.congestion_controller_factory(Arc::new(congestion::BbrConfig::default())); }
        Arc::new(t)
    }
}

/// What a session process would remember across connections.
#[derive(Default)]
struct Session { applied: Mutex<Vec<u64>>, skipped: AtomicU64 }
type Sent = Arc<Mutex<Vec<Instant>>>;
struct World { addr: SocketAddr, cert: CertificateDer<'static>, user: Ed25519KeyPair, session: Arc<Session>, sent: Sent }

fn start(tune: Tune) -> Result<World> {
    let user = Ed25519KeyPair::generate()?;
    let allowed = user.public_key().as_ref().to_vec();
    let (cert, session, sent) = listen(LOCAL.parse()?, tune, allowed)?;
    Ok(World { addr: LOCAL.parse()?, cert, user, session, sent })
}
fn listen(addr: SocketAddr, tune: Tune, allowed: Vec<u8>) -> Result<(CertificateDer<'static>, Arc<Session>, Sent)> {
    let k = rcgen::KeyPair::generate_for(&rcgen::PKCS_ED25519)?;
    let cert = rcgen::CertificateParams::new(vec!["fsrsh".into()])?.self_signed(&k)?.der().clone();
    let mut tls = rustls::ServerConfig::builder_with_provider(provider(true)).with_protocol_versions(&[&rustls::version::TLS13])?
        .with_no_client_auth().with_single_cert(vec![cert.clone()], PrivateKeyDer::try_from(k.serialize_der()).map_err(anyhow::Error::msg)?)?;
    tls.alpn_protocols = vec![b"fsrsh-poc".to_vec()];
    let mut sc = quinn::ServerConfig::with_crypto(Arc::new(quinn::crypto::rustls::QuicServerConfig::try_from(tls)?));
    sc.transport_config(tune.cfg());
    let ep = Endpoint::server(sc, addr)?;
    let (session, sent) = (Arc::new(Session::default()), Sent::default());
    let out = (cert, session.clone(), sent.clone());
    tokio::spawn(async move {
        while let Some(inc) = ep.accept().await {
            let (s, a, t) = (session.clone(), allowed.clone(), sent.clone());
            tokio::spawn(async move { let _ = serve(inc, s, a, t).await; });
        }
    });
    Ok(out)
}
// Two machines: `serve ADDR PUBKEY DGRAM_BUF` prints its certificate; `remote ADDR CERT MODE...` uses it.
fn hex(b: &[u8]) -> String { b.iter().map(|x| format!("{x:02x}")).collect() }
fn unhex(s: &str) -> Vec<u8> { (0..s.len() / 2).map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap()).collect() }

fn transcript(conn: &Connection, nonce: &[u8]) -> Result<Vec<u8>> {
    let mut x = [0u8; 32];
    conn.export_keying_material(&mut x, b"fsrsh-poc proof", b"").map_err(|_| anyhow::anyhow!("exporter"))?;
    Ok([b"fsrsh-poc".as_slice(), nonce, &x].concat())
}

async fn serve(inc: quinn::Incoming, session: Arc<Session>, allowed: Vec<u8>, sent: Sent) -> Result<()> {
    // The challenge leaves with the server's first flight, before the client's reply.
    // A post-quantum ClientHello spans two packets. Opening a stream after only the first one hangs forever
    // in quinn 0.11.12, so wait until the whole ClientHello has been read (`HANG=1` shows the hang).
    let mut connecting = inc.accept()?;
    if std::env::var("HANG").is_err() { connecting.handshake_data().await?; }
    let Ok((conn, _)) = connecting.into_0rtt() else { bail!("no early server data") };
    let mut nonce = [0u8; 32];
    aws_lc_rs::rand::fill(&mut nonce)?;
    let mut u = conn.open_uni().await?;
    u.write_all(&nonce).await?; u.finish()?;
    let (mut tx, mut rx) = conn.accept_bi().await?;
    let mut proof = [0u8; 64 + 1];
    rx.read_exact(&mut proof).await?;
    UnparsedPublicKey::new(&ED25519, &allowed).verify(&transcript(&conn, &nonce)?, &proof[..64]).context("bad proof")?;
    match proof[64] {
        b'C' => { // connect: early typed text in, first screen out
            let n = rx.read_u8_().await? as usize; let mut typed = vec![0; n]; rx.read_exact(&mut typed).await?;
            let mut screen = vec![0u8; SCREEN]; aws_lc_rs::rand::fill(&mut screen)?; screen[..n].copy_from_slice(&typed);
            tx.write_all(&screen).await?;
        }
        b'K' => { // keystrokes: apply each once, in order; confirm the highest
            let last = session.applied.lock().unwrap().last().copied().unwrap_or(0);
            tx.write_all(&last.to_be_bytes()).await?;
            loop {
                let mut b = [0u8; 9]; rx.read_exact(&mut b).await?;
                let seq = u64::from_be_bytes(b[..8].try_into()?);
                let last = { let mut a = session.applied.lock().unwrap(); let l = a.last().copied().unwrap_or(0);
                    if seq == l + 1 { a.push(seq); seq } else if seq <= l { session.skipped.fetch_add(1, SeqCst); l } else { bail!("gap") } };
                tx.write_all(&last.to_be_bytes()).await?;
            }
        }
        m @ (b'D' | b'S' | b'P') => { // screen updates
            let mut q = [0u8; 12]; rx.read_exact(&mut q).await?;
            let f = |i: usize| u32::from_be_bytes(q[i..i + 4].try_into().unwrap());
            let (size, every, count) = (f(0) as usize, f(4) as u64, f(8));
            let t0 = Instant::now();
            let frame = move |k: u32| { let mut v = vec![7u8; size]; v[..4].copy_from_slice(&k.to_be_bytes()); v };
            let (newest, mut seen) = watch::channel(None);
            let c2 = conn.clone();
            if m == b'S' { tokio::spawn(async move { // koh-like: next write takes the newest state
                let mut s = c2.open_uni().await?;
                while seen.changed().await.is_ok() { let k = seen.borrow_and_update().unwrap(); s.write_all(&frame(k)).await?; }
                s.finish()?; anyhow::Ok(())
            }); }
            if m == b'P' { // limit unconfirmed screens; grow while delay stays near its minimum, halve when a queue builds
                let c = conn.clone(); let mut seen = newest.subscribe();
                tokio::spawn(async move {
                    let (mut acked, mut last, mut out) = (-1i64, -1i64, Vec::<(i64, Instant)>::new());
                    let (mut win, mut best, mut cut) = (2.0f64, f64::MAX, Instant::now());
                    loop {
                        let wait = c.rtt() * 3 / 2 + ms(100);
                        out.retain(|(k, t)| *k > acked && t.elapsed() < wait);
                        let k = seen.borrow_and_update().map_or(-1, |k| k as i64);
                        // resend the final screen until it is confirmed
                        if out.len() < win as usize && k > acked && (k > last || out.is_empty()) { c.send_datagram(frame(k as u32).into())?; last = k; out.push((k, Instant::now())); }
                        tokio::select! { r = seen.changed() => if r.is_err() { if acked as i64 == count as i64 - 1 { return anyhow::Ok(()) } sleep(ms(10)).await },
                            d = c.read_datagram() => {
                                let k = u32::from_be_bytes(d?[..4].try_into()?) as i64;
                                if let Some((_, t)) = out.iter().find(|(o, _)| *o == k) {
                                    let took = t.elapsed().as_secs_f64(); best = best.min(took);
                                    if took < best + 0.1 { win = (win + 1.0 / win.max(1.0) * 2.0).min(64.0) }
                                    else if cut.elapsed().as_secs_f64() > took { win = (win / 2.0).max(1.0); cut = Instant::now() }
                                }
                                acked = acked.max(k);
                            }, _ = sleep(ms(50)) => {} }
                    }
                });
            }
            for k in 0..count {
                sleep_until(t0 + ms(every * k as u64)).await;
                sent.lock().unwrap().push(Instant::now());
                if m == b'D' { conn.send_datagram(frame(k).into())?; } else { newest.send(Some(k))?; }
            }
            drop(newest);
        }
        _ => bail!("mode"),
    }
    conn.closed().await; Ok(())
}
trait ReadU8 { async fn read_u8_(&mut self) -> Result<u8>; }
impl ReadU8 for quinn::RecvStream { async fn read_u8_(&mut self) -> Result<u8> { let mut b = [0]; self.read_exact(&mut b).await?; Ok(b[0]) } }

async fn dial(w: &World, tune: Tune, pq: bool, mode: u8, extra: &[u8]) -> Result<(Endpoint, Connection, quinn::SendStream, quinn::RecvStream)> {
    let p = provider(pq);
    let mut tls = rustls::ClientConfig::builder_with_provider(p.clone()).with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous().with_custom_certificate_verifier(Arc::new(Pinned(w.cert.clone(), p))).with_no_client_auth();
    tls.alpn_protocols = vec![b"fsrsh-poc".to_vec()];
    let mut cc = quinn::ClientConfig::new(Arc::new(quinn::crypto::rustls::QuicClientConfig::try_from(tls)?));
    cc.transport_config(tune.cfg());
    let mut ep = Endpoint::client("0.0.0.0:0".parse::<SocketAddr>()?)?;
    ep.set_default_client_config(cc);
    let conn = ep.connect(w.addr, "fsrsh")?.await?;
    let nonce = conn.accept_uni().await?.read_to_end(32).await?;
    let (mut tx, rx) = conn.open_bi().await?;
    let sig = w.user.sign(&transcript(&conn, &nonce)?);
    tx.write_all(&[sig.as_ref(), &[mode], extra].concat()).await?;
    Ok((ep, conn, tx, rx))
}

fn wire() -> (u64, u64) { // IP bytes and packets through lo
    let s = std::fs::read_to_string("/proc/net/dev").unwrap();
    let f: Vec<u64> = s.lines().find(|l| l.contains("lo:")).unwrap().split(':').nth(1).unwrap().split_whitespace().map(|x| x.parse().unwrap()).collect();
    (f[8] - 14 * f[9], f[9])
}
fn pct(v: &mut [f64]) -> String { v.sort_by(f64::total_cmp); let q = |p: f64| v[((p * v.len() as f64) as usize).min(v.len() - 1)];
    format!("p50 {:6.0}  p95 {:6.0}  p99 {:6.0}  max {:6.0} ms", q(0.5), q(0.95), q(0.99), v[v.len() - 1]) }

async fn connect(w: World, n: usize) -> Result<()> {
    let typed = b"sudo systemctl restart example\r"; let (mut t, mut bytes, mut fails) = (vec![], 0, 0);
    for _ in 0..n {
        let (a, t0) = (wire().0, Instant::now());
        let r = timeout(ms(60_000), async {
            let (ep, conn, _tx, mut rx) = dial(&w, BASE, true, b'C', &[&[typed.len() as u8], typed.as_slice()].concat()).await?;
            let mut s = vec![0; SCREEN]; rx.read_exact(&mut s).await?; ensure!(&s[..typed.len()] == typed);
            let e = t0.elapsed(); conn.close(0u8.into(), b""); let _ = timeout(ms(1500), ep.wait_idle()).await; anyhow::Ok(e) }).await;
        match r { Ok(Ok(e)) => { t.push(e.as_secs_f64() * 1e3); bytes += wire().0 - a }, e => { eprintln!("{e:?}"); fails += 1 } }
    }
    println!("connect to first screen: {}  ({} ok, {fails} failed, {:.1} KB each incl. {:.1} KB screen)", pct(&mut t), t.len(), bytes as f64 / 1024. / t.len() as f64, SCREEN as f64 / 1024.);
    Ok(())
}
async fn classical() -> Result<()> {
    let w = start(BASE)?;
    match timeout(ms(20_000), dial(&w, BASE, false, b'C', b"\0")).await { Ok(Err(e)) => println!("classical-only client refused: {e:#}"), Ok(Ok(_)) => bail!("ACCEPTED a classical client"), Err(_) => println!("classical-only client: no connection (timeout)") }
    Ok(())
}
async fn screen(w: Option<World>, kind: &str, size: u32, every: u32, count: u32, bbr: bool) -> Result<()> {
    let tune = Tune { dgram_buf: size as usize + 50, window: (kind == "stream").then_some(16 << 10), bbr, ..BASE };
    let remote = w.is_some(); let w = match w { Some(w) => w, None => start(tune)? }; let mode = match kind { "stream" => b'S', "paced" => b'P', _ => b'D' };
    let q = [size, every, count].map(u32::to_be_bytes).concat();
    let (_ep, conn, _tx, _rx) = dial(&w, tune, true, mode, &q).await?;
    let mut got: Vec<Option<Instant>> = vec![None; count as usize]; let (mut hi, mut n) = (0usize, 0);
    let mut s = if mode == b'S' { Some(conn.accept_uni().await?) } else { None };
    let mut buf = vec![0; size as usize];
    let first = Instant::now(); let a = wire(); let mut late = vec![];
    loop {
        let r = timeout(ms(15_000), async { match &mut s { Some(s) => { s.read_exact(&mut buf).await?; } None => buf = conn.read_datagram().await?.to_vec() } anyhow::Ok(()) }).await;
        if !matches!(r, Ok(Ok(()))) { break }
        if mode == b'P' { conn.send_datagram(buf[..4].to_vec().into())?; }
        n += 1; let k = u32::from_be_bytes(buf[..4].try_into()?) as usize; let now = Instant::now();
        while hi <= k { late.push((now - first).as_secs_f64() - (every as f64 / 1e3) * hi as f64); got[hi] = Some(now); hi += 1 }
        while hi <= k { got[hi] = Some(now); hi += 1 }
        if k + 1 == count as usize { break }
    }
    let secs = (every * count) as f64 / 1e3; let b = wire();
    if remote { // clocks differ: report delay beyond the fastest delivery seen
        let best = late.iter().copied().fold(f64::MAX, f64::min); let mut t: Vec<f64> = late.iter().map(|x| (x - best) * 1e3).collect();
        println!("{kind:8} {size} B/{every} ms, delay beyond best: {}  received {n}/{count}; path: rtt {:?}, lost {} packets", pct(&mut t), conn.rtt(), conn.stats().path.lost_packets);
        return Ok(());
    }
    let sent = w.sent.lock().unwrap();
    let mut t: Vec<f64> = got.iter().zip(sent.iter()).filter_map(|(g, s)| g.map(|g| (g - *s).as_secs_f64() * 1e3)).collect();
    println!("{kind:8}{} {size:5} B/{every} ms: {}  shown {n}/{count}, never superseded {}, {:.2} KB/s", if bbr { "bbr  " } else { "cubic" }, pct(&mut t), count as usize - t.len(), (b.0 - a.0) as f64 / 1024. / secs);
    Ok(())
}
async fn idle(secs: u64) -> Result<()> {
    let w = start(BASE)?; let _c = dial(&w, BASE, true, b'K', b"").await?;
    sleep(ms(15_000)).await; let a = wire(); sleep(ms(secs * 1000)).await; let b = wire();
    println!("idle: {:.1} B/s, {} packets in {secs} s, connection alive: {}", (b.0 - a.0) as f64 / secs as f64, b.1 - a.1, _c.1.close_reason().is_none());
    Ok(())
}
/// Types a key every 100 ms for 60 s. run.sh cuts the link from 15 s to 45 s (marked on stdout).
async fn outage() -> Result<()> {
    let tune = Tune { idle: 8_000, keep: 2_500, ..BASE }; let w = start(tune)?;
    println!("START"); let t0 = Instant::now(); let total = 600u64;
    let typed = move || ((t0.elapsed().as_millis() as u64) / 100).min(total);
    let mut confirmed = 0; let (mut dials, mut worst) = (0, 0.0f64); let mut caught: Option<f64> = None;
    while confirmed < total {
        dials += 1;
        let Ok(Ok((_ep, _conn, mut tx, mut rx))) = timeout(ms(4_000), dial(&w, tune, true, b'K', b"")).await else { continue };
        let mut b = [0u8; 8]; let Ok(Ok(())) = timeout(ms(4_000), rx.read_exact(&mut b)).await.map(|r| r.map(|_| ())) else { continue };
        confirmed = confirmed.max(u64::from_be_bytes(b));
        let mut next = confirmed + 1; // resend everything unconfirmed
        let (ctx, mut crx) = tokio::sync::mpsc::unbounded_channel();
        let reader = tokio::spawn(async move { let mut b = [0u8; 8]; while rx.read_exact(&mut b).await.is_ok() { if ctx.send(u64::from_be_bytes(b)).is_err() { break } } });
        'link: while confirmed < total {
            while next <= typed() { let mut m = [b'x'; 9]; m[..8].copy_from_slice(&next.to_be_bytes()); if tx.write_all(&m).await.is_err() { break 'link } next += 1; }
            tokio::select! { c = crx.recv() => match c { Some(c) => { confirmed = confirmed.max(c); worst = worst.max((typed() - confirmed.min(typed())) as f64 / 10.);
                    if t0.elapsed() > ms(45_000) && caught.is_none() && typed() - confirmed <= 12 { caught = Some(t0.elapsed().as_secs_f64() - 45.) } }, None => break 'link }, _ = sleep(ms(20)) => {} }
        }
        reader.abort();
    }
    let a = w.session.applied.lock().unwrap();
    ensure!(a.iter().copied().eq(1..=total), "keys lost, repeated or reordered");
    println!("keystrokes: typed {total}, applied {} once and in order; {} resends skipped; {dials} dials; caught up {:.1} s after the link returned; finished at {:.1} s", a.len(), w.session.skipped.load(SeqCst), caught.unwrap_or(f64::NAN), t0.elapsed().as_secs_f64());
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let a: Vec<String> = std::env::args().skip(1).collect(); let n = |i: usize| a[i].parse::<u32>().unwrap();
    match a[0].as_str() {
        "connect" => connect(start(BASE)?, n(1) as usize).await, "classical" => classical().await,
        "screen" => screen(None, &a[1], n(2), n(3), n(4), a.get(5).is_some_and(|x| x == "bbr")).await,
        "idle" => idle(n(1) as u64).await, "outage" => outage().await, "serve" => {
            let tune = Tune { dgram_buf: a[3].parse()?, ..BASE };
            let (cert, ..) = listen(a[1].parse()?, tune, unhex(&a[2]))?;
            println!("{}", hex(&cert)); sleep(ms(600_000)).await; Ok(())
        }
        "key" => { let d = Ed25519KeyPair::generate_pkcs8(&aws_lc_rs::rand::SystemRandom::new())?; std::fs::write("user.key", d.as_ref())?;
            println!("{}", hex(Ed25519KeyPair::from_pkcs8(d.as_ref())?.public_key().as_ref())); Ok(()) }
        "remote" => {
            let user = Ed25519KeyPair::from_pkcs8(&std::fs::read("user.key")?)?;
            let w = World { addr: a[1].parse()?, cert: unhex(&a[2]).into(), user, session: Default::default(), sent: Default::default() };
            if a[3] == "connect" { connect(w, n(4) as usize).await } else { screen(Some(w), &a[3], n(4), n(5), n(6), false).await }
        }
        _ => bail!("mode?"),
    }
}
