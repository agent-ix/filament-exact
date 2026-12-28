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
#[trace("TC-962", "FR-414-AC-1")]
fn malformed_number_stop_requires_the_scanner_index() {
    let (bounds, storage) = resources();
    let stop = Stop::Semantic(SemanticStop::Undefined(Undefined::MalformedNumber {
        scalar_index: 2,
    }));
    let document = encode_stop(&stop, &bounds, &storage).unwrap();
    assert_eq!(
        decode_stop(document.canonical_text(), &bounds, &storage).unwrap(),
        stop
    );
    let without_index = document
        .canonical_text()
        .replace("[\"MalformedNumber\",\"2\"]", "[\"MalformedNumber\"]");
    assert_ne!(without_index, document.canonical_text());
    assert!(matches!(
        decode_stop(&without_index, &bounds, &storage),
        Err(NativeResultWireError::Invalid)
    ));
}

#[test]
#[trace("FSL-FR-1059-AC-3")]
fn native_stop_retains_details_absent_from_the_portable_record() {
    let (bounds, storage) = resources();
    let interval =
        IntegerInterval::construct((-17_i64).into(), 21_i64.into(), &bounds, &storage).unwrap();
    let target = InexactTarget::integer(&interval, &bounds, &storage).unwrap();
    let denominator =
        IntegerInterval::construct(2_i64.into(), 9_i64.into(), &bounds, &storage).unwrap();
    let rational_target =
        crate::RationalDomain::construct(interval.clone(), denominator, &bounds, &storage).unwrap();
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
        Stop::Semantic(SemanticStop::Refused(Refusal::IntegerOutOfDomain {
            target: crate::StorageBox::admitted(interval, &bounds, &storage).unwrap(),
        })),
        Stop::Semantic(SemanticStop::Refused(Refusal::RationalOutOfDomain {
            target: crate::StorageBox::admitted(rational_target, &bounds, &storage).unwrap(),
        })),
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
#[trace("FSL-FR-1059-AC-3", "FSL-FR-1059-AC-4")]
fn checked_invariant_cause_leaf_preserves_closed_detail_and_releases_staging() {
    use crate::{CheckedInvariantCause, IllTypedCause};

    let (bounds, storage) = resources();
    let _held = storage.reserve(37).unwrap();
    let nested = CheckedInvariantCause::ScheduledComparisonRefused {
        cause: IllTypedCause::DistinctTextProfiles,
    };
    let nested_text = r#"["filament.native-result-leaf/v1","checked-invariant-cause",["ScheduledComparisonRefused",["DistinctTextProfiles"]]]"#;
    for (cause, text) in [
        (
            CheckedInvariantCause::PackageReentry,
            r#"["filament.native-result-leaf/v1","checked-invariant-cause",["PackageReentry"]]"#,
        ),
        (nested, nested_text),
    ] {
        let document = encode_checked_invariant_cause(cause, &bounds, &storage).unwrap();
        assert_eq!(document.canonical_text(), text);
        assert_eq!(
            decode_checked_invariant_cause(text, &bounds, &storage).unwrap(),
            cause
        );
    }

    for malformed in [
        nested_text.replace("\"DistinctTextProfiles\"", "\"DistinctTextProfiles\",false"),
        nested_text.replace("DistinctTextProfiles", "UnknownCause"),
        nested_text.replace("checked-invariant-cause", "construction-cause"),
    ] {
        assert!(matches!(
            decode_checked_invariant_cause(&malformed, &bounds, &storage),
            Err(NativeResultWireError::Invalid)
        ));
        assert_eq!(storage.live(), 37);
    }

    let limited = Bounds::new(
        ValueLimits {
            text_input_bytes: crate::length_amount(VERSION.len()) + 3,
            ..LIMITS
        },
        Cancel::new(),
    );
    assert!(matches!(
        encode_checked_invariant_cause(nested, &limited, &storage),
        Err(NativeResultWireError::Stopped(Stop::ValueLimit {
            limit: LimitKind::TextInputBytes,
            ..
        }))
    ));
    assert_eq!(storage.live(), 37);

    let tight = StorageBudget::new(StorageClass::Workspace, 38);
    let _held = tight.reserve(37).unwrap();
    assert!(matches!(
        decode_checked_invariant_cause(nested_text, &bounds, &tight),
        Err(NativeResultWireError::Stopped(Stop::Physical(
            PhysicalStop::WorkspaceLimit { .. }
        )))
    ));
    assert_eq!(tight.live(), 37);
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
        r#"["filament.native-result-leaf/v1","stop",["WorkspaceLimit",["Pending"],"12",["Exact","42"]]]"#
    );
    for defect in [
        text.replace("/v1", "/v2"),
        text.replace("\"Pending\"", "\"Unknown\""),
        text.replace("\"42\"", "42"),
        text.replace("\"42\"", "\"042\""),
        text.replace("\"Exact\",\"42\"", "\"Exact\",\"42\",false"),
        text.replace("[\"Pending\"],", ""),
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
    let outer = r#"["filament.native-result-leaf/v1","stop",["Semantic",["Construction",["Field",["Node","{\"package\":\"order\",\"ordinal\":1,\"path\":[\"row\"]}"],"amount"],["MissingField"]]]]"#;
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
            .replace("\"1\",\"3\"", "\"1\",\"15\""),
        written
            .canonical_text()
            .replace("\"1\",\"3\"", "\"3\",\"3\""),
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

#[test]
#[trace("FR-418-AC-15")]
fn native_wire_funds_each_retained_and_temporary_allocation() {
    let (bounds, ample) = resources();
    let field = MemberId::construct(
        MemberOwner::Node(NodeKey::fixture(1)),
        "amount-😀".into(),
        &bounds,
        &ample,
    )
    .unwrap();
    let source = Stop::Semantic(SemanticStop::Construction(ConstructionRefusal {
        component: Component::Field(field),
        cause: ConstructionCause::MissingField,
    }));
    let document = encode_stop(&source, &bounds, &ample).unwrap();

    let encode = |owner: &StorageBudget| encode_stop(&source, &bounds, owner).map(drop);
    let decode =
        |owner: &StorageBudget| decode_stop(document.canonical_text(), &bounds, owner).map(drop);
    for operation in [&encode as &dyn Fn(&StorageBudget) -> Result<()>, &decode] {
        let preexisting = 37;
        let run = |cap| {
            let owner = StorageBudget::new(StorageClass::Workspace, cap);
            let _held = owner.reserve(preexisting).unwrap();
            let result = operation(&owner);
            assert_eq!(
                owner.live(),
                preexisting,
                "temporary owner must always be released"
            );
            result
        };
        let (mut low, mut high) = (preexisting, ample.bound());
        assert!(run(high).is_ok());
        while low < high {
            let candidate = low + (high - low) / 2;
            if run(candidate).is_ok() {
                high = candidate;
            } else {
                low = candidate + 1;
            }
        }
        assert!(run(low).is_ok());
        assert!(matches!(
            run(low - 1),
            Err(NativeResultWireError::Stopped(Stop::Physical(PhysicalStop::WorkspaceLimit {
                class: StorageClass::Workspace, bound, requested: Needed::Exact(needed),
            }))) if bound == low - 1 && needed == low
        ));
    }
}

#[test]
#[trace("FR-418-AC-15")]
fn native_metadata_moves_its_allocations_between_staging_and_owner() {
    use crate::{OriginalDeclarationKey, StorageBox, UnitId};
    use alloc::{string::String, vec::Vec};

    let (bounds, _) = resources();
    let reserved = 37;
    let first = "checked-package";
    let second = "checked-declaration";
    let text_box = crate::length_amount(StorageBox::<String>::allocation_bytes().unwrap());
    let member_cost = crate::length_amount(first.len()) + text_box;
    let declaration_cost = crate::length_amount(first.len() + second.len()) + 2 * text_box;
    let unit_box =
        crate::length_amount(StorageBox::<Vec<(NodeKey, Integer)>>::allocation_bytes().unwrap());
    let unit_cost = crate::length_amount(4 * core::mem::size_of::<(NodeKey, Integer)>()) + unit_box;

    let member = |wire: Resources<'_>| {
        let text = wire.text(first)?;
        Ok(MemberId::from_wire_parts(
            MemberOwner::Node(NodeKey::fixture(1)),
            text,
            wire.bounds,
            wire.storage,
        )?)
    };
    let declaration = |wire: Resources<'_>| {
        let package = wire.text(first)?;
        let node = wire.text(second)?;
        Ok(OriginalDeclarationKey::from_wire_parts(
            package,
            node,
            wire.bounds,
            wire.storage,
        )?)
    };
    let unit = |wire: Resources<'_>| {
        let terms = wire.list([Ok((NodeKey::fixture(1), Integer::one()))])?;
        Ok(UnitId::from_wire_terms(terms, wire.bounds, wire.storage)?)
    };
    assert_allocation_transfer(&bounds, reserved, member_cost, member);
    assert_allocation_transfer(&bounds, reserved, declaration_cost, declaration);
    assert_allocation_transfer(&bounds, reserved, unit_cost, unit);
}

fn assert_allocation_transfer<T>(
    bounds: &Bounds,
    preexisting: u64,
    retained: u64,
    restore: impl Fn(Resources<'_>) -> Result<T>,
) {
    for allowance in [retained, retained - 1] {
        let cap = preexisting + allowance;
        let storage = StorageBudget::new(StorageClass::Workspace, cap);
        let _held = storage.reserve(preexisting).unwrap();
        let result = restore(Resources {
            bounds,
            storage: &storage,
        });
        if allowance == retained {
            let result = result.expect("staging capacity transfers to the owner");
            assert_eq!(storage.live(), cap);
            drop(result);
        } else {
            assert!(
                matches!(result, Err(NativeResultWireError::Stopped(Stop::Physical(
                PhysicalStop::WorkspaceLimit { bound, requested: Needed::Exact(needed), .. }
            ))) if bound == cap && needed == cap + 1)
            );
        }
        assert_eq!(storage.live(), preexisting);
    }
}

#[test]
#[trace("FR-418-AC-15", "FSL-FR-1059-AC-4")]
fn native_leaf_checks_occurrences_and_aggregate_wire_bytes_before_output_growth() {
    let (bounds, ample) = resources();
    let source = Stop::Cancelled {
        cause: CancelCause::Requested,
    };
    let document = encode_stop(&source, &bounds, &ample).unwrap();
    let no_occurrences = Bounds::new(
        ValueLimits {
            value_occurrences: 0,
            ..LIMITS
        },
        Cancel::new(),
    );
    for result in [
        encode_stop(&source, &no_occurrences, &ample).map(drop),
        decode_stop(document.canonical_text(), &no_occurrences, &ample).map(drop),
    ] {
        assert!(matches!(
            result,
            Err(NativeResultWireError::Stopped(Stop::ValueLimit {
                limit: LimitKind::ValueOccurrences,
                bound: 0,
                needed: Needed::Exact(1),
            }))
        ));
    }

    let tiny_text = Bounds::new(
        ValueLimits {
            text_input_bytes: 12,
            ..LIMITS
        },
        Cancel::new(),
    );
    let storage = StorageBudget::new(StorageClass::Workspace, 45);
    let _held = storage.reserve(37).unwrap();
    assert!(matches!(
        encode_stop(&source, &tiny_text, &storage),
        Err(NativeResultWireError::Stopped(Stop::ValueLimit {
            limit: LimitKind::TextInputBytes, bound: 12, needed: Needed::Exact(needed),
        })) if needed == crate::length_amount(VERSION.len()) + 3
    ));
    assert_eq!(storage.live(), 37);
}
