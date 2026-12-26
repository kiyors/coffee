# Coffee reliability and performance audit

This review used `d4ed73f` as the baseline. It covered the Coffee workspace,
flake checks, templates, CLI packaging, and Home Manager integration. Manual
review focused on filesystem traversal, process lifetimes, memory use, parsing,
and the paths shared by several commands. Tests used disposable directories.
No live uninstall, purge, or store garbage collection was needed.

## Findings and regression coverage

| Area                       | Failure or cost                                                                                                                                                                             | Change and evidence                                                                                                                                                                                                                 |
| -------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Cleanup config             | A broken config symlink selected defaults and lost whitelist protection. Opening a FIFO could block before the regular-file check.                                                          | Reject a present but unresolved config and open bounded readers in nonblocking mode. Tests cover missing, broken, and valid linked configs and FIFOs without writers.                                                               |
| Subprocesses               | After a child exited, a grandchild retaining a pipe could leave a reader thread blocked past the timeout. Homebrew had a separate implementation and the APFS probe used unbounded capture. | Share one process-group runner across cleanup adapters. A test with a 150 ms deadline and a three-second inherited pipe verifies bounded return. Another sends 1 MiB through a 4 KiB capture limit.                                 |
| Updater                    | A literal dollar in a Nix string stalled the lexer. Truncated quoted interpolations could run past the input. Large numeric release tags compared as zero on overflow.                      | Separate tokenization and version ordering in `crates/up/src/`. A dry run against a local package containing `"$HOME"` timed out on the baseline and completed with the fix.                                                        |
| Disk reports               | Scanning a child explicitly changed the reported size of its parent. Quiet mode still walked directories and printed rows.                                                                  | Merge hard-link identities when nested roots contribute to their parent. A 2 MiB file with two names now yields a 2 MiB parent row in both scans. Limit retained rows with a heap and skip scans for volume-only output.            |
| Memory                     | Binary plist references could repeatedly expand one large value. HTTP metadata reads had no byte limit.                                                                                     | Charge repeated plist payloads and array storage against a 32 MiB budget, alongside the existing file and object limits. Stop decoded HTTP metadata after 64 MiB, without retrying oversized responses. These are per-input limits. |
| Plan and report generation | Fingerprinting allocated a full serialized plan. Validation built two action indexes. Rendering cloned cleanup rows twice.                                                                  | Stream the fingerprint, reuse the index, skip dependency sorting when no edges exist, render visible cleanup rows directly, and stream pretty JSON to buffered stdout.                                                              |
| Whitelist                  | Matching allocated a matrix for each rule and resolved physical paths even after lexical matches.                                                                                           | Match a fixed prefix directly, use one row of state for recursive wildcards, and resolve physical paths only after lexical misses. Tests cover match precedence.                                                                    |
| Nix checks                 | Generated Go, Elm, and Zig fixtures could refer to invalid store paths during read-only evaluation.                                                                                         | Feed generated text to the same parser via an internal reader argument. Keep real-file tests through the public API.                                                                                                                |

## Local measurements

Both binaries used stock Cargo, the release profile, and
`-p coffee --no-default-features --features maint` on Apple Silicon.
The fixture was a single directory with 20,000 sparse files named
`item-00000` through `item-19999`, with lengths of 1 MiB plus their index.
The top 20 rows matched exactly. Each number is the median of seven measured
runs after one warm-up per binary and mode. Binary order alternated each run.
Elapsed time includes process launch, volume discovery, and the macOS
`/usr/bin/time -l` wrapper. Memory is peak resident size per invocation.

| Command          | Baseline time | Updated time | Baseline memory | Updated memory |
| ---------------- | ------------: | -----------: | --------------: | -------------: |
| `space --top 20` |      79.14 ms |     67.85 ms |       10.34 MiB |       7.92 MiB |
| `space --quiet`  |      77.77 ms |     29.62 ms |       10.23 MiB |       7.73 MiB |
| `space --top 0`  |      81.13 ms |     30.63 ms |       10.22 MiB |       7.81 MiB |

These figures describe a wide, warm directory. A cold filesystem, deeply
nested projects, network mounts, and large hard-link sets can behave differently.
macOS `leaks --atExit` reported zero leaked bytes for this scan, a local
`up --dry-run`, and `clean whitelist list`. The tool reported restricted
memory visibility. The samples do not establish leak freedom across the CLI.

## Follow-up measurements

The second pass compared the first audit's release binary with the same build
after moving report selection into the command adapters. The fixture was an
isolated macOS home with 6,000 empty files in `.Trash`. Each mode had one warm-up
and five successful timed dry runs per binary, alternating order. One partial
process snapshot was excluded and rerun. Concurrent builds made timings noisy.

| `clean trash --dry-run` | Earlier peak RSS | Updated peak RSS |
| ----------------------- | ---------------: | ---------------: |
| Human                   |        34.42 MiB |        32.23 MiB |
| JSON                    |        34.14 MiB |        32.33 MiB |
| Quiet                   |        34.34 MiB |        31.44 MiB |

These are median peaks for the entire command. Elapsed times were similar.
After normalizing the snapshot-dependent plan ID, stdout matched byte for byte.
Quiet mode wrote zero bytes. The report tests also cover JSON precedence over
quiet mode, verbose details, dry-run state and Trash accounting after execution.

Fake tools exercised `doctor` with an inherited pipe, a valid version followed
by oversized stderr, and a later healthy tool. The CLI rejected the incomplete
results and continued. Separate timeout, SIGINT and SIGTERM runs verified that
the sleeping descendant was gone after the CLI exited. System checks warned on
an oversized version response and failed with `--strict`.

In a separate stress test, a fake `node --version` printed a valid version
and attempted to write 32 MiB to stderr. Median peak RSS for the entire
`doctor toolchains` process fell from 39.14 MiB to 5.47 MiB across five
alternating runs after warm-up. The old binary accepted that version. The
new binary reported the stream limit, continued to the Deno check and
exited with an error. This measures an unusually noisy tool.

## Architecture and follow-up

- Keep the per-language `lib/`, `data/`, and `tests/` layout and the separate
  development flake. The existing sync tests catch drift between Nix and Rust.
  For new parsers, add fixtures shared by the two implementations.
- Keep cleanup policy in the command adapters. Shared descriptor handling and
  accounting belong in `clean-core`. The executor now returns the data needed
  for the requested report, and quiet mode can skip report construction.
- Keep short diagnostic probes in `common::proc_exec`. Their five-second
  deadline and 256 KiB per-stream cap apply to each subprocess. Build and
  prefetch commands in `up` still capture output via `cmd::output`. Treat
  those separately because builds can legitimately take hours and the
  updater reads diagnostics from their logs.
- Validate process-group cancellation and filesystem behavior on Linux CI.
  All-system Nix evaluation exercises the expressions, while live process and
  filesystem tests depend on the host kernel.
