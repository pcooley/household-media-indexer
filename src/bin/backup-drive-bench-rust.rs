#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("This benchmark requires macOS.");
    std::process::exit(1);
}

#[cfg(target_os = "macos")]
fn main() -> std::process::ExitCode {
    macos::main()
}

#[cfg(target_os = "macos")]
mod macos {
    use anyhow::{bail, Context, Result};
    use clap::Parser;
    use serde::Serialize;
    use std::{
        fs::{self, File, OpenOptions},
        io::{self, Read, Write},
        os::fd::AsRawFd,
        path::{Path, PathBuf},
        process::ExitCode,
        sync::atomic::{AtomicBool, Ordering},
        time::Instant,
    };

    const MIB: usize = 1024 * 1024;
    static INTERRUPTED: AtomicBool = AtomicBool::new(false);

    #[derive(Parser)]
    #[command(about = "Measure single-stream sequential write and read speed on macOS")]
    struct Args {
        /// Existing directory on the drive
        directory: PathBuf,
        /// File size per pass in MiB
        #[arg(long, default_value_t = 1024, value_parser = clap::value_parser!(u64).range(1..))]
        size_mib: u64,
        /// Number of write/read passes
        #[arg(long, default_value_t = 3, value_parser = clap::value_parser!(u64).range(1..))]
        passes: u64,
        /// Write buffer offset in bytes from a page boundary
        #[arg(long, default_value_t = 32)]
        write_buffer_offset: usize,
        /// Emit machine-readable results
        #[arg(long)]
        json: bool,
    }

    #[derive(Serialize)]
    struct Pass {
        #[serde(rename = "write_MB_s")]
        write_rate: f64,
        #[serde(rename = "read_MB_s")]
        read_rate: f64,
        write_seconds: f64,
        transfer_seconds: f64,
        flush_seconds: f64,
        read_seconds: f64,
        write_sync: &'static str,
    }

    #[derive(Serialize)]
    struct Report {
        target: PathBuf,
        size_mib: u64,
        block_size_mib: usize,
        file_cache: &'static str,
        write_buffer_offset: usize,
        passes: Vec<Pass>,
        #[serde(rename = "median_write_MB_s")]
        median_write: f64,
        #[serde(rename = "median_read_MB_s")]
        median_read: f64,
    }

    extern "C" fn interrupt(_: libc::c_int) {
        INTERRUPTED.store(true, Ordering::Relaxed);
    }

    fn check_interrupted() -> io::Result<()> {
        if INTERRUPTED.load(Ordering::Relaxed) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "benchmark interrupted",
            ));
        }
        Ok(())
    }

    fn uncached(file: &File) -> io::Result<()> {
        // The descriptor belongs to the live File and F_NOCACHE takes an int.
        if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_NOCACHE, 1 as libc::c_int) } == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn flush(file: &File) -> io::Result<&'static str> {
        // F_FULLFSYNC uses the live descriptor and takes no additional argument.
        if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_FULLFSYNC) } != -1 {
            return Ok("F_FULLFSYNC");
        }
        let err = io::Error::last_os_error();
        match err.raw_os_error() {
            Some(libc::EINVAL | libc::ENOTSUP | libc::ENOTTY) => {
                file.sync_all()?;
                Ok("fsync")
            }
            _ => Err(err),
        }
    }

    fn aligned_slice(buffer: &mut [u8], page_size: usize, offset: usize, len: usize) -> &mut [u8] {
        let start = buffer.as_ptr().align_offset(page_size) + offset;
        &mut buffer[start..start + len]
    }

    fn measure(path: &Path, blocks: u64, payload: &[u8], buffer: &mut [u8]) -> Result<Pass> {
        let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
        uncached(&file).context("set F_NOCACHE on writer")?;
        let mut data = payload.as_chunks::<MIB>().0.iter().cycle();
        let start = Instant::now();
        for _ in 0..blocks {
            check_interrupted()?;
            file.write_all(data.next().expect("payload has at least one block"))?;
        }
        check_interrupted()?;
        let flush_start = Instant::now();
        let write_sync = flush(&file).context("flush benchmark file")?;
        let flush_seconds = flush_start.elapsed().as_secs_f64();
        let transfer_seconds = (flush_start - start).as_secs_f64();
        let write_seconds = transfer_seconds + flush_seconds;
        drop(file);

        let mut file = File::open(path)?;
        uncached(&file).context("set F_NOCACHE on reader")?;
        let start = Instant::now();
        for _ in 0..blocks {
            check_interrupted()?;
            file.read_exact(buffer)?;
        }
        let read_seconds = start.elapsed().as_secs_f64();
        let decimal_mb = blocks as f64 * MIB as f64 / 1_000_000.0;
        Ok(Pass {
            write_rate: decimal_mb / write_seconds,
            read_rate: decimal_mb / read_seconds,
            write_seconds,
            transfer_seconds,
            flush_seconds,
            read_seconds,
            write_sync,
        })
    }

    fn median(values: impl Iterator<Item = f64>) -> f64 {
        let mut values: Vec<_> = values.collect();
        values.sort_unstable_by(f64::total_cmp);
        let middle = values.len() / 2;
        (values[(values.len() - 1) / 2] + values[middle]) / 2.0
    }

    fn run(args: Args) -> Result<()> {
        // sysconf returns the native page size used to align both buffers.
        let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        if page_size <= 0 || !(page_size as usize).is_power_of_two() {
            bail!("could not determine the system page size");
        }
        let page_size = page_size as usize;
        if args.write_buffer_offset >= page_size {
            bail!("write-buffer-offset must be less than the page size ({page_size})");
        }
        let target = args.directory.canonicalize()?;
        if !target.is_dir() {
            bail!("target must be an existing directory");
        }
        let required = args
            .size_mib
            .checked_add(256)
            .and_then(|size| size.checked_mul(MIB as u64))
            .context("test size is too large")?;
        if fs2::available_space(&target)? < required {
            bail!("target needs enough free space for the test file plus 256 MiB");
        }

        eprintln!(
            "Testing {} with {} MiB per pass (write buffer offset {}).",
            target.display(),
            args.size_mib,
            args.write_buffer_offset
        );
        let temp = tempfile::Builder::new()
            .prefix(".backup-drive-bench-")
            .tempdir_in(&target)?;
        let payload_len = args.size_mib.min(64) as usize * MIB;
        let mut payload_storage = vec![0; payload_len + page_size + args.write_buffer_offset];
        let payload = aligned_slice(
            &mut payload_storage,
            page_size,
            args.write_buffer_offset,
            payload_len,
        );
        File::open("/dev/urandom")?.read_exact(payload)?;
        let mut read_storage = vec![0; MIB + page_size];
        let buffer = aligned_slice(&mut read_storage, page_size, 0, MIB);

        let mut passes = Vec::new();
        for index in 1..=args.passes {
            let path = temp.path().join(format!("pass-{index}.bin"));
            let pass = measure(&path, args.size_mib, payload, buffer)
                .with_context(|| format!("pass {index}"))?;
            fs::remove_file(path)?;
            if !args.json {
                println!("Pass {index}  Write {:.1} MB/s  Read {:.1} MB/s  (transfer {:.3}s, flush {:.3}s via {})",
                    pass.write_rate, pass.read_rate, pass.transfer_seconds, pass.flush_seconds, pass.write_sync);
            }
            passes.push(pass);
        }
        temp.close().context("remove benchmark directory")?;

        let median_write = median(passes.iter().map(|pass| pass.write_rate));
        let median_read = median(passes.iter().map(|pass| pass.read_rate));
        if args.json {
            let report = Report {
                target,
                size_mib: args.size_mib,
                block_size_mib: 1,
                file_cache: "F_NOCACHE",
                write_buffer_offset: args.write_buffer_offset,
                passes,
                median_write,
                median_read,
            };
            let mut stdout = io::stdout().lock();
            serde_json::to_writer_pretty(&mut stdout, &report)?;
            writeln!(stdout)?;
        } else {
            println!("Median  Write {median_write:.1} MB/s  Read {median_read:.1} MB/s");
        }
        Ok(())
    }

    pub fn main() -> ExitCode {
        let args = Args::parse();
        // The handler only sets an atomic flag so cleanup happens in normal Rust code.
        for signal in [libc::SIGINT, libc::SIGTERM] {
            if unsafe { libc::signal(signal, interrupt as *const () as libc::sighandler_t) }
                == libc::SIG_ERR
            {
                eprintln!(
                    "Could not install signal handler: {}",
                    io::Error::last_os_error()
                );
                return ExitCode::FAILURE;
            }
        }
        match run(args) {
            Ok(()) => ExitCode::SUCCESS,
            Err(_) if INTERRUPTED.load(Ordering::Relaxed) => {
                eprintln!("Benchmark interrupted.");
                ExitCode::from(130)
            }
            Err(err) => {
                eprintln!("Benchmark failed: {err:#}");
                ExitCode::FAILURE
            }
        }
    }
}
