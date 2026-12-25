# Revision of cp-261207: Comments on Minor Problems

Date: 2026-12-25

## Comments

"Approve all": M1 to M27.

## Answers

No questions were asked.

## To do

- [x] Windows fixes: M1, M2, M3.
- [x] macOS fixes: M10, M11, M12, M13, M14.
- [x] Shared fixes: M8, M9.
- [x] Older-version code: M16 (the telemetry part goes with F2).
- [x] Code layout: M4, M5, M17, M18, M19, M21, M23.
- [x] Docs, comments and output: M6, M7, M15, M20, M22, M24, M25, M26.
- [x] Tests: M27.

## Done

- M1 to M3: `f8e6d99`.
- M10 to M14: `f066fc3`.
- M8, M9, M19: `4e79683`.
- M4, M5, M16, M17, M18, M21, M23: `d138479`.
- M6, M7, M15, M20, M22, M24, M25, M26: `534dbee`.
- M27: `0cd17cc`, and the telemetry switch test went in `f6f970e`.

## Not as asked

- M16 and the code layout items share one commit, since they touch the same files.

## Checks

`cargo fmt --check`, `cargo clippy --all-targets` for Linux, `x86_64-pc-windows-gnu` and `aarch64-apple-darwin`, and `cargo test` pass (102 tests). Nothing was run on Windows or a Mac.
