use crate::{name, relative, run};
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    env, fs, io,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tool {
    version: String,
    platform: String,
    url: String,
    sha256: String,
    bin: PathBuf,
    format: String,
}

pub fn prepare(root: &Path, action: &str, filter: Option<&str>) -> Result<std::ffi::OsString> {
    let lock = root.join("services-ship.lock");
    let tools: BTreeMap<String, Tool> = if lock.exists() {
        toml::from_str(&fs::read_to_string(lock)?)?
    } else {
        BTreeMap::new()
    };
    if let Some(n) = filter {
        ensure!(tools.contains_key(n), "tool not locked: {n}");
    }
    let base = root.join(".local/tools");
    let cache = root.join(".local/cache/tools");
    let mut paths = vec![];
    for (n, t) in tools {
        name(&n)?;
        name(&t.version)?;
        relative(&t.bin)?;
        ensure!(
            t.sha256.len() == 64 && t.sha256.bytes().all(|x| x.is_ascii_hexdigit()),
            "invalid sha256 for {n}"
        );
        let dir = base.join(&n).join(format!("{}-{}", t.version, t.sha256));
        let bin = dir.join(&t.bin);
        paths.push(bin.parent().unwrap().to_owned());
        if filter.is_some_and(|v| v != n) {
            continue;
        }
        if action == "list" {
            println!(
                "{n} {} {}",
                t.version,
                if bin.is_file() {
                    "installed"
                } else {
                    "missing"
                }
            );
            continue;
        }
        if action == "clean" {
            let path = cache.join(&n);
            if path.exists() {
                fs::remove_dir_all(path)?;
            }
            continue;
        }
        ensure!(
            t.platform == format!("{}-{}", env::consts::OS, env::consts::ARCH),
            "no compatible lock entry for {n} on this platform"
        );
        if !bin.is_file() {
            ensure!(action != "doctor", "{n} missing, run setup");
            ensure!(t.url.starts_with("https://"), "expected https for {n}");
            let folder = cache.join(&n);
            fs::create_dir_all(&folder)?;
            let file = folder.join(&t.sha256);
            if !file.exists() {
                let tmp = tempfile::NamedTempFile::new_in(&folder)?;
                run(Command::new("curl")
                    .args([
                        "--proto",
                        "=https",
                        "--proto-redir",
                        "=https",
                        "--retry",
                        "3",
                        "-fsSL",
                        "-o",
                    ])
                    .arg(tmp.path())
                    .arg(&t.url))?;
                verify(tmp.path(), &t.sha256)?;
                tmp.persist(&file)?;
            }
            verify(&file, &t.sha256)?;
            fs::create_dir_all(base.join(&n))?;
            let tmp = tempfile::tempdir_in(base.join(&n))?;
            match t.format.as_str() {
                "zip" => run(Command::new("unzip")
                    .arg("-q")
                    .arg(&file)
                    .arg("-d")
                    .arg(tmp.path()))?,
                "tar.gz" => run(Command::new("tar")
                    .arg("-xzf")
                    .arg(&file)
                    .arg("-C")
                    .arg(tmp.path()))?,
                _ => bail!("unsupported archive format for {n}"),
            }
            let exe = tmp.path().join(&t.bin);
            ensure!(
                exe.is_file()
                    && exe.canonicalize()?.starts_with(tmp.path().canonicalize()?)
                    && exe.metadata()?.permissions().mode() & 0o111 != 0,
                "missing executable in {n}"
            );
            fs::rename(tmp.path(), &dir)?;
            println!("Installed {n} {}", t.version);
        }
        if matches!(action, "doctor" | "update" | "install") {
            println!("{n} {} ready", t.version);
        }
    }
    paths.extend(env::split_paths(&env::var_os("PATH").unwrap_or_default()));
    Ok(env::join_paths(paths)?)
}
fn verify(file: &Path, sha: &str) -> Result<()> {
    let mut h = Sha256::new();
    io::copy(
        &mut fs::File::open(file).context("open cached tool")?,
        &mut h,
    )?;
    ensure!(
        format!("{:x}", h.finalize()) == sha,
        "tool checksum mismatch, run tools clean and check the lock"
    );
    Ok(())
}
