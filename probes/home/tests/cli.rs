use std::process::Command;

#[test]
fn requires_one_tree() {
    for args in [vec![], vec!["one", "two"]] {
        let output = Command::new(env!("CARGO_BIN_EXE_home"))
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
    }
}

#[test]
fn missing_tree_reports_all_stages() {
    let output = Command::new(env!("CARGO_BIN_EXE_home"))
        .arg("Cargo.toml/missing")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let report = String::from_utf8(output.stdout).unwrap();
    for topic in [
        "boot", "volume", "pairing", "signing", "power", "sleep", "callback", "clock", "license",
    ] {
        assert!(report.contains(&format!("unreadable {topic} ")), "{report}");
    }
    assert!(report.contains("Runtime untested"));
}

#[cfg(unix)]
#[test]
fn refuses_redirected_source_directories() {
    use std::{env, fs, os::unix::fs::symlink};
    let root = env::temp_dir().join(format!("home-links-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::write(root.join("cloud-power.ts"), "synthetic").unwrap();
    symlink(".", root.join("server")).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_home"))
        .arg(&root)
        .output()
        .unwrap();
    fs::remove_dir_all(root).unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8(output.stdout)
        .unwrap()
        .contains("unreadable sleep server/cloud-power.ts"));
}
