//! Saved Android destinations are data, never shell commands.
use crate::target::Options;
#[cfg(any(target_os = "android", all(test, target_os = "linux")))]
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

/// Asks the app about a server that is not known yet. The app shows the question outside the
/// terminal. Only an answer to this very question, from the process that started us, is a yes.
#[cfg(any(target_os = "android", all(test, target_os = "linux")))]
pub async fn check_host(app: &Path, parent: Option<rustix::process::Pid>, server: &str, fingerprint: &str) -> Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let ask = async {
        let mut socket = tokio::net::UnixStream::connect(app).await?;
        let (peer, parent) = (socket.peer_cred()?, parent.map(|p| p.as_raw_nonzero().get()));
        ensure!(peer.uid() == rustix::process::geteuid().as_raw() && parent.is_some() && peer.pid() == parent, "another program answers");
        let mut number = [0; 16];
        aws_lc_rs::rand::fill(&mut number).ok().context("the system has no random numbers")?;
        let question = format!("{:032x}", u128::from_ne_bytes(number));
        let text = serde_json::json!({ "question": question, "server": server, "fingerprint": fingerprint });
        socket.write_all(format!("{text}\n").as_bytes()).await?;
        let mut answer = String::new();
        socket.take(64).read_to_string(&mut answer).await?;
        match answer.strip_prefix(&question) {
            Some(" trust") => Ok(true),
            Some(" refuse") => Ok(false),
            _ => bail!("no answer"),
        }
    };
    ensure!(ask.await.context("not connected: yon could not ask you about the server's key")?, "not connected: the server's key was not accepted");
    Ok(())
}

#[cfg(target_os = "android")]
#[path = "speed.rs"]
mod speed;

#[cfg(target_os = "android")]
pub fn speedtest(args: &[String]) -> Result<()> {
    ensure!(args.is_empty() || args == ["--help"], "Usage: speedtest");
    println!("{} · Ctrl-C to stop", speed::TITLE);
    if args.is_empty() {
        let mut values = Vec::new();
        for _ in 0..speed::STEPS {
            println!("{}", speed::step(&mut values, &|| false)?);
        }
        println!("{}", speed::summary(&values));
    }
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

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn only_the_apps_answer_to_this_question_is_a_yes() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let path = std::env::temp_dir().join(format!("yon-host-check-{}", std::process::id()));
        let (me, parent) = (Some(rustix::process::getpid()), rustix::process::getppid());
        // Nobody listens.
        assert!(check_host(&path, me, "[server]:444", "SHA256:x").await.is_err());
        let app = tokio::net::UnixListener::bind(&path).unwrap();
        let other = "0".repeat(32);
        for (expected, answer, accepted) in [
            (me, "QUESTION trust", true),
            (me, "QUESTION refuse", false),
            (me, "QUESTION trust\n", false),
            (me, "QUESTION", false),
            (me, "trust", false),
            (me, &format!("{other} trust"), false),
            (me, "", false),
            (parent, "QUESTION trust", false),
            (None, "QUESTION trust", false),
        ] {
            let reply = async {
                let mut socket = BufReader::new(app.accept().await.unwrap().0);
                let mut line = String::new();
                socket.read_line(&mut line).await.unwrap();
                if expected != me {
                    return assert!(line.is_empty(), "asked another program");
                }
                let asked: serde_json::Value = serde_json::from_str(&line).unwrap();
                assert_eq!((asked["server"].as_str(), asked["fingerprint"].as_str()), (Some("[server]:444"), Some("SHA256:x")));
                let question = asked["question"].as_str().unwrap();
                assert!(question.len() == 32 && question != other);
                socket.write_all(answer.replace("QUESTION", question).as_bytes()).await.unwrap();
            };
            let (result, ()) = tokio::join!(check_host(&path, expected, "[server]:444", "SHA256:x"), reply);
            assert_eq!(result.is_ok(), accepted, "{answer}");
        }
        std::fs::remove_file(path).unwrap();
    }
}
