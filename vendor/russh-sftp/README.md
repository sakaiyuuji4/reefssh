# ReefSSH's SFTP client

This directory contains a private, client-only fork of
[russh-sftp 2.4.0](https://github.com/AspectUnk/russh-sftp/tree/e145c1f7ece99f41f558949ef59731f2cd1a9dfe),
under the upstream [Apache License 2.0](LICENSE). The original crates.io
archive has SHA-256 `9de67aace74530a29086db0671fa200c470a58eb380081f28ad512ffb0c5356b`.
The package is marked `publish = false`. Upstream server code, examples,
benchmarks and test targets are omitted.

## Local changes

- Handle fields use `Vec<u8>` and `serde_bytes` throughout the protocol and
  client. The server's bytes survive open, read, write, attribute queries,
  directory operations and close without UTF-8 conversion. A close issued
  on file drop also releases the local handle count.
- `SftpSession::read_dir_batches` accepts entry and size budgets, yields
  individual replies and closes the directory on early termination. A
  `false` result marks incomplete listings. The convenience `read_dir` fails
  explicitly above 100,000 entries or 32 MiB of estimated storage, so callers
  that need complete directory contents cannot silently skip files.
- The SSH_FXP_NAME decoder marks unrepresentable filenames with a NUL,
  which no POSIX path can contain. Canonical paths and link targets reject
  the marker. ReefSSH filters marked entries from listings and refuses
  recursive downloads containing them. Literal U+FFFD characters remain valid.
- The client enforces its configured packet length before allocating a
  reply buffer. File reads respect the local limit and the server's limit.
- `File::read_at` and `File::write_at` allow bounded, positional requests
  on one open handle. Each request has a separate reply and timeout.
  ReefSSH controls the in-flight window and the contiguous resume offset.
- Timestamp handling uses `std::time` and `time` in place of `chrono`.
- `SftpSession::posix_rename` atomically replaces an existing destination
  on servers advertising `posix-rename@openssh.com` version 1. The original
  `rename` method still uses the SFTP v3 request for non-overwriting moves.

## Regression checks

Run `cargo test --locked -p russh-sftp --lib posix_rename` from the ReefSSH
root for in-memory extension negotiation and error handling tests.

From the ReefSSH root, run `cargo test --locked`. Follow the
[loopback setup](../../tests/README.md), then run
`cargo test --locked integration_tests::sftp_ -- --ignored`. Keep the
opaque handle and bounded listing tests when updating the upstream source.
