---
id: TC-961
title: "A node key round trips through its JSON and compact text forms and each wire refusal is exact"
type: TC
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-413
    type: verifies
---
# TC-961: A node key round trips through its JSON and compact text forms and each wire refusal is exact

## Description

Verify FR-413-AC-1 through FR-413-AC-11 by bounded node wire tests and FR-413-AC-12 by inspection. The JSON and text shapes, deep round trips, typed malformed input and separate physical and cancellation outcomes are preserved. Inspect ownership of every output, copied string and traversal frame/path block. The bare DOM encoder and disposal helper serve the internal shape fixtures.

## Test Procedure

1. Run `the_wire_shape_carries_package_path_and_ordinal_only` (AC-1) and `deep_text_round_trips_and_matches_the_value_spelling` (AC-2, AC-3).
2. Run `a_nested_identity_round_trips`, `two_thousand_deep_text_reads_in_one_pass` (AC-3) and `nesting_far_beyond_any_small_depth_round_trips_without_stack_growth` (AC-4).
3. Run `malformed_shapes_are_refused_by_member` (AC-5) and `an_inadmissible_identity_is_refused_by_the_key` (AC-6).
4. Run `malformed_text_is_refused` (AC-7).
5. Run `bounded_wire_roundtrip_owns_the_returned_storage_and_observes_cancel` and `bounded_borrowed_dom_and_writer_owners` for owned outputs, exact peak and one-byte-short caps, typed workspace refusal and cancellation (AC-9 through AC-12).
6. Run `text_writer_escapes_round_trip_every_string_class` (AC-2; new: written with the QSL-2373 move): write and read back a key whose package and path segments hold `"`, `\`, each of U+0008, U+000C, U+000A, U+000D and U+0009, a control such as U+0001, `/` and a non-ASCII scalar, and compare the text with the escapes of FR-413 Behavior 3.
7. Run `text_reader_refuses_malformed_string_escapes` (AC-8; new: written with the QSL-2373 move): read texts holding a lone `\ud800`, an unknown escape `\q` and a raw U+0001 in the `package` value, then in a path element.

## Expected Results

1. The JSON object has exactly `package`, `path` and `ordinal`; the text equals `serde_json`'s output of it.
2. Every key round trips equal, at 200, 2,000 and 10,000 levels.
3. Each JSON refusal is `Shape`, `Package`, `Path`, `Ordinal` or `Key(..)` as FR-413 Behavior 7 and 9 state, with no key.
4. Each malformed text is an error and the any-order text with whitespace is accepted.
5. Each bounded route retains its output storage until drop. Exact live admission succeeds, one-byte-short admission returns `PhysicalStop::WorkspaceLimit`, cancellation returns `Stop::Cancelled` with its original cause and every failed operation returns no partial result or live storage.
6. The text is `"` and `\` escaped, U+0008, U+000C, U+000A, U+000D and U+0009 written `\b`, `\f`, `\n`, `\r`, `\t`, U+0001 written `\u0001`, and `/` and the non-ASCII scalar written literally; it reads back to an equal key.
7. Each refusal returns no key: `Err(NodeWireError::Package)` in the `package` value and `Err(NodeWireError::Path)` in a path element, for the lone surrogate, the unknown escape and the raw control character alike.
