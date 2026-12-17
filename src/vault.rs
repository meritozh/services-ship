use crate::{home, name, read, relative, run, vaults_dir, write};
use anyhow::{Context, Result, bail, ensure};
use clap::Subcommand;
use std::{
    fs, io,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Subcommand)]
pub enum Account {
    Add {
        name: String,
        #[arg(long)]
        vault: String,
    },
    List,
    Use {
        name: String,
    },
    Status,
}
#[derive(Subcommand)]
pub enum Vault {
    Status,
    Sync,
    Backup,
}
#[derive(Subcommand)]
pub enum Secret {
    List,
    Import {
        key: String,
        #[arg(long)]
        file: PathBuf,
    },
    Set {
        key: String,
    },
    Get {
        key: String,
    },
    Export {
        key: String,
        #[arg(long)]
        file: PathBuf,
    },
}
fn private(repo: &str) -> Result<()> {
    let (owner, project) = repo.split_once('/').context("use owner/repo")?;
    name(owner)?;
    name(project)?;
    let visibility = read(Command::new("gh").args([
        "repo",
        "view",
        repo,
        "--json",
        "visibility",
        "--jq",
        ".visibility",
    ]))?;
    ensure!(visibility == "PRIVATE", "vault must be PRIVATE");
    Ok(())
}
pub fn account(action: Account, selected: Option<String>) -> Result<()> {
    let home = home()?;
    let accounts = home.join("accounts");
    fs::create_dir_all(&accounts)?;
    fs::set_permissions(&home, fs::Permissions::from_mode(0o700))?;
    match action {
        Account::Add { name: n, vault } => {
            name(&n)?;
            let repo = vault
                .trim_start_matches("git@github.com:")
                .trim_start_matches("https://github.com/")
                .trim_end_matches(".git");
            private(repo)?;
            let file = accounts.join(&n);
            ensure!(
                !file.exists() || fs::read_to_string(&file)? == repo,
                "account already points to another vault"
            );
            write(&file, repo.as_bytes())?;
            let v = open(Some(n.clone()))?;
            v.sync()?;
            write(&home.join("active"), n.as_bytes())?;
        }
        Account::List => {
            for entry in fs::read_dir(accounts)? {
                println!("{}", entry?.file_name().to_string_lossy())
            }
        }
        Account::Use { name: n } => {
            name(&n)?;
            ensure!(accounts.join(&n).is_file(), "unknown account");
            write(&home.join("active"), n.as_bytes())?;
        }
        Account::Status => {
            let v = open(selected)?;
            println!("{} {}", v.account, v.repo);
        }
    }
    Ok(())
}
pub struct Store {
    account: String,
    repo: String,
    path: PathBuf,
}
pub fn open(selected: Option<String>) -> Result<Store> {
    let h = home()?;
    let n = match selected {
        Some(n) => n,
        None => fs::read_to_string(h.join("active")).context("run account add first")?,
    };
    name(&n)?;
    let repo = fs::read_to_string(h.join("accounts").join(&n)).context("unknown account")?;
    Ok(Store {
        path: vaults_dir()?.join(&n),
        account: n,
        repo,
    })
}
impl Store {
    fn git(&self) -> Command {
        let mut cmd = Command::new("git");
        cmd.args([
            "-c",
            "credential.https://github.com.helper=",
            "-c",
            "credential.https://github.com.helper=!gh auth git-credential",
            "-C",
        ])
        .arg(&self.path);
        cmd
    }
    fn url(&self) -> String {
        format!("https://github.com/{}.git", self.repo)
    }
    fn check(&self) -> Result<()> {
        private(&self.repo)?;
        for args in [
            vec!["remote", "get-url", "origin"],
            vec!["remote", "get-url", "--push", "--all", "origin"],
        ] {
            ensure!(
                read(self.git().args(args))? == self.url(),
                "unexpected vault remote"
            );
        }
        ensure!(
            read(self.git().args(["branch", "--show-current"]))? == "main",
            "expected main"
        );
        Ok(())
    }
    pub fn sync(&self) -> Result<()> {
        if !self.path.exists() {
            private(&self.repo)?;
            let parent = self.path.parent().unwrap();
            fs::create_dir_all(parent)?;
            fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;
            run(Command::new("git")
                .args([
                    "-c",
                    "credential.https://github.com.helper=",
                    "-c",
                    "credential.https://github.com.helper=!gh auth git-credential",
                    "-c",
                    "init.defaultBranch=main",
                    "clone",
                    &self.url(),
                ])
                .arg(&self.path))?;
        }
        self.check()?;
        if !read(self.git().args(["ls-remote", "--heads", "origin", "main"]))?.is_empty() {
            run(self.git().args(["pull", "--ff-only", "origin", "main"]))?;
        }
        Ok(())
    }
    pub fn manage(&self, action: Vault) -> Result<()> {
        match action {
            Vault::Status => run(self.git().args(["status", "--short", "--branch"])),
            Vault::Sync => self.sync(),
            Vault::Backup => {
                self.sync()?;
                let tracked = self.path.join("secrets");
                if !tracked.exists() {
                    bail!("no secrets to back up");
                }
                run(self.git().args(["add", "--", "secrets"]))?;
                if !read(
                    self.git()
                        .args(["diff", "--cached", "--name-only", "--", "secrets"]),
                )?
                .is_empty()
                {
                    run(self.git().args([
                        "commit",
                        "-m",
                        "Update service assets",
                        "--",
                        "secrets",
                    ]))?;
                }
                run(self
                    .git()
                    .args(["push", "-u", "origin", "HEAD:refs/heads/main"]))
            }
        }
    }
    fn key(&self, key: &str) -> Result<PathBuf> {
        let p = Path::new(key);
        relative(p)?;
        let mut path = self.path.join("secrets");
        ensure!(!path.is_symlink(), "invalid vault directory");
        for part in key.split('/') {
            name(part)?;
            path.push(part);
            ensure!(!path.is_symlink(), "symlink not allowed");
        }
        Ok(path)
    }
    pub fn read_secret(&self, key: &str) -> Result<Vec<u8>> {
        ensure!(
            self.path.is_dir(),
            "vault not synced; run services-ship vault sync"
        );
        let path = self.key(key)?;
        fs::read(&path).with_context(|| format!("missing secret {key} in vault {}", self.account))
    }
    pub fn write_secret(&self, key: &str, data: &[u8]) -> Result<()> {
        self.check()?;
        ensure!(!data.is_empty(), "empty secret");
        write(&self.key(key)?, data)
    }
    pub fn delete_secret(&self, key: &str) -> Result<bool> {
        self.check()?;
        let path = self.key(key)?;
        if path.exists() {
            fs::remove_file(path)?;
            Ok(true)
        } else {
            Ok(false)
        }
    }
    pub fn secret(&self, action: Secret) -> Result<()> {
        if let Secret::Get { key } = action {
            use std::io::Write;
            let data = self.read_secret(&key)?;
            io::stdout().write_all(&data)?;
            return Ok(());
        }
        self.check()?;
        match action {
            Secret::List => run(self.git().args([
                "ls-files",
                "--cached",
                "--others",
                "--exclude-standard",
                "--",
                "secrets",
            ])),
            Secret::Set { key } => {
                use std::io::{IsTerminal, Read};
                ensure!(!io::stdin().is_terminal(), "pipe the secret via stdin");
                let mut data = Vec::new();
                io::stdin().read_to_end(&mut data)?;
                ensure!(!data.is_empty(), "empty secret");
                write(&self.key(&key)?, &data)
            }
            Secret::Get { .. } => unreachable!(),
            Secret::Import { key, file } => write(&self.key(&key)?, &fs::read(file)?),
            Secret::Export { key, file } => {
                ensure!(!file.exists(), "destination exists");
                let path = std::env::current_dir()?.join(file);
                write(&path, &fs::read(self.key(&key)?)?)
            }
        }
    }
}
