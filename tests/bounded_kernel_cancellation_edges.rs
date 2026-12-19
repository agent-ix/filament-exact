// SPDX-License-Identifier: AGPL-3.0-or-later
//! Cancellation controls for the newly bounded division, ordering and map routes.
use filament_exact::{
    divide, from_admitted_map, from_admitted_small_ints, order_numbers, planned_equality, Bounds,
    Cancel, CancelCause, CollectionKind, CollectionType, DivisionMember, DivisionProfile, Integer,
    IntegerDomain, MapType, OrderedOperands, OrderingOperator, Outcome, Rational, Stop,
    StorageBudget, StorageClass, Value, ValueLimits, ValueType,
};
use ix_trace_rs::trace;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, Instant};

fn limits() -> ValueLimits {
    ValueLimits {
        integer_bits: 8192,
        decimal_digits: 4096,
        scale_expansion: 4096,
        text_input_bytes: 16384,
        text_scalars: 8192,
        normalized_scalars: 8192,
        unit_edges: 1024,
        value_occurrences: 8192,
    }
}

fn storage() -> StorageBudget {
    StorageBudget::new(StorageClass::Workspace, 16 * 1024 * 1024)
}

fn cancelling(after: usize, cause: CancelCause) -> (Bounds, Arc<Mutex<Option<Cancel>>>) {
    let slot = Arc::new(Mutex::new(None::<Cancel>));
    let weak = Arc::downgrade(&slot);
    let count = AtomicUsize::new(0);
    let cancel = Cancel::observing(move || {
        if count.fetch_add(1, Ordering::Relaxed) == after {
            weak.upgrade()
                .unwrap()
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .cancel(cause);
        }
    });
    *slot.lock().unwrap() = Some(cancel.clone());
    (Bounds::new(limits(), cancel), slot)
}

fn integer(value: i64) -> Value {
    Value::Integer(Integer::from(value))
}

fn map_entries() -> Vec<(Value, Value)> {
    (0..2048).rev().map(|n| (integer(n), integer(n))).collect()
}

fn map_type() -> MapType {
    MapType::new(ValueType::Integer, ValueType::Integer, None).unwrap()
}

fn set_type() -> CollectionType {
    CollectionType::new(CollectionKind::Set, ValueType::Integer, None)
}

#[test]
#[trace("TC-969", "FR-421-AC-1", "FR-421-AC-2")]
fn cancellation_in_the_new_bounded_routes_releases_storage() {
    let large: Integer = "1234567890".repeat(200).parse().unwrap();
    let divisor: Integer = "9876543210".repeat(100).parse().unwrap();
    let ratio = Rational::new(large.clone(), Integer::from(7_i64)).unwrap();
    let other = Rational::new(divisor.clone(), Integer::from(11_i64)).unwrap();
    let input: Vec<i64> = (0..2048).rev().collect();
    let value = filament_exact::form(
        &CollectionType::new(CollectionKind::Sequence, ValueType::Integer, None),
        input.iter().copied().map(integer).collect(),
        &Bounds::new(limits(), Cancel::new()),
        &storage(),
    )
    .completed()
    .unwrap();
    let owner = storage();
    for cause in [CancelCause::Requested, CancelCause::Deadline] {
        let (bounds, _handle) = cancelling(50, cause);
        assert_eq!(
            divide(
                DivisionProfile::Floor,
                DivisionMember::Quotient,
                &large,
                &divisor,
                &IntegerDomain::Mathematical,
                &bounds,
                &owner
            ),
            Outcome::Stopped(Stop::Cancelled { cause })
        );
        assert_eq!(owner.live(), 0);
        let (bounds, _handle) = cancelling(50, cause);
        assert_eq!(
            order_numbers(
                OrderingOperator::Greater,
                OrderedOperands::Rationals(&ratio, &other),
                &bounds,
                &owner
            ),
            Outcome::Stopped(Stop::Cancelled { cause })
        );
        assert_eq!(owner.live(), 0);
        let (bounds, _handle) = cancelling(16000, cause);
        assert_eq!(
            from_admitted_map(map_type(), map_entries(), &bounds, &owner).unwrap_err(),
            Stop::Cancelled { cause }
        );
        assert_eq!(owner.live(), 0);
        let (bounds, _handle) = cancelling(16000, cause);
        assert!(
            matches!(from_admitted_small_ints(set_type(), &input, &bounds, &owner).unwrap(), Outcome::Stopped(Stop::Cancelled { cause: actual }) if actual == cause)
        );
        assert_eq!(owner.live(), 0);
        let (bounds, _handle) = cancelling(50, cause);
        assert_eq!(
            planned_equality(&value, &value, &bounds, &owner),
            Outcome::Stopped(Stop::Cancelled { cause })
        );
        assert_eq!(owner.live(), 0);
    }
}

fn measure(name: &str, run: impl FnOnce(&Bounds, &StorageBudget)) {
    let timing = Arc::new(Mutex::new((Instant::now(), Duration::ZERO, 0_u64)));
    let observer = Arc::clone(&timing);
    let cancel = Cancel::observing(move || {
        let now = Instant::now();
        let mut timing = observer.lock().unwrap();
        timing.1 = timing.1.max(now.duration_since(timing.0));
        timing.0 = now;
        timing.2 += 1;
    });
    let owner = storage();
    let bounds = Bounds::new(limits(), cancel);
    timing.lock().unwrap().0 = Instant::now();
    run(&bounds, &owner);
    let now = Instant::now();
    let timing = timing.lock().unwrap();
    let max = timing.1.max(now.duration_since(timing.0));
    assert!(timing.2 > 1);
    assert_eq!(owner.live(), 0);
    println!(
        "fixture {name}: polls={} max_gap_ns={}",
        timing.2,
        max.as_nanos()
    );
}

#[test]
#[trace("TC-969", "FR-421-AC-3")]
fn poll_gap_on_new_routes_at_explicit_fixture_limits() {
    let large: Integer = "1234567890".repeat(200).parse().unwrap();
    let divisor: Integer = "9876543210".repeat(100).parse().unwrap();
    let ratio = Rational::new(large.clone(), Integer::from(7_i64)).unwrap();
    let other = Rational::new(divisor.clone(), Integer::from(11_i64)).unwrap();
    measure("division", |bounds, owner| {
        assert!(divide(
            DivisionProfile::Floor,
            DivisionMember::Quotient,
            &large,
            &divisor,
            &IntegerDomain::Mathematical,
            bounds,
            owner
        )
        .completed()
        .is_some());
    });
    measure("rational ordering", |bounds, owner| {
        assert!(order_numbers(
            OrderingOperator::Greater,
            OrderedOperands::Rationals(&ratio, &other),
            bounds,
            owner
        )
        .completed()
        .is_some());
    });
    let entries = map_entries();
    measure("map grouping", |bounds, owner| {
        assert!(from_admitted_map(map_type(), entries, bounds, owner).is_ok());
    });
    let input: Vec<i64> = (0..2048).rev().collect();
    measure("small integer grouping", |bounds, owner| {
        assert!(from_admitted_small_ints(set_type(), &input, bounds, owner)
            .unwrap()
            .completed()
            .is_some());
    });
    let value = filament_exact::form(
        &CollectionType::new(CollectionKind::Sequence, ValueType::Integer, None),
        input.iter().copied().map(integer).collect(),
        &Bounds::new(limits(), Cancel::new()),
        &storage(),
    )
    .completed()
    .unwrap();
    measure("equality prewalk", |bounds, owner| {
        assert_eq!(
            planned_equality(&value, &value, bounds, owner),
            Outcome::Completed(true)
        );
    });
}
