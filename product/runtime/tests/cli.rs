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
