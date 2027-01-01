use std::process::Command;

#[test]
fn help_and_missing_config_use_the_native_cli() {
    let binary = env!("CARGO_BIN_EXE_omb-runtime");
    let help = Command::new(binary).arg("--help").output().unwrap();
    assert!(help.status.success());
    assert_eq!(
        std::str::from_utf8(&help.stdout).unwrap().trim(),
        "Usage: omb-runtime [--config FILE] start|serve"
    );

    let sandbox = tempfile::tempdir().unwrap();
    let result = Command::new(binary)
        .arg("--config")
        .arg(sandbox.path().join("absent.json"))
        .arg("start")
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(result.stdout.is_empty());
    assert!(
        std::str::from_utf8(&result.stderr)
            .unwrap()
            .contains("missing protected runtime file")
    );
}

#[test]
fn files_helper_rejects_invalid_arguments_silently() {
    for args in [vec!["-1"], vec!["123/other"], vec!["42", "43"]] {
        let result = Command::new(env!("CARGO_BIN_EXE_omb-files-check"))
            .args(args)
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert!(result.stdout.is_empty() && result.stderr.is_empty());
    }
}

#[test]
fn data_helper_rejects_invalid_arguments_silently() {
    for args in [
        vec!["--sync", "042"],
        vec!["--sync", "--sync"],
        vec!["42", "--sync"],
    ] {
        let result = Command::new(env!("CARGO_BIN_EXE_omb-data-check"))
            .args(args)
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert!(result.stdout.is_empty() && result.stderr.is_empty());
    }
}

#[test]
fn production_data_mount_requires_the_fixed_directory() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("runtime.json");
    std::fs::write(
        &config,
        serde_json::json!({
            "publicOrigin":"https://home.example.test","boatOrigin":"https://origin.example.test",
            "dataMount":true,"dataDir":tmp.path(),"stateDir":"/state",
            "runtimeTokenFile":"/token","homeEnvFile":"/home.env",
            "vaultKeyFile":"/vault.key","vaultBin":"/vault"
        })
        .to_string(),
    )
    .unwrap();
    std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600)).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_omb-runtime"))
        .arg("--config")
        .arg(config)
        .arg("image-info")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("unexpected JuiceFS data directory"));
}
