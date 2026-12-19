---
id: TC-918
title: "Distinct native UUID and Timestamp values"
type: TC
relationships:
  - target: ix://agent-ix/filament-exact/FR-370
    type: verifies
---
# TC-918: Distinct native UUID and Timestamp values

## Description

Verify the surviving criteria of [FR-370](../functional/FR-370-distinct-native-uuid-and-timestamp-values.md) under the bounded-execution contract.

## Test Procedure

- FR-370-AC-1. A UUID value is admitted only by `ValueType::Uuid` and a Timestamp value only by `ValueType::Timestamp`; crossed native kinds and Integer, Text and Reference values are rejected by both native types, without a conversion or alias.
- FR-370-AC-2. Each same-kind native equality pair yields true for equal values and false for unequal values; the formed plan contains one terminal pair, as for Boolean leaves.
- FR-370-AC-3. A direct equality plan pairing UUID or Timestamp with another value kind returns `Refusal::CheckedInvariant { cause: ValueKindMismatch }`, while a direct mixed-kind `compare_keys` call returns `None`; neither returns a Boolean or a false equal key.
- FR-370-AC-4. `compare_keys` gives each native type a total key consistent with its equality relation and ordered by canonical payload ASCII bytes; Timestamp `"10"` precedes `"2"` and `"-1"` precedes `"-2"` in the key, independent of value construction or insertion order and without exposing a native ordering operator.
- FR-370-AC-5. Existing scalar and composite admission, equality, key comparison and accounting vectors retain their prior results.
- FR-370-AC-6. UUID values preserve exactly 16 network-order octets, including Nil, Max and non-RFC-version bit patterns; only the lowercase ASCII `8-4-4-4-12` caller payload admits, and uppercase, braces, URN form, altered grouping/separators, whitespace, length or nonhex characters refuse without repair or value.
- FR-370-AC-7. Timestamp values preserve signed `i128` POSIX-epoch nanoseconds, including inclusive bounds `-170141183460469231731687303715884105728` and `170141183460469231731687303715884105727` and `-1`, `0`, `1` as one nanosecond before, at and after the epoch; only canonical signed base-10 caller payload admits, while either adjacent exterior count, `-0`, plus signs, leading zero, fraction, exponent, non-ASCII digits, calendar/offset text and whitespace refuse without repair or value.
- FR-370-AC-8. Kernel constructors accept canonical UUID or Timestamp text supplied after the caller has validated its tagged wire envelope. Each malformed text returns `ConstructionRefusal` at `Component::Value` with its tabled cause, no value and no internal checked-invariant fault; canonical out-of-range decimal returns `TimestampOutOfDomain` after syntax checking. The kernel has no second parser-error type or UUID out-of-domain case.

## Expected Results

The independent semantic controls in the procedure return the specified exact decisions, values or refusals. Where a case exercises size or storage admission, an admitted exact fit completes and the corresponding denied case returns its applicable typed stop, with no partial completed value and temporary reservations released.

## Status

Current evidence is identified by the executable trace bindings for the criteria above. The former cumulative accounting and notification assertions are retired.
