//! Demo, not a product: see poc/demo/README.md.
mod client; mod net; mod predict; mod screen; mod server; mod time;
use anyhow::{Context, Result, bail};
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use std::{io::{BufRead, Write}, process::{Command, Stdio}, time::Instant};

pub fn hex(b: &[u8]) -> String { b.iter().map(|x| format!("{x:02x}")).collect() }
fn unhex(s: &str) -> Result<Vec<u8>> { (0..s.len() / 2).map(|i| Ok(u8::from_str_radix(s.get(2 * i..2 * i + 2).context("hex")?, 16)?)).collect() }
pub fn base64(b: &[u8]) -> String {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    b.chunks(3).flat_map(|c| { let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32; (0..4).map(move |i| if i <= c.len() { T[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' }) }).collect()
}
const HELP: &str = "fsrsh-demo [--no-predict] [--addr IP] [--ssh 'ssh OPTIONS'] HOST [-- COMMAND]\nfsrsh-demo time [-n TIMES] HOST [-- COMMAND]   how long one command takes, against SSH\nfsrsh-demo stat      live numbers of running sessions\nInside a session, Enter ~ . quits at once.";

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let r = match a.first().map(String::as_str) {
        Some("server") => serve(&a[1..]).map(|_| 0),
        Some("start") => start(&a[1..]).map(|_| 0),
        Some("stat") => stat(),
        None | Some("-h" | "--help") => { println!("{HELP}"); Ok(0) }
        _ => connect(a),
    };
    match r { Ok(c) => std::process::exit(c), Err(e) => { eprintln!("fsrsh demo: {e:#}"); std::process::exit(255) } }
}
/// On the server, run by ssh: starts the session in the background and prints how to reach it.
fn start(a: &[String]) -> Result<()> {
    use std::os::unix::process::CommandExt;
    let mut c = Command::new(std::env::current_exe()?); c.arg("server").args(a).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::inherit());
    unsafe { c.pre_exec(|| { libc::setsid(); libc::signal(libc::SIGHUP, libc::SIG_IGN); Ok(()) }); }
    let mut ch = c.spawn()?; let mut l = String::new(); std::io::BufReader::new(ch.stdout.take().unwrap()).read_line(&mut l)?;
    if l.is_empty() { bail!("the session did not start") } print!("{l}"); Ok(std::io::stdout().flush()?)
}
fn serve(a: &[String]) -> Result<()> {
    let [key, addr, cols, rows, cursor, cmd @ ..] = a else { bail!("server arguments") };
    // Prefer the VPN address: this is demo code and should not face the internet.
    let ip = if addr != "auto" { addr.parse()? } else {
        let o = Command::new("ip").args(["-4", "-o", "addr", "show", "wt0"]).output().map(|o| String::from_utf8_lossy(&o.stdout).to_string()).unwrap_or_default();
        match o.split_whitespace().skip_while(|w| *w != "inet").nth(1).and_then(|s| s.split('/').next()?.parse().ok()) { Some(ip) => ip,
            None => std::env::var("SSH_CONNECTION").context("no NetBird address and no SSH_CONNECTION; use --addr")?.split(' ').nth(2).context("SSH_CONNECTION")?.parse()? } };
    server::run(server::Args { key: unhex(key)?, ip, cols: cols.parse()?, rows: rows.parse()?, cursor: cursor.parse()?, cmd: cmd.iter().map(|c| Ok(String::from_utf8(unhex(c)?)?)).collect::<Result<_>>()? })
}
fn connect(a: Vec<String>) -> Result<i32> {
    let mut o = client::Opts { ssh: vec!["ssh".into()], host: String::new(), addr: None, cmd: vec![], no_predict: false }; let (mut time, mut n) = (false, 10);
    let mut it = a.into_iter();
    while let Some(x) = it.next() { match x.as_str() {
        "--no-predict" => o.no_predict = true, "--addr" => o.addr = it.next(), "--ssh" => o.ssh = it.next().context("--ssh")?.split_whitespace().map(Into::into).collect(),
        "time" if o.host.is_empty() && !time => time = true, "-n" if time => n = it.next().context("-n")?.parse()?,
        "--" => o.cmd = it.by_ref().collect(), _ if x.starts_with('-') || !o.host.is_empty() => bail!("{HELP}"), _ => o.host = x } }
    if o.host.is_empty() { bail!("{HELP}") }
    if time { return time::run(o.ssh, o.host, o.addr, o.cmd, n) }
    let t0 = Instant::now(); let raw = client::Raw::on()?;
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
    let r = rt.block_on(async {
        let mut stdin = client::reader(); let (cur, early) = client::cursor(&mut stdin).await;
        let key = Ed25519KeyPair::generate()?; let public = hex(key.public_key().as_ref()); let (cols, rows) = client::size();
        let (ssh, host, addr, cmd) = (o.ssh.clone(), o.host.clone(), o.addr.clone().unwrap_or("auto".into()), o.cmd.iter().map(|c| hex(c.as_bytes())).collect::<Vec<_>>().join(" "));
        let boot = tokio::task::spawn_blocking(move || bootstrap(&ssh, &host, &format!("{public} {addr} {cols} {rows} {} {cmd}", cur.0)));
        client::run(o, key, boot, stdin, early, cur, t0).await
    });
    rt.shutdown_background(); drop(raw); r
}
/// Starts the session over ssh, sending this program along the first time.
fn bootstrap(ssh: &[String], host: &str, args: &str) -> Result<(std::net::SocketAddr, Vec<u8>)> {
    let exe = std::fs::read("/proc/self/exe")?; let id = &hex(aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, &exe).as_ref())[..16];
    let ssh = |script: String, input: Option<&[u8]>| -> Result<std::process::Output> {
        let mut c = Command::new(&ssh[0]).args(&ssh[1..]).args(["-T", "-o", "BatchMode=yes", "-o", "ConnectTimeout=20", host, &format!("sh -c '{script}'")])
            .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().context("ssh")?;
        if let Some(b) = input { let _ = c.stdin.take().unwrap().write_all(b); }
        Ok(c.wait_with_output()?)
    };
    let path = format!("$HOME/.cache/fsrsh-demo/{id}"); let go = format!("[ -x \"{path}\" ] || {{ echo MISSING; exit 0; }}; exec \"{path}\" start {args}");
    let mut out = ssh(go.clone(), None)?;
    if String::from_utf8_lossy(&out.stdout).contains("MISSING") {
        let mut z = flate2::write::GzEncoder::new(vec![], flate2::Compression::best()); z.write_all(&exe)?; let z = z.finish()?;
        let up = ssh(format!("umask 077; mkdir -p \"$HOME/.cache/fsrsh-demo\" && find \"$HOME/.cache/fsrsh-demo\" -type f -mmin +5 -delete; gzip -d > \"{path}.$$\" && chmod 700 \"{path}.$$\" && mv \"{path}.$$\" \"{path}\""), Some(&z))?;
        if !up.status.success() { bail!("copying the demo failed: {}", String::from_utf8_lossy(&up.stderr).trim()) }
        out = ssh(go, None)?;
    }
    let s = String::from_utf8_lossy(&out.stdout).to_string();
    let l = s.lines().find(|l| l.starts_with("FSRSH ")).with_context(|| format!("ssh: {}", String::from_utf8_lossy(&out.stderr).trim()))?;
    let mut w = l.split(' ').skip(1); Ok((w.next().context("address")?.parse()?, unhex(w.next().context("certificate")?)?))
}
fn stat() -> Result<i32> {
    let d = std::path::Path::new(&std::env::var_os("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR")?).join("fsrsh-demo");
    loop {
        let mut s = String::from("\x1b[H\x1b[2Jfsrsh demo sessions, IP bytes both ways (Ctrl-C to leave)\n\n"); let mut n = 0;
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            if !std::path::Path::new("/proc").join(e.file_name()).exists() { let _ = std::fs::remove_file(e.path()); continue }
            if let Ok(l) = std::fs::read_to_string(e.path()) { s += &l; s.push('\n'); n += 1 }
        }
        if n == 0 { s += "none\n" } print!("{s}"); std::io::stdout().flush()?; std::thread::sleep(std::time::Duration::from_secs(1));
    }
}
