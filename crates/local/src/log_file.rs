//! A log that several processes write to, and that does not grow without a limit.

use std::fs::{File, OpenOptions};
use std::io::Result;
use std::path::Path;

/// The log, open for writing at its end. One larger than `max` starts again, and the old one is
/// kept until then. Ask for it before each line, or it can grow for as long as a process runs.
pub fn open(path: &Path, max: u64) -> Result<File> {
    if is_full(path, max) {
        let _ = start_again(path, max); // or else go on with this one
    }
    OpenOptions::new().create(true).append(true).open(path)
}

fn is_full(path: &Path, max: u64) -> bool {
    path.metadata().is_ok_and(|meta| meta.len() > max)
}

/// Only one process may do this at a time: a second one would put the new, almost empty log in the
/// place of the old one. It does not wait for its turn, so nobody can stop another by holding the
/// lock.
fn start_again(path: &Path, max: u64) -> Result<()> {
    let lock = OpenOptions::new().create(true).write(true).truncate(false).open(path.with_extension("lock"))?;
    lock.try_lock()?;
    if is_full(path, max) {
        std::fs::rename(path, path.with_extension("old"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::path::PathBuf;
    use std::sync::Barrier;

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("yon-log-{name}-{}", std::process::id()));
            std::fs::create_dir(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    #[test]
    fn it_starts_again_while_processes_have_it_open() {
        let dir = Folder::new("again");
        let (log, old) = (dir.0.join("a.log"), dir.0.join("a.old"));
        // Sessions keep the log they started with.
        let mut kept = Vec::new();
        for line in 0..100 {
            let mut file = open(&log, 50).unwrap();
            writeln!(file, "line {line:04}").unwrap();
            kept.push(file);
            assert!(log.metadata().unwrap().len() <= 60, "one line more than the limit at most");
        }
        assert!(read(&log).ends_with("line 0099\n"));
        assert_eq!(read(&old) + &read(&log), (100 - 10..100).map(|line| format!("line {line:04}\n")).collect::<String>());
    }

    #[test]
    fn the_old_one_survives_many_writers() {
        let dir = Folder::new("many");
        for round in 0..50 {
            let (log, old) = (dir.0.join(format!("{round}.log")), dir.0.join(format!("{round}.old")));
            let before = "x".repeat(1001);
            std::fs::write(&log, &before).unwrap();
            let start = Barrier::new(8);
            std::thread::scope(|scope| {
                for _ in 0..8 {
                    scope.spawn(|| {
                        start.wait();
                        writeln!(open(&log, 1000).unwrap(), "line").unwrap();
                    });
                }
            });
            drop(open(&log, 1000).unwrap()); // on Windows, something else may have been in the way
            let all = read(&old) + &read(&log);
            assert!(read(&old).starts_with(&before), "round {round}");
            assert_eq!(all.lines().map(|line| line.matches("line").count()).sum::<usize>(), 8, "round {round}");
        }
    }

    #[test]
    fn nobody_can_stop_it_by_holding_the_lock() {
        let dir = Folder::new("lock");
        let log = dir.0.join("a.log");
        std::fs::write(&log, "too long\n").unwrap();
        let lock = File::create(dir.0.join("a.lock")).unwrap();
        lock.lock().unwrap();
        writeln!(open(&log, 5).unwrap(), "more").unwrap();
        assert_eq!(read(&log), "too long\nmore\n");
        drop(lock);
        writeln!(open(&log, 5).unwrap(), "new").unwrap();
        assert_eq!(read(&log), "new\n");
    }
}
