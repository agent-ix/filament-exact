// SPDX-License-Identifier: AGPL-3.0-or-later
//! What an aggregate charges for the descriptors it holds, and what decimal
//! retention expands before it refuses.

use crate as filament_exact;
use alloc::{vec, vec::Vec};
use filament_exact::{
    evaluate_decimal, form_collection, from_admitted_map, Bounds, Cancel, CollectionKind,
    CollectionType, Decimal, DecimalOperation, DecimalType, Integer, LimitKind, MapType, Needed,
    OptionValue, Outcome, Rational, RoundingMode, Stop, StorageBudget, StorageClass, Value,
    ValueLimits, ValueType,
};
use ix_trace_rs::trace;

fn bounds(limits: ValueLimits) -> Bounds {
    Bounds::new(limits, Cancel::new())
}

fn ample() -> ValueLimits {
    ValueLimits {
        integer_bits: u64::MAX,
        decimal_digits: u64::MAX,
        scale_expansion: u64::MAX,
        text_input_bytes: u64::MAX,
        text_scalars: u64::MAX,
        normalized_scalars: u64::MAX,
        unit_edges: u64::MAX,
        value_occurrences: u64::MAX,
    }
}

fn storage(bytes: u64) -> StorageBudget {
    StorageBudget::new(StorageClass::Workspace, bytes)
}

/// One owner for every built level: a retained lease keeps its owner alive, so
/// a budget made inside a measured construction would count as live bytes.
fn owner() -> &'static StorageBudget {
    static OWNER: std::sync::OnceLock<StorageBudget> = std::sync::OnceLock::new();
    OWNER.get_or_init(|| storage(u64::MAX))
}

#[derive(Clone, Copy, Debug)]
enum Shape {
    Option,
    Sequence,
    Map,
}

const SHAPES: [Shape; 3] = [Shape::Option, Shape::Sequence, Shape::Map];

/// One level over `child`, declaring `declared` as the child's type.
fn wrap(shape: Shape, declared: &ValueType, child: Value) -> Value {
    let (bounds, storage) = (bounds(ample()), owner());
    let declared = declared.checked_copy(&bounds, storage).unwrap();
    let formed = match shape {
        Shape::Option => {
            OptionValue::construct_admitted(declared, Some(child), &bounds, storage).completed()
        }
        Shape::Sequence => {
            let ty = CollectionType::new(CollectionKind::Sequence, declared, None);
            form_collection(&ty, vec![child], &bounds, storage).completed()
        }
        Shape::Map => {
            let ty = MapType::new(ValueType::Integer, declared, None).unwrap();
            let entries = vec![(Value::Integer(Integer::one()), child)];
            from_admitted_map(ty, entries, &bounds, storage).ok()
        }
    };
    formed.expect("an admitted level")
}

/// The type of a value one level over a child of type `inner`.
fn deeper(shape: Shape, inner: &ValueType) -> ValueType {
    let (bounds, storage) = (bounds(ample()), owner());
    let inner = inner.checked_copy(&bounds, storage).unwrap();
    match shape {
        Shape::Option => ValueType::option(inner, &bounds, storage),
        Shape::Sequence => ValueType::collection(
            CollectionType::new(CollectionKind::Sequence, inner, None),
            &bounds,
            storage,
        ),
        Shape::Map => ValueType::map(
            MapType::new(ValueType::Integer, inner, None).unwrap(),
            &bounds,
            storage,
        ),
    }
    .unwrap()
}

/// A type `depth` levels over `Integer`, sharing no link with any other.
fn separate(shape: Shape, depth: usize) -> ValueType {
    (0..depth).fold(ValueType::Integer, |ty, _| deeper(shape, &ty))
}

/// A value whose levels share their descriptor allocations.
fn shared(shape: Shape, depth: usize) -> Value {
    let mut ty = ValueType::Integer;
    let mut value = Value::Integer(Integer::one());
    for _ in 0..depth {
        value = wrap(shape, &ty, value);
        ty = deeper(shape, &ty);
    }
    value
}

/// A value whose every level declares a separately built child type.
fn built_apart(shape: Shape, depth: usize) -> Value {
    (0..depth).fold(Value::Integer(Integer::one()), |value, level| {
        wrap(shape, &separate(shape, level), value)
    })
}

/// A value that declares a much larger child type than its child holds, as a
/// caller that admits a more specific child type does.
fn declared_wider(shape: Shape, depth: usize) -> Value {
    let child = wrap(shape, &ValueType::Integer, Value::Integer(Integer::one()));
    let declared = separate(shape, depth);
    if let Shape::Sequence = shape {
        let ty = CollectionType::new(CollectionKind::Sequence, declared, None);
        crate::collection::from_admitted(ty, vec![child])
    } else {
        wrap(shape, &declared, child)
    }
}

fn charge(value: &Value) -> u64 {
    let bytes = value
        .checked_retained_bytes(&bounds(ample()), &storage(u64::MAX))
        .unwrap();
    u64::try_from(bytes).unwrap()
}

fn assert_covers_live_bytes(label: &str, shape: Shape, build: impl FnOnce() -> Value) {
    owner();
    let mut built = None;
    let allocation = allocation_counter::measure(|| built = Some(build()));
    let live = u64::try_from(allocation.bytes_current).unwrap();
    let charged = charge(&built.unwrap());
    assert!(
        charged >= live,
        "{label} {shape:?}: charged {charged} B for {live} live B"
    );
}

#[test]
#[trace("TC-970", "FR-418-AC-32")]
fn the_charge_for_shared_nested_descriptors_grows_linearly() {
    for shape in SHAPES {
        let (half, whole) = (charge(&shared(shape, 500)), charge(&shared(shape, 1000)));
        assert!(
            whole * 10 <= half * 21,
            "{shape:?}: {half} B at 500 levels, {whole} B at 1000"
        );
    }
}

#[test]
#[trace("TC-970", "FR-418-AC-32")]
fn the_charge_is_never_below_the_live_bytes() {
    for shape in SHAPES {
        assert_covers_live_bytes("shared", shape, || shared(shape, 64));
        assert_covers_live_bytes("built apart", shape, || built_apart(shape, 40));
        assert_covers_live_bytes("declared wider", shape, || declared_wider(shape, 64));
    }
    assert_covers_live_bytes("absent payload", Shape::Option, || {
        OptionValue::construct_admitted(
            separate(Shape::Option, 64),
            None,
            &bounds(ample()),
            owner(),
        )
        .completed()
        .unwrap()
    });
}

/// Far below the bytes of `10^1_000_000`, so expanding it would stop on
/// storage rather than on the value limit under test.
const SMALL: u64 = 64 * 1024;

fn unit_target(scale: u32) -> DecimalType {
    DecimalType::new(
        Integer::zero(),
        Integer::one(),
        0,
        u64::from(scale),
        RoundingMode::Exact,
    )
    .unwrap()
}

fn stop(limit: LimitKind, bound: u64, needed: u64) -> Stop {
    Stop::ValueLimit {
        limit,
        bound,
        needed: Needed::Exact(needed),
    }
}

#[test]
#[trace("TC-971", "FR-418-AC-33")]
fn a_zero_coefficient_is_placed_at_the_largest_scale_without_expansion() {
    let target = DecimalType::new(
        Integer::zero(),
        Integer::from(10_i64),
        u64::from(u32::MAX),
        u64::from(u32::MAX),
        RoundingMode::Exact,
    )
    .unwrap();
    let zero = Decimal::new(Integer::zero(), 0);
    let bounds = bounds(ample());
    let results = [
        evaluate_decimal(
            DecimalOperation::Round(&zero),
            &target,
            &bounds,
            &storage(SMALL),
        )
        .completed()
        .unwrap(),
        target
            .place(
                &Rational::from_integer(Integer::zero()),
                &bounds,
                &storage(SMALL),
            )
            .unwrap(),
    ];
    for result in results {
        let representation = result.value().representation();
        assert!(representation.coefficient().is_zero());
        assert_eq!(representation.scale(), u32::MAX);
    }
}

#[test]
#[trace("TC-971", "FR-418-AC-33")]
fn a_retention_stop_reports_the_exact_size_without_materializing() {
    let one = Decimal::new(Integer::one(), 0);
    // `floor(1_000_000 * log2 10) + 1`.
    let bits = 3_321_929;
    let limits = ValueLimits {
        integer_bits: bits - 1,
        ..ample()
    };
    let outcome = evaluate_decimal(
        DecimalOperation::Multiply(&one, &one),
        &unit_target(1_000_000),
        &bounds(limits),
        &storage(SMALL),
    );
    assert!(
        matches!(&outcome, Outcome::Stopped(found) if *found == stop(LimitKind::IntegerBits, bits - 1, bits)),
        "{outcome:?}"
    );

    let limits = ValueLimits {
        decimal_digits: 64,
        ..ample()
    };
    let outcome = evaluate_decimal(
        DecimalOperation::Divide(&one, &one),
        &unit_target(u32::MAX),
        &bounds(limits),
        &storage(SMALL),
    );
    assert!(
        matches!(&outcome, Outcome::Stopped(found) if *found == stop(LimitKind::DecimalDigits, 64, 4_294_967_296)),
        "{outcome:?}"
    );
}

#[test]
#[trace("TC-971", "FR-418-AC-33")]
fn retention_bounds_admit_exact_fit_and_refuse_one_under() {
    let one = Decimal::new(Integer::one(), 0);
    let negative = Decimal::new(Integer::from(-1_i64), 0);
    let target = DecimalType::new(
        Integer::from(-1_i64),
        Integer::one(),
        0,
        1000,
        RoundingMode::Exact,
    )
    .unwrap();
    for operation in [
        DecimalOperation::Multiply(&one, &one),
        DecimalOperation::Divide(&one, &one),
        DecimalOperation::Divide(&one, &negative),
    ] {
        let at = |integer_bits| {
            let limits = ValueLimits {
                integer_bits,
                ..ample()
            };
            evaluate_decimal(operation, &target, &bounds(limits), &storage(u64::MAX))
        };
        assert!(at(3322).completed().is_some());
        let under = at(3321);
        assert!(
            matches!(&under, Outcome::Stopped(found) if *found == stop(LimitKind::IntegerBits, 3321, 3322)),
            "{under:?}"
        );
    }

    // A retained coefficient with no lift has a known size.
    let thirty = Decimal::new(Integer::from(30_i64), 0);
    let three = Decimal::new(Integer::from(3_i64), 0);
    let target = DecimalType::new(
        Integer::zero(),
        Integer::from(100_i64),
        0,
        0,
        RoundingMode::Exact,
    )
    .unwrap();
    let limits = ValueLimits {
        integer_bits: 5,
        ..ample()
    };
    let outcome = evaluate_decimal(
        DecimalOperation::Add(&thirty, &three),
        &target,
        &bounds(limits),
        &storage(u64::MAX),
    );
    assert!(
        matches!(&outcome, Outcome::Stopped(found) if *found == stop(LimitKind::IntegerBits, 5, 6)),
        "{outcome:?}"
    );
}
