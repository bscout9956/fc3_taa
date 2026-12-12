# Clippy pedantic pass -- final report

Branch , 40 commits, tree clean at HEAD.

## Setup

 in the root Cargo.toml enables  + 
at  (priority -1); members ,  (fc3-tools), and
 (fc3-shaderc) inherit via 
(commit a18e5f0).

## Verification

- Clippy:  -- shipping target, release profile
  (the debug profile crashes the MSVC build of the vendored imgui).
  Result: **0 maintained warnings** (vendor  excluded from
  counts; it is off-limits).
- : the same command with  produces **zero errors
  in maintained code** (verified with fresh compilations of taaproxy, fc3-tools,
  fc3-shaderc). The only crate that fails is vendored  (479
  pre-existing warnings): cargo clippy lints auto-member vendor crates with the
  same flags, and vendor is off-limits, so the literal
   form cannot exit 0. This is a documented
  deviation forced by the vendor boundary, not a maintained-code gap.
- : green.
- 
=== rust (cargo test) ===

running 39 tests
test camera::tests::build_v_is_rotation_plus_minus_rotation_times_position ... ok
test camera::tests::build_vp_is_p_times_v_with_jitter_in_column_two ... ok
test camera::tests::decode_ignores_position_w_float_155 ... ok
test camera::tests::decode_applies_m11_sign ... ok
test camera::tests::decode_rejects_degenerate_row_norms ... ok
test camera::tests::decode_rejects_nonzero_w_column ... ok
test camera::tests::decode_rejects_non_orthogonal_rotation_rows ... ok
test camera::tests::decode_rejects_the_identity_position ... ok
test camera::tests::decode_rejects_out_of_range_m22_and_m23 ... ok
test camera::tests::decode_round_trips_a_camera ... ok
test camera::tests::decode_round_trips_a_rotated_camera ... ok
test camera::tests::decode_rejects_non_unit_view_axis ... ok
test camera::tests::inv_view_inverts_build_v ... ok
test camera::tests::norm3_and_dot3_basics ... ok
test cfg::tests::diag_code_and_name_round_trip ... ok
test cfg::tests::dump_arm_trims_then_parses_as_u64 ... ok
test cfg::tests::eq1_requires_exactly_the_string_one ... ok
test cfg::tests::f32_trims_then_parses ... ok
test cfg::tests::frames_split_trim_and_cap ... ok
test cfg::tests::history_weight_clamps_to_unit_interval ... ok
test cfg::tests::m11sign_accepts_only_the_exact_string_minus_one ... ok
test cfg::tests::ne0_accepts_anything_but_zero ... ok
test cfg::tests::nohooks_requires_exactly_the_string_one ... ok
test cfg::tests::sign_normalization_only_strict_negatives_flip ... ok
test cfg::tests::skip_hooks_trims_elements_and_drops_empties ... ok
test cfg::tests::u32_and_u64_do_not_trim ... ok
test gamepatch::tests::pack_is_little_endian_and_covers_every_patch_byte ... ok
test gamepatch::tests::pack_unpack_round_trip ... ok
test hud::tests::knob_lists_have_the_pinned_lengths ... ok
test hud::tests::registry_round_trip_index_to_flags_and_back ... ok
test hud::tests::resolve_index_recovers_cfg_flags_with_blit_over_pass_precedence ... ok
test hud::tests::resolve_mode_effects_are_exclusive_and_in_range ... ok
test taa::tests::capture_rank_edges ... ok
test taa::tests::capture_rank_prefers_screen_shape_then_size ... ok
test taa::tests::hr_name_is_the_twos_complement_32bit_hex_form ... ok
test taa::tests::identity_is_the_multiplicative_unit ... ok
test taa::tests::screen_shaped_boundaries_and_ties ... ok
test taa::tests::transpose_for_hlsl_swaps_rows_and_columns_and_is_an_involution ... ok
test taa::tests::taa_wrappers_forward_to_the_shared_cfg ... ok

test result: ok. 39 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s


running 5 tests
test camera_and_state_section_abi ... ok
test cfg_section_abi ... ok
test flags_a_bits_match_the_python_tool ... ok
test resolve_mode_labels_are_present ... ok
test showdepth_modes_match_between_hud_and_shader ... ok

test result: ok. 5 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s


running 7 tests
test camera_buffer_min_length_is_624 ... ok
test cleared_buffer_is_rejected ... ok
test jitter_is_a_two_by_two_grid_at_quarter_pixel ... ok
test high_distinct_but_mostly_mode_is_rejected ... ok
test too_few_distinct_is_rejected ... ok
test written_depth_field_is_accepted ... ok
test zero_sampled_is_rejected ... ok

test result: ok. 7 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s


running 7 tests
test endofgame_registered_is_in_game ... ok
test inprogress_and_gameload_are_inert ... ok
test mainmenu_without_endofgame_is_main_menu ... ok
test pause_latch_does_not_change_state ... ok
test nothing_registered_is_unknown ... ok
test state_constants_match_the_python_mirror ... ok
test state_names_match_the_python_mirror ... ok

test result: ok. 7 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s


running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s

--- rust (cargo test) passed

=== rust (tools type-check) ===
--- rust (tools type-check) passed

SUITE PASSED: SUITE PASSED after
  every batch that touched code.
- : clean.

## Journey

Baseline at setup: ~1350 maintained warnings (1829 including vendor).
Machine-applicable batches 1-8 and loops drained it to 342, then this pass
drained 342 -> 0 in 12 lint batches, one commit per batch.

## Fixes per lint (this pass, 342 -> 0)

| Batch (commit) | Lint | Warnings | Approach |
|---|---|---|---|
| a71fddd | similar_names (22) + many_single_char_names (4) | 26 | renames (ctex/csrv -> slot_tex/slot_srv, target_s -> profile) + 7 reasoned allows |
| 79e3894 | float_cmp | 27 | 9 reasoned allows (exact-compare intent: knob defaults, classifier, bit-exact tests) |
| 9a413b5 | cast_ptr_alignment | 11 | 11 allows (shared-memory/mapped-buffer layout invariants) |
| e60278a | cast_sign_loss | 10 | 6 allows (bounded/non-negative values, Win32 bit masks) |
| bf4699f | cast_possible_wrap | 23 | 11 allows (COM HRESULT bit patterns, x86 jump displacements) |
| 4050abd | cast_precision_loss | 18 | 8 allows (values exact in the target float mantissa) |
| d75484e | cast_lossless | 35 | real fixes: idiomatic // rewrites, no allows |
| 876fb95 | doc_markdown | 8 | real fixes: backticks around identifiers in doc comments |
| 0e28c61 | cast_possible_truncation | 38 | 21 allows (i686 pointer casts, constants, bounded values) |
| 72275ef | too_many_lines (9) + too_many_arguments (3) + type_complexity (3) | 15 | 13 allows (fixes would be restructures, out of scope) |
| 753c6df | rustc lints surfaced by -D warnings | 15 | real fixes: dead const removed, 3 fns narrowed pub -> pub(crate), unused extern decl removed, 1 allow (WndClass field names) |
| ffe04d6 | (chore) | - | inline reasons on two pre-existing allows |

Earlier batches (a18e5f0..a5e4d93, pre-continuation): mechanical lints
(unnecessary_cast, borrow_as_ptr, uninlined_format_args, ptr_as_ptr,
must_use_candidate, unreadable_literal, redundant_closure family,
manual_is_multiple_of, single_match_else, map_unwrap_or, identity_op,
question_mark, if_not_else, bool_to_int_with_if, needless_borrows,
doc_markdown x320, needless_range_loop, field_reassign_with_default,
upper_case_acronyms, manual_let_else, items_after_statements,
format_push_string, used_underscore_binding, doc_overindented_list_items,
needless_pass_by_value, missing_safety_doc/panics_doc/errors_doc with real
# Safety/# Panics/# Errors sections).

Real bug fixed along the way (fde2ead):  passed
 as the element count to ,
copying size_of^2 bytes from the stack; corrected to .

## Allow inventory (104 allows, every one with a reason)

Reasons are inline () for this pass; ten earlier-batch allows carry
their reason in the comment directly above. Full list:



## Commits


