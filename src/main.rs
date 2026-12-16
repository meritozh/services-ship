use anyhow::{Context, Result, bail, ensure};
use clap::{CommandFactory, Parser, Subcommand};
use services_ship::{
    run, tools,
    vault::{self, Account, Secret, Vault},
    workspace::Repo,
};
use std::{
    env, fs,
    io::{self, IsTerminal, Read, Write},
    path::PathBuf,
    process::{Command, Stdio},
};

const DEFAULT_CF_TOKEN_SECRET: &str = "providers/cloudflare/api-token";

#[derive(Parser)]
#[command(
    version,
    about = "Manage tools and deploy changed services in a Git workspace"
)]
struct Cli {
    #[arg(long, global = true)]
    dir: Option<PathBuf>,
    #[arg(long, global = true)]
    account: Option<String>,
    #[command(subcommand)]
    command: Action,
}
#[derive(Subcommand)]
enum Action {
    /// Initialize locked tools and Terraform backends
    Setup,
    /// Check dependencies, provider auth and Terraform configuration
    Doctor,
    List,
    /// Show services whose inputs differ from their last successful deployment
    Changed,
    Plan {
        service: Option<String>,
    },
    /// Deploy changed services from the root or explicitly select a service
    Deploy {
        service: Option<String>,
        #[arg(long)]
        dry_run: bool,
    },
    Status {
        service: Option<String>,
    },
    Logs {
        service: Option<String>,
        #[arg(short = 'n', default_value_t = 60)]
        lines: u16,
    },
    Restart {
        service: Option<String>,
    },
    Ssh {
        service: Option<String>,
    },
    Destroy {
        service: String,
    },
    Tools {
        #[arg(value_parser=["list","install","update","clean"])]
        action: String,
        tool: Option<String>,
    },
    #[command(subcommand)]
    Account(Account),
    #[command(subcommand)]
    Vault(Vault),
    #[command(subcommand)]
    Secret(Secret),
    Auth {
        #[arg(value_parser=["login","logout","status"])]
        action: String,
        #[arg(default_value="gcp",value_parser=["gcp","cloudflare"])]
        provider: String,
    },
    Exec {
        #[arg(trailing_var_arg = true, required = true, allow_hyphen_values = true)]
        argv: Vec<String>,
    },
    Completions {
        shell: clap_complete::Shell,
    },
    Version,
    #[command(external_subcommand)]
    Custom(Vec<String>),
}
fn cf_token_key(repo: &Repo) -> &str {
    repo.cloudflare
        .as_ref()
        .and_then(|cf| cf.token_secret.as_deref())
        .unwrap_or(DEFAULT_CF_TOKEN_SECRET)
}
fn validate_cf_token(raw: &str) -> Result<String> {
    let token = raw.trim();
    ensure!(
        !token.is_empty()
            && token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'),
        "invalid Cloudflare API token format"
    );
    Ok(token.to_owned())
}
fn resolve_cf_token(repo: &Repo, account: Option<String>) -> Result<String> {
    if let Ok(raw) = env::var("CLOUDFLARE_API_TOKEN")
        && !raw.trim().is_empty()
    {
        return validate_cf_token(&raw);
    }
    let key = cf_token_key(repo);
    let data = vault::open(account)?.read_secret(key)?;
    let raw = String::from_utf8(data).context("Cloudflare API token is not valid UTF-8")?;
    validate_cf_token(&raw)
}
fn verify_cf_token(token: &str) -> Result<()> {
    let mut child = Command::new("curl")
        .args([
            "-fsS",
            "--proto",
            "=https",
            "--max-time",
            "15",
            "-K",
            "-",
            "https://api.cloudflare.com/client/v4/user/tokens/verify",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("Cannot run curl")?;
    if let Some(mut stdin) = child.stdin.take() {
        writeln!(stdin, "header = \"Authorization: Bearer {token}\"")?;
    }
    let out = child.wait_with_output()?;
    ensure!(
        out.status.success(),
        "Cloudflare token verification failed: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    let compact: String = String::from_utf8_lossy(&out.stdout)
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    ensure!(
        compact.contains("\"success\":true") && compact.contains("\"status\":\"active\""),
        "Cloudflare API token is not active"
    );
    Ok(())
}
fn auth_cloudflare(action: &str, repo: &Repo, account: Option<String>) -> Result<()> {
    let key = cf_token_key(repo);
    match action {
        "login" => {
            ensure!(
                !io::stdin().is_terminal(),
                "pipe the Cloudflare API token via stdin"
            );
            let mut raw = String::new();
            io::stdin().read_to_string(&mut raw)?;
            let token = validate_cf_token(&raw)?;
            verify_cf_token(&token)?;
            let store = vault::open(account)?;
            store.write_secret(key, format!("{token}\n").as_bytes())?;
            println!(
                "Cloudflare token verified and saved to vault ({key}). Run `services-ship vault backup` to push."
            );
            Ok(())
        }
        "logout" => {
            let removed = vault::open(account)?.delete_secret(key)?;
            if removed {
                println!(
                    "Removed Cloudflare token from local vault ({key}). Revoke it in Cloudflare and run `services-ship vault backup`."
                );
            } else {
                println!("No Cloudflare token found in local vault ({key}).");
            }
            Ok(())
        }
        "status" => {
            let token = resolve_cf_token(repo, account)?;
            verify_cf_token(&token)?;
            println!("cloudflare token active");
            Ok(())
        }
        _ => bail!("unsupported auth action {action}"),
    }
}
fn load_providers(repo: &mut Repo, account: Option<String>) -> Result<()> {
    if repo.cloudflare.is_some() {
        repo.cloudflare_token = Some(resolve_cf_token(repo, account)?);
    }
    Ok(())
}
fn auth(action: &str) -> Result<()> {
    match action {
        "login" => run(Command::new("gcloud").args(["auth", "login", "--update-adc"])),
        "logout" => {
            run(Command::new("gcloud").args(["auth", "application-default", "revoke"]))?;
            run(Command::new("gcloud").args(["auth", "revoke"]))
        }
        _ => {
            run(Command::new("gcloud")
                .args(["auth", "print-access-token"])
                .stdout(Stdio::null()))?;
            run(Command::new("gcloud")
                .args(["auth", "application-default", "print-access-token"])
                .stdout(Stdio::null()))?;
            println!("gcloud and ADC authenticated");
            Ok(())
        }
    }
}
fn prepare(root: &std::path::Path, action: &str, tool: Option<&str>) -> Result<()> {
    let paths = tools::prepare(root, action, tool)?;
    // SAFETY: this executable is single-threaded and never starts worker threads.
    unsafe { env::set_var("PATH", paths) };
    Ok(())
}
fn main() -> Result<()> {
    let cli = Cli::parse();
    if let Some(d) = cli.dir {
        env::set_current_dir(d)?;
    }
    let account = || -> Result<Option<String>> {
        if cli.account.is_some() {
            return Ok(cli.account.clone());
        }
        if env::current_dir()?
            .ancestors()
            .any(|d| d.join("services-ship.toml").is_file())
        {
            return Ok(Repo::discover()?.account);
        }
        Ok(None)
    };
    let cmd = match cli.command {
        Action::Completions { shell } => {
            clap_complete::generate(
                shell,
                &mut Cli::command(),
                "services-ship",
                &mut std::io::stdout(),
            );
            return Ok(());
        }
        Action::Version => {
            println!("{}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        Action::Account(a) => return vault::account(a, account()?),
        Action::Vault(a) => return vault::open(account()?)?.manage(a),
        Action::Secret(a) => return vault::open(account()?)?.secret(a),
        other => other,
    };
    let mut repo = Repo::discover()?;
    if cli.account.is_some() {
        repo.account = cli.account.clone();
    }
    let selected = |n: Option<&str>| -> Result<Vec<String>> {
        if n.is_some() || repo.current.is_some() {
            Ok(vec![repo.one(n)?.to_owned()])
        } else {
            Ok(repo.services.keys().cloned().collect())
        }
    };
    match &cmd {
        Action::List | Action::Changed => {
            for n in repo.services.keys() {
                if matches!(cmd, Action::List) || repo.changed(n)? {
                    println!("{n}");
                }
            }
            return Ok(());
        }
        Action::Tools { action, tool } => {
            return prepare(&repo.root, action, tool.as_deref());
        }
        Action::Deploy { service, dry_run } => {
            let state = repo.root.join(".local/state");
            fs::create_dir_all(&state)?;
            let lock = fs::File::create(state.join("deploy.lock"))?;
            lock.try_lock().context("deployment already running")?;
            let mut targets = vec![];
            for n in selected(service.as_deref())? {
                if service.is_some() || repo.current.is_some() || repo.changed(&n)? {
                    targets.push(n);
                }
            }
            if targets.is_empty() {
                println!("No changed services.");
                return Ok(());
            }
            println!("Deploy: {}", targets.join(", "));
            if *dry_run {
                return Ok(());
            }
            prepare(&repo.root, "auto", None)?;
            load_providers(&mut repo, account()?)?;
            for n in targets {
                repo.execute(&n, "deploy", &[])?;
            }
            return Ok(());
        }
        _ => {}
    }
    prepare(
        &repo.root,
        if matches!(cmd, Action::Doctor) {
            "doctor"
        } else {
            "auto"
        },
        None,
    )?;
    let is_plan = matches!(cmd, Action::Plan { .. });
    match cmd {
        Action::Setup | Action::Doctor => {
            if matches!(cmd, Action::Setup) && repo.account.is_some() {
                vault::open(account()?)?.sync()?;
            }
            if let Some(g) = &repo.gcp {
                auth("status")?;

                run(Command::new("gcloud").args([
                    "projects",
                    "describe",
                    &g.project,
                    "--format=value(lifecycleState)",
                ]))?;
            }
            if repo.cloudflare.is_some() {
                auth_cloudflare("status", &repo, account()?)?;
                load_providers(&mut repo, account()?)?;
            }
            for n in repo.services.keys() {
                repo.terraform(
                    n,
                    if matches!(cmd, Action::Setup) {
                        "init"
                    } else {
                        "validate"
                    },
                )?;
            }
            Ok(())
        }
        Action::Auth { action, provider } => match provider.as_str() {
            "cloudflare" => auth_cloudflare(&action, &repo, account()?),
            _ => auth(&action),
        },
        Action::Exec { argv } => {
            load_providers(&mut repo, account()?)?;
            let mut c = Command::new(&argv[0]);
            c.args(&argv[1..]);
            repo.provider_env(&mut c);
            run(&mut c)
        }
        Action::Plan { service } | Action::Status { service } => {
            let action = if is_plan { "plan" } else { "status" };
            let targets = selected(service.as_deref())?;
            load_providers(&mut repo, account()?)?;
            for n in targets {
                println!("== {n} ==");
                repo.execute(&n, action, &[])?;
            }
            Ok(())
        }
        Action::Restart { service } => {
            let target = repo.one(service.as_deref())?.to_owned();
            load_providers(&mut repo, account()?)?;
            repo.execute(&target, "restart", &[])
        }
        Action::Ssh { service } => {
            let target = repo.one(service.as_deref())?.to_owned();
            load_providers(&mut repo, account()?)?;
            repo.execute(&target, "ssh", &[])
        }
        Action::Logs { service, lines } => {
            let target = repo.one(service.as_deref())?.to_owned();
            load_providers(&mut repo, account()?)?;
            repo.execute(&target, "logs", &["-n".into(), lines.to_string()])
        }
        Action::Destroy { service } => {
            let target = repo.one(Some(&service))?.to_owned();
            load_providers(&mut repo, account()?)?;
            repo.execute(&target, "destroy", &[])
        }
        Action::Custom(args) => {
            ensure!(args.len() >= 2, "expected SERVICE COMMAND [ARGS...]");
            ensure!(
                !matches!(args[1].as_str(), "deploy" | "destroy" | "plan"),
                "use the top-level lifecycle command"
            );
            load_providers(&mut repo, account()?)?;
            repo.execute(&args[0], &args[1], &args[2..])
        }
        _ => unreachable!(),
    }
}
