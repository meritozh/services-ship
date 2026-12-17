# services-ship

A Rust CLI for deploying services from a Git workspace. Each service supplies an argument list for its own commands and can optionally manage a Terraform root.

## Quick start

Install stable Rust, Git and a POSIX shell on macOS or Linux. Run this in a new directory.

```sh
cargo install --git https://github.com/meritozh/services-ship --locked services-ship
git init
echo '.local/' >> .gitignore
mkdir web
cat > services-ship.toml <<'TOML'
[workspace]
shared = ["services-ship.toml", "services-ship.lock"]
[services]
web = "web"
TOML
cat > web/service.toml <<'TOML'
[service]
name = "web"
watch = ["common"]
[commands]
deploy = ["echo", "publish web"]
status = ["echo", "ready"]
greet = ["echo", "hello"]
TOML
services-ship deploy --dry-run
services-ship deploy
services-ship changed
services-ship deploy web
services-ship web greet world
```

Only run trusted workspaces. Commands execute with your local privileges in the service directory. They receive SHIP_ROOT, SHIP_SERVICE, SHIP_DATA, SHIP_BIN (and SHIP_ACCOUNT when configured), plus any service-level [env] entries. Pass --dir to work from another directory.

## Selection

At the root, deploy selects services whose current inputs differ from their last successful deployment on this machine. A first deployment selects all services. An explicit name or running inside a service selects that service even when unchanged. Use changed to inspect all pending services. Dry runs only show selection.

Inputs include tracked and untracked non-ignored files in the service directory and root-relative watch and shared paths. Hashes include file contents, paths, executable bits and symlink targets. Commits alone do not cause deployments. Changes in ignored files, remote infrastructure or the vault require explicit selection. Each successful service gets a separate stamp under .local/state. A failed command stops the batch. Inputs changed during execution require another run. Keep generated files ignored.

## Infrastructure and tools

Add an optional [infra] table with directory = "infra" to a service. Plan, deploy and destroy run Terraform init then plan, apply or destroy respectively before the matching command. Terraform retains its approval prompts. Check plans and state before applying. A [providers.gcp] table with project and zone in services-ship.toml supplies gcloud and Terraform variables to services. Use auth login gcp for gcloud and Application Default Credentials. An optional [providers.cloudflare] table (with token_secret, defaulting to providers/cloudflare/api-token, and optional account_id) verifies and loads CLOUDFLARE_API_TOKEN from the active vault (or an explicit environment variable) for exec, setup, doctor and service commands; pipe a token to auth login cloudflare to verify and save it to the vault, then run vault backup.

Optional services-ship.lock entries use this schema. Supply the real release URL and lowercase checksum for the target platform.

```toml
[example]
version = "1.0.0"
platform = "macos-aarch64"
url = "https://example.org/tool.tar.gz"
sha256 = "<64 hex digits>"
format = "tar.gz"
bin = "bin/example"
```

The CLI downloads missing tools with curl, verifies SHA-256 before extraction with tar or unzip and prepends their directories to the child PATH. Use tools list, tools install, tools clean (archive cache only), or tools update after editing the lock. Each lock entry targets one OS and architecture. Run setup to install tools, check optional GCP authentication, sync a configured vault and initialize Terraform. Doctor checks installation, GCP access and Terraform validation. Use exec to run a command with the workspace tools.

## Optional private GitHub vault

Install and authenticate gh, then create an empty private GitHub repository with main as its default branch.

```sh
services-ship account add personal --vault OWNER/PRIVATE_REPO
services-ship secret import web/config --file /path/to/config
services-ship vault backup
services-ship vault sync
services-ship secret list
services-ship secret export web/config --file /path/to/new-file
```

Secrets are **plaintext in Git history**. Anyone with repository read access can retrieve past versions. Keep the repository private, restrict access and rotate exposed credentials. Choose an account via --account, workspace.account or account use, in that order. Account configuration lives under ~/.config/services-ship (or SERVICES_SHIP_HOME), and synced vaults live under ~/.vault/services-ship (or SERVICES_SHIP_VAULT_DIR, or SERVICES_SHIP_HOME/vaults when SERVICES_SHIP_HOME is set). Import and set (stdin) change local files until vault backup commits and pushes them. Sync uses fast-forward pulls. Services do not receive secrets automatically.

## Development

Run cargo test --locked and cargo clippy --all-targets --locked -- -D warnings. Licensed under MIT.
