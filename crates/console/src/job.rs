//! One active worker per console, with room for one cancelled command to wind down. A stopped worker may finish its current
//! system call, but can no longer publish anything to the next command.
use anyhow::{Result, ensure};
use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, TryRecvError},
};

#[derive(Default)]
pub struct Job {
    stop: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
    output: Option<Receiver<String>>,
    display: Arc<Mutex<Option<String>>>,
    stopping: Option<std::thread::JoinHandle<()>>,
}
impl Drop for Job {
    fn drop(&mut self) {
        self.cancel();
    }
}
impl Job {
    /// Only the latest dashboard is useful. Ordinary command output never enters this channel.
    pub fn dashboard(&self) -> Option<String> {
        self.display.lock().unwrap().take()
    }
    pub fn cancel(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.output = None;
    }
    pub fn start(&mut self, line: String, dir: PathBuf, device: String) -> Result<()> {
        ensure!(self.output.is_none(), "A command is already running");
        let (send, recv) = mpsc::sync_channel(16);
        let stop = Arc::new(AtomicBool::new(false));
        let cancelled = stop.clone();
        ensure!(dir.symlink_metadata()?.is_dir(), "Invalid console directory");
        if self.worker.as_ref().is_some_and(|t| !t.is_finished()) {
            ensure!(self.stopping.as_ref().is_none_or(|t| t.is_finished()), "Previous commands are still stopping. Try again shortly.");
            self.stopping = self.worker.take();
        }
        self.display = Arc::default();
        let display = self.display.clone();
        self.worker = Some(std::thread::Builder::new().name("console".into()).spawn(move || {
            let result =
                super::run(&line, &dir, &device, &|| cancelled.load(Ordering::Relaxed), &mut |frame| *display.lock().unwrap() = Some(frame), &mut |text| {
                    let mut part = text;
                    while part.len() > 8192 {
                        let end = part.floor_char_boundary(8192);
                        if send.send(part[..end].to_owned()).is_err() {
                            return;
                        }
                        part = &part[end..];
                    }
                    let _ = send.send(if part.ends_with('\n') { part.to_owned() } else { format!("{part}\n") });
                });
            if let Err(e) = result {
                let _ = send.send(format!("{}\n", super::clean(&e.to_string())));
            }
        })?);
        self.output = Some(recv);
        self.stop = stop;
        Ok(())
    }
    pub fn poll(&mut self) -> (String, bool) {
        let Some(rx) = &self.output else { return (String::new(), true) };
        let mut out = String::new();
        while out.len() < 16384 {
            match rx.try_recv() {
                Ok(s) => out.push_str(&s),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    if let Some(thread) = self.worker.take() {
                        let _ = thread.join();
                    }
                    self.output = None;
                    return (out, true);
                }
            }
        }
        (out, false)
    }
}

#[test]
fn output_survives_poll_boundaries_and_cancel() {
    let dir = std::env::temp_dir().join(format!("yon-output-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let text = format!("{}\n\n", "界".repeat(9000));
    std::fs::write(dir.join("large"), &text).unwrap();
    let mut job = Job::default();
    for (line, expected) in [("cat large", text.as_str()), ("echo hello | tee greeting | grep hello", "hello\n")] {
        job.start(line.into(), dir.clone(), String::new()).unwrap();
        let mut result = String::new();
        loop {
            let (out, done) = job.poll();
            result.push_str(&out);
            if done {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert_eq!(result, expected);
    }
    assert!(super::files::save(&dir, "greeting", "changed").is_err());
    job.start("cat large".into(), dir.clone(), String::new()).unwrap();
    job.cancel();
    assert_eq!(job.poll(), (String::new(), true));
    std::fs::remove_dir_all(dir).unwrap();
}
