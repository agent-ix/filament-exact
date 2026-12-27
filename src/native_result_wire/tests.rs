// SPDX-License-Identifier: AGPL-3.0-or-later
//! Native result leaves preserve exact causes independently of the common stop record.

use ix_trace_rs::trace;

use super::*;
use crate::{
    Cancel, CancelCause, Component, ConstructionRefusal, InexactTarget, IntegerInterval, MemberId,
    MemberOwner, Needed, NodeKey, PhysicalStop, Refusal, SemanticStop, StorageClass, Undefined,
    ValueLimits,
};

const LIMITS: ValueLimits = ValueLimits {
    integer_bits: 2048,
    decimal_digits: 512,
    scale_expansion: 2,
    text_input_bytes: 4096,
    text_scalars: 4096,
    normalized_scalars: 4096,
    unit_edges: 64,
    value_occurrences: 512,
};

fn resources() -> (Bounds, StorageBudget) {
    (
        Bounds::new(LIMITS, Cancel::new()),
        StorageBudget::new(StorageClass::Workspace, 1 << 20),
    )
}

#[test]
#[trace("FSL-FR-1059-AC-3")]
fn native_stop_retains_details_absent_from_the_portable_record() {
    let (bounds, storage) = resources();
    let interval =
        IntegerInterval::construct((-17_i64).into(), 21_i64.into(), &bounds, &storage).unwrap();
    let target = InexactTarget::integer(&interval, &bounds, &storage).unwrap();
    let field = MemberId::construct(
        MemberOwner::Node(NodeKey::fixture(1)),
        "amount".into(),
        &bounds,
        &storage,
    )
    .unwrap();
    let stops = [
        Stop::ValueLimit {
            limit: LimitKind::LiveOccurrences,
            bound: u64::MAX,
            needed: Needed::Unrepresentable,
        },
        Stop::Cancelled {
            cause: CancelCause::Deadline,
        },
        Stop::Physical(PhysicalStop::WorkspaceLimit {
            class: StorageClass::Retained,
            bound: 44,
            requested: Needed::AtLeast(48),
        }),
        Stop::Physical(PhysicalStop::Capacity {
            requested: Needed::Unrepresentable,
        }),
        Stop::Physical(PhysicalStop::Allocation {
            requested_bytes: usize::MAX,
        }),
        Stop::Semantic(SemanticStop::Undefined(Undefined::DivisionByZero)),
        Stop::Semantic(SemanticStop::Refused(Refusal::InexactDecimal { target })),
        Stop::Semantic(SemanticStop::Construction(ConstructionRefusal {
            component: Component::Field(field),
            cause: ConstructionCause::NullForRequiredField,
        })),
    ];
    for stop in stops {
        let document = encode_stop(&stop, &bounds, &storage).expect("encode typed stop");
        assert_eq!(
            decode_stop(document.canonical_text(), &bounds, &storage).unwrap(),
            stop
        );
    }
    let cause = ConstructionCause::WrongArity {
        declared: usize::MAX,
        supplied: 2,
    };
    let document = encode_construction_cause(cause, &bounds, &storage).unwrap();
    assert_eq!(
        decode_construction_cause(document.canonical_text(), &bounds, &storage).unwrap(),
        cause
    );
}

#[test]
#[trace("FSL-FR-1059-AC-4")]
fn native_stop_refuses_unknown_versions_fields_and_wrong_numeric_types() {
    let (bounds, storage) = resources();
    let source = Stop::Physical(PhysicalStop::WorkspaceLimit {
        class: StorageClass::Pending,
        bound: 12,
        requested: Needed::Exact(42),
    });
    let valid = encode_stop(&source, &bounds, &storage).unwrap();
    let text = valid.canonical_text();
    assert_eq!(
        text,
        r#"{"detail":{"bound":"12","class":"pending","kind":"workspace-limit","requested":{"amount":"42","kind":"exact"}},"version":"filament.native-result-leaf/v1"}"#
    );
    for defect in [
        text.replace("/v1", "/v2"),
        text.replace("\"pending\"", "\"unknown\""),
        text.replace("\"42\"", "42"),
        text.replace("\"42\"", "\"042\""),
        text.replace("\"kind\":\"exact\"", "\"extra\":false,\"kind\":\"exact\""),
        text.replace("\"class\":\"pending\",", ""),
    ] {
        assert!(
            matches!(
                decode_stop(&defect, &bounds, &storage),
                Err(NativeResultWireError::Invalid)
            ),
            "{defect}"
        );
    }
    let tiny = Bounds::new(
        ValueLimits {
            text_input_bytes: 16,
            ..LIMITS
        },
        Cancel::new(),
    );
    assert!(matches!(
        decode_stop(text, &tiny, &storage),
        Err(NativeResultWireError::Stopped(Stop::ValueLimit {
            limit: LimitKind::TextInputBytes,
            ..
        }))
    ));
}

#[test]
#[trace("FSL-FR-1059-AC-4")]
fn construction_field_refuses_alias_node_key_inside_canonical_leaf() {
    let (bounds, storage) = resources();
    let outer = r#"{"detail":{"cause":{"cause":{"kind":"missing-field"},"component":{"kind":"field","member":"amount","owner":{"kind":"node","node":"{\"package\":\"order\",\"ordinal\":1,\"path\":[\"row\"]}"}},"kind":"construction"},"kind":"semantic"},"version":"filament.native-result-leaf/v1"}"#;
    assert_eq!(
        JsonObject::from_json_text(outer, &bounds, &storage)
            .unwrap()
            .canonical_text(),
        outer
    );
    assert!(matches!(
        decode_stop(outer, &bounds, &storage),
        Err(NativeResultWireError::Invalid)
    ));
}

#[test]
#[trace("FR-418-AC-25", "FSL-FR-1059-AC-3")]
fn decimal_loss_wire_round_trips_unexpanded_factors_and_refuses_noncanonical_parts() {
    let (bounds, storage) = resources();
    let loss = DecimalLoss::from_factored(
        (Integer::one(), Integer::from(3_i64)),
        (900, 4096),
        DecimalRepresentation::new(Integer::zero(), 27),
        RoundingMode::TowardZero,
    );
    let written = encode_decimal_loss(&loss, &bounds, &storage).unwrap();
    let decoded = decode_decimal_loss(written.canonical_text(), &bounds, &storage).unwrap();
    assert_eq!(decoded, loss);
    assert!(matches!(
        decoded.exact_denominator(&bounds, &storage),
        Err(Stop::ValueLimit {
            limit: LimitKind::ScaleExpansion,
            ..
        })
    ));
    for text in [
        written
            .canonical_text()
            .replace("\"cofactor\":\"3\"", "\"cofactor\":\"15\""),
        written
            .canonical_text()
            .replace("\"numerator\":\"1\"", "\"numerator\":\"3\""),
        written
            .canonical_text()
            .replace("\"toward-zero\"", "\"exact\""),
    ] {
        assert!(
            matches!(
                decode_decimal_loss(&text, &bounds, &storage),
                Err(NativeResultWireError::Invalid)
            ),
            "{text}"
        );
    }
}
