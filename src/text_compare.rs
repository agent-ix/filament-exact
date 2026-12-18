// SPDX-License-Identifier: AGPL-3.0-or-later
//! Text comparison through the shared accounting cursor.
//!
//! Both operands are already-admitted [`Text`] values, so their retained
//! sequences are the profile's normal form and the comparison reads them
//! directly: it neither re-admits the text nor normalizes again, and it
//! allocates nothing. The compared relation is that of
//! [`compare_text`](crate::compare_text): the profile order of the two
//! retained sequences.

// The shared accounting stop types are large, as in `text.rs`.
#![allow(clippy::result_large_err)]

use alloc::vec::Vec;
use core::cmp::Ordering;

use ix_trace_rs::implements;

use crate::accounting::LimitKind;
use crate::accounting_v2::{
    AdmissionResult, BulkPhase, Cursor, EventDescriptor, EventKind, GrantRequest, PreflightOutcome,
    PreflightStop, SizeIncrement,
};
use crate::comparison::{ComparisonOperator, IllTyped, IllTypedCause};
use crate::outcome::Outcome;
use crate::rational::event_at_pending;
use crate::text::{Text, TextProfile};
use crate::v2_funded::V2Funded;
use crate::ValueFundingRequest;

/// Primitive updates in one bulk compute block and between physical
/// cancellation polls.
const BLOCK_UPDATES: u64 = 256;

/// A cursor-based text comparison stopped before producing a value.
#[doc(hidden)]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TextCompareV2Error {
    /// The operands use different text profiles; nothing was granted.
    IllTyped(IllTyped),
    /// A semantic-size or cancellation stop occurred before a grant.
    Preflight(PreflightStop),
    /// A logical grant was denied or cancelled.
    Admission(AdmissionResult),
    /// Cancellation was observed while the comparison kernel was running.
    CancellationObserved,
    /// The size-derived schedule does not fit its exact integer representation.
    SizeOverflow,
}

/// The size-derived grants of comparing two texts, derived in constant time
/// from each text's retained byte length and its scalar count taken at
/// admission.
///
/// The reference envelope is `min(left, right) + 1` primitive updates, where
/// each operand's length is counted in the profile's unit (bytes for
/// `binary-utf8`, scalars otherwise): one update per compared position and
/// one for the deciding or terminating position. The comparison allocates
/// nothing, so it has no capacity grants. It is ordinary up to 256 updates
/// and then adds no work; above 256 it is bulk, with one
/// `BulkCompute(TextNormalize)` work grant per started block of 256 updates.
/// Result retention follows in both cases.
#[doc(hidden)]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TextCompareV2Schedule {
    sizes: Vec<SizeIncrement>,
    updates: u64,
}

impl TextCompareV2Schedule {
    /// Primitive updates of the reference envelope.
    pub fn updates(&self) -> u64 {
        self.updates
    }

    /// Work grants: one per started block of 256 updates when bulk, none when
    /// ordinary.
    pub fn work_grants(&self) -> u64 {
        if self.updates > BLOCK_UPDATES {
            self.updates.div_ceil(BLOCK_UPDATES)
        } else {
            0
        }
    }

    /// The kind and phase block of the first grant:
    /// `BulkCompute(TextNormalize)` block 0 when bulk, `ResultRetention`
    /// when ordinary. Informational: each grant is built at the cursor's
    /// pending stream ordinal whatever kind its pending descriptor has.
    pub fn first_event(&self) -> (EventKind, Option<u64>) {
        if self.work_grants() > 0 {
            (EventKind::BulkCompute(BulkPhase::TextNormalize), Some(0))
        } else {
            (EventKind::ResultRetention, None)
        }
    }

    /// Every grant of the comparison, including its result retention. The
    /// `next_pending` stream ordinal is the pending ordinal plus this count.
    pub fn grants(&self) -> u64 {
        self.work_grants() + 1
    }
}

/// The schedule of comparing `left` with `right`. Operands of different
/// profiles are ill-typed.
#[doc(hidden)]
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-12")]
pub fn compare_text_v2_schedule(
    left: &Text,
    right: &Text,
) -> Result<TextCompareV2Schedule, TextCompareV2Error> {
    let profile = left.text_type().profile();
    if profile != right.text_type().profile() {
        return Err(TextCompareV2Error::IllTyped(IllTyped {
            cause: IllTypedCause::DistinctTextProfiles,
        }));
    }
    let (left_scalars, right_scalars) =
        (left.retained_scalar_count(), right.retained_scalar_count());
    let (left, right) = (left.retained(), right.retained());
    let count = |value: usize| u64::try_from(value).map_err(|_| TextCompareV2Error::SizeOverflow);
    let bytes = count(left.len())?
        .checked_add(count(right.len())?)
        .ok_or(TextCompareV2Error::SizeOverflow)?;
    let scalars = left_scalars
        .checked_add(right_scalars)
        .ok_or(TextCompareV2Error::SizeOverflow)?;
    let shorter = if profile == TextProfile::BinaryUtf8 {
        count(left.len().min(right.len()))?
    } else {
        left_scalars.min(right_scalars)
    };
    let updates = shorter
        .checked_add(1)
        .ok_or(TextCompareV2Error::SizeOverflow)?;
    let mut sizes = alloc::vec![
        SizeIncrement {
            kind: LimitKind::TextInputBytes,
            amount: bytes,
        },
        SizeIncrement {
            kind: LimitKind::TextScalars,
            amount: scalars,
        },
    ];
    if profile.normalization().is_some() {
        sizes.push(SizeIncrement {
            kind: LimitKind::NormalizedScalars,
            amount: scalars,
        });
    }
    sizes.push(SizeIncrement {
        kind: LimitKind::ValueOccurrences,
        amount: 2,
    });
    Ok(TextCompareV2Schedule { sizes, updates })
}

/// Compare two admitted texts through the caller's one accounting cursor.
///
/// [`compare_text_v2_with_funding`] whose native funding never refuses.
#[doc(hidden)]
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-12")]
pub fn compare_text_v2(
    operator: ComparisonOperator,
    left: &Text,
    right: &Text,
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
) -> Result<Outcome<bool>, TextCompareV2Error> {
    compare_text_v2_with_funding(operator, left, right, cursor, next_pending, &mut |_| {
        Ok::<(), core::convert::Infallible>(())
    })
    .map_err(V2Funded::into_accounting)
}

/// Compare two admitted texts through the caller's one accounting cursor and
/// native funding.
///
/// Operands of different profiles are ill-typed before any grant. The
/// semantic sizes of [`TextCompareV2Schedule`] (`text_input_bytes`,
/// `text_scalars`, `normalized_scalars` for a normalizing profile, and two
/// `value_occurrences`) ride on the first grant, so a size denial precedes
/// every work grant, native request and result.
///
/// # Event stream
///
/// Each grant is built at the cursor's pending stream ordinal and locus, with
/// the kind and phase block of the schedule
/// ([`TextCompareV2Schedule::first_event`] names the first). The pending
/// descriptor's own kind and phase block are not compared, so the owner need
/// not know whether the comparison is ordinary or bulk when it names its
/// pending event; only a stream ordinal that disagrees is an error
/// (`Preflight(Invalid)`). An ordinary comparison makes one grant, its result retention (`R = 1`,
/// `W = 0`), after the comparison ran. A bulk comparison makes one work grant
/// per block (`W = 1` each) before the comparison runs, then the result
/// retention. The last grant advances the cursor to `next_pending`, whose
/// stream ordinal is the pending ordinal plus [`TextCompareV2Schedule::grants`].
/// A denied retention leaves the work paid and returns no value.
///
/// # Native funding
///
/// The comparison requests [`ValueFundingRequest::Work`] from `before`
/// before each chunk of at most 256 positions it is about to examine, and
/// polls cancellation before each chunk of a bulk comparison. It allocates
/// nothing, so it makes no storage request. A refusal by `before` is
/// [`V2Funded::Funding`] carrying the caller's error unchanged.
#[doc(hidden)]
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-12")]
pub fn compare_text_v2_with_funding<E>(
    operator: ComparisonOperator,
    left: &Text,
    right: &Text,
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
    before: &mut impl FnMut(ValueFundingRequest) -> Result<(), E>,
) -> Result<Outcome<bool>, V2Funded<E, TextCompareV2Error>> {
    let accounting = V2Funded::Accounting;
    let schedule = compare_text_v2_schedule(left, right).map_err(accounting)?;
    let blocks = schedule.work_grants();
    let mut sizes = schedule.sizes.clone();
    for block in 0..blocks {
        let next = if block + 1 < blocks {
            successor(
                cursor,
                EventKind::BulkCompute(BulkPhase::TextNormalize),
                Some(block + 1),
            )
        } else {
            successor(cursor, EventKind::ResultRetention, None)
        }
        .map_err(accounting)?;
        let event = event_at_pending(
            cursor,
            EventKind::BulkCompute(BulkPhase::TextNormalize),
            Some(block),
        );
        grant(cursor, event, next, 1, 0, core::mem::take(&mut sizes)).map_err(accounting)?;
    }

    // An ordinary comparison preflights its size gate before the kernel and
    // commits after it, like every ordinary retention.
    let retention_sizes = core::mem::take(&mut sizes);
    let ordinary = if blocks == 0 {
        Some(
            preflight(
                cursor,
                event_at_pending(cursor, EventKind::ResultRetention, None),
                next_pending.clone(),
                0,
                1,
                retention_sizes.clone(),
            )
            .map_err(accounting)?,
        )
    } else {
        None
    };

    let ordering = order_polled(
        left.text_type().profile(),
        left.retained(),
        right.retained(),
        schedule.updates,
        blocks > 0,
        cursor,
        before,
    )?;

    match ordinary {
        Some(token) => match cursor.commit(token) {
            AdmissionResult::Granted(_) => {}
            stopped => return Err(accounting(TextCompareV2Error::Admission(stopped))),
        },
        None => {
            let event = event_at_pending(cursor, EventKind::ResultRetention, None);
            grant(cursor, event, next_pending, 0, 1, retention_sizes).map_err(accounting)?;
        }
    }
    Ok(Outcome::Completed(operator.holds(ordering)))
}

fn successor(
    cursor: &Cursor<'_>,
    kind: EventKind,
    phase_block: Option<u64>,
) -> Result<EventDescriptor, TextCompareV2Error> {
    let pending = cursor.pending();
    Ok(EventDescriptor {
        kind,
        stream_ordinal: pending
            .stream_ordinal
            .checked_add(1)
            .ok_or(TextCompareV2Error::SizeOverflow)?,
        phase_block,
        locus: pending.locus.clone(),
    })
}

fn preflight(
    cursor: &mut Cursor<'_>,
    event: EventDescriptor,
    next_pending: EventDescriptor,
    work: u64,
    results: u64,
    sizes: Vec<SizeIncrement>,
) -> Result<crate::accounting_v2::PreflightToken, TextCompareV2Error> {
    match cursor.preflight(GrantRequest {
        event,
        next_pending,
        work,
        results,
        projection: 0,
        sizes,
    }) {
        PreflightOutcome::Ready(token) => Ok(token),
        PreflightOutcome::Stopped(stopped) => Err(TextCompareV2Error::Preflight(stopped)),
    }
}

fn grant(
    cursor: &mut Cursor<'_>,
    event: EventDescriptor,
    next_pending: EventDescriptor,
    work: u64,
    results: u64,
    sizes: Vec<SizeIncrement>,
) -> Result<(), TextCompareV2Error> {
    let token = preflight(cursor, event, next_pending, work, results, sizes)?;
    match cursor.commit(token) {
        AdmissionResult::Granted(_) => Ok(()),
        stopped => Err(TextCompareV2Error::Admission(stopped)),
    }
}

/// Order `left` against `right` in the profile's order within `updates`
/// positions, requesting native work and polling cancellation before each
/// chunk of at most 256 positions.
fn order_polled<E>(
    profile: TextProfile,
    left: &str,
    right: &str,
    updates: u64,
    poll_first: bool,
    cursor: &mut Cursor<'_>,
    before: &mut impl FnMut(ValueFundingRequest) -> Result<(), E>,
) -> Result<Ordering, V2Funded<E, TextCompareV2Error>> {
    let mut remaining = updates;
    let mut polled = poll_first;
    let (mut left_scalars, mut right_scalars) = (left.chars(), right.chars());
    let (left_bytes, right_bytes) = (left.as_bytes(), right.as_bytes());
    let mut offset = 0_usize;
    while remaining > 0 {
        if polled && cursor.observe_cancellation().is_some() {
            return Err(V2Funded::Accounting(
                TextCompareV2Error::CancellationObserved,
            ));
        }
        polled = true;
        let chunk = remaining.min(BLOCK_UPDATES);
        before(ValueFundingRequest::Work { units: chunk }).map_err(V2Funded::Funding)?;
        let width = usize::try_from(chunk).expect("a chunk is at most 256 positions");
        if profile == TextProfile::BinaryUtf8 {
            let start = offset.min(left_bytes.len());
            let this = &left_bytes[start..(start + width).min(left_bytes.len())];
            let start = offset.min(right_bytes.len());
            let that = &right_bytes[start..(start + width).min(right_bytes.len())];
            let shared = this.len().min(that.len());
            let order = this[..shared].cmp(&that[..shared]);
            if order.is_ne() {
                return Ok(order);
            }
            if shared < width {
                return Ok(left_bytes.len().cmp(&right_bytes.len()));
            }
            offset += width;
        } else {
            for _ in 0..width {
                let (this, that) = (left_scalars.next(), right_scalars.next());
                let order = this.cmp(&that);
                if order.is_ne() || this.is_none() {
                    return Ok(order);
                }
            }
        }
        remaining -= chunk;
    }
    unreachable!("the envelope covers the deciding or terminating position of the comparison")
}

#[cfg(test)]
mod tests {
    use alloc::string::String;
    use alloc::vec::Vec;
    use ix_trace_rs::trace;

    use super::*;
    use crate::accounting::ScalarLimits;
    use crate::accounting_v2::{EventLocus, SelectedAccount};
    use crate::reservation::Unlimited;
    use crate::text::{admit_text, admit_text_reserved, admit_text_v2, TextPayload, TextType};
    use crate::Meter;

    const PROFILES: [TextProfile; 6] = [
        TextProfile::UnicodeScalars,
        TextProfile::BinaryUtf8,
        TextProfile::Nfc,
        TextProfile::Nfd,
        TextProfile::Nfkc,
        TextProfile::Nfkd,
    ];

    const VALUES: [&str; 6] = [
        "",
        "abc",
        "\u{e9}\u{65e5}\u{672c}\u{10000}",
        "e\u{301}x",
        "\u{fb01}\u{1e9b}\u{323}",
        "\u{ac00}\u{11a8}",
    ];

    fn open_limits() -> ScalarLimits {
        ScalarLimits {
            integer_bits: u64::MAX,
            decimal_digits: u64::MAX,
            scale_expansion: u64::MAX,
            text_input_bytes: u64::MAX,
            text_scalars: u64::MAX,
            normalized_scalars: u64::MAX,
            unit_edges: u64::MAX,
            value_occurrences: u64::MAX,
            work_units: u64::MAX,
            result_units: u64::MAX,
            projection_bytes: u64::MAX,
        }
    }

    fn assert_counted(text: &Text, how: &str) {
        let scanned = u64::try_from(text.retained().chars().count()).expect("small");
        assert_eq!(text.retained_scalar_count(), scanned, "{how}");
    }

    /// The count taken at admission equals a scan of the retained sequence
    /// for every construction route: the Meter, reserved and native-funded
    /// admissions, the ordinary cursor admission and a copy.
    #[test]
    #[trace("FR-418-AC-2")]
    fn the_retained_scalar_count_matches_a_scan_for_every_construction_route() {
        for profile in PROFILES {
            let text_type = TextType::new(0, 1000, profile).expect("bounds");
            for value in VALUES {
                let how = alloc::format!("{profile:?} {value:?}");
                let payload = TextPayload::from_source_literal(value, value);

                let mut meter = Meter::new(open_limits());
                let metered = admit_text(&payload, &text_type, &mut meter)
                    .completed()
                    .expect("metered admission");
                assert_counted(&metered, &how);

                let mut meter = Meter::new(open_limits());
                let reserved =
                    admit_text_reserved(payload.clone(), &text_type, &mut meter, &mut Unlimited)
                        .expect("reservation")
                        .completed()
                        .expect("reserved admission");
                assert_counted(&reserved, &how);

                let funded =
                    crate::text::text_from_str_with_funding(value, &text_type, &mut |_| {
                        Ok::<(), core::convert::Infallible>(())
                    })
                    .expect("funding")
                    .completed()
                    .expect("funded admission");
                assert_counted(&funded, &how);

                assert_counted(&metered.clone(), &how);
                assert_counted(&funded.clone(), &how);
            }
        }
    }

    #[test]
    #[trace("FR-418-AC-2")]
    fn the_ordinary_cursor_admission_counts_its_scalars() {
        let mut counts = Vec::new();
        for profile in [TextProfile::UnicodeScalars, TextProfile::BinaryUtf8] {
            let text_type = TextType::new(0, 1000, profile).expect("bounds");
            for value in VALUES {
                let first = EventDescriptor {
                    kind: EventKind::ScalarSize,
                    stream_ordinal: 0,
                    phase_block: None,
                    locus: EventLocus::RoutePosition {
                        route: 1,
                        ordinal: 0,
                    },
                };
                let mut account = SelectedAccount::new(open_limits(), first).expect("account");
                let mut cursor = account.cursor();
                let next = EventDescriptor {
                    kind: EventKind::Span,
                    stream_ordinal: 1,
                    phase_block: None,
                    locus: EventLocus::RoutePosition {
                        route: 1,
                        ordinal: 1,
                    },
                };
                let text = admit_text_v2(
                    TextPayload::from_source_literal(value, value),
                    &text_type,
                    &mut cursor,
                    next,
                )
                .expect("cursor admission")
                .completed()
                .expect("in bounds");
                assert_counted(&text, value);
                counts.push(text.retained_scalar_count());
            }
        }
        let scalars: Vec<u64> = VALUES
            .iter()
            .map(|value| u64::try_from(value.chars().count()).expect("small"))
            .collect();
        assert_eq!(&counts[..VALUES.len()], scalars.as_slice());
    }

    /// The schedule reads only the stored counts and byte lengths: two texts
    /// of a mebibyte of ASCII and of multi-byte scalars derive their
    /// envelope from the precomputed values.
    #[test]
    #[trace("FR-418-AC-2", "FR-418-AC-9")]
    fn the_schedule_derives_from_the_stored_counts() {
        let ascii: String = "a".repeat(1 << 20);
        let wide: String = "\u{e9}".repeat(1 << 19);
        for (profile, value, scalars, bytes) in [
            (
                TextProfile::UnicodeScalars,
                &ascii,
                1_u64 << 20,
                1_u64 << 20,
            ),
            (TextProfile::UnicodeScalars, &wide, 1 << 19, 1 << 20),
            (TextProfile::BinaryUtf8, &wide, 1 << 19, 1 << 20),
        ] {
            let text_type = TextType::new(0, 1 << 21, profile).expect("bounds");
            let mut meter = Meter::new(open_limits());
            let text = admit_text(
                &TextPayload::from_source_literal(value.as_str(), "literal"),
                &text_type,
                &mut meter,
            )
            .completed()
            .expect("admitted");
            assert_eq!(text.retained_scalar_count(), scalars);
            assert_eq!(text.retained().len() as u64, bytes);
            let schedule = compare_text_v2_schedule(&text, &text).expect("schedule");
            let shorter = if profile == TextProfile::BinaryUtf8 {
                bytes
            } else {
                scalars
            };
            assert_eq!(schedule.updates(), shorter + 1);
            assert_eq!(schedule.work_grants(), (shorter + 1).div_ceil(256));
        }
    }
}
