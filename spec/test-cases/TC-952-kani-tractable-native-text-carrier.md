---
id: TC-952
title: "The native Text carrier holds C bytes, refuses C + 1 and verifies within the memory budget"
type: TC
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-404
    type: verifies
---
# TC-952: The native Text carrier holds C bytes, refuses C + 1 and verifies within the memory budget

## Description

Verify the surviving criteria of [FR-404](../functional/FR-404-kani-tractable-native-text-carrier.md) under the bounded-execution contract.

## Test Procedure

- FR-404-AC-1. The carrier is `Copy`, has no drop glue and no field of an owner or heap type other than `TextProfile` (a generic `Copy` bound and a `!needs_drop` assertion compile), and constructing it from a payload of C bytes performs zero heap allocations under a per-thread counting allocator. The constructor and the replacement coerce to function pointers of exactly the signatures of Behaviors 3 and 6.
- FR-404-AC-2. Every carrier built over the AC-3 and AC-4 payloads has all bytes at or after its length equal to zero, and two carriers built from the same text are equal bytewise.
- FR-404-AC-3. Payloads of C - 1 and C bytes are held and read back byte for byte. A payload of C + 1 bytes and one of 2C bytes each return `Err(PayloadExceedsCapacity)` and no carrier, with the last byte a one-byte scalar and with the last byte a continuation byte of a multibyte scalar. A retained sequence of C + 1 bytes under a payload within C returns `PayloadExceedsCapacity`, and a payload and retained sequence of at most C bytes never does.
- FR-404-AC-4. Host-callable native text comparison agrees with owner comparison on typed outcomes for all six operators over the admitted profile payload families, including equal and unequal last bytes, proper prefixes and an appended U+0000. Compare exact-fit and one-short input, decoded and normalized size bounds.
- FR-404-AC-5. A comment-stripped source scan of the carrier module and the replacement, using the method of FR-401-AC-4, finds no `cfg(kani)` token, only callees on a stated allow-list, no cycle in the call graph (the recursion ban), no `while` or `loop`, only `for <index> in 0..<NAME>` loops with `NAME` a named constant, no iterator adapter (any call of `iter`, `bytes`, `chars`, `map`, `zip`, `enumerate`, `fold`, `all`, `any`, `position`, `windows`, `chunks`, `chunks_exact` or `cmp` on an iterator, or a `for` over a range not of the form above), no SWAR step (a word-sized load from bytes such as `from_le_bytes`, `read_unaligned` or a `u64` cast of a slice, or a multiply-and-mask over several bytes), and no call of the shipped `compare_text` or of a helper the host differential uses as its expected side. The scanner rejects a seeded violating copy for each banned construct.

## Expected Results

The independent semantic controls in the procedure return the specified exact decisions, values or refusals. Where a case exercises size or storage admission, an admitted exact fit completes and the corresponding denied case returns its applicable typed stop, with no partial completed value and temporary reservations released.

## Status

Current evidence is identified by the executable trace bindings for the criteria above. The former cumulative accounting and notification assertions are retired.
