//! Read-only offline validators run in resource-limited process groups.
use anyhow::{ensure, Context, Result};
use std::{
    fs,
    io::Read,
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};
#[derive(Debug)]
pub struct Output {
    pub success: bool,
    pub timed_out: bool,
    pub diagnostic: String,
}
pub fn executable(name: &str) -> Option<PathBuf> {
    std::env::var_os("PATH")
        .into_iter()
        .flat_map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .map(|p| p.join(name))
        .find(|p| p.is_file())
}
pub fn version(exe: &Path, args: &[&str]) -> String {
    run(
        exe,
        &args.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
        10,
    )
    .ok()
    .filter(|o| o.success)
    .and_then(|o| o.diagnostic.lines().next().map(str::to_owned))
    .unwrap_or("version unavailable".into())
}
pub fn run(exe: &Path, args: &[String], timeout: u64) -> Result<Output> {
    ensure!(timeout > 0, "validator timeout must be positive");
    let scratch = tempfile::tempdir()?;
    let out = fs::File::create(scratch.path().join("stdout"))?;
    let err = fs::File::create(scratch.path().join("stderr"))?;
    let mut command = if cfg!(target_os = "macos") {
        ensure!(
            Path::new("/usr/bin/sandbox-exec").is_file(),
            "offline validator sandbox unavailable"
        );
        let mut c = Command::new("/usr/bin/sandbox-exec");
        // Static policy: no embedded network retrieval and no media/source writes.
        let profile=format!("(version 1)(allow default)(deny network*)(deny file-write*)(allow file-write* (literal \"/dev/null\") (subpath \"{}\"))",scratch.path().display());
        c.args(["-p", &profile]).arg(exe);
        c
    } else {
        anyhow::bail!("offline validator isolation is supported on macOS in this release")
    };
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(err)
        .env("TMPDIR", scratch.path());
    unsafe {
        command.pre_exec(move || {
            if libc::setpgid(0, 0) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            for (resource, soft, hard) in [
                (libc::RLIMIT_CPU, timeout + 1, timeout + 2),
                (libc::RLIMIT_FSIZE, 1_048_576, 1_048_576),
                (libc::RLIMIT_NOFILE, 64, 64),
            ] {
                let limits = libc::rlimit {
                    rlim_cur: soft as libc::rlim_t,
                    rlim_max: hard as libc::rlim_t,
                };
                if libc::setrlimit(resource, &limits) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    let mut child = command.spawn().context("start local validator")?;
    let start = Instant::now();
    let mut timed_out = false;
    let mut memory_exceeded = false;
    let mut memory_check = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        // Darwin does not support a useful RLIMIT_AS. Monitor resident memory
        // for the entire isolated process group instead.
        if memory_check.elapsed() >= Duration::from_millis(500) {
            if let Ok(o) = Command::new("/bin/ps")
                .args(["-axo", "pgid=,rss="])
                .output()
            {
                let resident: u64 = String::from_utf8_lossy(&o.stdout)
                    .lines()
                    .filter_map(|line| {
                        let mut fields = line.split_whitespace();
                        let group = fields.next()?.parse::<u32>().ok()?;
                        let rss = fields.next()?.parse::<u64>().ok()?;
                        (group == child.id()).then_some(rss)
                    })
                    .sum();
                memory_exceeded = resident > 2_097_152;
            }
            memory_check = Instant::now();
        }
        if memory_exceeded
            || start.elapsed() >= Duration::from_secs(timeout)
            || crate::run::cancelled()
        {
            timed_out = true;
            unsafe {
                libc::kill(-(child.id() as i32), libc::SIGKILL);
            }
            break child.wait()?;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let mut diagnostic = String::new();
    for name in ["stderr", "stdout"] {
        let mut bytes = vec![];
        fs::File::open(scratch.path().join(name))?
            .take(32768)
            .read_to_end(&mut bytes)?;
        diagnostic.push_str(&String::from_utf8_lossy(&bytes));
    }
    if memory_exceeded {
        diagnostic.insert_str(0, "Memory resource limit exceeded; ");
    }
    if diagnostic.is_empty() {
        diagnostic = if status.success() {
            "Validator completed without errors".into()
        } else {
            format!("Validator exited with {status}; resource limit or unsupported input may be involved")
        }
    }
    Ok(Output {
        success: status.success(),
        timed_out,
        diagnostic,
    })
}
#[cfg(test)]
mod tests {
    #[test]
    fn timeout_and_write_isolation() {
        let t = tempfile::tempdir().unwrap();
        let file = t.path().join("original");
        std::fs::write(&file, "unchanged").unwrap();
        let result = super::run(
            std::path::Path::new("/bin/sh"),
            &["-c".into(), "sleep 5".into()],
            1,
        )
        .unwrap();
        assert!(result.timed_out);
        let result = super::run(
            std::path::Path::new("/bin/sh"),
            &[
                "-c".into(),
                "printf changed > \"$1\"".into(),
                "sh".into(),
                file.to_string_lossy().into_owned(),
            ],
            2,
        )
        .unwrap();
        assert!(!result.success);
        assert_eq!(std::fs::read_to_string(file).unwrap(), "unchanged");
    }
}
