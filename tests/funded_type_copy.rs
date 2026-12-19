// SPDX-License-Identifier: AGPL-3.0-or-later
//! The public retained-type copy uses the original native owner (FR-418).

use filament_exact::{
    Cancel, CancelCause, DecimalType, EffectiveId, EnumShape, Integer, IntegerInterval, MapType,
    NodeKey, OriginalDeclarationKey, PathSegment, RationalDomain, RoundingMode, UnitId,
    ValueFundingError, ValueFundingRequest, ValueRetention, ValueType, VariantId,
};
use ix_trace_rs::trace;
use std::sync::Arc;

fn key() -> NodeKey {
    NodeKey::new("package", vec![PathSegment::Text("enum".into())], 0).unwrap()
}

fn fixtures() -> Vec<ValueType> {
    let wide = Integer::one().shifted_left(256).add(&Integer::one());
    let interval = || IntegerInterval::new(wide.neg(), wide.clone()).unwrap();
    vec![
        ValueType::Boolean,
        ValueType::Int(interval()),
        ValueType::Rational(
            RationalDomain::new(
                interval(),
                IntegerInterval::new(Integer::one(), wide.clone()).unwrap(),
            )
            .unwrap(),
        ),
        ValueType::Decimal(
            DecimalType::new(wide.neg(), wide.clone(), 0, 7, RoundingMode::Exact).unwrap(),
        ),
        ValueType::Quantity(UnitId::compound(vec![(key(), wide)])),
        ValueType::Enum(EnumShape::new(
            true,
            ["First", "Second", "Third"].map(|case| VariantId::new(key(), case).unwrap()),
        )),
        ValueType::Reference(EffectiveId::new(
            Some(EffectiveId::new(
                None,
                OriginalDeclarationKey::new("p", "owner"),
            )),
            OriginalDeclarationKey::new("package", "member"),
        )),
        ValueType::Composite(key()),
        ValueType::option(ValueType::Integer),
        ValueType::map(MapType::new(ValueType::String, ValueType::Integer, None).unwrap()),
    ]
}

fn events(source: &ValueType) -> Vec<ValueFundingRequest> {
    let mut events = Vec::new();
    let copied = source.try_clone_with_funding(&mut |event| {
        events.push(event);
        Ok::<_, ()>(())
    });
    assert_eq!(copied.unwrap(), *source);
    events
}

#[trace("FR-418-AC-9", "FR-418-AC-11", "FR-418-AC-13")]
#[test]
fn funded_type_copy_preserves_native_payloads_and_every_physical_block() {
    for source in fixtures() {
        let expected = source.clone();
        let mut blocks = 0;
        let mut bytes = 0;
        let mut result = None;
        let actual = allocation_counter::measure(|| {
            result = Some(source.try_clone_with_funding(&mut |event| {
                if let ValueFundingRequest::Reserve { bytes: requested } = event {
                    if requested != 0 {
                        blocks += 1;
                        bytes += u64::try_from(requested).unwrap();
                    }
                }
                Ok::<_, ()>(())
            }));
        });
        let copied = result.unwrap().unwrap();
        assert_eq!(copied, expected);
        assert_eq!(actual.count_total, blocks, "{source:?}");
        assert_eq!(actual.bytes_total, bytes, "{source:?}");
        let requests = events(&source);
        if matches!(source, ValueType::Int(_)) {
            let numeric: Vec<_> = requests
                .iter()
                .filter(|event| matches!(event, ValueFundingRequest::InitializeInteger { .. }))
                .copied()
                .collect();
            assert_eq!(
                numeric,
                vec![
                    ValueFundingRequest::InitializeInteger {
                        previous_limbs32: 0,
                        initialized_limbs32: 9,
                    };
                    2
                ]
            );
        }
        match (&source, &copied) {
            (ValueType::Option(left), ValueType::Option(right)) => {
                assert!(Arc::ptr_eq(left, right))
            }
            (ValueType::Map(left), ValueType::Map(right)) => assert!(Arc::ptr_eq(left, right)),
            (ValueType::Enum(left), ValueType::Enum(right)) => {
                let variant_bytes = 3 * core::mem::size_of::<VariantId>();
                let init = requests
                    .iter()
                    .position(|event| {
                        *event
                            == (ValueFundingRequest::InitializePayload {
                                retention: ValueRetention::Kept,
                                initialized_bytes: variant_bytes,
                            })
                    })
                    .expect("retained enum variant vector is marked kept");
                assert_eq!(
                    requests[init + 1..].iter().find_map(|event| match event {
                        ValueFundingRequest::Reserve { bytes } => Some(*bytes),
                        _ => None,
                    }),
                    Some(variant_bytes),
                    "physical capacity permission follows as a separate request"
                );
                assert!(right.is_ordered());
                assert_eq!(
                    right.variants().map(VariantId::case).collect::<Vec<_>>(),
                    ["First", "Second", "Third"]
                );
                for (a, b) in left.variants().zip(right.variants()) {
                    assert!(std::ptr::eq(
                        a.owner().package().as_ptr(),
                        b.owner().package().as_ptr()
                    ));
                    assert_ne!(a.case().as_ptr(), b.case().as_ptr());
                }
            }
            _ => {}
        }
    }
}





#[trace("FR-418-AC-2")]
#[test]
fn funded_type_copy_preserves_preexisting_and_late_original_cancellation() {
    let source = fixtures().remove(5);
    let baseline = events(&source);
    for at in [0, baseline.len() / 2] {
        let cancel = Cancel::new();
        if at == 0 {
            cancel.cancel(CancelCause::Deadline);
        }
        let mut seen = Vec::new();
        let result = source.try_clone_with_funding(&mut |event| {
            if at != 0 && seen.len() == at {
                cancel.cancel(CancelCause::Deadline);
            }
            seen.push(event);
            if cancel.poll() {
                Err(cancel.cause().unwrap())
            } else {
                Ok(())
            }
        });
        assert_eq!(
            result,
            Err(ValueFundingError::Policy(CancelCause::Deadline))
        );
        assert_eq!(seen, baseline[..=at]);
        assert_eq!(cancel.tripped(), Some(CancelCause::Deadline));
    }
}
