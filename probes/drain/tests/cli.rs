use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, Command};
use std::thread;
use std::time::{Duration, Instant};

struct Fixture(PathBuf);

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Supervisor(Child);

impl Drop for Supervisor {
    fn drop(&mut self) {
        let _ = self.0.kill();
        self.0.wait().unwrap();
    }
}

fn wait_for(seconds: u64, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(seconds);
    while !ready() {
        assert!(Instant::now() < deadline, "timed out waiting for drain");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn restart_retries_pending_work_without_another_wake() {
    retry_pending(true);
}

#[test]
fn running_supervisor_retries_without_another_wake() {
    retry_pending(false);
}

fn retry_pending(restart: bool) {
    let path = std::env::temp_dir().join(format!("drain-{}-{restart}", std::process::id()));
    fs::create_dir(&path).unwrap();
    let fixture = Fixture(path);
    let home = &fixture.0;
    let receiver = home.join("fake receiver");
    fs::write(
        &receiver,
        r#"#!/bin/sh
set -eu
[ "$#" = 4 ]
[ "$1" = drain ]
[ "$2" = '/fake controller' ]
[ "$3" = '$literal *' ]
[ "$4" = '' ]
cd "$WAKE_HOME"
if [ ! -e attempted ]; then
    cp pending attempted
    exit 1
fi
mv pending completed
"#,
    )
    .unwrap();
    fs::set_permissions(&receiver, fs::Permissions::from_mode(0o700)).unwrap();
    let start = || {
        Supervisor(
            Command::new(env!("CARGO_BIN_EXE_drain"))
                .env("WAKE", &receiver)
                .env("WAKE_HOME", home)
                .args(["/fake controller", "$literal *", ""])
                .spawn()
                .unwrap(),
        )
    };

    let key = "alarm-7-1700000000000";
    fs::write(home.join("pending"), key).unwrap();
    let mut supervisor = start();
    wait_for(3, || home.join("attempted").exists());
    assert!(home.join("pending").exists());
    if restart {
        drop(supervisor);
        supervisor = start();
    }
    wait_for(if restart { 3 } else { 8 }, || {
        home.join("completed").exists()
    });
    drop(supervisor);
    assert_eq!(fs::read_to_string(home.join("completed")).unwrap(), key);
}

#[test]
fn rejects_relative_paths_before_launch() {
    for (receiver, home, controller) in [
        ("receiver", "/home", "/controller"),
        ("/receiver", "home", "/controller"),
        ("/receiver", "/home", "controller"),
    ] {
        let status = Command::new(env!("CARGO_BIN_EXE_drain"))
            .env("WAKE", receiver)
            .env("WAKE_HOME", home)
            .arg(controller)
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(2));
    }
}
