use disk_replay::{capture, replay, Result};
use std::path::Path;

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [cmd, root] if cmd == "capture" => capture(Path::new(root), None),
        [cmd, root, flag, seq] if cmd == "capture" && flag == "--interrupt" =>
            capture(Path::new(root), Some(seq.parse()?)),
        [cmd, backup, last, target] if cmd == "replay" =>
            replay(Path::new(backup), last.parse()?, Path::new(target)),
        _ => Err("usage: disk-replay capture NEW_ROOT [--interrupt SEQ] | replay BACKUP LAST_ACK NEW_TARGET".into()),
    }
}
