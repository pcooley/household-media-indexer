# Offline integration validation

The default test suite uses generated fixtures. The optional long-run test can
exercise additional folders you supply. Keep the fixture root and output directory
in separate trees. The fixture root can contain:

| Directory | Purpose |
| --- | --- |
| `main` | A representative mix of supported media |
| `secondary` | A smaller set, optionally including generated media |
| `empty` | An empty folder or a folder containing only ignored cache files |

```sh
FAMILY_ARCHIVE_TEST_ROOT=/path/to/fixtures \
FAMILY_ARCHIVE_TEST_OUTPUT=/path/to/test-output \
FAMILY_ARCHIVE_TEST_SECONDS=0 \
  tests/integration_runner.sh
```

Set `FAMILY_ARCHIVE_TEST_SOURCE` to a directory name from the table to run a
single source. Omit it to run all three. A duration of zero runs one iteration.
The runner defaults to 3,600 seconds when no duration is supplied.

Each session pins the executable and records its SHA-256 checksum. Iterations run
offline and write reports and metrics to the output tree. Later iterations compare
their counts with the first iteration. You can also supply a reviewed baseline
through `FAMILY_ARCHIVE_TEST_BASELINE`. Keep reports and populated baselines from
private sources outside the repository.
