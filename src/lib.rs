use anyhow::{Context, Result, ensure};
use std::{
    env, fs,
    io::Write,
    path::{Component, Path, PathBuf},
    process::Command,
};
pub mod tools;
pub mod vault;
pub mod workspace;

pub fn run(c: &mut Command) -> Result<()> {
    let name = c.get_program().to_string_lossy().into_owned();
    let status = c.status().with_context(|| format!("Cannot run {name}"))?;
    ensure!(status.success(), "{name} exited with {status}");
    Ok(())
}
pub fn read(c: &mut Command) -> Result<String> {
    let out = c
        .output()
        .with_context(|| format!("Cannot run {:?}", c.get_program()))?;
    ensure!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(String::from_utf8(out.stdout)?.trim().to_owned())
}
pub fn write(path: &Path, data: &[u8]) -> Result<()> {
    let dir = path.parent().context("missing parent")?;
    fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(data)?;
    tmp.persist(path)?;
    Ok(())
}
pub fn name(n: &str) -> Result<()> {
    ensure!(
        !n.is_empty()
            && !n.starts_with(['.', '-'])
            && n.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
        "invalid name {n:?}"
    );
    Ok(())
}
pub fn relative(p: &Path) -> Result<()> {
    ensure!(
        !p.as_os_str().is_empty()
            && p.components()
                .all(|c| matches!(c,Component::Normal(x) if x!=".git" && x!=".local")),
        "expected a relative workspace path: {}",
        p.display()
    );
    Ok(())
}
pub fn home() -> Result<PathBuf> {
    if let Some(dir) = env::var_os("SERVICES_SHIP_HOME").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(dir));
    }
    Ok(PathBuf::from(env::var_os("HOME").context("missing HOME")?).join(".config/services-ship"))
}
pub fn vaults_dir() -> Result<PathBuf> {
    if let Some(dir) = env::var_os("SERVICES_SHIP_VAULT_DIR").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(dir));
    }
    if let Some(dir) = env::var_os("SERVICES_SHIP_HOME").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(dir).join("vaults"));
    }
    Ok(PathBuf::from(env::var_os("HOME").context("missing HOME")?).join(".vault/services-ship"))
}
