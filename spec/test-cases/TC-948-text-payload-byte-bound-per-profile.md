---
id: TC-948
title: "Payload-byte bound per text profile"
type: TC
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-400
    type: verifies
---
# TC-948: Payload-byte bound per text profile

## Description

Verify the surviving criteria of [FR-400](../functional/FR-400-text-payload-byte-bound-per-profile.md) under the bounded-execution contract.

## Test Procedure

- FR-400-AC-1. For every Unicode scalar value (surrogates excluded), the test computes `nfd` and `nfkd` through `NormalizationForm::apply`, keeps the scalars c with `nfc(c) = c` (respectively `nfkc(c) = c`) as one-scalar strings, and takes the maximum output length. `payload_scalar_ratio` for `nfc` equals that K_D and for `nfkc` that K_KD, and the function returns a literal constant: the test reads it through a `const` context (`const _: u64 = TextProfile::Nfc.payload_scalar_ratio();`), which an implementation that enumerates `apply` at run time cannot satisfy. The test records one scalar that attains each maximum and asserts its `nfd` (respectively `nfkd`) has exactly that many scalars. It asserts that the `nfkd` maximum over all scalars without the stability filter (U+FDFA, 18 scalars) is strictly greater than K_KD, so a filter-free implementation fails. `payload_scalar_ratio` is 1 for `nfd`, `nfkd`, `unicode-scalars` and `binary-utf8`.
- FR-400-AC-2. `payload_byte_bound` equals `max` for `binary-utf8` and `4 * ratio * max` for the other five profiles, at `max` of 0, 1, 2 and 10 for every profile.
- FR-400-AC-3. At the overflow edge, `payload_byte_bound` returns `Some` at `max = u64::MAX / (4 * ratio)` and `None` at that value plus one for each of the five scaled profiles, and returns `Some(u64::MAX)` for `binary-utf8` at `u64::MAX`. No result wraps or saturates.
- FR-400-AC-4. Soundness check on samples (the derivation establishes soundness): for every normalizing profile, every Unicode scalar value used alone as a payload, every ordered pair drawn from the scalars U+0061, U+0075, U+0041, U+0300, U+0301, U+0307, U+0308, U+0310, U+0323, U+0915, U+093C, U+1100, U+1161, U+11A8, U+1F82, U+1F600, U+212B, U+FB03, U+FDFA, and the payloads `"u\u{308}\u{301}"`, `"a\u{307}\u{323}"`, `"a\u{310}\u{300}"`, `"\u{1100}\u{1161}\u{11A8}"`, `nfd(c)` and `nfkd(c)` for the attaining scalar c of AC-1: with L the profile length of the retained sequence (`NormalizationForm::apply`), `admit_text` under `Text[L,L]` admits the payload and the payload's byte length is at most `payload_byte_bound(L)`.
- FR-400-AC-5. Tightness of the scalar factor: for `nfc` the payload `"u\u{308}\u{301}"` (three scalars, retained `"\u{1D8}"`, one scalar, five bytes) is admitted by `Text[1,1]` under `nfc` and `payload_byte_bound(1)` for `nfc` is at least 5 (a call of the kernel, which fails for ratio 1), the attaining payload `nfd(c)` of AC-1 has exactly `payload_scalar_ratio` scalars and is admitted by `Text[1,1]` under `nfc`, and the payload `nfkd(c)` is admitted by `Text[1,1]` under `nfkc` with its scalar count equal to the ratio. A four-byte scalar that is its own normal form (`"\u{1F600}"`) has byte length equal to `payload_byte_bound(1)` for `unicode-scalars`, `nfd` and `nfkd`.
- FR-400-AC-6. Attained length: with c the first, in scalar order, of the stable scalars whose `nfd` (respectively `nfkd`) has the most UTF-8 bytes (U+16126 on the Unicode 17.0.0 data, 12 bytes; U+16127, U+16128 and U+16D6A tie), the payload `nfd(c)` repeated `max` times, for `max` of 1, 2, 3, 4 and 8, is admitted by `Text[max,max]` under `nfc` (respectively `nfkc`), and the test records its byte length A(profile, max) and asserts A(profile, max) is at most `payload_byte_bound(max)` and, for `max` of 1, less than it. For the four other profiles A(profile, max) equals `payload_byte_bound(max)` (a payload of `max` four-byte self-normal scalars, or `max` ASCII bytes for `binary-utf8`).

## Expected Results

The independent semantic controls in the procedure return the specified exact decisions, values or refusals. Where a case exercises size or storage admission, an admitted exact fit completes and the corresponding denied case returns its applicable typed stop, with no partial completed value and temporary reservations released.

## Status

Current evidence is identified by the executable trace bindings for the criteria above. The former cumulative accounting and notification assertions are retired.
