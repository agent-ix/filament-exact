// SPDX-License-Identifier: AGPL-3.0-or-later
//! Focused budgeted-copy controls for exact composite values (FR-390-AC-10).

use filament_exact::{
    Decimal, DecimalRepresentation, Integer, IntegerDecimalBudget, IntegerReserveError, NodeKey,
    PathSegment, Quantity, Rational, Reservation, ReservationDenied, UnitId,
};
use ix_trace_rs::trace;
use std::prelude::v1::*;

#[derive(Default)]
struct Budget {
    work: Vec<u64>,
    storage: Vec<usize>,
    deny_work_at: Option<usize>,
    deny_storage_at: Option<usize>,
}

impl Reservation for Budget {
    fn reserve(&mut self, bytes: usize) -> Result<(), ReservationDenied> {
        let request = self.storage.len();
        self.storage.push(bytes);
        if self.deny_storage_at == Some(request) {
            Err(ReservationDenied)
        } else {
            Ok(())
        }
    }
    fn poll(&mut self) -> Result<(), ReservationDenied> {
        let request = self.work.len();
        self.work.push(1);
        if self.deny_work_at == Some(request) {
            Err(ReservationDenied)
        } else {
            Ok(())
        }
    }
}

impl IntegerDecimalBudget for Budget {}

fn integer(value: &str) -> Integer {
    value.parse().expect("valid integer")
}

fn key(name: &str, ordinal: u64) -> NodeKey {
    NodeKey::new(
        "composite-copy-test",
        vec![PathSegment::Text(name.into())],
        ordinal,
    )
    .expect("valid node key")
}

fn assert_copy_denials<T>(
    source: T,
    copy: impl Fn(&T, &mut Budget) -> Result<T, IntegerReserveError>,
    equivalent: impl Fn(&T, &T) -> bool,
    expected_storage: &[usize],
) where
    T: Clone + core::fmt::Debug,
{
    let snapshot = source.clone();
    let mut admitted = Budget::default();
    let copied = copy(&source, &mut admitted).expect("all copy work and storage admitted");
    assert!(equivalent(&source, &copied));
    assert!(equivalent(&source, &snapshot));
    assert!(admitted.work.iter().all(|units| *units == 1));
    assert_eq!(admitted.storage, expected_storage);

    for denied in 0..admitted.work.len() {
        let mut budget = Budget {
            deny_work_at: Some(denied),
            ..Budget::default()
        };
        assert!(matches!(
            copy(&source, &mut budget),
            Err(IntegerReserveError::Denied)
        ));
        assert_eq!(budget.work.len(), denied + 1);
        assert!(equivalent(&source, &snapshot));
    }

    for denied in 0..admitted.storage.len() {
        let mut budget = Budget {
            deny_storage_at: Some(denied),
            ..Budget::default()
        };
        assert!(matches!(
            copy(&source, &mut budget),
            Err(IntegerReserveError::Denied)
        ));
        assert_eq!(budget.storage.len(), denied + 1);
        assert!(equivalent(&source, &snapshot));
    }
}

fn same_rational(left: &Rational, right: &Rational) -> bool {
    left.numerator() == right.numerator() && left.denominator() == right.denominator()
}

fn same_decimal(left: &Decimal, right: &Decimal) -> bool {
    left.representation().coefficient() == right.representation().coefficient()
        && left.representation().scale() == right.representation().scale()
        && left.normalized().coefficient() == right.normalized().coefficient()
        && left.normalized().scale() == right.normalized().scale()
}

#[test]
#[trace("FR-390-AC-10")]
fn composite_copies_preserve_parts_and_stop_at_every_budget_denial() {
    let rational = Rational::new(
        integer("340282366920938463463374607431768211507"),
        integer("3402823669209384634633746074317682115071"),
    )
    .expect("nonzero denominator");
    let rational_storage = [
        rational.numerator().copy_footprint().bytes,
        rational.denominator().copy_footprint().bytes,
    ]
    .into_iter()
    .filter(|bytes| *bytes > 0)
    .collect::<Vec<_>>();
    assert_copy_denials(
        rational,
        |value, budget| value.try_clone_with_budget(budget),
        same_rational,
        &rational_storage,
    );

    let decimal = Decimal::from_representation(DecimalRepresentation::new(
        integer("3402823669209384634633746074317682114560"),
        2,
    ));
    assert_eq!(decimal.representation().scale(), 2);
    assert_eq!(decimal.normalized().scale(), 1);
    let decimal_storage = [
        decimal
            .representation()
            .coefficient()
            .copy_footprint()
            .bytes,
        decimal.normalized().coefficient().copy_footprint().bytes,
    ]
    .into_iter()
    .filter(|bytes| *bytes > 0)
    .collect::<Vec<_>>();
    assert_copy_denials(
        decimal,
        |value, budget| value.try_clone_with_budget(budget),
        same_decimal,
        &decimal_storage,
    );

    let compound_unit = UnitId::compound(vec![
        (key("first", 0), Integer::from(2_i64)),
        (
            key("second", 1),
            integer("340282366920938463463374607431768211456"),
        ),
    ]);
    let compound_terms = compound_unit.compound_terms().expect("compound unit");
    let compound_storage = [
        core::mem::size_of_val(compound_terms),
        compound_terms[0].1.copy_footprint().bytes,
        compound_terms[1].1.copy_footprint().bytes,
        crate::StorageBox::<Vec<(NodeKey, Integer)>>::allocation_bytes().unwrap(),
    ]
    .into_iter()
    .filter(|bytes| *bytes > 0)
    .collect::<Vec<_>>();
    assert_copy_denials(
        compound_unit,
        |value, budget| value.try_clone_with_budget(budget),
        |left, right| left == right,
        &compound_storage,
    );

    let declared_unit = UnitId::declared(key("declared", 2));
    assert_copy_denials(
        declared_unit,
        |value, budget| value.try_clone_with_budget(budget),
        |left, right| left == right,
        &[],
    );

    let quantity = Quantity::new(rational_for_quantity(), UnitId::declared(key("q", 3)));
    let quantity_storage = [
        quantity.magnitude().numerator().copy_footprint().bytes,
        quantity.magnitude().denominator().copy_footprint().bytes,
    ]
    .into_iter()
    .filter(|bytes| *bytes > 0)
    .collect::<Vec<_>>();
    assert_copy_denials(
        quantity,
        |value, budget| value.try_clone_with_budget(budget),
        |left, right| {
            same_rational(left.magnitude(), right.magnitude()) && left.unit() == right.unit()
        },
        &quantity_storage,
    );
}

fn rational_for_quantity() -> Rational {
    Rational::new(
        integer("340282366920938463463374607431768211507"),
        Integer::from(3_i64),
    )
    .expect("nonzero denominator")
}
