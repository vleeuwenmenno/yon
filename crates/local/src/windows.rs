//! What the programs of a server on Windows share.

use std::fs::{File, OpenOptions};
use std::io::{Error, ErrorKind, Result};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

/// A log larger than this starts again, and the old one is kept until then.
const MAX_LOG: u64 = 4 << 20;

static LOG: OnceLock<PathBuf> = OnceLock::new();

/// Where the system service keeps everything.
pub fn system_dir() -> PathBuf {
    std::env::var_os("ProgramData").map_or_else(|| r"C:\ProgramData".into(), PathBuf::from).join("yon")
}

/// From now on, the log goes to this file. Services have no other place for it.
pub fn log_to(path: &Path) -> Result<()> {
    if path.metadata().is_ok_and(|meta| meta.len() > MAX_LOG) {
        std::fs::rename(path, path.with_extension("old"))?;
    }
    LOG.set(path.into()).map_err(|_| Error::from(ErrorKind::AlreadyExists))?;
    log_file().map(drop)
}

/// The log, open for writing at its end.
pub fn log_file() -> Result<File> {
    OpenOptions::new().create(true).append(true).open(LOG.get().ok_or(ErrorKind::NotFound)?)
}

/// Date and time in UTC.
pub(crate) fn now() -> String {
    let seconds = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs());
    // From days to a date, counting years from March so that a leap day comes last.
    let days = seconds / 86400 + 719_468;
    let (era, day) = (days / 146_097, days % 146_097);
    let year = (day - day / 1460 + day / 36524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let (day, month) = (day - (153 * month + 2) / 5 + 1, if month < 10 { month + 3 } else { month - 9 });
    let year = year + era * 400 + u64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}Z", seconds / 3600 % 24, seconds / 60 % 60, seconds % 60)
}

/// An environment as Windows wants it: sorted, each ending in a zero, and one more at the end.
pub fn environment_block<'a>(environment: impl Iterator<Item = &'a (String, String)>) -> Vec<u16> {
    let mut list: Vec<_> = environment.filter(|(name, value)| !name.contains('\0') && !value.contains('\0')).collect();
    list.sort_by_key(|(name, _)| name.to_uppercase());
    let mut block: Vec<u16> = list.into_iter().flat_map(|(name, value)| format!("{name}={value}\0").encode_utf16().collect::<Vec<_>>()).collect();
    block.push(0);
    block
}

#[cfg(test)]
mod tests {
    #[test]
    fn it_knows_the_date() {
        let now = super::now();
        assert!(now.starts_with("20") && now.len() == 20 && now[5..7].parse::<u8>().is_ok_and(|month| (1..=12).contains(&month)), "{now}");
    }
}
