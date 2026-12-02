// SPDX-License-Identifier: AGPL-3.0-or-later
//! Borrowed owner boundaries, including an independent native-block oracle.

use filament_exact::{
    compare_bytes_with_funding, EffectiveId, Integer, IntegerInterval, NodeKey, ObjectId,
    ObjectReference, OriginalDeclarationKey, PathSegment, Rational, RationalDomain, UnionMember,
    UnitId, UniverseId, ValueFundingError, ValueFundingRequest, VariantId,
};
use ix_trace_rs::trace;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::cmp::Ordering;

thread_local! {
    static TRACK: Cell<bool> = const { Cell::new(false) };
    static PERMITTED: Cell<Option<usize>> = const { Cell::new(None) };
    static BLOCKS: Cell<usize> = const { Cell::new(0) };
    static BAD: Cell<bool> = const { Cell::new(false) };
}

struct Observed;

fn observe(bytes: usize) {
    if TRACK.get() {
        BLOCKS.set(BLOCKS.get() + 1);
        if PERMITTED.replace(None) != Some(bytes) {
            BAD.set(true);
        }
    }
}

// SAFETY: this test allocator preserves System's layouts, pointers and return
// values unchanged. Thread-local, allocation-free counters only observe calls;
// they neither allocate recursively nor access the allocation being forwarded.
unsafe impl GlobalAlloc for Observed {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        observe(layout.size());
        // SAFETY: forward the allocator's unchanged valid layout.
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        observe(layout.size());
        // SAFETY: forward the allocator's unchanged valid layout.
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        // SAFETY: forward the original pointer and matching layout.
        unsafe { System.dealloc(pointer, layout) }
    }
    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, bytes: usize) -> *mut u8 {
        observe(bytes);
        // SAFETY: forward the original allocation and valid requested size.
        unsafe { System.realloc(pointer, layout, bytes) }
    }
}

#[global_allocator]
static ALLOCATOR: Observed = Observed;

struct Tracking;
impl Tracking {
    fn start() -> Self {
        PERMITTED.set(None);
        BLOCKS.set(0);
        BAD.set(false);
        TRACK.set(true);
        Self
    }
}
impl Drop for Tracking {
    fn drop(&mut self) {
        TRACK.set(false);
    }
}

fn node(name: &str) -> NodeKey {
    NodeKey::new("p", vec![PathSegment::Text(name.into())], 0).unwrap()
}
fn effective(name: &str) -> EffectiveId {
    EffectiveId::new(None, OriginalDeclarationKey::new("p", name))
}
fn reference(name: &str) -> ObjectReference {
    ObjectReference::new(
        UniverseId::new(node("universe")),
        effective("type"),
        ObjectId::new(name).unwrap(),
    )
}
fn permit(_: ValueFundingRequest) -> Result<(), usize> {
    Ok(())
}

#[trace("FR-418-AC-6")]
#[test]
fn borrowed_identity_owners_preserve_independent_expected_relations() {
    assert_eq!(
        node("a").compare_with_funding(&node("a"), &mut permit),
        Ok(Ordering::Equal)
    );
    assert_eq!(
        node("a").compare_with_funding(&node("b"), &mut permit),
        Ok(Ordering::Less)
    );
    // Effective identity orders owner depth before component bytes.
    let nested = EffectiveId::new(Some(effective("a")), OriginalDeclarationKey::new("p", "a"));
    assert_eq!(
        effective("z").compare_with_funding(&nested, &mut permit),
        Ok(Ordering::Less)
    );
    assert_eq!(
        effective("a").compare_with_funding(&effective("b"), &mut permit),
        Ok(Ordering::Less)
    );
    assert_eq!(
        reference("a").compare_with_funding(&reference("b"), &mut permit),
        Ok(Ordering::Less)
    );
    let a = VariantId::new(node("owner"), "a").unwrap();
    let b = VariantId::new(node("owner"), "b").unwrap();
    assert_eq!(a.compare_with_funding(&b, &mut permit), Ok(Ordering::Less));
    assert_eq!(
        compare_bytes_with_funding(b"a", b"aa", &mut permit),
        Ok(Ordering::Less)
    );
    assert_eq!(
        compare_bytes_with_funding(b"z", b"a", &mut permit),
        Ok(Ordering::Greater)
    );
    let compound = || UnitId::compound(vec![(node("unit"), Integer::from(2_i64))]);
    assert_eq!(
        compound().same_with_funding(&compound(), &mut permit),
        Ok(true)
    );
    assert_eq!(
        compound().same_with_funding(&UnitId::declared(node("unit")), &mut permit),
        Ok(false)
    );
    let member = |name| UnionMember::from_admitted(node("union"), name).unwrap();
    assert_eq!(
        member("a").same_with_funding(&member("a"), &mut permit),
        Ok(true)
    );
    assert_eq!(
        member("a").same_with_funding(&member("b"), &mut permit),
        Ok(false)
    );
}

#[trace("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-6")]
#[test]
fn reference_copy_has_one_prior_permission_for_every_real_native_block() {
    let source = reference("an authored object");
    let mut reservations = 0;
    let tracking = Tracking::start();
    let copied = source
        .try_clone_with_funding(&mut |request| {
            if let ValueFundingRequest::Reserve { bytes } = request {
                if bytes != 0 {
                    reservations += 1;
                    PERMITTED.set(Some(bytes));
                }
            }
            Ok::<_, usize>(())
        })
        .unwrap();
    drop(tracking);
    assert!(
        !BAD.get(),
        "each physical allocation must follow its exact owner request"
    );
    assert_eq!(BLOCKS.get(), reservations);
    assert_eq!(
        reservations, 5,
        "universe box, effective chain, its two strings, object string"
    );
    assert_eq!(copied, source);
    assert_eq!(copied.object().as_str(), "an authored object");
    assert_eq!(copied.universe().root_type(), source.universe().root_type());
}

#[trace("FR-418-AC-2", "FR-418-AC-6")]
#[test]
fn borrowed_operations_stop_at_each_original_sentinel_without_later_events() {
    let source = reference("object");
    let other = reference("object");
    for copying in [false, true] {
        let mut events = 0;
        let mut all = |_| {
            events += 1;
            Ok::<_, usize>(())
        };
        if copying {
            source.try_clone_with_funding(&mut all).unwrap();
        } else {
            source.compare_with_funding(&other, &mut all).unwrap();
        }
        for denied in 0..events {
            let mut seen = 0;
            let mut before = |_| {
                let at = seen;
                seen += 1;
                if at == denied {
                    Err(at)
                } else {
                    Ok(())
                }
            };
            let result = if copying {
                source.try_clone_with_funding(&mut before).map(|_| ())
            } else {
                source.compare_with_funding(&other, &mut before).map(|_| ())
            };
            assert_eq!(result, Err(ValueFundingError::Policy(denied)));
            assert_eq!(seen, denied + 1);
        }
    }
}

#[trace("FR-418-AC-7")]
#[test]
fn borrowed_scalar_domains_preserve_independent_boundary_answers() {
    let interval = IntegerInterval::new(Integer::from(-2_i64), Integer::from(3_i64)).unwrap();
    for value in -3_i64..=4 {
        assert_eq!(
            interval.contains_with_funding(&Integer::from(value), &mut permit),
            Ok((-2..=3).contains(&value))
        );
        assert_eq!(
            interval.contains(&Integer::from(value)),
            (-2..=3).contains(&value)
        );
    }
    let domain = RationalDomain::new(
        interval,
        IntegerInterval::new(Integer::one(), Integer::from(3_i64)).unwrap(),
    )
    .unwrap();
    for (numerator, denominator, expected) in [
        (-2_i64, 3_i64, true),
        (3, 2, true),
        (4, 3, false),
        (1, 4, false),
    ] {
        let value = Rational::new(Integer::from(numerator), Integer::from(denominator)).unwrap();
        assert_eq!(
            domain.contains_with_funding(&value, &mut permit),
            Ok(expected)
        );
        assert_eq!(domain.contains(&value), expected);
    }
}
