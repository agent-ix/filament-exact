#![allow(dead_code)]

use filament_exact::{
    accounting_v2::{EventDescriptor, EventKind, EventLocus, SelectedAccount},
    ComparisonOperator, IllTyped, IllTypedCause, Outcome, ScalarLimits, Text, TextPayload,
    TextProfile, TextType,
};

fn limits() -> ScalarLimits {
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

fn event(kind: EventKind, ordinal: u64) -> EventDescriptor {
    EventDescriptor {
        kind,
        stream_ordinal: ordinal,
        phase_block: None,
        locus: EventLocus::RoutePosition {
            route: 1,
            ordinal,
        },
    }
}

pub fn admit_text(payload: &TextPayload, text_type: &TextType) -> Outcome<Text> {
    let bytes = payload.as_str().len() as u64;
    let normalized = matches!(
        text_type.profile(),
        TextProfile::Nfc | TextProfile::Nfd | TextProfile::Nfkc | TextProfile::Nfkd
    );
    let (capacity_blocks, compute_blocks) = if normalized {
        let bound = bytes * 18;
        let capacity = 8 * (2 * bound.next_power_of_two() - 1) + 4 * bound;
        let envelope = 32 * (bytes + bound + 1).pow(2);
        (capacity.div_ceil(512), envelope.div_ceil(256))
    } else {
        (0, 0)
    };
    let bulk = normalized && (capacity_blocks > 1 || compute_blocks > 1);
    let next_ordinal = if normalized && bulk {
        2 + capacity_blocks + compute_blocks + 1
    } else if normalized {
        3
    } else {
        2
    };
    let mut account = SelectedAccount::new(limits(), event(EventKind::ScalarSize, 0))
        .expect("test accounting account");
    filament_exact::admit_text_v2(
        payload.clone(),
        text_type,
        &mut account.cursor(),
        event(EventKind::Span, next_ordinal),
    )
    .expect("Text admission operation")
}

pub fn compare_text(
    operator: ComparisonOperator,
    left: &Text,
    right: &Text,
) -> Result<Outcome<bool>, IllTyped> {
    if left.text_type().profile() != right.text_type().profile() {
        return Err(IllTyped {
            cause: IllTypedCause::DistinctTextProfiles,
        });
    }
    let grants = filament_exact::compare_text_v2_schedule(left, right)
        .expect("Text compare schedule")
        .grants();
    let mut account = SelectedAccount::new(limits(), event(EventKind::Span, 0))
        .expect("test accounting account");
    Ok(filament_exact::compare_text_v2(
        operator,
        left,
        right,
        &mut account.cursor(),
        event(EventKind::Span, grants),
    )
    .expect("Text comparison operation"))
}

pub fn compare_text_with_funding<E>(
    operator: ComparisonOperator,
    left: &Text,
    right: &Text,
    before: &mut impl FnMut(filament_exact::ValueFundingRequest) -> Result<(), E>,
) -> Result<Outcome<bool>, filament_exact::V2Funded<E, filament_exact::TextCompareV2Error>> {
    let grants = filament_exact::compare_text_v2_schedule(left, right)
        .expect("Text compare schedule")
        .grants();
    let mut account = SelectedAccount::new(limits(), event(EventKind::Span, 0))
        .expect("test accounting account");
    filament_exact::compare_text_v2_with_funding(
        operator,
        left,
        right,
        &mut account.cursor(),
        event(EventKind::Span, grants),
        before,
    )
}

