use crate::{name, relative, run, write};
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

#[derive(Deserialize, Default)]
pub struct Workspace {
    #[serde(default)]
    pub account: Option<String>,
    #[serde(default)]
    shared: Vec<PathBuf>,
}
#[derive(Deserialize, Default)]
pub struct Gcp {
    pub project: String,
    pub zone: String,
}
#[derive(Deserialize, Default)]
pub struct Cloudflare {
    #[serde(default)]
    pub token_secret: Option<String>,
    #[serde(default)]
    pub account_id: Option<String>,
}
#[derive(Deserialize, Default)]
struct Providers {
    gcp: Option<Gcp>,
    cloudflare: Option<Cloudflare>,
}
#[derive(Deserialize)]
struct Manifest {
    #[serde(default)]
    workspace: Workspace,
    #[serde(default)]
    providers: Providers,
    services: BTreeMap<String, PathBuf>,
}
#[derive(Deserialize)]
struct Meta {
    name: String,
    #[serde(default)]
    watch: Vec<PathBuf>,
}
#[derive(Deserialize)]
struct Infra {
    directory: PathBuf,
}
#[derive(Deserialize)]
pub struct Service {
    #[serde(skip)]
    pub path: PathBuf,
    service: Meta,
    infra: Option<Infra>,
    #[serde(default)]
    commands: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    env: BTreeMap<String, String>,
}
pub struct Repo {
    pub root: PathBuf,
    pub account: Option<String>,
    shared: Vec<PathBuf>,
    pub services: BTreeMap<String, Service>,
    pub gcp: Option<Gcp>,
    pub cloudflare: Option<Cloudflare>,
    pub cloudflare_token: Option<String>,
    pub current: Option<String>,
}
fn load<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    toml::from_str(&fs::read_to_string(path).with_context(|| path.display().to_string())?)
        .with_context(|| path.display().to_string())
}
impl Repo {
    pub fn discover() -> Result<Self> {
        let cwd = env::current_dir()?;
        let root = cwd
            .ancestors()
            .find(|x| x.join("services-ship.toml").is_file())
            .context("No services-ship.toml in this directory or its parents")?
            .to_owned();
        let m: Manifest = load(&root.join("services-ship.toml"))?;
        let mut services = BTreeMap::new();
        let mut current = None;
        for (n, dir) in m.services {
            name(&n)?;
            relative(&dir)?;
            let path = root.join(dir).canonicalize()?;
            ensure!(
                path.starts_with(&root) && path != root,
                "service escapes workspace"
            );
            let mut s: Service = load(&path.join("service.toml"))?;
            ensure!(s.service.name == n, "manifest name mismatch for {n}");
            if cwd.starts_with(&path) {
                ensure!(current.is_none(), "overlapping services");
                current = Some(n.clone());
            }
            if let Some(i) = &s.infra {
                relative(&i.directory)?;
            }
            s.path = path;
            services.insert(n, s);
        }
        Ok(Self {
            root,
            services,
            current,
            account: m.workspace.account,
            shared: m.workspace.shared,
            gcp: m.providers.gcp,
            cloudflare: m.providers.cloudflare,
            cloudflare_token: None,
        })
    }
    pub fn one<'a>(&'a self, arg: Option<&'a str>) -> Result<&'a str> {
        let n = arg
            .or(self.current.as_deref())
            .context("specify a service")?;
        ensure!(self.services.contains_key(n), "unknown service {n}");
        Ok(n)
    }
    pub fn state(&self, n: &str) -> PathBuf {
        self.root.join(".local/state").join(format!("{n}.sha256"))
    }
    pub fn fingerprint(&self, n: &str) -> Result<String> {
        let svc = &self.services[n];
        let mut cmd = Command::new("git");
        cmd.current_dir(&self.root)
            .args([
                "ls-files",
                "-z",
                "--cached",
                "--others",
                "--exclude-standard",
                "--",
            ])
            .arg(svc.path.strip_prefix(&self.root)?);
        for p in self.shared.iter().chain(&svc.service.watch) {
            relative(p)?;
            cmd.arg(p);
        }
        let out = cmd.env("GIT_LITERAL_PATHSPECS", "1").output()?;
        ensure!(
            out.status.success(),
            "cannot enumerate deployment inputs with git"
        );
        let mut paths: Vec<_> = out
            .stdout
            .split(|b| *b == 0)
            .filter(|s| !s.is_empty())
            .collect();
        paths.sort_unstable();
        paths.dedup();
        let mut hash = Sha256::new();
        for raw in paths {
            let path = self.root.join(std::str::from_utf8(raw)?);
            let meta = match fs::symlink_metadata(&path) {
                Ok(m) => m,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            };
            hash.update(raw);
            hash.update([0]);
            hash.update((meta.permissions().mode() & 0o111).to_be_bytes());
            if meta.is_symlink() {
                hash.update([1]);
                hash.update(Sha256::digest(
                    fs::read_link(path)?.as_os_str().as_encoded_bytes(),
                ));
            } else {
                ensure!(meta.is_file(), "unsupported input {}", path.display());
                hash.update([0]);
                let mut h = Sha256::new();
                io::copy(&mut fs::File::open(path)?, &mut h)?;
                hash.update(h.finalize());
            }
        }
        Ok(format!("{:x}", hash.finalize()))
    }
    pub fn changed(&self, n: &str) -> Result<bool> {
        let stamp = self.state(n);
        Ok(!stamp.try_exists()? || fs::read_to_string(stamp)? != self.fingerprint(n)?)
    }
    pub fn provider_env(&self, c: &mut Command) {
        if let Some(g) = &self.gcp {
            c.env("CLOUDSDK_CORE_PROJECT", &g.project)
                .env("CLOUDSDK_COMPUTE_ZONE", &g.zone)
                .env("TF_VAR_project", &g.project)
                .env("TF_VAR_zone", &g.zone);
        }
        if let Some(cf) = &self.cloudflare {
            if let Some(token) = &self.cloudflare_token {
                c.env("CLOUDFLARE_API_TOKEN", token);
            }
            if let Some(account_id) = &cf.account_id {
                c.env("TF_VAR_cloudflare_account_id", account_id);
            }
        }
    }
    pub fn base(&self, n: &str, program: &str) -> Command {
        let s = &self.services[n];
        let mut c = Command::new(program);
        c.current_dir(&s.path)
            .env("SHIP_ROOT", &self.root)
            .env("SHIP_SERVICE", n)
            .env("SHIP_DATA", self.root.join(".local/services").join(n));
        if let Ok(exe) = env::current_exe() {
            c.env("SHIP_BIN", exe);
        }
        if let Some(account) = &self.account {
            c.env("SHIP_ACCOUNT", account);
        }
        self.provider_env(&mut c);
        c.envs(&s.env);
        c
    }
    pub fn terraform(&self, n: &str, action: &str) -> Result<()> {
        let Some(i) = &self.services[n].infra else {
            return Ok(());
        };
        let mut cmd = self.base(n, "terraform");
        cmd.arg(format!("-chdir={}", i.directory.display()))
            .arg(action);
        if matches!(action, "init" | "plan") {
            cmd.arg("-input=false");
        }
        run(&mut cmd)
    }
    pub fn execute(&self, n: &str, action: &str, args: &[String]) -> Result<()> {
        let s = self.services.get(n).context("unknown service")?;
        if action == "destroy" {
            ensure!(args.is_empty(), "destroy takes no forwarded arguments");
        }
        let hook = s.commands.get(action);
        let tf = s.infra.is_some() && matches!(action, "plan" | "deploy" | "destroy");
        ensure!(hook.is_some() || tf, "{n} does not define {action}");
        if tf {
            self.terraform(n, "init")?;
        }
        let before = if action == "deploy" {
            Some(self.fingerprint(n)?)
        } else {
            None
        };
        if tf {
            self.terraform(n, if action == "deploy" { "apply" } else { action })?;
        }
        if let Some(argv) = hook {
            let Some((exe, rest)) = argv.split_first() else {
                bail!("empty command {action}")
            };
            run(self.base(n, exe).args(rest).args(args))?;
        }
        if let Some(stamp) = before {
            ensure!(
                self.fingerprint(n)? == stamp,
                "inputs changed while deploying {n}, run deploy again"
            );
            write(&self.state(n), stamp.as_bytes())?;
        } else if action == "destroy" && self.state(n).exists() {
            fs::remove_file(self.state(n))?;
        }
        Ok(())
    }
}
