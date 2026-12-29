//go:build darwin && cgo

// Benchmark sequential throughput on macOS.
// Build with CGO_ENABLED=1 go build -o backup-drive-bench backup_drive_bench.go.
package main

/*
#include <fcntl.h>

static int disable_cache(int fd) {
	return fcntl(fd, F_NOCACHE, 1);
}

static int flush_drive(int fd) {
	return fcntl(fd, F_FULLFSYNC);
}
*/
import "C"

import (
	"context"
	"crypto/rand"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"io"
	"math"
	"os"
	"os/signal"
	"path/filepath"
	"sort"
	"syscall"
	"time"
)

const mib = 1024 * 1024

type measurement struct {
	WriteRate       float64 `json:"write_MB_s"`
	ReadRate        float64 `json:"read_MB_s"`
	TransferSeconds float64 `json:"transfer_seconds"`
	FlushSeconds    float64 `json:"flush_seconds"`
	WriteSeconds    float64 `json:"write_seconds"`
	ReadSeconds     float64 `json:"read_seconds"`
	WriteSync       string  `json:"write_sync"`
}

type report struct {
	WriteBufferOffset int           `json:"write_buffer_offset"`
	Target            string        `json:"target"`
	SizeMiB           int64         `json:"size_mib"`
	BlockMiB          int           `json:"block_size_mib"`
	FileCache         string        `json:"file_cache"`
	Passes            []measurement `json:"passes"`
	MedianWrite       float64       `json:"median_write_MB_s"`
	MedianRead        float64       `json:"median_read_MB_s"`
}

func uncached(file *os.File) error {
	if result, err := C.disable_cache(C.int(file.Fd())); result == -1 {
		return fmt.Errorf("F_NOCACHE: %w", err)
	}
	return nil
}

func flush(file *os.File) (string, error) {
	result, err := C.flush_drive(C.int(file.Fd()))
	if result != -1 {
		return "F_FULLFSYNC", nil
	}
	switch err {
	case syscall.EINVAL, syscall.ENOTSUP, syscall.ENOTTY:
		return "fsync", file.Sync()
	default:
		return "", fmt.Errorf("F_FULLFSYNC: %w", err)
	}
}

func writePass(ctx context.Context, path string, blocks int64, data []byte) (float64, float64, string, error) {
	file, err := os.OpenFile(path, os.O_WRONLY|os.O_CREATE|os.O_EXCL, 0600)
	if err != nil {
		return 0, 0, "", err
	}
	defer file.Close()
	if err := uncached(file); err != nil {
		return 0, 0, "", err
	}

	payloadBlocks := int64(len(data) / mib)
	start := time.Now()
	for block := int64(0); block < blocks; block++ {
		if err := ctx.Err(); err != nil {
			return 0, 0, "", err
		}
		offset := int(block%payloadBlocks) * mib
		if _, err := file.Write(data[offset : offset+mib]); err != nil {
			return 0, 0, "", err
		}
	}
	flushStart := time.Now()
	method, err := flush(file)
	return flushStart.Sub(start).Seconds(), time.Since(flushStart).Seconds(), method, err
}

func readPass(ctx context.Context, path string, blocks int64, buffer []byte) (float64, error) {
	file, err := os.Open(path)
	if err != nil {
		return 0, err
	}
	defer file.Close()
	if err := uncached(file); err != nil {
		return 0, err
	}

	start := time.Now()
	for block := int64(0); block < blocks; block++ {
		if err := ctx.Err(); err != nil {
			return 0, err
		}
		if n, err := file.Read(buffer); err != nil {
			return 0, err
		} else if n != len(buffer) {
			return 0, io.ErrUnexpectedEOF
		}
	}
	return time.Since(start).Seconds(), nil
}

func median(values []float64) float64 {
	sort.Float64s(values)
	middle := len(values) / 2
	if len(values)%2 == 0 {
		return (values[middle-1] + values[middle]) / 2
	}
	return values[middle]
}

func run(ctx context.Context, args []string) (runErr error) {
	flags := flag.NewFlagSet("backup-drive-bench", flag.ContinueOnError)
	size := flags.Int64("size-mib", 1024, "file size per pass in MiB")
	passes := flags.Int("passes", 3, "number of write/read passes")
	writeOffset := flags.Int("write-buffer-offset", 0, "offset in bytes from a page-aligned write buffer")
	jsonOutput := flags.Bool("json", false, "emit machine-readable results")
	flags.Usage = func() {
		fmt.Fprintln(flags.Output(), "Usage: backup-drive-bench DIRECTORY [--size-mib N] [--passes N] [--write-buffer-offset N] [--json]")
		flags.PrintDefaults()
	}

	// Accept the directory before the flags, like the Python benchmark.
	var directory string
	if len(args) > 0 && len(args[0]) > 0 && args[0][0] != '-' {
		directory, args = args[0], args[1:]
	}
	if err := flags.Parse(args); err != nil {
		return err
	}
	if directory == "" && flags.NArg() == 1 {
		directory = flags.Arg(0)
	} else if directory == "" || flags.NArg() != 0 {
		flags.Usage()
		return errors.New("provide one existing directory on the drive")
	}
	if *size < 1 || *size > math.MaxInt64/mib-256 || *passes < 1 {
		return errors.New("size and pass count must be positive and the size must fit in bytes")
	}
	if *writeOffset < 0 || *writeOffset >= os.Getpagesize() {
		return errors.New("write-buffer-offset must be between zero and the page size minus one")
	}
	target, err := filepath.Abs(directory)
	if err != nil {
		return err
	}
	target, err = filepath.EvalSymlinks(target)
	if err != nil {
		return err
	}
	info, err := os.Stat(target)
	if err != nil {
		return err
	}
	if !info.IsDir() {
		return errors.New("target must be an existing directory")
	}
	var volume syscall.Statfs_t
	if err := syscall.Statfs(target, &volume); err != nil {
		return err
	}
	requiredBytes := uint64((*size + 256) * mib)
	blockSize := uint64(volume.Bsize)
	if blockSize == 0 || volume.Bavail < (requiredBytes-1)/blockSize+1 {
		return errors.New("target needs enough free space for the test file plus 256 MiB")
	}
	fmt.Fprintf(os.Stderr, "Testing %s with %d MiB per pass.\n", target, *size)

	temp, err := os.MkdirTemp(target, ".backup-drive-bench-")
	if err != nil {
		return err
	}
	defer func() {
		if err := os.RemoveAll(temp); err != nil {
			runErr = errors.Join(runErr, fmt.Errorf("clean up %s: %w", temp, err))
		}
	}()

	// Generate a reusable random payload and an aligned read buffer outside the timers.
	payloadMiB := *size
	if payloadMiB > 64 {
		payloadMiB = 64
	}
	payloadMapping, err := syscall.Mmap(-1, 0, int(payloadMiB*mib)+*writeOffset,
		syscall.PROT_READ|syscall.PROT_WRITE, syscall.MAP_PRIVATE|syscall.MAP_ANON)
	if err != nil {
		return err
	}
	defer syscall.Munmap(payloadMapping)
	payload := payloadMapping[*writeOffset:]
	if _, err := rand.Read(payload); err != nil {
		return err
	}
	buffer, err := syscall.Mmap(-1, 0, mib, syscall.PROT_READ|syscall.PROT_WRITE, syscall.MAP_PRIVATE|syscall.MAP_ANON)
	if err != nil {
		return err
	}
	defer syscall.Munmap(buffer)

	results := report{Target: target, SizeMiB: *size, BlockMiB: 1, FileCache: "F_NOCACHE", WriteBufferOffset: *writeOffset}
	var writeRates, readRates []float64
	decimalMB := float64(*size*mib) / 1_000_000
	for pass := 0; pass < *passes; pass++ {
		path := filepath.Join(temp, fmt.Sprintf("pass-%d.bin", pass+1))
		transferSeconds, flushSeconds, method, err := writePass(ctx, path, *size, payload)
		if err != nil {
			return fmt.Errorf("pass %d write: %w", pass+1, err)
		}
		readSeconds, err := readPass(ctx, path, *size, buffer)
		if err != nil {
			return fmt.Errorf("pass %d read: %w", pass+1, err)
		}
		if err := os.Remove(path); err != nil {
			return err
		}

		writeSeconds := transferSeconds + flushSeconds
		writeRate, readRate := decimalMB/writeSeconds, decimalMB/readSeconds
		results.Passes = append(results.Passes, measurement{
			WriteRate: writeRate, ReadRate: readRate,
			WriteSeconds: writeSeconds, ReadSeconds: readSeconds, WriteSync: method,
			TransferSeconds: transferSeconds, FlushSeconds: flushSeconds,
		})
		writeRates = append(writeRates, writeRate)
		readRates = append(readRates, readRate)
		if !*jsonOutput {
			fmt.Printf("Pass %d  Write %.1f MB/s  Read %.1f MB/s  (transfer %.3fs, flush %.3fs via %s)\n",
				pass+1, writeRate, readRate, transferSeconds, flushSeconds, method)
		}
	}
	results.MedianWrite, results.MedianRead = median(writeRates), median(readRates)
	if *jsonOutput {
		encoder := json.NewEncoder(os.Stdout)
		encoder.SetIndent("", "  ")
		return encoder.Encode(results)
	}
	fmt.Printf("Median  Write %.1f MB/s  Read %.1f MB/s\n", results.MedianWrite, results.MedianRead)
	return nil
}

func main() {
	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	err := run(ctx, os.Args[1:])
	stop()
	switch {
	case err == nil, errors.Is(err, flag.ErrHelp):
		return
	case errors.Is(err, context.Canceled):
		fmt.Fprintln(os.Stderr, "Benchmark interrupted:", err)
		os.Exit(130)
	default:
		fmt.Fprintln(os.Stderr, "Benchmark failed:", err)
		os.Exit(1)
	}
}
