use std::{env, fs, io, path::Path, process::ExitCode};

mod evidence;

struct Span {
    topic: &'static str,
    path: &'static str,
    first: usize,
    last: usize,
    fingerprint: u64,
}

// FNV-1a detects accidental drift in the cited lines. It cannot authenticate a checkout.
fn fingerprint(lines: &[&str]) -> u64 {
    lines
        .join("\n")
        .bytes()
        .fold(0xcbf29ce484222325, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
        })
}

fn read_source(root: &Path, path: &str) -> io::Result<String> {
    let mut file = root.to_owned();
    for part in path.split('/') {
        file.push(part);
        let kind = file.symlink_metadata()?.file_type();
        if !kind.is_dir() && !kind.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected regular source",
            ));
        }
    }
    fs::read_to_string(file)
}

fn check(root: &Path, spans: &[Span], mut out: impl io::Write) -> io::Result<bool> {
    let mut matched = 0;
    for group in spans.chunk_by(|a, b| a.path == b.path) {
        let source = read_source(root, group[0].path);
        let lines = source.as_ref().map(|text| text.lines().collect::<Vec<_>>());
        for span in group {
            let status = match &lines {
                Err(_) => "unreadable",
                Ok(lines) => match lines.get(span.first - 1..span.last) {
                    Some(range) if fingerprint(range) == span.fingerprint => {
                        matched += 1;
                        "match"
                    }
                    _ => "changed",
                },
            };
            writeln!(
                out,
                "{status} {} {}:{}-{}",
                span.topic, span.path, span.first, span.last
            )?;
        }
    }
    writeln!(
        out,
        "{matched}/{} source ranges match. Runtime untested.",
        spans.len()
    )?;
    Ok(matched == spans.len())
}

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    let (Some(root), None) = (args.next(), args.next()) else {
        eprintln!("usage: home <OpenMausBot-source-directory>");
        return ExitCode::from(2);
    };
    match check(Path::new(&root), evidence::SPANS, io::stdout().lock()) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("cannot write report: {e}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: Span = Span {
        topic: "wake",
        path: "server/sample.ts",
        first: 2,
        last: 2,
        fingerprint: 0xa430d84680aabd0b, // FNV-1a of "hello"
    };

    #[test]
    fn reports_only_the_cited_lines_and_detects_drift() {
        let root = env::temp_dir().join(format!("home-probe-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("server")).unwrap();
        let path = root.join(SAMPLE.path);
        for (input, expected) in [
            ("before\r\nhello\r\nafter", "match"),
            ("before\nchanged content\nhello", "changed"),
            ("hello", "changed"),
        ] {
            fs::write(&path, input).unwrap();
            let mut out = Vec::new();
            let passed = check(&root, &[SAMPLE], &mut out).unwrap();
            assert_eq!(passed, expected == "match");
            let report = String::from_utf8(out).unwrap();
            assert_eq!(
                report.lines().next().unwrap(),
                format!("{expected} wake server/sample.ts:2-2")
            );
            assert_eq!(fs::read_to_string(&path).unwrap(), input);
        }
        fs::remove_dir_all(root).unwrap();
    }
}
