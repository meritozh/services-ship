use anyhow::{Context, Result, ensure};
use clap::{CommandFactory, Parser, Subcommand};
use services_ship::{
    run, tools,
    vault::{self, Account, Secret, Vault},
    workspace::Repo,
};
use std::{
    env, fs,
    path::PathBuf,
    process::{Command, Stdio},
};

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
    /// Check dependencies, GCP auth and Terraform configuration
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
        #[arg(default_value="gcp",value_parser=["gcp"])]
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
    let repo = Repo::discover()?;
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
            if let Some(g) = &repo.gcp {
                auth("status")?;

                run(Command::new("gcloud").args([
                    "projects",
                    "describe",
                    &g.project,
                    "--format=value(lifecycleState)",
                ]))?;
            }
            if matches!(cmd, Action::Setup) && repo.account.is_some() {
                vault::open(account()?)?.sync()?;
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
        Action::Auth { action, .. } => auth(&action),
        Action::Exec { argv } => run(Command::new(&argv[0]).args(&argv[1..])),
        Action::Plan { service } | Action::Status { service } => {
            let action = if is_plan { "plan" } else { "status" };
            for n in selected(service.as_deref())? {
                println!("== {n} ==");
                repo.execute(&n, action, &[])?;
            }
            Ok(())
        }
        Action::Restart { service } => repo.execute(repo.one(service.as_deref())?, "restart", &[]),
        Action::Ssh { service } => repo.execute(repo.one(service.as_deref())?, "ssh", &[]),
        Action::Logs { service, lines } => repo.execute(
            repo.one(service.as_deref())?,
            "logs",
            &["-n".into(), lines.to_string()],
        ),
        Action::Destroy { service } => repo.execute(repo.one(Some(&service))?, "destroy", &[]),
        Action::Custom(args) => {
            ensure!(args.len() >= 2, "expected SERVICE COMMAND [ARGS...]");
            ensure!(
                !matches!(args[1].as_str(), "deploy" | "destroy" | "plan"),
                "use the top-level lifecycle command"
            );
            repo.execute(&args[0], &args[1], &args[2..])
        }
        _ => unreachable!(),
    }
}
