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
