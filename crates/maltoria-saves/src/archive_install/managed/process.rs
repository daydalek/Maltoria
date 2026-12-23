//! Official CLI reads only our private input copies. Stdout is the only payload
//! transport; stderr is bounded and private, never a diagnostic shown in UI.
use super::{SessionSecret, invalid, stopped};
#[cfg(target_os = "linux")]
use std::os::unix::process::CommandExt;
use std::{
    io::{self, Read, Write},
    os::fd::AsRawFd,
    path::Path,
    process::{Child, ChildStderr, ChildStdout, Command, ExitStatus, Stdio},
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

struct Reap(Child);
impl Drop for Reap {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
pub(super) struct Outcome {
    pub status: ExitStatus,
    pub bytes: u64,
    pub diag: Vec<u8>,
}
pub(super) struct Decoder<'a> {
    child: Reap,
    out: Option<ChildStdout>,
    err: Option<ChildStderr>,
    cancel: &'a AtomicBool,
    limit: u64,
    used: u64,
    diag: Vec<u8>,
    deadline: Instant,
}
impl<'a> Decoder<'a> {
    pub(super) fn start(
        tool: &Path,
        archive: &Path,
        args: &[&str],
        secret: Option<&SessionSecret>,
        cancel: &'a AtomicBool,
        limit: u64,
        deadline: Instant,
    ) -> io::Result<Self> {
        stopped(cancel)?;
        if Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let mut cmd = Command::new(tool);
        cmd.env_clear()
            .env("LANG", "C.UTF-8")
            .current_dir(
                archive
                    .parent()
                    .ok_or_else(|| invalid("missing private input directory"))?,
            )
            .args(args)
            .args([
                "-sccUTF-8",
                "-scsUTF-8",
                "-bd",
                "-bsp0",
                "-bse2",
                "-mmt=2",
                "--",
            ])
            .arg(archive)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(target_os = "linux")]
        unsafe {
            cmd.pre_exec(|| {
                let mut lim = std::mem::zeroed::<libc::rlimit>();
                if libc::getrlimit(libc::RLIMIT_AS, &mut lim) != 0 {
                    return Err(io::Error::last_os_error());
                }
                lim.rlim_cur = lim.rlim_cur.min(1536u64 << 20);
                if libc::setrlimit(libc::RLIMIT_AS, &lim) != 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = Reap(cmd.spawn()?);
        let mut stdin = child.0.stdin.take().unwrap();
        if let Some(s) = secret {
            let result = stdin.write_all(&s.0).and_then(|_| stdin.write_all(b"\n"));
            if let Err(e) = result
                && e.kind() != io::ErrorKind::BrokenPipe
            {
                return Err(e);
            }
        }
        drop(stdin);
        let out = child.0.stdout.take();
        let err = child.0.stderr.take();
        Ok(Self {
            child,
            out,
            err,
            cancel,
            limit,
            used: 0,
            diag: Vec::new(),
            deadline,
        })
    }
    fn check(&self) -> io::Result<()> {
        stopped(self.cancel)?;
        if Instant::now() >= self.deadline {
            Err(io::ErrorKind::TimedOut.into())
        } else {
            Ok(())
        }
    }
    pub(super) fn finish(mut self) -> io::Result<Outcome> {
        if io::copy(&mut self, &mut io::sink())? != 0 {
            return Err(invalid("trailing decoder output"));
        }
        loop {
            self.check()?;
            if let Some(status) = self.child.0.try_wait()? {
                return Ok(Outcome {
                    status,
                    bytes: self.used,
                    diag: self.diag,
                });
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
impl Read for Decoder<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            self.check()?;
            if self.out.is_none() && self.err.is_none() {
                return Ok(0);
            }
            let fd = |d: Option<i32>| libc::pollfd {
                fd: d.unwrap_or(-1),
                events: libc::POLLIN,
                revents: 0,
            };
            let mut fds = [
                fd(self.err.as_ref().map(AsRawFd::as_raw_fd)),
                fd(self.out.as_ref().map(AsRawFd::as_raw_fd)),
            ];
            if unsafe { libc::poll(fds.as_mut_ptr(), 2, 100) } < 0 {
                let e = io::Error::last_os_error();
                if e.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(e);
            }
            for (i, fd) in fds.into_iter().enumerate().filter(|(_, f)| f.revents != 0) {
                if fd.revents & libc::POLLNVAL != 0 {
                    return Err(io::ErrorKind::BrokenPipe.into());
                }
                let mut diag = [0; 4096];
                let read = if i == 0 {
                    self.err.as_mut().unwrap().read(&mut diag)
                } else {
                    self.out.as_mut().unwrap().read(buf)
                };
                let n = match read {
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    v => v?,
                };
                if i == 0 {
                    if n == 0 {
                        self.err = None;
                    } else {
                        self.diag
                            .extend_from_slice(&diag[..n.min(4096 - self.diag.len())]);
                    }
                } else if n == 0 {
                    self.out = None;
                } else {
                    self.used = self
                        .used
                        .checked_add(n as u64)
                        .filter(|n| *n <= self.limit)
                        .ok_or_else(|| invalid("decoder exceeded validated output limit"))?;
                    return Ok(n);
                }
            }
        }
    }
}
