# Comment Trim — 2026-12-25

Multiline-comment trim across the first-party code base, verified with
before/after counts and compile checks. All changes are uncommitted working-tree
edits (HEAD `bb6d01f`) for review.

## Scope

First-party code only: `taaproxy/src`, `taaproxy/tests`, `taaproxy/build.rs`,
`tools/**`, `tests/live_depth.py`. Skipped: `taaproxy/vendor/`, `docs/*.md`,
`research/`.

## Policy

Trimmed: code-restating comments, stage-history narrative duplicated in docs/,
repeated § references, verbose doc-comment padding.

Kept: `# Safety` sections (prose compressed, section preserved), non-obvious
hardware/API facts (vtable slots, GUIDs, budgets, ABI quirks), compressed spec §
pointers (first occurrence per concept), non-obvious constraints and lessons
(e.g. stdcall epilogue sizes, ctypes truncation, SendInput-only injection).
Usage/help text printed verbatim by `-Help` in the PowerShell tools was treated
as load-bearing documentation and left alone.

## Results

| | files | total lines | comment lines | share |
| --- | --- | --- | --- | --- |
| before | 106 | 30,229 | 6,070 | 20.1% |
| after | 106 | 29,127 | 4,995 | 17.1% |

**−1,075 comment lines removed across 48 files** (52 files show a diff; 4 are
blank-line moves with unchanged counts). Overall diff: +2,227 / −3,329 lines.

Largest trims (comment lines before → after):

| file | before | after | removed |
| --- | --- | --- | --- |
| `taaproxy/src/taa.rs` | 913 | 721 | 192 |
| `taaproxy/src/depthsys.rs` | 847 | 700 | 147 |
| `taaproxy/src/camera.rs` | 513 | 373 | 140 |
| `taaproxy/src/thunks.rs` | 384 | 281 | 103 |
| `tools/taa_resolve.hlsl` | 380 | 284 | 96 |
| `taaproxy/src/hud.rs` | 448 | 389 | 59 |
| `taaproxy/src/lib.rs` | 158 | 115 | 43 |
| `taaproxy/src/cfg.rs` | 171 | 135 | 36 |
| `taaproxy/src/reshade_depth.rs` | 167 | 138 | 29 |
| `tools/shaderc/src/lib.rs` | 69 | 42 | 27 |

Remaining 38 files each lost 1–25 lines. ~25 files were reviewed and left
untouched as already lean (small probes, analysis scripts, DPI tests).

## Verification

1. **Compile:** `cargo check --workspace --target i686-pc-windows-msvc` passes
   on the full tree (host-triple check is invalid here — i686 layout asserts).
2. **Comment-only diffs:** `git diff -U0` filtered to non-comment lines yields
   zero non-comment changes for all Rust/HLSL files (blank-line comment-block
   separators excluded). For the 21 modified Python files, an AST comparison
   (docstring nodes stripped, HEAD vs working tree) confirms code structure is
   byte-identical — only docstrings/comments changed.
3. **Counts:** `count_comments.py` run before (baseline JSON) and after; the
   per-file table above is generated from those two snapshots.

## Method notes

Bulk edits went through an atomic applier (`apply_edits.py`, strict count==1
matching, CRLF-preserving) driven by part files; the two largest files
(`depthsys.rs`, `taa.rs`) were trimmed manually first as a style reference.
Remaining files were split across four disjoint parallel agents; camera/hud was
later taken over by the main session after an operator stop request. Three
agents reported transient self-inflicted code-line clips during editing; every
one was caught on re-read and restored, and the diff/AST checks above confirm
no code changed.

Tooling lived in the session temp dir (`apply_edits.py`, `count_comments.py`,
`compare_counts.py`, `verify_ast.py`, `comment_baseline.json`,
`comment_after.json`) and is not part of the repo.
