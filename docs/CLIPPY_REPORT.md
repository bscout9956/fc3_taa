# Clippy pedantic pass — final report

Branch `clippy_pass`, 41 commits from `a18e5f0` (setup) to `e354b86` (last lint fix).

## Setup

`[workspace.lints.clippy]` in the root Cargo.toml enables `all` + `pedantic` at `warn`
(priority -1); members `taaproxy`, `tools` (fc3-tools), and `tools/shaderc` (fc3-shaderc)
inherit via `[lints] workspace = true` (commit a18e5f0).

## Verification

- Clippy: `cargo clippy -p taaproxy -p fc3-tools -p fc3-shaderc --all-targets --target
  i686-pc-windows-msvc --release` — shipping target, release profile (the debug profile
  crashes the MSVC build of the vendored imgui). Result: **0 maintained warnings**,
  counting clippy lints and rustc lints alike (vendor `taaproxy/vendor/` excluded from
  counts; it is off-limits).
- `-D warnings`: the same command with `-- -D warnings` produces **zero errors in
  maintained code** — `-D warnings` only escalates existing warnings, and the plain run
  above shows none exist in maintained code. The only crate that fails is vendored
  `dear-imgui-rs` (479 pre-existing warnings): cargo clippy lints auto-member vendor
  crates with the same flags, and vendor is off-limits, so the literal
  `--workspace -- -D warnings` form cannot exit 0. Documented deviation forced by the
  vendor boundary, not a maintained-code gap.
- `cargo check --workspace --target i686-pc-windows-msvc --release`: green, no warnings.
- `pwsh -NoProfile -File tools/run_tests.ps1 -Part rust`: SUITE PASSED after every batch.
- `git status --porcelain`: clean.

## Journey

Baseline at setup: ~1350 maintained warnings (~1829 including vendor). Machine-applicable
batches 1–8 and loops drained it to 342; this pass drained 342 → 0 in 13 batches, one
commit per batch.

## Fixes per lint (this pass, 342 → 0)

| Batch (commit) | Lint | Warnings | Approach |
|---|---|---|---|
| a71fddd | similar_names (22) + many_single_char_names (4) | 26 | renames (`ctex`/`csrv` → `slot_tex`/`slot_srv`, `target_s` → `profile`) + 7 reasoned allows |
| 79e3894 | float_cmp | 27 | 9 allows (exact-compare intent: knob defaults, classifier, bit-exact tests) |
| 9a413b5 | cast_ptr_alignment | 11 | 11 allows (shared-memory/mapped-buffer layout invariants) |
| e60278a | cast_sign_loss | 10 | 6 allows (bounded/non-negative values, Win32 bit masks) |
| bf4699f | cast_possible_wrap | 23 | 11 allows (COM HRESULT bit patterns, x86 jump displacements) |
| 4050abd | cast_precision_loss | 18 | 8 allows (values exact in the target float mantissa) |
| d75484e | cast_lossless | 35 | real fixes: idiomatic `u64::from`/`u32::from`/`f64::from` rewrites, no allows |
| 876fb95 | doc_markdown | 8 | real fixes: backticks around identifiers in doc comments |
| 0e28c61 | cast_possible_truncation | 38 | 21 allows (i686 pointer casts, constants, bounded values) |
| 72275ef | too_many_lines (9) + too_many_arguments (3) + type_complexity (3) | 15 | 13 allows (fixes would be restructures, out of scope) |
| 753c6df | rustc lints under -D | 15 | dead const removed, 3 fns narrowed pub → pub(crate), unused extern decl removed, 1 allow (WNDCLASSA field names) |
| ffe04d6 | (chore) | — | inline reasons on two pre-existing `neg_cmp_op_on_partial_ord` allows |
| e354b86 | last 2 rustc lints | 2 | removed unnecessary `unsafe` block (`CStr::from_bytes_with_nul` is safe); `SyncPtr` → pub(crate) (narrowing `all_textures` alone did not silence private_interfaces) |

Earlier batches (a18e5f0..a5e4d93): mechanical lints (unnecessary_cast, borrow_as_ptr,
uninlined_format_args, ptr_as_ptr, must_use_candidate, unreadable_literal,
redundant_closure family, manual_is_multiple_of, single_match_else, map_unwrap_or,
identity_op, question_mark, if_not_else, bool_to_int_with_if, needless_borrows,
doc_markdown ×320, needless_range_loop, field_reassign_with_default,
upper_case_acronyms, manual_let_else, items_after_statements, format_push_string,
used_underscore_binding, doc_overindented_list_items, needless_pass_by_value,
missing_safety_doc/panics_doc/errors_doc with real `# Safety`/`# Panics`/`# Errors`
sections).

Real bug fixed along the way (fde2ead): `upload_params` passed `size_of::<TaaParams>()`
as the element count to `copy_nonoverlapping`, copying size_of² bytes from the stack;
corrected to `1`.

## Allow inventory (104 allows; every one has a reason)

This pass's allows carry inline `//` reasons; ten earlier-batch allows (7×
`upper_case_acronyms`, 2× `dead_code`, 1× `collapsible_if`) carry their reason in the
comment directly above the attribute. Full list:

```
taaproxy/src/camera.rs:157  #[allow(clippy::cast_possible_truncation)]  // i686 target: pointer values fit u32; shared-memory word format
taaproxy/src/camera.rs:183  #[allow(clippy::cast_possible_truncation)]  // i686 target: pointer values fit u32; shared-memory word format
taaproxy/src/camera.rs:206  #[allow(clippy::cast_ptr_alignment)]  // shared-memory word accessor; offset alignment is an invariant of the mapped block layout
taaproxy/src/camera.rs:211  #[allow(clippy::cast_ptr_alignment)]  // shared-memory word accessor; offset alignment is an invariant of the mapped block layout
taaproxy/src/camera.rs:216  #[allow(clippy::cast_ptr_alignment)]  // shared-memory word accessor; offset alignment is an invariant of the mapped block layout
taaproxy/src/camera.rs:221  #[allow(clippy::cast_ptr_alignment)]  // shared-memory word accessor; offset alignment is an invariant of the mapped block layout
taaproxy/src/camera.rs:226  #[allow(clippy::cast_ptr_alignment)]  // shared-memory word accessor; offset alignment is an invariant of the mapped block layout
taaproxy/src/camera.rs:231  #[allow(clippy::cast_ptr_alignment)]  // shared-memory word accessor; offset alignment is an invariant of the mapped block layout
taaproxy/src/camera.rs:437  #[allow(clippy::cast_ptr_alignment)]  // documented precondition: callers pass slices of page-aligned mapped buffers
taaproxy/src/camera.rs:453  #[allow(clippy::cast_ptr_alignment)]  // documented precondition: callers pass slices of page-aligned mapped buffers
taaproxy/src/camera.rs:454  #[allow(clippy::too_many_lines)]  // cohesive long FFI/diagnostic function; splitting it would be a restructure (out of scope)
taaproxy/src/camera.rs:808  #[allow(clippy::neg_cmp_op_on_partial_ord)]  // negated form deliberate: NaN must fail the guard
taaproxy/src/camera.rs:1016  #[allow(clippy::needless_range_loop)] // reads matrix columns (inv[t][j]); iterator form would restructure the product
taaproxy/src/camera.rs:1176  #[allow(clippy::cast_precision_loss)]  // screen dimensions fit exactly in the f32 mantissa (well under 2^24)
taaproxy/src/camera.rs:1195  #[allow(clippy::neg_cmp_op_on_partial_ord)]  // negated form deliberate: NaN must fail the guard
taaproxy/src/camera.rs:1254  #[allow(clippy::type_complexity)]  // diagnostic dedup key type; an alias would add indirection without clarity
taaproxy/src/camera.rs:1647  #[allow(clippy::float_cmp)]  // test asserts bit-exact expected constants
taaproxy/src/cfg.rs:157  #[allow(clippy::cast_possible_truncation)]  // bounded value; u32 is the shared-memory word format
taaproxy/src/cfg.rs:331  #[allow(clippy::cast_possible_truncation)]  // compile-time constant well below u32::MAX
taaproxy/src/cfg.rs:371  #[allow(clippy::cast_ptr_alignment)]  // shared-memory word accessor; offset alignment is an invariant of the mapped block layout
taaproxy/src/cfg.rs:376  #[allow(clippy::cast_ptr_alignment)]  // shared-memory word accessor; offset alignment is an invariant of the mapped block layout
taaproxy/src/cfg.rs:449  #[allow(clippy::cast_possible_truncation)]  // bounded value; u32 is the shared-memory word format
taaproxy/src/cfg.rs:482  #[allow(clippy::float_cmp)]  // knob defaults are bit-exact literals; != detects user deviation from default
taaproxy/src/cfg.rs:483  #[allow(clippy::cast_possible_truncation)]  // compile-time constant well below u32::MAX
taaproxy/src/cfg.rs:782  #[allow(clippy::cast_possible_truncation)]  // bounded value; u32 is the shared-memory word format
taaproxy/src/cfg.rs:972  #[allow(clippy::float_cmp)]  // test asserts bit-exact expected constants
taaproxy/src/cfg.rs:983  #[allow(clippy::float_cmp)]  // test asserts bit-exact expected constants
taaproxy/src/cfg.rs:993  #[allow(clippy::float_cmp)]  // test asserts bit-exact expected constants
taaproxy/src/d3d11_patch.rs:42  #[allow(clippy::cast_possible_wrap)]  // COM HRESULT is a 32-bit bit pattern; u32 literal -> i32 reinterpretation is the standard way to write E_* codes
taaproxy/src/d3d11_patch.rs:73  #[allow(clippy::cast_possible_wrap)]  // COM HRESULT is a 32-bit bit pattern; u32 literal -> i32 reinterpretation is the standard way to write E_* codes
taaproxy/src/diag.rs:36  #[allow(clippy::upper_case_acronyms)]  // (adjacent comment) Win32 SDK type name; renaming would diverge from the D3D11/DXGI headers
taaproxy/src/diag.rs:202  #[allow(clippy::cast_sign_loss)]  // i16->u16 is a deliberate bit reinterpretation of the Win32 pressed bit (0x8000)
taaproxy/src/diag.rs:203  #[allow(clippy::cast_possible_truncation)]  // bounded value; u32 is the shared-memory word format
taaproxy/src/diag.rs:319  #[allow(clippy::cast_possible_truncation)]  // pointer words and compile-time constants fit u32 on the i686 target
taaproxy/src/diag.rs:457  #[allow(clippy::many_single_char_names)]  // short scratch bindings in the readback path
taaproxy/src/dxgi_patch.rs:68  #[allow(clippy::cast_possible_wrap, clippy::cast_possible_truncation)]  // x86 jump displacements are mod-2^32 by definition; wrapping_sub makes the intent explicit
taaproxy/src/dxgi_patch.rs:88  #[allow(clippy::cast_possible_wrap, clippy::cast_possible_truncation)]  // x86 jump displacements are mod-2^32 by definition; wrapping_sub makes the intent explicit
taaproxy/src/dxgi_patch.rs:154  #[allow(clippy::cast_possible_wrap)]  // COM HRESULT is a 32-bit bit pattern; u32 literal -> i32 reinterpretation is the standard way to write E_* codes
taaproxy/src/dxgi_patch.rs:172  #[allow(clippy::cast_possible_wrap)]  // COM HRESULT is a 32-bit bit pattern; u32 literal -> i32 reinterpretation is the standard way to write E_* codes
taaproxy/src/dxgi_patch.rs:190  #[allow(clippy::cast_possible_wrap)]  // COM HRESULT is a 32-bit bit pattern; u32 literal -> i32 reinterpretation is the standard way to write E_* codes
taaproxy/src/gamepatch.rs:239  #[allow(clippy::upper_case_acronyms)]  // (adjacent comment) Win32 SDK type name (POINT)
taaproxy/src/gamestate.rs:50  #[allow(clippy::cast_possible_truncation)]  // HWND fits u32 on the i686 target; shared-memory word format
taaproxy/src/hud.rs:400  #[allow(clippy::cast_precision_loss)]  // frame times and display sizes are bounded, exact in f32
taaproxy/src/hud.rs:401  #[allow(clippy::too_many_lines)]  // cohesive long FFI/diagnostic function; splitting it would be a restructure (out of scope)
taaproxy/src/hud.rs:619  #[allow(clippy::too_many_lines)]  // cohesive long FFI/diagnostic function; splitting it would be a restructure (out of scope)
taaproxy/src/hud.rs:740  #[allow(clippy::too_many_arguments)]  // argument list mirrors the D3D11/companion call it forwards to; regrouping would be a restructure
taaproxy/src/hud.rs:770  #[allow(clippy::cast_possible_truncation)]  // bounded value; u32 is the shared-memory word format
taaproxy/src/hud.rs:1501  #[allow(clippy::cast_sign_loss)]  // showdepth is a small non-negative config float, bounded by clamp(0, 5)
taaproxy/src/hud.rs:1502  #[allow(clippy::cast_possible_wrap)]  // bounded config values fit comfortably in i32
taaproxy/src/hud.rs:1503  #[allow(clippy::cast_possible_truncation)]  // bounded value; u32 is the shared-memory word format
taaproxy/src/hud.rs:1713  #[allow(clippy::cast_precision_loss)]  // showdepth is a small bounded config float
taaproxy/src/hud.rs:1800  #[allow(clippy::cast_sign_loss)]  // rb_frames guarded by > 0 before the cast; non-negative frame counts
taaproxy/src/hud.rs:1821  #[allow(clippy::cast_sign_loss)]  // max(0) guarantees non-negative; bounded budget value
taaproxy/src/hud.rs:1884  #[allow(clippy::cast_sign_loss)]  // max(0) guarantees non-negative; bounded config values
taaproxy/src/lib.rs:55  #[allow(clippy::upper_case_acronyms)]  // (adjacent comment) Win32 SDK type name (HRESULT)
taaproxy/src/lib.rs:57  #[allow(clippy::upper_case_acronyms)]  // (adjacent comment) Win32 SDK type name (UINT)
taaproxy/src/lib.rs:84  #[allow(dead_code)]  // (adjacent) MEMORY_BASIC_INFORMATION field retained for layout fidelity
taaproxy/src/lib.rs:103  #[allow(clippy::cast_possible_truncation)]  // compile-time constant well below u32::MAX
taaproxy/src/lib.rs:149  #[allow(clippy::cast_possible_truncation)]  // bounded value; u32 is the shared-memory word format
taaproxy/src/lib.rs:456  #[allow(clippy::float_cmp)]  // exact zero/one translation-row check is part of the classifier heuristic
taaproxy/src/lib.rs:457  #[allow(clippy::cast_ptr_alignment)]  // diagnostic scanner over arbitrary memory; x86 tolerates unaligned f32 reads
taaproxy/src/lib.rs:569  #[allow(clippy::cast_possible_truncation)]  // elapsed milliseconds are bounded far below u64::MAX
taaproxy/src/proxy.rs:90  #[allow(clippy::cast_possible_wrap)]  // COM HRESULT is a 32-bit bit pattern; u32 literal -> i32 reinterpretation is the standard way to write E_* codes
taaproxy/src/proxy.rs:129  #[allow(clippy::cast_possible_wrap)]  // COM HRESULT is a 32-bit bit pattern; u32 literal -> i32 reinterpretation is the standard way to write E_* codes
taaproxy/src/taa.rs:31  #[allow(clippy::upper_case_acronyms)]  // (adjacent comment) Win32 SDK type name (HRESULT)
taaproxy/src/taa.rs:455  #[allow(clippy::cast_precision_loss)]  // screen dimensions fit exactly in the f32 mantissa (well under 2^24)
taaproxy/src/taa.rs:1546  #[allow(clippy::too_many_lines)]  // cohesive long FFI/diagnostic function; splitting it would be a restructure (out of scope)
taaproxy/src/taa.rs:2555  #[allow(clippy::cast_possible_truncation)]  // compile-time constant well below u32::MAX
taaproxy/src/taa.rs:2665  #[allow(clippy::cast_possible_truncation)]  // compile-time constant well below u32::MAX
taaproxy/src/taa.rs:3541  #[allow(clippy::cast_precision_loss)]  // pixel counts are far below 2^53, exact in f64
taaproxy/src/taa.rs:3555  #[allow(clippy::many_single_char_names)]  // w/h are conventional width/height; short names in the dense readback loop
taaproxy/src/taa.rs:3556  #[allow(clippy::cast_sign_loss)]  // qi is a literal quad index in 0..=3
taaproxy/src/taa.rs:3557  #[allow(clippy::cast_precision_loss)]  // pixel counts are far below 2^53, exact in f64
taaproxy/src/taa.rs:3558  #[allow(clippy::cast_possible_truncation)]  // i686 indices fit u32; channel means bounded 0..255
taaproxy/src/taa.rs:3559  #[allow(clippy::too_many_lines, clippy::too_many_arguments)]  // diagnostic readback with distinct stats per dimension; splitting would be a restructure
taaproxy/src/taa.rs:3842  #[allow(clippy::many_single_char_names)]  // w/h conventional dimensions; r/g/b are conventional color components
taaproxy/src/taa.rs:3843  #[allow(clippy::cast_precision_loss)]  // pixel counts are far below 2^53, exact in f64
taaproxy/src/taa.rs:4028  #[allow(clippy::similar_names, clippy::many_single_char_names)]  // bindings mirror D3D11 context-method abbreviations and SavedState fields
taaproxy/src/taa.rs:4156  #[allow(clippy::similar_names)]  // binding names deliberately mirror the D3D11 context methods they wrap
taaproxy/src/taa.rs:4814  #[allow(clippy::similar_names)]  // binding names deliberately mirror the D3D11 context methods they wrap
taaproxy/src/taa.rs:4845  #[allow(clippy::cast_possible_truncation)]  // bounded SRV counts; ring-index wrap arithmetic is by design
taaproxy/src/taa.rs:4940  #[allow(clippy::cast_possible_truncation)]  // bounded value; u32 is the shared-memory word format
taaproxy/src/taa.rs:5022  #[allow(clippy::cast_possible_wrap)]  // viewport dimensions are screen-bounded, far below i32::MAX
taaproxy/src/taa.rs:5023  #[allow(clippy::cast_precision_loss)]  // screen dimensions fit exactly in the f32 mantissa (well under 2^24)
taaproxy/src/taa.rs:5051  #[allow(clippy::similar_names)]  // binding names deliberately parallel the COM stage abbreviations they wrap
taaproxy/src/taa.rs:5052  #[allow(clippy::too_many_lines, clippy::too_many_arguments)]  // traced state readback mirrors the D3D11 stage bindings it inspects
taaproxy/src/taa.rs:5337  #[allow(clippy::cast_possible_truncation)]  // i686 target: index fits u32
taaproxy/src/taa.rs:5338  #[allow(clippy::too_many_lines)]  // per-present pipeline orchestration; splitting it would be a restructure (out of scope)
taaproxy/src/taa.rs:5747  #[allow(clippy::float_cmp)]  // test asserts bit-exact expected constants
taaproxy/src/taa.rs:5758  #[allow(clippy::float_cmp)]  // test asserts bit-exact expected constants
taaproxy/src/taa.rs:5803  #[allow(clippy::cast_possible_wrap)]  // COM HRESULT is a 32-bit bit pattern; u32 literal -> i32 reinterpretation is the standard way to write E_* codes
taaproxy/src/taa.rs:5880  #[allow(clippy::float_cmp)]  // test asserts bit-exact expected constants
taaproxy/src/thunks.rs:66  #[allow(clippy::type_complexity)]  // diagnostic dedup key type; an alias would add indirection without clarity
taaproxy/src/thunks.rs:421  #[allow(clippy::too_many_lines)]  // cohesive long FFI/diagnostic function; splitting it would be a restructure (out of scope)
taaproxy/src/thunks.rs:469  #[allow(clippy::collapsible_if)]  // (adjacent comment) collapsing would reindent a 60-line diagnostic block
taaproxy/src/thunks.rs:915  #[allow(clippy::cast_possible_truncation)]  // cb fits usize on i686; slot is a small index
taaproxy/src/thunks.rs:967  #[allow(clippy::cast_possible_truncation)]  // cb fits usize on i686; slot is a small index
taaproxy/src/thunks.rs:1177  #[allow(clippy::cast_possible_wrap)]  // COM HRESULT is a 32-bit bit pattern; u32 literal -> i32 reinterpretation is the standard way to write E_* codes
taaproxy/src/thunks.rs:1779  #[allow(clippy::type_complexity)]  // diagnostic dedup key type; an alias would add indirection without clarity
tools/sc_matrix.rs:28  #[allow(clippy::upper_case_acronyms)]  // (adjacent comment) Win32 SDK type name (WNDCLASSA)
tools/sc_matrix.rs:29  #[allow(non_snake_case)]  // fields mirror the Win32 SDK WNDCLASSA header names
tools/shaderc/src/lib.rs:101  #[allow(dead_code)]  // (adjacent) field retained for struct-layout fidelity
tools/smoketest.rs:34  #[allow(clippy::upper_case_acronyms)]  // (adjacent comment) Win32 SDK type name (WNDCLASSA)
tools/smoketest.rs:111  #[allow(clippy::too_many_lines)]  // smoketest main runs the whole scenario sequence; splitting would be a restructure
```

## Commits (a18e5f0^..HEAD)

```
e354b86 clippy batch: last two rustc lints in maintained code
ffe04d6 chore: inline reasons on the two neg_cmp_op_on_partial_ord allows (NaN-safe guard form)
753c6df clippy batch: rustc lints surfaced by -D warnings (15)
72275ef clippy batch: structural lints (15) -- queue drained to 0
0e28c61 clippy batch: cast_possible_truncation (38) -- last cast lint
876fb95 clippy batch: doc_markdown (8)
d75484e clippy batch: cast_lossless (35) -- real fixes, no allows
4050abd clippy batch: cast_precision_loss (18)
bf4699f clippy batch: cast_possible_wrap (23)
e60278a clippy batch: cast_sign_loss (10)
9a413b5 clippy batch: cast_ptr_alignment (11)
79e3894 clippy batch: float_cmp (27)
a71fddd clippy batch: similar_names + many_single_char_names
a5e4d93 clippy batch: missing_safety_doc + missing_panics_doc + missing_errors_doc
b514f58 clippy batch: field_reassign_with_default + upper_case_acronyms
7f43e03 clippy batch: format_push_string, used_underscore_binding, doc_overindented_list_items, needless_pass_by_value
7b49d29 clippy batch: manual_let_else + items_after_statements
fde2ead clippy batch: small mechanical lints (incl. upload_params copy_nonoverlapping bug fix)
15a1e46 fix: restore 3x3 bound in build_v test loop conversion (clippy batch 7 regression)
1878e16 clippy batch: needless_borrows_for_generic_args - machine-applicable fixes
9b00c3d clippy batch: bool_to_int_with_if - machine-applicable fixes
d7798df clippy batch: if_not_else - machine-applicable fixes
a6b2d2b clippy batch: identity_op - machine-applicable fixes
41ce475 clippy batch: question_mark - machine-applicable fixes
d62b9d5 clippy batch: redundant_closure - machine-applicable fixes
d2ac498 clippy batch: redundant_closure_for_method_calls - machine-applicable fixes
3849a1e clippy batch: explicit_iter_loop - machine-applicable fixes
701b594 clippy batch: unnecessary_map_or - machine-applicable fixes
d7cf304 clippy batch: map_unwrap_or - machine-applicable fixes
a41aa0f clippy batch: single_match_else - machine-applicable fixes
b5a0b0d clippy batch: semicolon_if_nothing_returned - machine-applicable fixes
5adbcf9 clippy batch: manual_is_multiple_of - machine-applicable fixes
d9d45c5 clippy batch 8: doc_markdown — backtick code identifiers in doc comments (320 fixes)
bb8a254 clippy batch 7: needless_range_loop — iterator/enumerate loop forms (28 converted, 1 targeted allow)
fb55229 clippy batch 6: unreadable_literal — add digit separators to long numeric literals
8e55a84 clippy batch 5: must_use_candidate — mark pure/Result-returning candidates #[must_use]
e6b1768 clippy batch 4: ptr_as_ptr — use ptr::cast for same-constness pointer casts
5a18619 clippy batch 3: uninlined_format_args — inline captured variables in format strings
28c726d clippy batch 2: borrow_as_ptr — use ptr::cast instead of as-casts between raw pointers (183 fixes)
e627b91 clippy batch 1: remove unnecessary_cast (7 fixes in maintained code)
a18e5f0 chore: enable clippy::all + clippy::pedantic via workspace lints
```

## Notes

- Vendor exclusion: `taaproxy/vendor/` (dear-imgui-rs/sys/build-support) is off-limits;
  its ~479 warnings are excluded from all counts and are the sole `-D warnings` failure.
- `--release` only: the debug profile crashes the MSVC build of vendored imgui.
- The warning counter initially tracked only clippy lints (doc-URL-bearing); rustc lints
  (`dead_code`, `private_interfaces`, `unused_unsafe`, `non_snake_case`) surfaced via the
  `-D warnings` runs and were fixed in 753c6df and e354b86. The final verification counts
  both.
