//! Saved Android destinations are data, never shell commands.
use crate::target::Options;
#[cfg(target_os = "android")]
use anyhow::{Context, bail};
use anyhow::{Result, ensure};
use serde::Deserialize;
use std::path::Path;

#[derive(Deserialize)]
struct Profile {
    name: String,
    host: String,
    user: String,
    port: String,
    key: String,
    #[serde(default)]
    archived: bool,
}

fn select(profiles: &[Profile], home: &Path, name: &str, options: &mut Options) -> Result<bool> {
    let mut found = profiles.iter().filter(|p| p.name == name && !p.archived);
    let Some(p) = found.next() else {
        ensure!(!profiles.iter().any(|p| p.name == name), "Restore {name} in Profiles before connecting");
        return Ok(false);
    };
    ensure!(found.next().is_none(), "Several profiles named {name}. Rename one in Profiles.");
    let imported = p.key.strip_prefix("identity-").is_some_and(|s| s.len() == 36 && s.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-'));
    ensure!(p.key == "device_key" || imported, "Choose a key for {name} in Profiles");
    let key = home.join(&p.key);
    if options.key.is_none() {
        ensure!(key.is_file(), "Choose a new key for {name} in Profiles");
        options.key = Some(key);
    }
    options.host = p.host.clone();
    options.port.get_or_insert(p.port.parse()?);
    options.user.get_or_insert_with(|| p.user.clone());
    Ok(true)
}

#[cfg(target_os = "android")]
pub fn profiles(name: Option<&str>, options: &mut Options, explicit: bool) -> Result<bool> {
    let Some(file) = std::env::var_os("YON_PROFILES") else { return Ok(false) };
    let data = std::fs::read(&file).context("Cannot read saved profiles. Reopen Local shell.")?;
    let profiles: Vec<Profile> = serde_json::from_slice(&data)?;
    let home = Path::new(&file).parent().context("No app directory")?;
    if let Some(name) = name {
        if select(&profiles, home, name, options)? {
            return Ok(true);
        }
        if explicit {
            bail!("No active profile named {name}")
        }
        options.key.get_or_insert_with(|| home.join("device_key"));
    } else {
        for p in profiles.iter().filter(|p| !p.archived) {
            println!("{}  {}@{}  port {}", p.name, p.user, p.host, p.port);
        }
    }
    Ok(false)
}

#[cfg(target_os = "android")]
pub fn speedtest(args: &[String]) -> Result<()> {
    use std::{
        io::Read,
        time::{Duration, Instant},
    };
    if !args.is_empty() {
        println!("speedtest   Cloudflare HTTPS, 10 MB down and 2 MB up plus overhead. Includes connection setup.");
        return Ok(());
    }
    println!("Cloudflare HTTPS · 10 MB down, 2 MB up · Ctrl-C to stop");
    let start = Instant::now();
    let response = attohttpc::get("https://speed.cloudflare.com/__down?bytes=10000000")
        .follow_redirects(false)
        .timeout(Duration::from_secs(60))
        .send()?
        .error_for_status()?;
    ensure!(response.is_success(), "Download refused");
    println!("First response   {:.0} ms", start.elapsed().as_secs_f64() * 1000.);
    let n = std::io::copy(&mut response.take(10_000_001), &mut std::io::sink())?;
    ensure!(n == 10_000_000, "Unexpected download size ({n} bytes)");
    println!("Download         {:.2} Mbps", 80. / start.elapsed().as_secs_f64());
    let data = vec![0u8; 2_000_000];
    let start = Instant::now();
    let response =
        attohttpc::post("https://speed.cloudflare.com/__up").bytes(data).follow_redirects(false).timeout(Duration::from_secs(60)).send()?.error_for_status()?;
    ensure!(response.is_success(), "Upload refused");
    println!("Upload           {:.2} Mbps", 16. / start.elapsed().as_secs_f64());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names_are_literal_and_missing_keys_never_fall_back() {
        let record = r#"{"name":"a @ b","host":"server","user":"u","port":"4440","key":"device_key"}"#;
        let mut p: Vec<Profile> = serde_json::from_str(&format!("[{record},{record}]")).unwrap();
        let home = std::env::temp_dir().join(format!("yon-local-{}", std::process::id()));
        std::fs::create_dir(&home).unwrap();
        let find = |entries: &[Profile], options: &mut Options| select(entries, &home, "a @ b", options);
        assert!(find(&p, &mut Options::default()).is_err());
        std::fs::write(home.join("device_key"), []).unwrap();
        assert!(find(&p, &mut Options::default()).is_err());
        p.pop();
        let mut o = Options { port: Some(555), ..Default::default() };
        assert!(find(&p, &mut o).unwrap());
        assert_eq!((o.host.as_str(), o.port, o.user.as_deref()), ("server", Some(555), Some("u")));
        assert_eq!(o.key, Some(home.join("device_key")));
        p[0].archived = true;
        assert!(find(&p, &mut Options::default()).is_err());
        assert!(!select(&p, &home, "unrelated", &mut Options::default()).unwrap());
        p[0].archived = false;
        p[0].key = "../other".into();
        assert!(find(&p, &mut Options::default()).is_err());
        std::fs::remove_dir_all(home).unwrap();
    }
}
