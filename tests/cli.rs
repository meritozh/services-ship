use std::{fs, path::Path, process::Command};
fn ship(dir: &Path, args: &[&str], ok: bool) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_services-ship"))
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert_eq!(out.status.success(), ok, "{args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap()
}
fn workspace() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    fs::write(p.join(".gitignore"), ".local/\n*.tmp\n").unwrap();
    fs::write(
        p.join("services-ship.toml"),
        "[workspace]\nshared=['common']\n[services]\na='a'\nb='b'",
    )
    .unwrap();
    for n in ["a", "b"] {
        fs::create_dir(p.join(n)).unwrap();
        fs::write(
            p.join(n).join("service.toml"),
            format!(
                r#"[service]
name='{n}'
[commands]
deploy=['sh','-c','test ! -f fail && echo "$SHIP_SERVICE" >> "$SHIP_ROOT/.local/log"']
echo=['printf','%s']
"#
            ),
        )
        .unwrap();
    }
    for args in [vec!["init", "-q"], vec!["add", "."]] {
        assert!(
            Command::new("git")
                .current_dir(p)
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    }
    d
}
#[test]
fn incremental() {
    let d = workspace();
    let p = d.path();
    let run = |args: &[&str]| ship(p, args, true);
    assert_eq!(run(&["deploy", "--dry-run"]), "Deploy: a, b\n");
    assert!(!p.join(".local/log").exists());
    run(&["deploy"]);
    assert_eq!(fs::read_to_string(p.join(".local/log")).unwrap(), "a\nb\n");
    fs::write(p.join("a/test.tmp"), "ignored").unwrap();
    assert_eq!(run(&["deploy"]), "No changed services.\n");
    fs::write(p.join("b/new"), "new").unwrap();
    assert_eq!(run(&["deploy"]), "Deploy: b\n");
    fs::remove_file(p.join("b/new")).unwrap();
    assert_eq!(run(&["changed"]), "b\n");
    run(&["deploy", "a"]);
    assert_eq!(run(&["changed"]), "b\n");
    fs::write(p.join("common"), "x").unwrap();
    assert_eq!(run(&["changed"]), "a\nb\n");
    ship(&p.join("b"), &["deploy"], true);
    assert_eq!(run(&["changed"]), "a\n");
    assert_eq!(run(&["a", "echo", "--flag", " hello"]), "--flag hello");
    ship(p, &["deploy", "unknown"], false);
}
#[test]
fn partial_failure() {
    let d = workspace();
    let p = d.path();
    fs::write(p.join("b/fail"), "").unwrap();
    ship(p, &["deploy"], false);
    assert_eq!(ship(p, &["changed"], true), "b\n");
    fs::remove_file(p.join("b/fail")).unwrap();
    assert_eq!(ship(p, &["deploy"], true), "Deploy: b\n");
}
#[test]
fn invalid_inputs() {
    let d = workspace();
    let p = d.path();
    fs::write(p.join("services-ship.lock"),"[bad]\nversion='1'\nplatform='unknown'\nurl='https://example.org'\nsha256='bad'\nbin='bin'\nformat='zip'").unwrap();
    ship(p, &["tools", "install"], false);
    fs::write(p.join("services-ship.toml"), "[services]\na='../outside'").unwrap();
    ship(p, &["list"], false);
}

#[test]
fn refuses_public_vault_before_clone() {
    use std::os::unix::fs::PermissionsExt;
    let d = workspace();
    let gh = d.path().join("gh");
    fs::write(&gh, "#!/bin/sh\necho PUBLIC\n").unwrap();
    fs::set_permissions(&gh, fs::Permissions::from_mode(0o700)).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_services-ship"))
        .current_dir(d.path())
        .args(["account", "add", "test", "--vault", "org/example"])
        .env("PATH", d.path())
        .env("SERVICES_SHIP_HOME", d.path().join(".local"))
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("vault must be PRIVATE"));
    assert!(!d.path().join(".local/accounts/test").exists());
}

#[test]
fn cloudflare_auth_and_provider_env() {
    use std::{io::Write, os::unix::fs::PermissionsExt, process::Stdio};
    let d = workspace();
    let p = d.path();
    fs::write(
        p.join("services-ship.toml"),
        "[workspace]\naccount='personal'\n[providers.cloudflare]\ntoken_secret='providers/cloudflare/api-token'\naccount_id='acc123'\n[services]\na='a'\n",
    )
    .unwrap();
    fs::write(
        p.join("a/service.toml"),
        "[service]\nname='a'\n[commands]\ncheck=['sh','-c','printf \"%s|%s\" \"$CLOUDFLARE_API_TOKEN\" \"$TF_VAR_cloudflare_account_id\"']\n",
    )
    .unwrap();

    // Set up a mock private vault under SERVICES_SHIP_HOME
    let home = p.join(".local/home");
    let vault = home.join("vaults/personal");
    fs::create_dir_all(home.join("accounts")).unwrap();
    fs::create_dir_all(&vault).unwrap();
    fs::write(home.join("accounts/personal"), "org/vault").unwrap();
    fs::write(home.join("active"), "personal").unwrap();
    for args in [
        vec!["init", "-q", "-b", "main"],
        vec![
            "remote",
            "add",
            "origin",
            "https://github.com/org/vault.git",
        ],
    ] {
        assert!(
            Command::new("git")
                .current_dir(&vault)
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    }

    // Mock gh and curl in a private bin dir
    let bin = p.join(".local/bin");
    fs::create_dir_all(&bin).unwrap();
    let gh = bin.join("gh");
    fs::write(&gh, "#!/bin/sh\necho PRIVATE\n").unwrap();
    fs::set_permissions(&gh, fs::Permissions::from_mode(0o700)).unwrap();
    let curl = bin.join("curl");
    fs::write(
        &curl,
        "#!/bin/sh\nbody=$(cat)\ncase \"$body\" in\n  *'Bearer cfut_valid_token_123'*) echo '{\"success\":true,\"result\":{\"status\":\"active\"}}' ;;\n  *) echo '{\"success\":false}' >&2; exit 22 ;;\nesac\n",
    )
    .unwrap();
    fs::set_permissions(&curl, fs::Permissions::from_mode(0o700)).unwrap();
    let path_env = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());

    // Invalid token is rejected and not written to vault
    let mut bad = Command::new(env!("CARGO_BIN_EXE_services-ship"))
        .current_dir(p)
        .args(["auth", "login", "cloudflare"])
        .env("PATH", &path_env)
        .env("SERVICES_SHIP_HOME", &home)
        .env_remove("CLOUDFLARE_API_TOKEN")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    bad.stdin.take().unwrap().write_all(b"bad_token\n").unwrap();
    assert!(!bad.wait_with_output().unwrap().status.success());
    assert!(
        !vault
            .join("secrets/providers/cloudflare/api-token")
            .exists()
    );

    // Valid token is verified and stored in vault
    let mut good = Command::new(env!("CARGO_BIN_EXE_services-ship"))
        .current_dir(p)
        .args(["auth", "login", "cloudflare"])
        .env("PATH", &path_env)
        .env("SERVICES_SHIP_HOME", &home)
        .env_remove("CLOUDFLARE_API_TOKEN")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    good.stdin
        .take()
        .unwrap()
        .write_all(b"cfut_valid_token_123\n")
        .unwrap();
    let good_out = good.wait_with_output().unwrap();
    assert!(good_out.status.success(), "{good_out:?}");
    assert_eq!(
        fs::read_to_string(vault.join("secrets/providers/cloudflare/api-token")).unwrap(),
        "cfut_valid_token_123\n"
    );

    // auth status reads from vault and verifies
    let status = Command::new(env!("CARGO_BIN_EXE_services-ship"))
        .current_dir(p)
        .args(["auth", "status", "cloudflare"])
        .env("PATH", &path_env)
        .env("SERVICES_SHIP_HOME", &home)
        .env_remove("CLOUDFLARE_API_TOKEN")
        .output()
        .unwrap();
    assert!(status.status.success(), "{status:?}");
    assert_eq!(
        String::from_utf8(status.stdout).unwrap(),
        "cloudflare token active\n"
    );

    // Service custom command receives token and account_id from vault + manifest
    let svc = Command::new(env!("CARGO_BIN_EXE_services-ship"))
        .current_dir(p)
        .args(["a", "check"])
        .env("PATH", &path_env)
        .env("SERVICES_SHIP_HOME", &home)
        .env_remove("CLOUDFLARE_API_TOKEN")
        .output()
        .unwrap();
    assert!(svc.status.success(), "{svc:?}");
    assert_eq!(
        String::from_utf8(svc.stdout).unwrap(),
        "cfut_valid_token_123|acc123"
    );

    // exec also receives token from vault
    let exec_out = Command::new(env!("CARGO_BIN_EXE_services-ship"))
        .current_dir(p)
        .args([
            "exec",
            "sh",
            "-c",
            "printf '%s|%s' \"$CLOUDFLARE_API_TOKEN\" \"$TF_VAR_cloudflare_account_id\"",
        ])
        .env("PATH", &path_env)
        .env("SERVICES_SHIP_HOME", &home)
        .env_remove("CLOUDFLARE_API_TOKEN")
        .output()
        .unwrap();
    assert!(exec_out.status.success(), "{exec_out:?}");
    assert_eq!(
        String::from_utf8(exec_out.stdout).unwrap(),
        "cfut_valid_token_123|acc123"
    );

    // secret get reads raw secret bytes to stdout
    let get_out = Command::new(env!("CARGO_BIN_EXE_services-ship"))
        .current_dir(p)
        .args(["secret", "get", "providers/cloudflare/api-token"])
        .env("PATH", &path_env)
        .env("SERVICES_SHIP_HOME", &home)
        .output()
        .unwrap();
    assert!(get_out.status.success(), "{get_out:?}");
    assert_eq!(
        String::from_utf8(get_out.stdout).unwrap(),
        "cfut_valid_token_123\n"
    );

    // logout removes the local vault secret
    let logout = Command::new(env!("CARGO_BIN_EXE_services-ship"))
        .current_dir(p)
        .args(["auth", "logout", "cloudflare"])
        .env("PATH", &path_env)
        .env("SERVICES_SHIP_HOME", &home)
        .output()
        .unwrap();
    assert!(logout.status.success(), "{logout:?}");
    assert!(
        !vault
            .join("secrets/providers/cloudflare/api-token")
            .exists()
    );
}

#[test]
fn default_vault_lives_under_dot_vault() {
    let d = workspace();
    let fake_home = d.path().join("fake-home");
    let config_dir = fake_home.join(".config/services-ship");
    let vault = fake_home.join(".vault/services-ship/personal");
    fs::create_dir_all(config_dir.join("accounts")).unwrap();
    fs::create_dir_all(vault.join("secrets/demo")).unwrap();
    fs::write(config_dir.join("accounts/personal"), "org/vault").unwrap();
    fs::write(config_dir.join("active"), "personal").unwrap();
    fs::write(vault.join("secrets/demo/token"), "from-dot-vault").unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_services-ship"))
        .current_dir(d.path())
        .args(["secret", "get", "demo/token"])
        .env("HOME", &fake_home)
        .env_remove("SERVICES_SHIP_HOME")
        .env_remove("SERVICES_SHIP_VAULT_DIR")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(String::from_utf8(out.stdout).unwrap(), "from-dot-vault");

    let custom_vault_root = d.path().join("custom-vaults");
    let custom_secret = custom_vault_root.join("personal/secrets/demo/token");
    fs::create_dir_all(custom_secret.parent().unwrap()).unwrap();
    fs::write(&custom_secret, "from-override").unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_services-ship"))
        .current_dir(d.path())
        .args(["secret", "get", "demo/token"])
        .env("HOME", &fake_home)
        .env_remove("SERVICES_SHIP_HOME")
        .env("SERVICES_SHIP_VAULT_DIR", &custom_vault_root)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(String::from_utf8(out.stdout).unwrap(), "from-override");
}
