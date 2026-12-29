#!/usr/bin/env python3
"""Measure single-stream sequential write and read speed on a macOS volume."""

import argparse
import errno
import fcntl
import json
import mmap
import os
from pathlib import Path
import shutil
import signal
import statistics
import sys
import tempfile
import time

MIB = 1024 * 1024
BLOCK_SIZE = MIB
F_NOCACHE = getattr(fcntl, "F_NOCACHE", 48)
F_FULLFSYNC = getattr(fcntl, "F_FULLFSYNC", 51)


def uncached(file):
    fcntl.fcntl(file.fileno(), F_NOCACHE, 1)


def sync_write(file):
    try:
        fcntl.fcntl(file.fileno(), F_FULLFSYNC)
        return "F_FULLFSYNC"
    except OSError as error:
        if error.errno not in (errno.EINVAL, errno.ENOTSUP, errno.ENOTTY):
            raise
        os.fsync(file.fileno())
        return "fsync"


def measure(path, size, payload, buffer):
    with path.open("xb", buffering=0) as file:
        uncached(file)
        start = time.perf_counter()
        block_count = size // BLOCK_SIZE
        for index in range(block_count):
            if file.write(payload[index % len(payload)]) != BLOCK_SIZE:
                raise OSError("Short benchmark write")
        flush_start = time.perf_counter()
        sync_method = sync_write(file)
        end = time.perf_counter()
        write_seconds = end - start
        transfer_seconds = flush_start - start
        flush_seconds = end - flush_start

    with path.open("rb", buffering=0) as file:
        uncached(file)
        start = time.perf_counter()
        for _ in range(block_count):
            if file.readinto(buffer) != BLOCK_SIZE:
                raise OSError("Short benchmark read")
        read_seconds = time.perf_counter() - start

    return {
        "write_MB_s": size / write_seconds / 1_000_000,
        "read_MB_s": size / read_seconds / 1_000_000,
        "write_seconds": write_seconds,
        "transfer_seconds": transfer_seconds,
        "flush_seconds": flush_seconds,
        "read_seconds": read_seconds,
        "write_sync": sync_method,
    }


def positive_integer(value):
    number = int(value)
    if number < 1:
        raise argparse.ArgumentTypeError("must be a positive integer")
    return number


def interrupt(_signum, _frame):
    raise KeyboardInterrupt


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path, help="existing directory on the drive")
    parser.add_argument("--size-mib", type=positive_integer, default=1024,
                        help="file size per pass in MiB (default: 1024)")
    parser.add_argument("--passes", type=positive_integer, default=3,
                        help="number of write/read passes (default: 3)")
    parser.add_argument("--json", action="store_true", help="emit machine-readable results")
    args = parser.parse_args()
    if sys.platform != "darwin":
        parser.error("this benchmark requires macOS")

    signal.signal(signal.SIGTERM, interrupt)
    size = args.size_mib * MIB
    try:
        target = args.directory.resolve(strict=True)
        if not target.is_dir():
            parser.error("target must be an existing directory")
        free = shutil.disk_usage(target).free
        if free < size + 256 * MIB:
            parser.error("target needs enough free space for the test file plus 256 MiB")
        print(f"Testing {target} with {args.size_mib} MiB per pass.",
              file=sys.stderr, flush=True)
        # Reuse 64 MiB of random data to keep random generation out of the timings.
        payload = [os.urandom(BLOCK_SIZE) for _ in range(min(args.size_mib, 64))]
        runs = []
        with tempfile.TemporaryDirectory(prefix=".backup-drive-bench-", dir=target) as temp:
            with mmap.mmap(-1, BLOCK_SIZE) as buffer:
                for index in range(args.passes):
                    path = Path(temp) / f"pass-{index + 1}.bin"
                    result = measure(path, size, payload, buffer)
                    path.unlink()
                    runs.append(result)
                    if not args.json:
                        print(f"Pass {index + 1}  Write {result['write_MB_s']:.1f} MB/s"
                              f"  Read {result['read_MB_s']:.1f} MB/s"
                              f"  (transfer {result['transfer_seconds']:.3f}s, "
                              f"flush {result['flush_seconds']:.3f}s via {result['write_sync']})",
                              flush=True)
    except KeyboardInterrupt:
        print("Benchmark interrupted.", file=sys.stderr)
        return 130
    except (OSError, RuntimeError) as error:
        print(f"Benchmark failed: {error}", file=sys.stderr)
        return 1

    write = statistics.median(run["write_MB_s"] for run in runs)
    read = statistics.median(run["read_MB_s"] for run in runs)
    if args.json:
        print(json.dumps({
            "target": str(target), "size_mib": args.size_mib, "block_size_mib": 1,
            "file_cache": "F_NOCACHE", "passes": runs,
            "median_write_MB_s": write, "median_read_MB_s": read,
        }, indent=2))
    else:
        print(f"Median  Write {write:.1f} MB/s  Read {read:.1f} MB/s")
    return 0


if __name__ == "__main__":
    sys.exit(main())
