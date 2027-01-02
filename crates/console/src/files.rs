//! Flat, private workspace. File operands can never name an app key or a profile.
use anyhow::{Context, Result, bail, ensure};
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
};

pub fn path(dir: &Path, name: &str) -> Result<PathBuf> {
    ensure!(!name.is_empty() && !name.starts_with(['.', '-']) && !name.contains(['/', '\\']) && !name.chars().any(char::is_control), "Use a plain file name");
    let file = dir.join(name);
    match file.symlink_metadata() {
        Ok(m) => ensure!(m.is_file(), "Expected a regular file"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    Ok(file)
}

pub fn read(dir: &Path, name: &str) -> Result<String> {
    let mut text = String::new();
    File::open(path(dir, name)?)?.take(super::LIMIT as u64 + 1).read_to_string(&mut text)?;
    ensure!(text.len() <= super::LIMIT, "File exceeds 1 MiB");
    Ok(text)
}

fn create(file: &Path, write: impl FnOnce(File) -> Result<()>) -> Result<()> {
    let out = File::create_new(file)?;
    if let Err(e) = write(out) {
        let _ = fs::remove_file(file);
        return Err(e);
    }
    Ok(())
}
pub fn save(dir: &Path, name: &str, data: &str) -> Result<()> {
    create(&path(dir, name)?, |mut out| Ok(out.write_all(data.as_bytes())?))
}
fn copy(mut input: impl Read, mut output: impl Write) -> Result<()> {
    const MAX: u64 = 100 << 20;
    ensure!(std::io::copy(&mut input.by_ref().take(MAX + 1), &mut output)? <= MAX, "File exceeds 32 MiB");
    Ok(())
}
pub fn run(args: &[String], dir: &Path, emit: &mut dyn FnMut(&str)) -> Result<()> {
    let cmd = &args[0];
    let a = &args[1..];
    match (cmd.as_str(), a) {
        ("pwd", []) => emit("/home/phone"),
        ("ls", []) | ("ls", [_]) => {
            ensure!(a.is_empty() || matches!(a[0].as_str(), "-l" | "-a" | "-la" | "-al" | "."), "Usage: ls [-la]");
            let mut list = Vec::new();
            for entry in fs::read_dir(dir)? {
                let entry = entry?;
                let name = entry.file_name().to_string_lossy().into_owned();
                if path(dir, &name).is_err() {
                    continue;
                }
                list.push(if a.first().is_some_and(|s| s.contains('l')) { format!("{:>10}  {name}", entry.metadata()?.len()) } else { name });
            }
            list.sort();
            emit(&list.join("\n"));
        }
        ("touch", [name]) => {
            File::options().create(true).append(true).open(path(dir, name)?)?.set_modified(std::time::SystemTime::now())?;
        }
        ("rm", [name]) => fs::remove_file(path(dir, name)?)?,
        ("mv" | "cp", [from, to]) => {
            let src = path(dir, from)?;
            create(&path(dir, to)?, |out| copy(File::open(&src)?, out))?;
            if cmd == "mv" {
                fs::remove_file(src)?;
            }
        }
        ("gzip", [name]) => create(&path(dir, &format!("{name}.gz"))?, |out| {
            let mut gz = GzEncoder::new(out, Compression::default());
            copy(File::open(path(dir, name)?)?, &mut gz)?;
            gz.finish()?;
            Ok(())
        })?,
        ("gunzip", [name]) => {
            create(&path(dir, name.strip_suffix(".gz").context("Expected a .gz file")?)?, |out| copy(GzDecoder::new(File::open(path(dir, name)?)?), out))?
        }
        ("tar", [flag, name, rest @ ..]) if flag.trim_start_matches('-') == "cf" && !rest.is_empty() => create(&path(dir, name)?, |out| {
            let mut archive = tar::Builder::new(out);
            for item in rest {
                ensure!(item != name, "Cannot archive itself");
                archive.append_file(item, &mut File::open(path(dir, item)?)?)?;
            }
            archive.finish()?;
            Ok(())
        })?,
        ("tar", [flag, name]) if flag.trim_start_matches('-') == "tf" => {
            let mut archive = tar::Archive::new(File::open(path(dir, name)?)?.take(32 << 20));
            for item in archive.entries()?.take(4000) {
                emit(&item?.path()?.to_string_lossy());
            }
        }
        _ => bail!("Use ls [-la], touch FILE, rm FILE, cp/mv FROM TO, gzip/gunzip FILE or tar cf ARCHIVE FILE... / tar tf ARCHIVE"),
    }
    Ok(())
}
#[test]
fn rejects_paths_and_links() {
    let root = std::env::temp_dir();
    for name in ["../device_key", "/etc/passwd", "..", "a/b", "a\\b", ""] {
        assert!(path(&root, name).is_err());
    }
    let link = root.join(format!("console-link-{}", std::process::id()));
    std::os::unix::fs::symlink(&root, &link).unwrap();
    assert!(path(&root, link.file_name().unwrap().to_str().unwrap()).is_err());
    fs::remove_file(link).unwrap();
}
