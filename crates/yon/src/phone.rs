//! Saved Android destinations are data, never shell commands.
use crate::target::Options;
#[cfg(any(target_os = "android", all(test, target_os = "linux")))]
use anyhow::Context;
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
            anyhow::bail!("No active profile named {name}")
        }
        options.key.get_or_insert_with(|| home.join("device_key"));
    } else {
        for p in profiles.iter().filter(|p| !p.archived) {
            println!("{}  {}@{}  port {}", p.name, p.user, p.host, p.port);
        }
    }
    Ok(false)
}

/// A private, one-use exchange with the parent app. Never send replies through the PTY.
#[cfg(any(target_os = "android", all(test, target_os = "linux")))]
async fn ask_app(app: &Path, parent: Option<rustix::process::Pid>, mut request: serde_json::Value) -> Result<zeroize::Zeroizing<String>> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut socket = tokio::net::UnixStream::connect(app).await?;
    let (peer, parent) = (socket.peer_cred()?, parent.map(|p| p.as_raw_nonzero().get()));
    ensure!(peer.uid() == rustix::process::geteuid().as_raw() && parent.is_some() && peer.pid() == parent, "another program answers");
    let mut number = [0; 16];
    aws_lc_rs::rand::fill(&mut number).ok().context("the system has no random numbers")?;
    let question = format!("{:032x}", u128::from_ne_bytes(number));
    request["question"] = serde_json::Value::String(question.clone());
    socket.write_all(format!("{request}\n").as_bytes()).await?;
    let mut answer = zeroize::Zeroizing::new(String::new());
    socket.take(65537).read_to_string(&mut answer).await?;
    ensure!(answer.len() <= 65536 && answer.starts_with(&question) && answer.as_bytes().get(32) == Some(&b' '), "no answer");
    answer.drain(..33);
    Ok(answer)
}

#[cfg(any(target_os = "android", all(test, target_os = "linux")))]
pub async fn check_host(app: &Path, parent: Option<rustix::process::Pid>, server: &str, fingerprint: &str) -> Result<()> {
    let answer = ask_app(app, parent, serde_json::json!({"server":server,"fingerprint":fingerprint}))
        .await
        .context("not connected: yon could not ask you about the server's key")?;
    ensure!(answer.as_str() == "trust", "not connected: the server's key was not accepted");
    Ok(())
}

#[cfg(any(target_os = "android", all(test, target_os = "linux")))]
pub async fn unlock_key(app: &Path, parent: Option<rustix::process::Pid>, file: &Path, fingerprint: &str, retry: bool) -> Result<zeroize::Zeroizing<String>> {
    let id = file.file_name().and_then(|v| v.to_str()).context("Missing key name")?;
    let answer = ask_app(app, parent, serde_json::json!({"id":id,"fingerprint":fingerprint,"retry":retry})).await.context("Key unlock cancelled")?;
    ensure!(!answer.is_empty() && !answer.chars().any(char::is_control), "Invalid passphrase");
    Ok(answer)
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
    async fn unlock_is_bound_to_question_and_never_a_host_answer() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let path = std::env::temp_dir().join(format!("yon-unlock-{}", std::process::id()));
        let app = tokio::net::UnixListener::bind(&path).unwrap();
        for answer in ["QUESTION test password", "stale test password", "", "QUESTION bad\n"] {
            let reply = async {
                let mut stream = BufReader::new(app.accept().await.unwrap().0);
                let mut line = String::new();
                stream.read_line(&mut line).await.unwrap();
                let request: serde_json::Value = serde_json::from_str(&line).unwrap();
                assert_eq!(request["id"], "device_key");
                assert_eq!(request["retry"], true);
                assert!(request.get("server").is_none());
                stream.write_all(answer.replace("QUESTION", request["question"].as_str().unwrap()).as_bytes()).await.unwrap();
            };
            let (result, ()) = tokio::join!(unlock_key(&path, Some(rustix::process::getpid()), Path::new("/private/device_key"), "SHA256:test", true), reply);
            assert_eq!(result.is_ok(), answer == "QUESTION test password");
        }
        std::fs::remove_file(path).unwrap();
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
