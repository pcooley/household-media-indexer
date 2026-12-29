//! Bounded, cancellation-aware pipes for reusable read-only helper processes.
use anyhow::{ensure, Context, Result};
use std::{
    io::{Read, Write},
    os::fd::AsRawFd,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};
pub struct Session {
    child: Child,
}
impl Session {
    fn wait_ready(&self, writing: bool, start: Instant) -> Result<()> {
        let mut fds = vec![
            libc::pollfd {
                fd: self.child.stdout.as_ref().unwrap().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: self.child.stderr.as_ref().unwrap().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        if writing {
            fds.push(libc::pollfd {
                fd: self
                    .child
                    .stdin
                    .as_ref()
                    .context("helper stdin closed")?
                    .as_raw_fd(),
                events: libc::POLLOUT,
                revents: 0,
            });
        }
        // Readiness wakes immediately; the bounded timeout also observes cancellation.
        let remaining = Duration::from_secs(120).saturating_sub(start.elapsed());
        let timeout = remaining.as_millis().min(100) as i32;
        let result = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout) };
        if result < 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() != std::io::ErrorKind::Interrupted {
                return Err(error.into());
            }
        }
        ensure!(
            !fds.iter().any(|fd| fd.revents & libc::POLLNVAL != 0),
            "invalid helper pipe"
        );
        Ok(())
    }
    pub fn spawn(command: &mut Command) -> Result<Self> {
        let child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let session = Self { child };
        for fd in [
            session.child.stdin.as_ref().unwrap().as_raw_fd(),
            session.child.stdout.as_ref().unwrap().as_raw_fd(),
            session.child.stderr.as_ref().unwrap().as_raw_fd(),
        ] {
            unsafe {
                let flags = libc::fcntl(fd, libc::F_GETFL);
                ensure!(
                    flags >= 0 && libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) >= 0,
                    "cannot configure helper pipe"
                );
            }
        }
        Ok(session)
    }
    #[cfg(test)]
    pub fn terminate_for_test(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
    pub fn output(command: &mut Command) -> Result<(bool, Vec<u8>, Vec<u8>)> {
        let mut session = Self::spawn(command)?;
        session.child.stdin.take();
        let start = Instant::now();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        loop {
            ensure!(!crate::run::cancelled(), "helper interrupted");
            ensure!(
                start.elapsed() < Duration::from_secs(120),
                "helper exceeded 120-second timeout"
            );
            drain(session.child.stdout.as_mut().unwrap(), &mut out)?;
            drain(session.child.stderr.as_mut().unwrap(), &mut err)?;
            if let Some(status) = session.child.try_wait()? {
                drain(session.child.stdout.as_mut().unwrap(), &mut out)?;
                drain(session.child.stderr.as_mut().unwrap(), &mut err)?;
                return Ok((status.success(), out, err));
            }
            session.wait_ready(false, start)?;
        }
    }
    pub fn request(
        &mut self,
        args: &[u8],
        complete: impl Fn(&[u8], &[u8]) -> bool,
    ) -> Result<(Vec<u8>, Vec<u8>)> {
        let mut sent = 0;
        let start = Instant::now();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        loop {
            ensure!(!crate::run::cancelled(), "helper interrupted");
            ensure!(
                start.elapsed() < Duration::from_secs(120),
                "helper exceeded 120-second timeout"
            );
            if sent < args.len() {
                match self
                    .child
                    .stdin
                    .as_mut()
                    .context("helper stdin closed")?
                    .write(&args[sent..])
                {
                    Ok(0) => anyhow::bail!("helper stdin closed"),
                    Ok(n) => sent += n,
                    Err(e)
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                        ) => {}
                    Err(e) => return Err(e.into()),
                }
            }
            drain(self.child.stdout.as_mut().unwrap(), &mut out)?;
            drain(self.child.stderr.as_mut().unwrap(), &mut err)?;
            if sent == args.len() && complete(&out, &err) {
                return Ok((out, err));
            }
            if self.child.try_wait()?.is_some() {
                drain(self.child.stdout.as_mut().unwrap(), &mut out)?;
                drain(self.child.stderr.as_mut().unwrap(), &mut err)?;
                anyhow::bail!("helper exited before completing its response");
            }
            self.wait_ready(sent < args.len(), start)?;
        }
    }
}
fn drain(pipe: &mut impl Read, data: &mut Vec<u8>) -> Result<()> {
    let mut buf = [0; 8192];
    loop {
        match pipe.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => {
                ensure!(
                    data.len() + n <= 4 * 1024 * 1024,
                    "helper response exceeds 4 MiB"
                );
                data.extend_from_slice(&buf[..n]);
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        }
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        self.child.stdin.take();
        // Each session owns one direct child, and killing it closes both output pipes.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn early_exit_and_stderr_pressure_do_not_deadlock() {
        let mut session = Session::spawn(Command::new("/usr/bin/python3").args([
            "-c",
            "import sys; sys.stderr.buffer.write(b'e'*262144); sys.stderr.flush(); sys.exit(2)",
        ]))
        .unwrap();
        let result = session.request(b"request", |out, _| out.ends_with(b"DONE"));
        assert!(result.is_err());
        let (success, out, err) = Session::output(Command::new("/usr/bin/python3").args(["-c", "import sys; sys.stderr.buffer.write(b'e'*262144); sys.stderr.flush(); sys.stdout.buffer.write(b'OK'); sys.stdout.flush()"])).unwrap();
        assert!(success);
        assert_eq!(out, b"OK");
        assert_eq!(err.len(), 262144);
    }
    #[test]
    fn request_drains_output_while_large_input_is_backpressured() {
        let script = "import sys; sys.stdout.buffer.write(b'x'*262144); sys.stdout.flush(); data=sys.stdin.buffer.read(262144); sys.stdout.buffer.write(b'DONE' if len(data)==262144 else b'BAD'); sys.stdout.flush()";
        let mut session =
            Session::spawn(Command::new("/usr/bin/python3").args(["-c", script])).unwrap();
        let (out, _) = session
            .request(&vec![b'a'; 262144], |out, _| out.ends_with(b"DONE"))
            .unwrap();
        assert_eq!(out.len(), 262148);
    }
    #[test]
    fn oversized_helper_output_is_rejected() {
        let result = Session::output(Command::new("/usr/bin/python3").args([
            "-c",
            "import sys; sys.stdout.buffer.write(b'x'*(4*1024*1024+1))",
        ]));
        assert!(result.unwrap_err().to_string().contains("4 MiB"));
    }
}
