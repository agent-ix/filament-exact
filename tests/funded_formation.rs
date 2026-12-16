// SPDX-License-Identifier: AGPL-3.0-or-later
//! Native formation owners, physical blocks and actual release observations.
use filament_exact::{
    form, form_with_funding, from_admitted_map_with_funding, from_admitted_slots_with_funding,
    record_with_funding, tuple_with_funding, CardinalityBound, CollectionKind, CollectionType,
    Component, ConstructionCause, FieldDeclaration, FieldValue, Integer, MapType, MemberId,
    MemberOwner, Meter, NodeKey, OptionValue, Outcome, PathSegment, Presence, ScalarLimits,
    UnionMember, UnionValue, Value, ValueArc, ValueFundingError, ValueFundingRequest,
    ValueRetention, ValueType,
};
use ix_trace_rs::trace;

// Allocation counters are thread-local; isolate this process's shared native
// drop queue so another test cannot become the drainer for a measured release.
static NATIVE_QUEUE_ORACLE: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn node(name: &str) -> NodeKey {
    NodeKey::new("formation", vec![PathSegment::Text(name.into())], 0).unwrap()
}
fn integer(value: i64) -> Value {
    Value::Integer(Integer::from(value))
}
fn permit(_: ValueFundingRequest) -> Result<(), usize> {
    Ok(())
}
fn meter() -> Meter {
    Meter::new(ScalarLimits {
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
    })
}
fn values(values: &[i64]) -> Vec<Value> {
    values.iter().copied().map(integer).collect()
}
fn integers(value: &Value) -> Vec<i64> {
    let Value::Collection(collection) = value else {
        panic!("collection")
    };
    collection
        .elements()
        .iter()
        .map(|value| match value {
            Value::Integer(value) => value.to_u64().unwrap().try_into().unwrap(),
            _ => panic!("integer"),
        })
        .collect()
}

#[trace("FR-418-AC-9", "FR-418-AC-11", "FR-418-AC-13")]
#[test]
fn formation_preserves_each_kind_independent_order_multiplicity_and_meter_schedule() {
    let _queue_oracle = NATIVE_QUEUE_ORACLE.lock().unwrap();
    for (kind, expected, comparisons) in [
        (CollectionKind::Sequence, vec![3, 1, 3, 2], 0),
        (CollectionKind::Set, vec![1, 2, 3], 4),
        (CollectionKind::Bag, vec![1, 2, 3, 3], 4),
        (CollectionKind::OrderedSet, vec![3, 1, 2], 4),
    ] {
        let ty = CollectionType::new(kind, ValueType::Integer, None);
        let mut native_meter = meter();
        let mut legacy_meter = meter();
        native_meter.enable_charge_capture(100, 100);
        legacy_meter.enable_charge_capture(100, 100);
        let mut requests = Vec::new();
        let native = form_with_funding(
            &ty,
            values(&[3, 1, 3, 2]),
            &mut native_meter,
            &mut |request| {
                requests.push(request);
                Ok::<_, ()>(())
            },
        )
        .unwrap()
        .completed()
        .unwrap();
        let legacy = form(&ty, values(&[3, 1, 3, 2]), &mut legacy_meter)
            .completed()
            .unwrap();
        assert_eq!(integers(&native), expected);
        assert_eq!(integers(&legacy), expected);
        assert_eq!(native_meter.admission_count(), 2 + comparisons * 2);
        if comparisons != 0 {
            assert!(requests.iter().any(|request| matches!(
                request,
                ValueFundingRequest::InitializePayload {
                    retention: ValueRetention::Temporary,
                    ..
                }
            )));
        }
        assert_eq!(
            native_meter.disable_charge_capture(),
            legacy_meter.disable_charge_capture()
        );
        assert_eq!(
            native.occ(),
            Integer::from(1 + u64::try_from(expected.len()).unwrap())
        );
    }
}

#[trace("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9", "FR-418-AC-11")]
#[test]
fn bag_copy_and_ordering_admit_every_real_block_and_stop_at_each_original_event() {
    let _queue_oracle = NATIVE_QUEUE_ORACLE.lock().unwrap();
    let ty = CollectionType::new(CollectionKind::Bag, ValueType::String, None);
    let input = || {
        vec![
            Value::String("z".repeat(129)),
            Value::String("a".repeat(129)),
            Value::String("z".repeat(129)),
        ]
    };
    let mut events = Vec::new();
    let outcome = form_with_funding(&ty, input(), &mut meter(), &mut |request| {
        events.push(request);
        Ok::<_, usize>(())
    })
    .unwrap()
    .completed()
    .unwrap();
    let Value::Collection(collection) = outcome else {
        panic!("bag")
    };
    assert!(matches!(&collection.elements()[0], Value::String(value) if value == &"a".repeat(129)));
    assert!(matches!(&collection.elements()[2], Value::String(value) if value == &"z".repeat(129)));
    for denied in 0..events.len() {
        let mut seen = 0;
        let stopped = form_with_funding(&ty, input(), &mut meter(), &mut |request| {
            assert_eq!(request, events[seen]);
            let at = seen;
            seen += 1;
            if at == denied {
                Err(at)
            } else {
                Ok(())
            }
        });
        assert!(matches!(stopped, Err(ValueFundingError::Policy(at)) if at == denied));
        assert_eq!(seen, denied + 1);
    }
    let input = input();
    let mut native_meter = meter();
    let mut blocks = 0_u64;
    let mut bytes = 0_u64;
    let mut result = None;
    let actual = allocation_counter::measure(|| {
        result = Some(form_with_funding(
            &ty,
            input,
            &mut native_meter,
            &mut |request| {
                if let ValueFundingRequest::Reserve { bytes: size } = request {
                    if size != 0 {
                        blocks += 1;
                        bytes += u64::try_from(size).unwrap();
                    }
                }
                Ok::<_, usize>(())
            },
        ));
    });
    assert!(matches!(result, Some(Ok(Outcome::Completed(_)))));
    assert_eq!(actual.count_total, blocks);
    assert_eq!(actual.bytes_total, bytes);
}

#[trace("FR-418-AC-9", "FR-418-AC-13")]
#[test]
fn map_duplicate_and_record_tuple_refusals_keep_original_positions() {
    let _queue_oracle = NATIVE_QUEUE_ORACLE.lock().unwrap();
    let map_type = || MapType::new(ValueType::Integer, ValueType::String, None).unwrap();
    let duplicate = from_admitted_map_with_funding(
        map_type(),
        vec![
            (integer(4), integer(0)),
            (integer(2), integer(0)),
            (integer(4), integer(0)),
            (integer(2), integer(0)),
        ],
        &mut permit,
    )
    .unwrap()
    .unwrap_err();
    assert_eq!(duplicate.component, Component::Element(2));
    assert_eq!(duplicate.cause, ConstructionCause::DuplicateMember);
    let owner = node("record");
    let a = MemberId::new(MemberOwner::Node(owner.clone()), "a").unwrap();
    let b = MemberId::new(MemberOwner::Node(owner.clone()), "b").unwrap();
    let shape = vec![
        FieldDeclaration::new(a.clone(), "a", ValueType::Integer, Presence::Required),
        FieldDeclaration::new(b.clone(), "b", ValueType::Integer, Presence::Optional),
    ];
    let supplied = || vec![(a.clone(), FieldValue::Present(integer(7)))];
    let mut record_requests = Vec::new();
    let record = record_with_funding(&shape, owner.clone(), supplied(), &mut |request| {
        record_requests.push(request);
        Ok::<_, ()>(())
    })
    .unwrap()
    .unwrap();
    let scratch_bytes = 2 * core::mem::size_of::<Option<FieldValue>>();
    let retained_bytes = 2 * core::mem::size_of::<FieldValue>();
    let scratch_at = record_requests
        .iter()
        .position(|request| {
            *request
                == (ValueFundingRequest::InitializePayload {
                    retention: ValueRetention::Temporary,
                    initialized_bytes: scratch_bytes,
                })
        })
        .expect("member lookup index is temporary workspace");
    let slots_at = record_requests
        .iter()
        .position(|request| {
            *request
                == (ValueFundingRequest::InitializePayload {
                    retention: ValueRetention::Kept,
                    initialized_bytes: retained_bytes,
                })
        })
        .expect("returned record slots are kept");
    assert!(scratch_at < slots_at);
    for denied_at in [scratch_at, slots_at] {
        let mut seen = Vec::new();
        let stopped = record_with_funding(&shape, owner.clone(), supplied(), &mut |request| {
            let at = seen.len();
            seen.push(request);
            if at == denied_at {
                Err(at)
            } else {
                Ok(())
            }
        });
        assert!(matches!(stopped, Err(ValueFundingError::Policy(at)) if at == denied_at));
        assert_eq!(seen, record_requests[..=denied_at]);
    }
    let Value::Composite(record) = record else {
        panic!("record")
    };
    assert!(
        matches!(&record.slots()[0], FieldValue::Present(Value::Integer(value)) if value == &Integer::from(7_i64))
    );
    assert!(matches!(&record.slots()[1], FieldValue::Absent));
    let tuple_shape = [ValueType::Integer, ValueType::Integer];
    let tuple_values = || vec![integer(1), integer(2)];
    let mut tuple_requests = Vec::new();
    tuple_with_funding(
        &tuple_shape,
        owner.clone(),
        tuple_values(),
        &mut |request| {
            tuple_requests.push(request);
            Ok::<_, ()>(())
        },
    )
    .unwrap()
    .unwrap();
    let tuple_slots_bytes = 2 * core::mem::size_of::<FieldValue>();
    let tuple_slots_at = tuple_requests
        .iter()
        .position(|request| {
            *request
                == (ValueFundingRequest::InitializePayload {
                    retention: ValueRetention::Kept,
                    initialized_bytes: tuple_slots_bytes,
                })
        })
        .expect("returned tuple slots are kept");
    let mut tuple_prefix = Vec::new();
    let stopped = tuple_with_funding(
        &tuple_shape,
        owner.clone(),
        tuple_values(),
        &mut |request| {
            let at = tuple_prefix.len();
            tuple_prefix.push(request);
            if at == tuple_slots_at {
                Err(at)
            } else {
                Ok(())
            }
        },
    );
    assert!(matches!(stopped, Err(ValueFundingError::Policy(at)) if at == tuple_slots_at));
    assert_eq!(tuple_prefix, tuple_requests[..=tuple_slots_at]);
    let missing = record_with_funding(&shape, owner.clone(), vec![], &mut permit)
        .unwrap()
        .unwrap_err();
    assert_eq!(missing.component, Component::Field(a.clone()));
    assert_eq!(missing.cause, ConstructionCause::MissingField);
    let repeated = record_with_funding(
        &shape,
        owner.clone(),
        vec![(b.clone(), FieldValue::Null), (b.clone(), FieldValue::Null)],
        &mut permit,
    )
    .unwrap()
    .unwrap_err();
    assert_eq!(repeated.component, Component::Field(b));
    assert_eq!(repeated.cause, ConstructionCause::DuplicateField);
    let invalid = tuple_with_funding(
        &[ValueType::Integer, ValueType::Boolean],
        owner,
        vec![integer(1), integer(2)],
        &mut permit,
    )
    .unwrap()
    .unwrap_err();
    assert_eq!(invalid.component, Component::Position(1));
    assert_eq!(invalid.cause, ConstructionCause::TypeMismatch);
}

#[trace("FR-418-AC-4", "FR-418-AC-9", "FR-418-AC-11")]
#[test]
fn every_value_node_has_exact_frame_and_control_blocks_and_boxed_slots_move() {
    let _queue_oracle = NATIVE_QUEUE_ORACLE.lock().unwrap();
    for kind in 0..5 {
        let declaration = node("node");
        let member = UnionMember::from_admitted(declaration.clone(), "case").unwrap();
        let slots = vec![FieldValue::Present(integer(1))].into_boxed_slice();
        let payload = vec![integer(1)];
        let collection_type =
            CollectionType::new(CollectionKind::Sequence, ValueType::Integer, None);
        let map_type = MapType::new(ValueType::Integer, ValueType::Integer, None).unwrap();
        let entries = vec![(integer(1), integer(2))];
        let mut blocks = 0_u64;
        let mut bytes = 0_u64;
        let mut result = None;
        let actual = allocation_counter::measure(|| {
            let mut before = |request| {
                if let ValueFundingRequest::Reserve { bytes: size } = request {
                    if size != 0 {
                        blocks += 1;
                        bytes += u64::try_from(size).unwrap();
                    }
                }
                Ok::<_, usize>(())
            };
            result = Some(match kind {
                0 => OptionValue::from_admitted_with_funding(
                    ValueType::Integer,
                    Some(integer(1)),
                    &mut before,
                ),
                1 => from_admitted_slots_with_funding(declaration, slots, &mut before),
                2 => UnionValue::from_admitted_with_funding(member, payload, &mut before),
                3 => filament_exact::from_admitted_with_funding(
                    collection_type,
                    payload,
                    &mut before,
                ),
                4 => from_admitted_map_with_funding(map_type, entries, &mut before)
                    .map(Result::unwrap),
                _ => unreachable!(),
            });
        });
        assert!(matches!(result, Some(Ok(_))));
        assert_eq!(actual.count_total, blocks, "kind {kind}");
        assert_eq!(actual.bytes_total, bytes, "kind {kind}");
        if kind < 4 {
            assert_eq!(
                blocks, 2,
                "only the frame and shared block, no boxed-slot shrink"
            );
        }
    }
}

#[trace("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9", "FR-418-AC-11")]
#[test]
fn node_denial_cleans_partial_owners_without_requests_after_refusal() {
    let _queue_oracle = NATIVE_QUEUE_ORACLE.lock().unwrap();
    let mut events = Vec::new();
    OptionValue::none_with_funding(ValueType::Integer, &mut |request| {
        events.push(request);
        Ok::<_, usize>(())
    })
    .unwrap();
    for denied in 0..events.len() {
        let mut seen = 0;
        let mut admitted_blocks = 0;
        let mut result = None;
        let actual = allocation_counter::measure(|| {
            result = Some(OptionValue::none_with_funding(
                ValueType::Integer,
                &mut |request| {
                    assert_eq!(request, events[seen]);
                    let at = seen;
                    seen += 1;
                    if at == denied {
                        return Err(at);
                    }
                    if matches!(request, ValueFundingRequest::Reserve { bytes } if bytes != 0) {
                        admitted_blocks += 1;
                    }
                    Ok(())
                },
            ));
        });
        assert!(matches!(result, Some(Err(ValueFundingError::Policy(at))) if at == denied));
        assert_eq!(seen, denied + 1);
        assert_eq!(actual.count_total, admitted_blocks);
        assert_eq!(
            actual.count_current, 0,
            "every admitted partial frame is released"
        );
    }
}

#[trace("FR-418-AC-4", "FR-418-AC-5", "FR-418-AC-9")]
#[test]
fn native_value_pins_keep_exact_gc_counts_and_synchronous_descriptor_release() {
    let _queue_oracle = NATIVE_QUEUE_ORACLE.lock().unwrap();
    let descriptor = std::sync::Arc::new(ValueType::Integer);
    let baseline = OptionValue::none(ValueType::Option(descriptor.clone()));
    let Value::Option(baseline_handle) = &baseline else {
        unreachable!()
    };
    let baseline_pin = baseline_handle.clone();
    assert_eq!(ValueArc::count(baseline_handle), 2);
    let holder = OptionValue::none(ValueType::Option(descriptor.clone()));
    let Value::Option(holder_handle) = &holder else {
        unreachable!()
    };
    let probe = holder_handle.clone();
    let arena_pin = holder_handle.clone();
    assert_eq!(ValueArc::count(&probe), 3);
    drop(arena_pin);
    drop(holder);
    assert_eq!(ValueArc::count(&probe), 1);
    drop(probe);
    assert_eq!(
        std::sync::Arc::strong_count(&descriptor),
        2,
        "dead holder metadata drops before returning"
    );
    assert_eq!(ValueArc::count(baseline_handle), 2);
    drop(baseline_pin);
    assert_eq!(ValueArc::count(baseline_handle), 1);
}

#[trace("FR-418-AC-4", "FR-418-AC-5", "FR-418-AC-9")]
#[test]
fn deep_value_drop_is_allocation_free_on_small_stack_and_concurrent_quiescence() {
    let _queue_oracle = NATIVE_QUEUE_ORACLE.lock().unwrap();
    let worker = std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let mut value = integer(1);
            for _ in 0..8192 {
                value = OptionValue::from_admitted(ValueType::Integer, Some(value));
            }
            let Value::Option(handle) = &value else {
                unreachable!()
            };
            let pin = handle.clone();
            assert!(ValueArc::ptr_eq(handle, &pin));
            drop(pin);
            let actual = allocation_counter::measure(|| drop(value));
            assert_eq!(actual.count_total, 0);
            assert_eq!(
                actual.count_current,
                -2 * 8192,
                "every native frame and control block deallocates"
            );
        })
        .unwrap();
    worker.join().unwrap();
    let mut value = integer(1);
    for _ in 0..8192 {
        value = OptionValue::from_admitted(ValueType::Integer, Some(value));
    }
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(4));
    let mut workers = Vec::new();
    for _ in 0..4 {
        let value = value.clone();
        let barrier = barrier.clone();
        workers.push(
            std::thread::Builder::new()
                .stack_size(128 * 1024)
                .spawn(move || {
                    barrier.wait();
                    allocation_counter::measure(|| drop(value))
                })
                .unwrap(),
        );
    }
    drop(value);
    let mut released = 0;
    for worker in workers {
        let actual = worker.join().unwrap();
        assert_eq!(actual.count_total, 0);
        released += actual.count_current;
    }
    // Every drainer has returned; all native blocks are physically released.
    assert_eq!(released, -2 * 8192);
}

#[trace("FR-418-AC-9")]
#[test]
fn cardinality_refusal_keeps_the_existing_first_semantic_charge() {
    let _queue_oracle = NATIVE_QUEUE_ORACLE.lock().unwrap();
    let ty = CollectionType::new(
        CollectionKind::Sequence,
        ValueType::Integer,
        Some(CardinalityBound::new(0, 1).unwrap()),
    );
    let mut scope = meter();
    let outcome = form_with_funding(&ty, values(&[1, 2]), &mut scope, &mut permit).unwrap();
    assert!(matches!(
        outcome,
        Outcome::Refused(filament_exact::Refusal::CardinalityOutOfBound { count: 2, .. })
    ));
    assert_eq!(scope.admission_count(), 1);
}

#[trace("FR-418-AC-4", "FR-418-AC-9", "FR-418-AC-11")]
#[test]
fn bag_native_text_copy_preserves_all_real_buffers_and_source_provenance() {
    let _queue_oracle = NATIVE_QUEUE_ORACLE.lock().unwrap();
    use filament_exact::{admit_text, TextPayload, TextProfile, TextProvenance, TextType};
    for length in [0, 1, 31, 129] {
        let text_type = TextType::new(0, 200, TextProfile::BinaryUtf8).unwrap();
        let payload = TextPayload::from_source_literal(
            "x".repeat(length).into_boxed_str(),
            "source spelling".repeat(length).into_boxed_str(),
        );
        let text = admit_text(&payload, &text_type, &mut meter())
            .completed()
            .unwrap();
        let expected_spelling = "source spelling".repeat(length);
        let ty = CollectionType::new(CollectionKind::Bag, ValueType::Text(text_type), None);
        let input = vec![Value::Text(text.clone()), Value::Text(text)];
        let mut native_meter = meter();
        let mut result = None;
        let mut blocks = 0_u64;
        let mut bytes = 0_u64;
        let actual = allocation_counter::measure(|| {
            result = Some(form_with_funding(
                &ty,
                input,
                &mut native_meter,
                &mut |request| {
                    if let ValueFundingRequest::Reserve { bytes: size } = request {
                        if size != 0 {
                            blocks += 1;
                            bytes += u64::try_from(size).unwrap();
                        }
                    }
                    Ok::<_, usize>(())
                },
            ));
        });
        let Value::Collection(result) = result.unwrap().unwrap().completed().unwrap() else {
            panic!("bag")
        };
        for value in result.elements() {
            let Value::Text(text) = value else {
                panic!("text")
            };
            assert_eq!(text.retained_storage(), Some("x".repeat(length).as_str()));
            assert!(
                matches!(text.payload().provenance(), TextProvenance::SourceLiteral(spelling) if spelling.as_ref() == expected_spelling)
            );
        }
        assert_eq!(actual.count_total, blocks, "length {length}");
        assert_eq!(actual.bytes_total, bytes, "length {length}");
    }
}

#[trace("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
#[test]
fn boolean_capture_uses_original_meter_and_actual_native_metadata_permissions() {
    let _queue_oracle = NATIVE_QUEUE_ORACLE.lock().unwrap();
    use filament_exact::{evaluate_boolean_with_funding, BooleanConnective};
    let scope = filament_exact::WorkScope::new(*meter().limits());
    let mut native_meter = scope.meter();
    native_meter.enable_charge_capture(4, 4);
    let mut events = Vec::new();
    assert_eq!(
        evaluate_boolean_with_funding(
            BooleanConnective::Implies(true, false),
            &mut native_meter,
            &mut |request| {
                events.push((request, scope.consumed_work()));
                Ok::<_, usize>(())
            }
        )
        .unwrap()
        .completed(),
        Some(false)
    );
    assert_eq!(native_meter.admission_count(), 1);
    assert!(events
        .iter()
        .any(|(event, _)| matches!(event, ValueFundingRequest::Reserve { .. })));
    for denied in 0..events.len() {
        let original = filament_exact::WorkScope::new(*meter().limits());
        let mut native_meter = original.meter();
        native_meter.enable_charge_capture(4, 4);
        let mut seen = 0;
        let stopped = evaluate_boolean_with_funding(
            BooleanConnective::Implies(true, false),
            &mut native_meter,
            &mut |request| {
                assert_eq!(request, events[seen].0);
                assert_eq!(original.consumed_work(), events[seen].1);
                let at = seen;
                seen += 1;
                if at == denied {
                    Err(at)
                } else {
                    Ok(())
                }
            },
        );
        assert!(matches!(stopped, Err(ValueFundingError::Policy(at)) if at == denied));
        assert_eq!(seen, denied + 1);
        assert_eq!(native_meter.admission_count(), events[denied].1);
    }
}

#[trace("FR-418-AC-2", "FR-418-AC-3", "FR-418-AC-9")]
#[test]
fn formation_keeps_original_consumed_scope_narrowing_and_pre_or_late_cancel() {
    use filament_exact::{Cancel, CancelCause, Charge, ChargePoint, WorkScope};
    let _queue_oracle = NATIVE_QUEUE_ORACLE.lock().unwrap();
    let ty = CollectionType::new(CollectionKind::Set, ValueType::Integer, None);
    let mut limits = *meter().limits();
    limits.work_units = 100;
    let scope = WorkScope::new(limits);
    scope
        .meter()
        .charge(Charge::new(ChargePoint::ModelCandidate).work(Integer::from(7_u64)))
        .unwrap();
    limits.work_units = 12;
    let narrowed = scope.narrow(limits);
    let mut original = narrowed.meter();
    let mut semantic = narrowed.meter();
    let stopped = form_with_funding(&ty, values(&[3, 1, 3]), &mut semantic, &mut |request| {
        if let ValueFundingRequest::Work { units } = request {
            original.charge(Charge::new(ChargePoint::ModelCandidate).work(Integer::from(units)))?;
        }
        Ok::<_, filament_exact::Incomplete>(())
    });
    assert!(
        matches!(stopped, Err(ValueFundingError::Policy(ref error)) if error.limit == 12 && error.consumed == 12)
    );
    assert_eq!(scope.consumed_work(), 12);
    for cancelled_at in [0, 9] {
        let cancel = Cancel::new();
        let mut seen = 0;
        if cancelled_at == 0 {
            cancel.cancel(CancelCause::Deadline);
        }
        let stopped = form_with_funding(&ty, values(&[3, 1, 3]), &mut meter(), &mut |_| {
            if seen == cancelled_at {
                cancel.cancel(CancelCause::Deadline);
            }
            seen += 1;
            if cancel.poll() {
                Err(cancel.cause().unwrap())
            } else {
                Ok(())
            }
        });
        assert!(matches!(
            stopped,
            Err(ValueFundingError::Policy(CancelCause::Deadline))
        ));
        assert_eq!(seen, cancelled_at + 1);
    }
}

#[cfg(feature = "test-support")]
#[trace("FR-418-AC-2", "FR-418-AC-3", "FR-418-AC-9", "FR-418-AC-11")]
#[test]
fn denied_diagnostic_append_keeps_actual_semantic_prefix_and_marks_the_log_incomplete() {
    use filament_exact::{Charge, ChargePoint};
    let _queue_oracle = NATIVE_QUEUE_ORACLE.lock().unwrap();
    let mut native_meter = meter();
    let result = native_meter.charge_with_funding(
        Charge::new(ChargePoint::ModelCandidate),
        &mut |request| {
            if matches!(request, ValueFundingRequest::InitializePayload { .. }) {
                Err("original diagnostic owner")
            } else {
                Ok(())
            }
        },
    );
    assert_eq!(
        result,
        Err(ValueFundingError::Policy("original diagnostic owner"))
    );
    assert_eq!(native_meter.admission_count(), 1);
    assert!(native_meter.admitted_charges().is_empty());
    assert!(native_meter.charge_log_truncated());
    native_meter
        .charge(Charge::new(ChargePoint::ModelCandidate))
        .unwrap();
    assert_eq!(native_meter.admission_count(), 2);
    assert!(
        native_meter.admitted_charges().is_empty(),
        "a later entry cannot create a false complete prefix"
    );
}
