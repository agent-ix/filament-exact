// SPDX-License-Identifier: AGPL-3.0-or-later
//! An owned copy of a borrowed value on the shared accounting cursor.
//!
//! The schedule counts are derived by hand from the plan: a copy is bulk when
//! it writes more than 256 updates or more than 512 bytes (both inclusive for
//! the ordinary treatment), and a bulk copy pays one W per started 512 bytes
//! (capacity blocks) then one W per started 256 updates (compute blocks). An
//! update is one base-2^32 limb or one byte written.
//!
//! * a string or byte payload of `n` bytes is `n` bytes and `n` updates: 256
//!   is ordinary (1 grant), 257 and 512 are 1 capacity + 2 compute blocks (3
//!   W), 513 is 2 + 3 (5 W), 100,000 is 196 + 391 (587 W);
//! * an integer of `L` limbs written is `4 L` bytes and `L` updates: `2^4095`
//!   is 128 limbs, 512 bytes, ordinary; `2^4096` is 129 limbs, 516 bytes, 2
//!   capacity + 1 compute block (3 W); `2^8192` is 257 limbs, 1,028 bytes,
//!   3 + 2 (5 W);
//! * an inline integer, a Boolean, a float and every shared composite node
//!   write no heap.

use std::cell::RefCell;

use filament_exact::accounting_v2::{
    AdmissionResult, BulkPhase, Counter, Cursor, EventDescriptor, EventKind, EventLocus,
    InvalidRequest, PreflightStop, SelectedAccount,
};
use filament_exact::{
    admit_text, copy_decimal_v2, copy_decimal_v2_schedule, copy_decimal_v2_with_funding,
    copy_rational_v2, copy_rational_v2_schedule, copy_rational_v2_with_funding, copy_value_v2,
    copy_value_v2_schedule, copy_value_v2_with_funding, Cancel, CancelCause, CollectionKind,
    CollectionType, Decimal, DecimalRepresentation, EffectiveId, EnumMember, FieldValue, IeeeValue,
    Integer, LimitKind, Meter, NodeKey, ObjectId, ObjectReference, OptionValue,
    OriginalDeclarationKey, PathSegment, PopulationId, Quantity, Rational, Reservation,
    ReservationDenied, ScalarLimits, TextPayload, TextProfile, TextType, Timestamp, UnitId,
    UniverseId, Uuid, V2Funded, Value, ValueArc, ValueCopyV2Error, ValueCopyV2Schedule,
    ValueFundingRequest, ValueType, VariantId,
};
use ix_trace_rs::trace;

fn event(kind: EventKind, ordinal: u64, block: Option<u64>) -> EventDescriptor {
    EventDescriptor {
        kind,
        stream_ordinal: ordinal,
        phase_block: block,
        locus: EventLocus::RoutePosition {
            route: 11,
            ordinal: 0,
        },
    }
}

/// The owner's next event: its own retention at `ordinal`.
fn owner(ordinal: u64) -> EventDescriptor {
    event(EventKind::ResultRetention, ordinal, None)
}

fn start() -> EventDescriptor {
    event(EventKind::Span, 0, None)
}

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

fn consumed(cursor: &Cursor<'_>, kind: LimitKind) -> u64 {
    cursor.snapshot().consumed(kind).expect("counter")
}

fn node(name: &str) -> NodeKey {
    NodeKey::new("copy-test", vec![PathSegment::Text(name.into())], 0).expect("node key")
}

fn integer(value: i64) -> Value {
    Value::Integer(Integer::from(value))
}

fn two_to(power: u64) -> Value {
    Value::Integer(Integer::one().shifted_left(power))
}

fn string(length: usize) -> Value {
    Value::String("x".repeat(length))
}

fn bytes(length: usize) -> Value {
    Value::Bytes(vec![0xAB; length])
}

fn composite(children: Vec<Value>) -> Value {
    let slots = children
        .into_iter()
        .map(FieldValue::Present)
        .collect::<Vec<_>>()
        .into_boxed_slice();
    filament_exact::from_admitted_slots(node("composite"), slots)
}

fn text(value: &str) -> Value {
    let text_type = TextType::new(0, 100_000, TextProfile::UnicodeScalars).expect("bounds");
    let mut meter = Meter::new(limits());
    let admitted = admit_text(
        &TextPayload::from_source_literal(value, format!("\"{value}\"")),
        &text_type,
        &mut meter,
    )
    .completed()
    .expect("admitted text");
    Value::Text(admitted)
}

fn unit() -> UnitId {
    UnitId::declared(node("unit"))
}

fn schedule(value: &Value) -> ValueCopyV2Schedule {
    copy_value_v2_schedule(value).expect("schedule")
}

/// What one run of the funded copy did.
struct Run {
    result: Result<Value, V2Funded<&'static str, ValueCopyV2Error>>,
    requests: Vec<ValueFundingRequest>,
    /// The ordinals `pending_for` was called with.
    asked: Vec<u64>,
    account: SelectedAccount,
}

#[derive(Default)]
struct Script {
    limits: Option<ScalarLimits>,
    /// Refuse the request at this index.
    refuse_at: Option<usize>,
    /// Request cancellation while admitting the request at this index.
    cancel_at: Option<usize>,
    /// Cancel before the call.
    cancelled: bool,
    first: Option<EventDescriptor>,
}

fn run(value: &Value, script: &Script) -> Run {
    let cancel = Cancel::new();
    let mut account = SelectedAccount::new(
        script.limits.unwrap_or_else(limits),
        script.first.clone().unwrap_or_else(start),
    )
    .expect("account")
    .with_cancel(cancel.clone());
    if script.cancelled {
        cancel.cancel(CancelCause::Requested);
    }
    let requests = RefCell::new(Vec::new());
    let asked = RefCell::new(Vec::new());
    let result = {
        let mut cursor = account.cursor();
        let mut before = |request: ValueFundingRequest| {
            let index = requests.borrow().len();
            requests.borrow_mut().push(request);
            if script.cancel_at == Some(index) {
                cancel.cancel(CancelCause::Requested);
            }
            if script.refuse_at == Some(index) {
                Err("refused")
            } else {
                Ok(())
            }
        };
        copy_value_v2_with_funding(
            value,
            &mut cursor,
            |ordinal| {
                asked.borrow_mut().push(ordinal);
                owner(ordinal)
            },
            &mut before,
        )
    };
    Run {
        result,
        requests: requests.into_inner(),
        asked: asked.into_inner(),
        account,
    }
}

fn completed(run: &mut Run) -> Value {
    run.result.clone().expect("copy completed")
}

fn accounting(run: &Run) -> &ValueCopyV2Error {
    match &run.result {
        Err(V2Funded::Accounting(error)) => error,
        other => panic!("expected an accounting stop, got {other:?}"),
    }
}

/// Every counter an operation that retains nothing must leave at its start.
fn nothing_retained(run: &mut Run) {
    let cursor = run.account.cursor();
    assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 0);
    assert_eq!(consumed(&cursor, LimitKind::ProjectionBytes), 0);
}

/// The values of the equality test: every variant that has a constructor.
fn every_variant() -> Vec<(&'static str, Value)> {
    let rational = Rational::new(Integer::from(3_i64), Integer::from(4_i64)).unwrap();
    let wide = Integer::one().shifted_left(200);
    let reference = |name: &str| {
        Value::Reference(ObjectReference::new(
            UniverseId::new(node("universe")),
            EffectiveId::new(None, OriginalDeclarationKey::new("test", "7")),
            ObjectId::new(name).unwrap(),
        ))
    };
    let sequence = CollectionType::new(CollectionKind::Sequence, ValueType::Integer, None);
    let map_type = filament_exact::MapType::new(ValueType::Integer, ValueType::Integer, None)
        .expect("leaf key");
    let union_member = filament_exact::UnionMember::from_admitted(node("shape"), "Circle").unwrap();
    #[allow(unused_mut)]
    let mut variants = vec![
        ("unavailable", Value::unavailable_sequence_occurrence()),
        ("boolean", Value::Boolean(true)),
        ("integer small", integer(-7)),
        ("integer 128-bit", Value::Integer(Integer::from(i128::MIN))),
        ("integer wide", Value::Integer(wide.clone())),
        ("integer wide negative", Value::Integer(wide.neg())),
        ("rational", Value::Rational(rational.clone())),
        (
            "rational wide",
            Value::Rational(
                Rational::new(
                    Integer::one().shifted_left(300).add(&Integer::one()),
                    Integer::one().shifted_left(150),
                )
                .unwrap(),
            ),
        ),
        (
            "decimal",
            Value::Decimal(Decimal::from_representation(DecimalRepresentation::new(
                Integer::from(12_300_i64),
                2,
            ))),
        ),
        (
            "decimal wide",
            Value::Decimal(Decimal::from_representation(DecimalRepresentation::new(
                Integer::one().shifted_left(260),
                5,
            ))),
        ),
        ("float32", Value::Float(IeeeValue::binary32(0x3fc0_0000))),
        (
            "float64",
            Value::Float(IeeeValue::binary64(0x7ff8_0000_0000_0001)),
        ),
        ("quantity", Value::Quantity(Quantity::new(rational, unit()))),
        ("text", text("h\u{e9}llo")),
        ("string", Value::String(String::from("caf\u{e9}"))),
        ("string empty", Value::String(String::new())),
        ("bytes", Value::Bytes(vec![0, 1, 2, 255])),
        ("bytes empty", Value::Bytes(Vec::new())),
        (
            "uuid",
            Value::Uuid(Uuid::from_canonical_text("123e4567-e89b-12d3-a456-426614174000").unwrap()),
        ),
        (
            "timestamp",
            Value::Timestamp(Timestamp::from_canonical_text("-1234567890123456789").unwrap()),
        ),
        (
            "enum",
            Value::Enum(EnumMember::new(
                VariantId::new(node("enum"), "Second").unwrap(),
                1,
            )),
        ),
        (
            "population",
            Value::Population(PopulationId::new(node("pop"))),
        ),
        ("reference", reference("object-1")),
        ("option none", OptionValue::none(ValueType::Integer)),
        (
            "option some",
            OptionValue::present(ValueType::Integer, integer(5)).unwrap(),
        ),
        (
            "record or tuple",
            composite(vec![integer(1), string(3), composite(vec![integer(2)])]),
        ),
        (
            "union",
            filament_exact::UnionValue::from_admitted(union_member, vec![integer(8), integer(9)]),
        ),
        (
            "collection",
            filament_exact::from_admitted(sequence, vec![integer(1), integer(1), integer(2)]),
        ),
        (
            "map",
            filament_exact::from_admitted_map(
                map_type,
                vec![(integer(1), string(2)), (integer(2), string(3))],
            )
            .unwrap(),
        ),
        ("nested collection in record", {
            let inner = filament_exact::from_admitted(
                CollectionType::new(CollectionKind::Sequence, ValueType::Integer, None),
                vec![integer(4), integer(5)],
            );
            composite(vec![inner, bytes(3)])
        }),
    ];
    #[cfg(feature = "json-object")]
    {
        variants.push((
            "json object",
            Value::JsonObject(
                filament_exact::JsonObject::from_json_text(r#"{"b":[1,2],"a":"\u00e9"}"#).unwrap(),
            ),
        ));
        let place = "place/v2/5b22736f75726365222c2261222c2269222c2269783a2f2f692f63616c6c73225d/22632f6422/5b22736f75726365222c2261222c2269222c2269783a2f2f692f43225d/5b5b226669656c64222c5b22736f75726365222c2261222c2269222c2269783a2f2f692f43225d2c2269783a2f2f692f432f78222c5b22636c6f636b225d5d5d/5b5d";
        variants.push((
            "clock reference",
            Value::ClockReference(
                filament_exact::ClockPlaceReference::new(
                    UniverseId::new(node("universe")),
                    place,
                    &mut Permit,
                )
                .unwrap(),
            ),
        ));
    }
    variants
}

struct Permit;

impl Reservation for Permit {
    fn reserve(&mut self, _bytes: usize) -> Result<(), ReservationDenied> {
        Ok(())
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn the_schedule_is_hand_pinned_for_each_payload_class() {
    let expect = |value: &Value, fields: [u64; 8]| {
        let [occurrences, bits, text_bytes, scalars, heap, updates, capacity, compute] = fields;
        assert_eq!(
            schedule(value),
            ValueCopyV2Schedule {
                value_occurrences: occurrences,
                integer_bits: bits,
                text_input_bytes: text_bytes,
                text_scalars: scalars,
                heap_bytes: heap,
                updates,
                capacity_blocks: capacity,
                compute_blocks: compute,
            },
            "{value:?}"
        );
    };
    // [occ, bits, text bytes, scalars, heap, updates, capacity, compute].
    expect(
        &Value::unavailable_sequence_occurrence(),
        [0, 0, 0, 0, 0, 0, 0, 0],
    );
    expect(&Value::Boolean(false), [1, 0, 0, 0, 0, 0, 0, 0]);
    expect(
        &Value::Float(IeeeValue::binary64(1)),
        [1, 0, 0, 0, 0, 0, 0, 0],
    );
    // An inline integer writes one limb of update and no heap; zero has one bit.
    expect(&integer(7), [1, 3, 0, 0, 0, 1, 0, 0]);
    expect(&integer(0), [1, 1, 0, 0, 0, 1, 0, 0]);
    // 2^4095: 4,096 bits, 128 limbs, 512 bytes; 2^4096: 129 limbs, 516 bytes.
    expect(&two_to(4095), [1, 4096, 0, 0, 512, 128, 0, 0]);
    expect(&two_to(4096), [1, 4097, 0, 0, 516, 129, 2, 1]);
    expect(&two_to(8191), [1, 8192, 0, 0, 1024, 256, 2, 1]);
    expect(&two_to(8192), [1, 8193, 0, 0, 1028, 257, 3, 2]);
    // 3/4: widest part 3 bits, one limb each.
    let ratio = Rational::new(Integer::from(3_i64), Integer::from(4_i64)).unwrap();
    expect(&Value::Rational(ratio), [1, 3, 0, 0, 0, 2, 0, 0]);
    // 12300 at scale 2 normalizes to 123 at scale 0: 14 and 7 bits, a limb each.
    let decimal =
        Decimal::from_representation(DecimalRepresentation::new(Integer::from(12_300_i64), 2));
    expect(&Value::Decimal(decimal), [1, 14, 0, 0, 0, 2, 0, 0]);
    for (length, capacity, compute) in [
        (0, 0, 0),
        (1, 0, 0),
        (256, 0, 0),
        (257, 1, 2),
        (512, 1, 2),
        (513, 2, 3),
        (100_000, 196, 391),
    ] {
        let heap = length as u64;
        let bytes_expected = [1, 0, heap, 0, heap, heap, capacity, compute];
        expect(&string(length), bytes_expected);
        expect(&bytes(length), bytes_expected);
    }
    // A record of three children is a shared node: occ is 1 + 3 and nothing is
    // written, however large the children.
    expect(
        &composite(vec![string(100_000), two_to(9000), bytes(7)]),
        [4, 0, 0, 0, 0, 0, 0, 0],
    );
}

#[test]
#[trace("FR-418-AC-2")]
fn text_and_quantity_plans_follow_their_stored_parts() {
    let hello = text("hello");
    let Value::Text(inner) = &hello else {
        unreachable!()
    };
    // Payload "hello" (5), spelling "\"hello\"" (7) and the retained sequence.
    let retained = inner.retained_storage().map_or(0, str::len) as u64;
    let planned = schedule(&hello);
    assert_eq!(planned.text_scalars, 5);
    assert_eq!(planned.heap_bytes, 12 + retained);
    assert_eq!(planned.text_input_bytes, 7.max(retained));
    assert_eq!(planned.updates, planned.heap_bytes);
    assert_eq!(planned.value_occurrences, 1);

    // A quantity is its magnitude's limbs plus the heap its unit's copy
    // writes. A declared unit is one node shared by reference count, so it
    // writes none however long its path.
    let ratio = Rational::new(Integer::from(3_i64), Integer::from(4_i64)).unwrap();
    let quantity = Value::Quantity(Quantity::new(ratio, unit()));
    let planned = schedule(&quantity);
    assert_eq!(planned.integer_bits, 3);
    assert_eq!((planned.heap_bytes, planned.updates), (0, 2));
}

/// A node whose path is `length` bytes long.
fn long_node(length: usize) -> NodeKey {
    node(&"p".repeat(length))
}

/// The bytes of the `Reserve` requests of a copy.
fn reserved_bytes(requests: &[ValueFundingRequest]) -> u64 {
    requests
        .iter()
        .filter_map(|request| match request {
            ValueFundingRequest::Reserve { bytes } => Some(*bytes as u64),
            _ => None,
        })
        .sum()
}

#[test]
#[trace("FR-418-AC-2")]
fn identity_nodes_shared_by_reference_count_are_not_planned_as_written_payload() {
    // A population holds one node, shared by reference count: nothing is
    // written, so a 600-byte path plans no heap, is ordinary and the copy asks
    // only the root's Work.
    let population = Value::Population(PopulationId::new(long_node(600)));
    let planned = schedule(&population);
    assert_eq!((planned.heap_bytes, planned.updates), (0, 0));
    assert!(!planned.is_bulk());
    assert_eq!(planned.work_grants(), 0);
    let copied = run(&population, &Script::default());
    assert_eq!(copied.requests, [ValueFundingRequest::Work { units: 1 }]);

    // An enum member writes its case name; the owner node is shared.
    let member = Value::Enum(EnumMember::new(
        VariantId::new(long_node(600), "Second").unwrap(),
        1,
    ));
    let planned = schedule(&member);
    assert_eq!((planned.heap_bytes, planned.updates), (6, 6));
    let copied = run(&member, &Script::default());
    assert_eq!(reserved_bytes(&copied.requests), planned.heap_bytes);

    // A declared unit is shared: the quantity writes only its magnitude.
    let ratio = Rational::new(Integer::from(3_i64), Integer::from(4_i64)).unwrap();
    let quantity = Value::Quantity(Quantity::new(
        ratio.clone(),
        UnitId::declared(long_node(600)),
    ));
    assert_eq!(schedule(&quantity).heap_bytes, 0);

    // A compound unit writes its term array and each exponent's storage and
    // nothing of its nodes.
    let compound = UnitId::compound(vec![
        (long_node(600), Integer::from(2_i64)),
        (node("second"), Integer::from(-1_i64)),
    ]);
    let quantity = Value::Quantity(Quantity::new(ratio, compound));
    let planned = schedule(&quantity);
    let terms = 2 * std::mem::size_of::<(NodeKey, Integer)>() as u64;
    assert_eq!((planned.heap_bytes, planned.updates), (terms, terms + 2));
    let copied = run(&quantity, &Script::default());
    assert_eq!(reserved_bytes(&copied.requests), planned.heap_bytes);

    // A reference writes its universe's new box, the chain of its object type
    // and the object's text; the universe's node is shared.
    let reference = Value::Reference(ObjectReference::new(
        UniverseId::new(long_node(600)),
        EffectiveId::new(None, OriginalDeclarationKey::new("test", "7")),
        ObjectId::new("object-1").unwrap(),
    ));
    let planned = schedule(&reference);
    let boxed = std::mem::size_of::<NodeKey>() as u64;
    let chain = std::mem::size_of::<OriginalDeclarationKey>() as u64 + "test".len() as u64 + 1;
    assert_eq!(planned.heap_bytes, boxed + chain + "object-1".len() as u64);
    let copied = run(&reference, &Script::default());
    assert_eq!(reserved_bytes(&copied.requests), planned.heap_bytes);
}

#[test]
#[trace("FR-418-AC-2")]
fn the_copy_equals_the_source_for_every_variant_and_follows_the_request_contract() {
    for (name, value) in every_variant() {
        let mut copied = run(&value, &Script::default());
        let copy = completed(&mut copied);
        assert_eq!(format!("{copy:?}"), format!("{value:?}"), "{name}");
        assert_eq!(
            copied.requests.first(),
            Some(&ValueFundingRequest::Work { units: 1 }),
            "{name}: the root asks one Work first"
        );
        // One native copy of exactly the planned heap: the Reserve requests of
        // a heap-free source are absent.
        let planned = schedule(&value);
        let reserved: usize = copied
            .requests
            .iter()
            .filter_map(|request| match request {
                ValueFundingRequest::Reserve { bytes } => Some(*bytes),
                _ => None,
            })
            .sum();
        if matches!(
            name,
            "string" | "bytes" | "integer wide" | "integer wide negative"
        ) {
            assert_eq!(reserved as u64, planned.heap_bytes, "{name}");
        }
        nothing_retained(&mut copied);
        let cursor = copied.account.cursor();
        assert_eq!(
            consumed(&cursor, LimitKind::ValueOccurrences),
            planned.value_occurrences,
            "{name}"
        );
        assert_eq!(cursor.pending().stream_ordinal, planned.grants(), "{name}");
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn scalar_copies_compare_equal_by_type_and_the_thin_wrapper_agrees() {
    let cases = [
        integer(123),
        two_to(500),
        string(40),
        bytes(40),
        Value::Rational(Rational::new(Integer::from(5_i64), Integer::from(9_i64)).unwrap()),
    ];
    for source in cases {
        let mut account = SelectedAccount::new(limits(), start()).unwrap();
        let mut cursor = account.cursor();
        let grants = schedule(&source).grants();
        let copy = copy_value_v2(&source, &mut cursor, owner_at(grants), &mut Permit).unwrap();
        match (&source, &copy) {
            (Value::Integer(left), Value::Integer(right)) => assert_eq!(left, right),
            (Value::Rational(left), Value::Rational(right)) => assert_eq!(left, right),
            (Value::String(left), Value::String(right)) => assert_eq!(left, right),
            (Value::Bytes(left), Value::Bytes(right)) => assert_eq!(left, right),
            _ => panic!("the variant changed"),
        }
        assert_eq!(cursor.pending(), &owner(grants));
    }
}

fn owner_at(expected: u64) -> impl FnMut(u64) -> EventDescriptor {
    move |ordinal| {
        assert_eq!(ordinal, expected);
        owner(ordinal)
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn a_heap_payload_shares_no_allocation_and_a_shared_node_is_shared() {
    let source = Value::String("shared?".repeat(20));
    let mut copied = run(&source, &Script::default());
    let (Value::String(left), Value::String(right)) = (&source, &completed(&mut copied)) else {
        panic!("string")
    };
    assert_eq!(left, right);
    assert_ne!(left.as_ptr(), right.as_ptr());

    let source = bytes(64);
    let mut copied = run(&source, &Script::default());
    let (Value::Bytes(left), Value::Bytes(right)) = (&source, &completed(&mut copied)) else {
        panic!("bytes")
    };
    assert_eq!(left, right);
    assert_ne!(left.as_ptr(), right.as_ptr());

    // A node is immutable and shared behind its ValueArc: the copy is one more
    // reference with no walk of the children.
    let source = composite(vec![string(1000), integer(3)]);
    let mut copied = run(&source, &Script::default());
    let (Value::Composite(left), Value::Composite(right)) = (&source, &completed(&mut copied))
    else {
        panic!("composite")
    };
    assert!(ValueArc::ptr_eq(left, right));
    assert_eq!(copied.requests, [ValueFundingRequest::Work { units: 1 }]);
}

#[test]
#[trace("FR-418-AC-2")]
fn the_native_request_sequences_are_hand_pinned() {
    use ValueFundingRequest::{InitializeInteger, InitializePayload, Reserve, Work};
    let kept = filament_exact::ValueRetention::Kept;
    let requests = |value: &Value| run(value, &Script::default()).requests;

    assert_eq!(requests(&Value::Boolean(true)), [Work { units: 1 }]);
    // The root, then the integer copier: its limb work and initialization.
    assert_eq!(
        requests(&integer(7)),
        [
            Work { units: 1 },
            Work { units: 1 },
            InitializeInteger {
                previous_limbs32: 0,
                initialized_limbs32: 1
            }
        ]
    );
    // The root, the payload initialization, the empty-vector reserve's work, the
    // one block, then the bytes in slices of at most 256: 256 + 44.
    assert_eq!(
        requests(&bytes(300)),
        [
            Work { units: 1 },
            InitializePayload {
                retention: kept,
                initialized_bytes: 300
            },
            Work { units: 0 },
            Reserve { bytes: 300 },
            Work { units: 256 },
            Work { units: 44 },
        ]
    );
    // A string: the root, the payload, the one block, then 256 + 44 bytes.
    assert_eq!(
        requests(&string(300)),
        [
            Work { units: 1 },
            InitializePayload {
                retention: kept,
                initialized_bytes: 300
            },
            Reserve { bytes: 300 },
            Work { units: 256 },
            Work { units: 44 },
        ]
    );
    // 128 limbs (one slice): the root, the one block, then the slice's work and
    // initialization.
    assert_eq!(
        requests(&two_to(4095)),
        [
            Work { units: 1 },
            Reserve { bytes: 512 },
            Work { units: 128 },
            InitializeInteger {
                previous_limbs32: 0,
                initialized_limbs32: 128
            },
        ]
    );
    // 300 limbs: the block once, then 256 + 44 limbs, each slice initializing
    // after the limbs already written.
    assert_eq!(
        requests(&two_to(300 * 32 - 1)),
        [
            Work { units: 1 },
            Reserve { bytes: 1200 },
            Work { units: 256 },
            InitializeInteger {
                previous_limbs32: 0,
                initialized_limbs32: 256
            },
            Work { units: 44 },
            InitializeInteger {
                previous_limbs32: 256,
                initialized_limbs32: 44
            },
        ]
    );
}

#[test]
#[trace("FR-418-AC-2")]
fn an_ordinary_copy_makes_one_size_grant_with_no_work_and_no_result() {
    let source = integer(7);
    let mut copied = run(&source, &Script::default());
    completed(&mut copied);
    assert_eq!(copied.asked, [1]);
    let cursor = copied.account.cursor();
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 0);
    assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 0);
    assert_eq!(consumed(&cursor, LimitKind::ProjectionBytes), 0);
    assert_eq!(consumed(&cursor, LimitKind::IntegerBits), 3);
    assert_eq!(consumed(&cursor, LimitKind::ValueOccurrences), 1);
    assert_eq!(cursor.pending(), &owner(1));
    assert_eq!(schedule(&source).first_event(), EventKind::ScalarSize);
}

#[test]
#[trace("FR-418-AC-2")]
fn a_bulk_copy_pays_capacity_then_compute_blocks_at_the_pending_ordinal() {
    let source = bytes(300);
    let planned = schedule(&source);
    assert_eq!((planned.capacity_blocks, planned.compute_blocks), (1, 2));
    assert_eq!(planned.work_grants(), 3);
    assert_eq!(planned.grants(), 3);
    assert_eq!(
        planned.first_event(),
        EventKind::BulkCapacity(BulkPhase::ValueCopyCapacity)
    );

    // W grants 0..=3 admit that many blocks; the denied block is the next one.
    let expected = [
        (EventKind::BulkCapacity(BulkPhase::ValueCopyCapacity), 0),
        (EventKind::BulkCompute(BulkPhase::ValueCopy), 0),
        (EventKind::BulkCompute(BulkPhase::ValueCopy), 1),
    ];
    for (work, (kind, block)) in expected.iter().enumerate() {
        let script = Script {
            limits: Some(ScalarLimits {
                work_units: work as u64,
                ..limits()
            }),
            ..Script::default()
        };
        let mut short = run(&source, &script);
        let ValueCopyV2Error::Admission(AdmissionResult::Denied(denial)) = accounting(&short)
        else {
            panic!("W {work} cannot pay three blocks");
        };
        assert_eq!(denial.event.kind, *kind);
        assert_eq!(denial.event.phase_block, Some(*block));
        assert_eq!(denial.event.stream_ordinal, work as u64);
        assert_eq!(denial.denied.counter, Counter::Work);
        assert_eq!(denial.denied.consumed, work as u64);
        assert_eq!(denial.denied.next, 1);
        assert!(
            short.requests.is_empty(),
            "no native work before the grants"
        );
        let cursor = short.account.cursor();
        assert_eq!(consumed(&cursor, LimitKind::WorkUnits), work as u64);
        assert_eq!(cursor.pending().stream_ordinal, work as u64);
    }

    let exact = Script {
        limits: Some(ScalarLimits {
            work_units: 3,
            ..limits()
        }),
        ..Script::default()
    };
    let mut paid = run(&source, &exact);
    completed(&mut paid);
    assert_eq!(paid.asked, [3]);
    let cursor = paid.account.cursor();
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 3);
    assert_eq!(consumed(&cursor, LimitKind::TextInputBytes), 300);
    assert_eq!(consumed(&cursor, LimitKind::ValueOccurrences), 1);
    assert_eq!(cursor.pending(), &owner(3));
}

#[test]
#[trace("FR-418-AC-2")]
fn ordinary_and_bulk_thresholds_are_inclusive_for_ordinary() {
    // (value, grants, bulk)
    let cases = [
        (string(256), 1, false),
        (string(257), 3, true),
        (string(512), 3, true),
        (string(513), 5, true),
        (bytes(256), 1, false),
        (bytes(257), 3, true),
        (two_to(4095), 1, false),
        (two_to(4096), 3, true),
        (two_to(8191), 3, true),
        (two_to(8192), 5, true),
        (string(100_000), 587, true),
    ];
    for (value, grants, bulk) in cases {
        let planned = schedule(&value);
        assert_eq!(planned.is_bulk(), bulk, "{:?}", planned);
        assert_eq!(planned.grants(), grants, "{:?}", planned);
        let exact = Script {
            limits: Some(ScalarLimits {
                work_units: if bulk { grants } else { 0 },
                ..limits()
            }),
            ..Script::default()
        };
        let mut paid = run(&value, &exact);
        completed(&mut paid);
        let cursor = paid.account.cursor();
        assert_eq!(
            consumed(&cursor, LimitKind::WorkUnits),
            if bulk { grants } else { 0 }
        );
        assert_eq!(cursor.pending().stream_ordinal, grants);
        if bulk {
            let short = Script {
                limits: Some(ScalarLimits {
                    work_units: grants - 1,
                    ..limits()
                }),
                ..Script::default()
            };
            let mut denied = run(&value, &short);
            let ValueCopyV2Error::Admission(AdmissionResult::Denied(denial)) = accounting(&denied)
            else {
                panic!("one W short denies the last grant");
            };
            assert_eq!(denial.event.stream_ordinal, grants - 1);
            assert_eq!(denial.denied.consumed, grants - 1);
            assert!(denied.requests.is_empty());
            assert_eq!(
                consumed(&denied.account.cursor(), LimitKind::WorkUnits),
                grants - 1
            );
        }
    }
    // The last 100,000-byte block is compute block 390 at ordinal 586.
    let script = Script {
        limits: Some(ScalarLimits {
            work_units: 586,
            ..limits()
        }),
        ..Script::default()
    };
    let denied = run(&string(100_000), &script);
    let ValueCopyV2Error::Admission(AdmissionResult::Denied(denial)) = accounting(&denied) else {
        panic!("denied");
    };
    assert_eq!(
        denial.event.kind,
        EventKind::BulkCompute(BulkPhase::ValueCopy)
    );
    assert_eq!(denial.event.phase_block, Some(390));
}

fn exact_and_one_short(
    value: &Value,
    limit: impl Fn(&mut ScalarLimits, u64),
    exact: u64,
    counter: LimitKind,
) {
    let with = |amount: u64| {
        let mut bounded = limits();
        limit(&mut bounded, amount);
        run(
            value,
            &Script {
                limits: Some(bounded),
                ..Script::default()
            },
        )
    };
    let mut admitted = with(exact);
    completed(&mut admitted);
    assert_eq!(consumed(&admitted.account.cursor(), counter), exact);

    let mut denied = with(exact - 1);
    let ValueCopyV2Error::Preflight(PreflightStop::Denied(denial)) = accounting(&denied) else {
        panic!("one short of {counter:?} is denied by the size gate");
    };
    assert_eq!(denial.denied.counter, Counter::Size(counter));
    assert_eq!(denial.denied.next, exact);
    assert_eq!(denial.denied.limit, exact - 1);
    assert_eq!(denial.denied.consumed, 0);
    assert!(denied.requests.is_empty(), "denied before any native work");
    let cursor = denied.account.cursor();
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 0);
    assert_eq!(consumed(&cursor, counter), 0);
    assert_eq!(cursor.pending(), &start());
}

#[test]
#[trace("FR-418-AC-2")]
fn each_size_gate_is_exact_and_one_short_denies_before_work_or_allocation() {
    // Ordinary copies: the one ScalarSize grant carries the sizes.
    exact_and_one_short(
        &integer(7),
        |l, n| l.integer_bits = n,
        3,
        LimitKind::IntegerBits,
    );
    exact_and_one_short(
        &composite(vec![integer(1), integer(2), integer(3)]),
        |l, n| l.value_occurrences = n,
        4,
        LimitKind::ValueOccurrences,
    );
    exact_and_one_short(
        &text("h\u{e9}llo"),
        |l, n| l.text_scalars = n,
        5,
        LimitKind::TextScalars,
    );
    exact_and_one_short(
        &string(200),
        |l, n| l.text_input_bytes = n,
        200,
        LimitKind::TextInputBytes,
    );
    exact_and_one_short(
        &bytes(200),
        |l, n| l.text_input_bytes = n,
        200,
        LimitKind::TextInputBytes,
    );
    // Bulk copies: the sizes ride on the first capacity grant, before any W.
    exact_and_one_short(
        &two_to(4096),
        |l, n| l.integer_bits = n,
        4097,
        LimitKind::IntegerBits,
    );
    exact_and_one_short(
        &string(300),
        |l, n| l.text_input_bytes = n,
        300,
        LimitKind::TextInputBytes,
    );
    let bulk_record = composite(vec![string(2000)]);
    exact_and_one_short(
        &bulk_record,
        |l, n| l.value_occurrences = n,
        2,
        LimitKind::ValueOccurrences,
    );
}

#[test]
#[trace("FR-418-AC-2")]
fn size_gates_are_checked_in_field_order() {
    // 2^4096 is 4,097 bits; both limits are exceeded, the first field reports.
    let mut bounded = limits();
    bounded.integer_bits = 1;
    bounded.value_occurrences = 0;
    let denied = run(
        &two_to(4096),
        &Script {
            limits: Some(bounded),
            ..Script::default()
        },
    );
    let ValueCopyV2Error::Preflight(PreflightStop::Denied(denial)) = accounting(&denied) else {
        panic!("denied");
    };
    assert_eq!(denial.denied.counter, Counter::Size(LimitKind::IntegerBits));
}

#[test]
#[trace("FR-418-AC-2")]
fn the_pending_ordinal_contract_asks_once_and_only_the_ordinal_matters() {
    // A cursor pending at an unrelated kind, at ordinal 5: kinds are not compared.
    let script = Script {
        first: Some(event(
            EventKind::BulkCapacity(BulkPhase::MultiplyCapacity),
            5,
            Some(0),
        )),
        ..Script::default()
    };
    let mut ordinary = run(&integer(7), &script);
    completed(&mut ordinary);
    assert_eq!(ordinary.asked, [6]);
    assert_eq!(ordinary.account.cursor().pending(), &owner(6));

    let mut bulk = run(&bytes(300), &script);
    completed(&mut bulk);
    assert_eq!(bulk.asked, [8]);
    assert_eq!(bulk.account.cursor().pending(), &owner(8));

    // An owner continuation at the wrong ordinal is an invalid request.
    let mut account = SelectedAccount::new(limits(), start()).unwrap();
    let mut cursor = account.cursor();
    let failure = copy_value_v2(&integer(7), &mut cursor, |_| owner(9), &mut Permit);
    assert_eq!(
        failure.unwrap_err(),
        ValueCopyV2Error::Preflight(PreflightStop::Invalid(InvalidRequest::NextOrdinal {
            current: 0,
            next: 9,
        }))
    );
}

#[test]
#[trace("FR-418-AC-2")]
fn a_cancellation_requested_before_the_call_consumes_nothing() {
    for source in [integer(7), bytes(300), composite(vec![integer(1)])] {
        let mut stopped = run(
            &source,
            &Script {
                cancelled: true,
                ..Script::default()
            },
        );
        let ValueCopyV2Error::Preflight(PreflightStop::Cancelled(status)) = accounting(&stopped)
        else {
            panic!("cancelled on entry");
        };
        assert_eq!(status.cause, CancelCause::Requested);
        assert!(stopped.requests.is_empty());
        assert!(stopped.asked.is_empty(), "the owner is not asked");
        let cursor = stopped.account.cursor();
        for kind in LimitKind::ALL {
            assert_eq!(consumed(&cursor, kind), 0, "{kind:?}");
        }
        assert_eq!(cursor.pending(), &start());
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn cancellation_is_observed_before_every_native_request_and_after_the_last() {
    // Cancelling while admitting request k stops the copy before request k + 1
    // (or, for the last request, at the end), whatever the source.
    for source in [
        integer(7),
        two_to(4095),
        bytes(300),
        string(300),
        Value::Boolean(true),
    ] {
        let total = run(&source, &Script::default()).requests.len();
        for index in 0..total {
            let mut stopped = run(
                &source,
                &Script {
                    cancel_at: Some(index),
                    ..Script::default()
                },
            );
            assert_eq!(
                accounting(&stopped),
                &ValueCopyV2Error::CancellationObserved
            );
            assert_eq!(stopped.requests.len(), index + 1, "{source:?} at {index}");
            let cursor = stopped.account.cursor();
            let paid = schedule(&source);
            if paid.is_bulk() {
                // The grants made before the copy stay paid.
                assert_eq!(consumed(&cursor, LimitKind::WorkUnits), paid.work_grants());
                assert_eq!(cursor.pending().stream_ordinal, paid.grants());
            } else {
                // The one size grant commits only after the copy.
                assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 0);
                assert_eq!(consumed(&cursor, LimitKind::ValueOccurrences), 0);
                assert_eq!(cursor.pending(), &start());
            }
            assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 0);
        }
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn a_refusal_by_the_callback_returns_the_callers_error_and_keeps_paid_grants() {
    for source in [
        integer(7),
        two_to(4095),
        bytes(300),
        two_to(4096),
        string(2000),
    ] {
        let total = run(&source, &Script::default()).requests.len();
        let paid = schedule(&source);
        for index in [0, total - 1] {
            let mut refused = run(
                &source,
                &Script {
                    refuse_at: Some(index),
                    ..Script::default()
                },
            );
            assert_eq!(
                refused.result.clone().unwrap_err(),
                V2Funded::Funding("refused")
            );
            assert_eq!(refused.requests.len(), index + 1, "{source:?} at {index}");
            let cursor = refused.account.cursor();
            if paid.is_bulk() {
                assert_eq!(consumed(&cursor, LimitKind::WorkUnits), paid.work_grants());
                assert_eq!(cursor.pending().stream_ordinal, paid.grants());
            } else {
                assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 0);
                assert_eq!(cursor.pending(), &start());
            }
            assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 0);
            assert_eq!(consumed(&cursor, LimitKind::ProjectionBytes), 0);
        }
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn the_reservation_wrapper_shows_reserves_and_maps_its_refusal() {
    struct Recorder {
        reserved: Vec<usize>,
        deny: bool,
    }
    impl Reservation for Recorder {
        fn reserve(&mut self, bytes: usize) -> Result<(), ReservationDenied> {
            self.reserved.push(bytes);
            if self.deny {
                Err(ReservationDenied)
            } else {
                Ok(())
            }
        }
    }
    let source = bytes(300);
    let mut account = SelectedAccount::new(limits(), start()).unwrap();
    let mut recorder = Recorder {
        reserved: Vec::new(),
        deny: false,
    };
    copy_value_v2(&source, &mut account.cursor(), owner_at(3), &mut recorder).unwrap();
    assert_eq!(recorder.reserved, [300]);

    let mut account = SelectedAccount::new(limits(), start()).unwrap();
    let mut recorder = Recorder {
        reserved: Vec::new(),
        deny: true,
    };
    let denied = copy_value_v2(&source, &mut account.cursor(), owner_at(3), &mut recorder);
    assert_eq!(denied.unwrap_err(), ValueCopyV2Error::ReservationDenied);
    assert_eq!(recorder.reserved, [300]);
    assert_eq!(
        consumed(&account.cursor(), LimitKind::WorkUnits),
        3,
        "the grants stay paid"
    );
}

#[test]
#[trace("FR-418-AC-2")]
fn a_copy_of_a_shared_node_costs_one_root_work_and_its_stored_occurrences() {
    let child = composite(vec![integer(1), integer(2)]);
    let outer = composite(vec![child, string(5000)]);
    // occ: outer 1 + (child 1 + 2) + string 1.
    let planned = schedule(&outer);
    assert_eq!(planned.value_occurrences, 5);
    assert_eq!(planned.grants(), 1);
    let mut copied = run(&outer, &Script::default());
    completed(&mut copied);
    assert_eq!(copied.requests, [ValueFundingRequest::Work { units: 1 }]);
    assert_eq!(
        consumed(&copied.account.cursor(), LimitKind::ValueOccurrences),
        5
    );
}

/// What one run of a rational or decimal copy did.
struct Part<T> {
    result: Result<T, V2Funded<&'static str, ValueCopyV2Error>>,
    requests: Vec<ValueFundingRequest>,
    asked: Vec<u64>,
    account: SelectedAccount,
}

type Call<'a, T> = dyn FnOnce(
        &mut Cursor<'_>,
        &mut dyn FnMut(u64) -> EventDescriptor,
        &mut dyn FnMut(ValueFundingRequest) -> Result<(), &'static str>,
    ) -> Result<T, V2Funded<&'static str, ValueCopyV2Error>>
    + 'a;

fn run_part<T>(script: &Script, call: Box<Call<'_, T>>) -> Part<T> {
    let cancel = Cancel::new();
    let mut account = SelectedAccount::new(
        script.limits.unwrap_or_else(limits),
        script.first.clone().unwrap_or_else(start),
    )
    .expect("account")
    .with_cancel(cancel.clone());
    if script.cancelled {
        cancel.cancel(CancelCause::Requested);
    }
    let requests = RefCell::new(Vec::new());
    let asked = RefCell::new(Vec::new());
    let result = {
        let mut cursor = account.cursor();
        let mut pending = |ordinal: u64| {
            asked.borrow_mut().push(ordinal);
            owner(ordinal)
        };
        let mut before = |request: ValueFundingRequest| {
            let index = requests.borrow().len();
            requests.borrow_mut().push(request);
            if script.cancel_at == Some(index) {
                cancel.cancel(CancelCause::Requested);
            }
            if script.refuse_at == Some(index) {
                Err("refused")
            } else {
                Ok(())
            }
        };
        call(&mut cursor, &mut pending, &mut before)
    };
    Part {
        result,
        requests: requests.into_inner(),
        asked: asked.into_inner(),
        account,
    }
}

fn run_rational(value: &Rational, script: &Script) -> Part<Rational> {
    run_part(
        script,
        Box::new(|cursor, pending, before| {
            copy_rational_v2_with_funding(value, cursor, pending, &mut { before })
        }),
    )
}

fn run_decimal(value: &Decimal, script: &Script) -> Part<Decimal> {
    run_part(
        script,
        Box::new(|cursor, pending, before| {
            copy_decimal_v2_with_funding(value, cursor, pending, &mut { before })
        }),
    )
}

fn wide_pair() -> Rational {
    // 2^4096 + 1 over 2^4096 + 3: both odd and differing by two, so already in
    // lowest terms; 129 limbs and 516 bytes each.
    let wide = Integer::one().shifted_left(4096);
    Rational::new(wide.add(&Integer::one()), wide.add(&Integer::from(3_i64))).unwrap()
}

fn small_pair() -> Rational {
    Rational::new(Integer::from(3_i64), Integer::from(4_i64)).unwrap()
}

#[test]
#[trace("FR-418-AC-2")]
fn a_rational_copy_keeps_both_parts_in_one_aggregated_schedule() {
    use ValueFundingRequest::{InitializeInteger, Work};
    let wide = wide_pair();
    // One size gate on the pair: the wider part's 4,097 bits and one occurrence.
    // Bytes 516 + 516 = 1,032 -> 3 capacity blocks; updates 129 + 129 = 258 ->
    // 2 compute blocks; five W in all, not two integer schedules.
    let planned = copy_rational_v2_schedule(&wide).unwrap();
    assert_eq!(
        planned,
        ValueCopyV2Schedule {
            value_occurrences: 1,
            integer_bits: 4097,
            text_input_bytes: 0,
            text_scalars: 0,
            heap_bytes: 1032,
            updates: 258,
            capacity_blocks: 3,
            compute_blocks: 2,
        }
    );
    assert_eq!(
        planned,
        copy_value_v2_schedule(&Value::Rational(wide.clone())).unwrap()
    );
    let script = Script {
        limits: Some(ScalarLimits {
            work_units: 5,
            ..limits()
        }),
        ..Script::default()
    };
    let mut paid = run_rational(&wide, &script);
    let copy = paid.result.clone().expect("copied");
    assert_eq!(copy.numerator(), wide.numerator());
    assert_eq!(copy.denominator(), wide.denominator());
    assert_eq!(copy, wide);
    assert_eq!(paid.asked, [5]);
    let cursor = paid.account.cursor();
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 5, "no gcd work");
    assert_eq!(consumed(&cursor, LimitKind::IntegerBits), 4097);
    assert_eq!(consumed(&cursor, LimitKind::ValueOccurrences), 1);
    assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 0);
    assert_eq!(cursor.pending(), &owner(5));

    // Hand-pinned native requests of 3/4: the rational's work, then each part.
    let small = run_rational(&small_pair(), &Script::default());
    assert_eq!(
        small.requests,
        [
            Work { units: 1 },
            Work { units: 1 },
            InitializeInteger {
                previous_limbs32: 0,
                initialized_limbs32: 1
            },
            Work { units: 1 },
            InitializeInteger {
                previous_limbs32: 0,
                initialized_limbs32: 1
            },
        ]
    );
    // An ordinary pair: one ScalarSize grant, 3 bits, W 0.
    assert_eq!(small.asked, [1]);
    let mut small = small;
    let cursor = small.account.cursor();
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 0);
    assert_eq!(consumed(&cursor, LimitKind::IntegerBits), 3);
    assert_eq!(small.result.clone().unwrap(), small_pair());
}

#[test]
#[trace("FR-418-AC-2")]
fn a_stored_rational_is_not_renormalized_by_the_copy() {
    // A rational built from non-lowest terms is reduced at construction; the
    // copy of the stored 2/3 is the same 2/3 with no gcd request or work.
    let stored = Rational::new(Integer::from(6_i64), Integer::from(9_i64)).unwrap();
    assert_eq!(stored.numerator(), &Integer::from(2_i64));
    let copied = run_rational(&stored, &Script::default());
    assert_eq!(copied.result.clone().unwrap(), stored);
    assert!(copied
        .requests
        .iter()
        .all(|request| !matches!(request, ValueFundingRequest::Reserve { .. })));
    let mut copied = copied;
    assert_eq!(consumed(&copied.account.cursor(), LimitKind::WorkUnits), 0);
}

#[test]
#[trace("FR-418-AC-2")]
fn rational_and_decimal_gates_are_exact_and_one_short() {
    let wide = wide_pair();
    for (work, denied_ordinal, denied_kind, denied_block) in [
        (4, 4, EventKind::BulkCompute(BulkPhase::ValueCopy), 1),
        (
            2,
            2,
            EventKind::BulkCapacity(BulkPhase::ValueCopyCapacity),
            2,
        ),
    ] {
        let short = run_rational(
            &wide,
            &Script {
                limits: Some(ScalarLimits {
                    work_units: work,
                    ..limits()
                }),
                ..Script::default()
            },
        );
        let Err(V2Funded::Accounting(ValueCopyV2Error::Admission(AdmissionResult::Denied(denial)))) =
            &short.result
        else {
            panic!("W {work} cannot pay five blocks");
        };
        assert_eq!(denial.event.stream_ordinal, denied_ordinal);
        assert_eq!(denial.event.kind, denied_kind);
        assert_eq!(denial.event.phase_block, Some(denied_block));
        assert!(short.requests.is_empty());
    }
    // The pair's size gate is one S: 4,096 is one bit short and denies before W.
    let mut bounded = limits();
    bounded.integer_bits = 4096;
    let mut denied = run_rational(
        &wide,
        &Script {
            limits: Some(bounded),
            ..Script::default()
        },
    );
    let Err(V2Funded::Accounting(ValueCopyV2Error::Preflight(PreflightStop::Denied(denial)))) =
        &denied.result
    else {
        panic!("one bit short");
    };
    assert_eq!(denial.denied.counter, Counter::Size(LimitKind::IntegerBits));
    assert_eq!(denial.denied.next, 4097);
    assert!(denied.requests.is_empty());
    assert_eq!(consumed(&denied.account.cursor(), LimitKind::WorkUnits), 0);

    // A decimal keeps its retained and normalized coefficients as they are.
    let decimal =
        Decimal::from_representation(DecimalRepresentation::new(Integer::from(12_300_i64), 2));
    let mut copied = run_decimal(&decimal, &Script::default());
    let copy = copied.result.clone().unwrap();
    assert_eq!(
        copy.representation().coefficient(),
        &Integer::from(12_300_i64)
    );
    assert_eq!(copy.representation().scale(), 2);
    assert_eq!(copy.normalized().coefficient(), &Integer::from(123_i64));
    assert_eq!(copy.normalized().scale(), 0);
    assert_eq!(
        copy_decimal_v2_schedule(&decimal).unwrap(),
        schedule(&Value::Decimal(decimal.clone()))
    );
    let cursor = copied.account.cursor();
    assert_eq!(consumed(&cursor, LimitKind::IntegerBits), 14);
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 0);

    let wide_decimal = Decimal::from_representation(DecimalRepresentation::new(
        Integer::one().shifted_left(4096),
        3,
    ));
    let planned = copy_decimal_v2_schedule(&wide_decimal).unwrap();
    assert_eq!((planned.heap_bytes, planned.updates), (1032, 258));
    assert_eq!(planned.grants(), 5);
    let exact = Script {
        limits: Some(ScalarLimits {
            work_units: 5,
            ..limits()
        }),
        ..Script::default()
    };
    let mut paid = run_decimal(&wide_decimal, &exact);
    let copy = paid.result.clone().unwrap();
    assert_eq!(
        copy.representation().coefficient(),
        wide_decimal.representation().coefficient()
    );
    assert_eq!(copy.normalized().scale(), wide_decimal.normalized().scale());
    assert_eq!(consumed(&paid.account.cursor(), LimitKind::WorkUnits), 5);
    let short = Script {
        limits: Some(ScalarLimits {
            work_units: 4,
            ..limits()
        }),
        ..Script::default()
    };
    assert!(matches!(
        run_decimal(&wide_decimal, &short).result,
        Err(V2Funded::Accounting(ValueCopyV2Error::Admission(
            AdmissionResult::Denied(_)
        )))
    ));
}

#[test]
#[trace("FR-418-AC-2")]
fn rational_and_decimal_copies_stop_on_cancellation_and_refusal() {
    let wide = wide_pair();
    for source in [small_pair(), wide] {
        let paid = copy_rational_v2_schedule(&source).unwrap();
        let total = run_rational(&source, &Script::default()).requests.len();
        let pre = run_rational(
            &source,
            &Script {
                cancelled: true,
                ..Script::default()
            },
        );
        assert!(matches!(
            pre.result,
            Err(V2Funded::Accounting(ValueCopyV2Error::Preflight(
                PreflightStop::Cancelled(_)
            )))
        ));
        assert!(pre.asked.is_empty() && pre.requests.is_empty());
        for index in 0..total {
            let mut stopped = run_rational(
                &source,
                &Script {
                    cancel_at: Some(index),
                    ..Script::default()
                },
            );
            assert_eq!(
                stopped.result.clone().unwrap_err(),
                V2Funded::Accounting(ValueCopyV2Error::CancellationObserved)
            );
            assert_eq!(stopped.requests.len(), index + 1);
            let cursor = stopped.account.cursor();
            assert_eq!(
                consumed(&cursor, LimitKind::WorkUnits),
                if paid.is_bulk() {
                    paid.work_grants()
                } else {
                    0
                }
            );
            assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 0);
        }
        for index in [0, total - 1] {
            let mut refused = run_rational(
                &source,
                &Script {
                    refuse_at: Some(index),
                    ..Script::default()
                },
            );
            assert_eq!(
                refused.result.clone().unwrap_err(),
                V2Funded::Funding("refused")
            );
            assert_eq!(refused.requests.len(), index + 1);
            let cursor = refused.account.cursor();
            assert_eq!(
                consumed(&cursor, LimitKind::WorkUnits),
                if paid.is_bulk() {
                    paid.work_grants()
                } else {
                    0
                }
            );
            assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 0);
        }
    }
    let decimal = Decimal::from_representation(DecimalRepresentation::new(
        Integer::one().shifted_left(4096),
        3,
    ));
    let total = run_decimal(&decimal, &Script::default()).requests.len();
    let refused = run_decimal(
        &decimal,
        &Script {
            refuse_at: Some(total - 1),
            ..Script::default()
        },
    );
    assert_eq!(refused.result.unwrap_err(), V2Funded::Funding("refused"));
}

#[test]
#[trace("FR-418-AC-2")]
fn the_rational_and_decimal_wrappers_show_reserves_to_the_reservation() {
    struct Recorder(Vec<usize>);
    impl Reservation for Recorder {
        fn reserve(&mut self, bytes: usize) -> Result<(), ReservationDenied> {
            self.0.push(bytes);
            Ok(())
        }
    }
    let wide = wide_pair();
    let mut account = SelectedAccount::new(limits(), start()).unwrap();
    let mut recorder = Recorder(Vec::new());
    let copy = copy_rational_v2(&wide, &mut account.cursor(), owner_at(5), &mut recorder).unwrap();
    assert_eq!(copy, wide);
    assert_eq!(recorder.0, [516, 516]);

    let decimal = Decimal::from_representation(DecimalRepresentation::new(
        Integer::one().shifted_left(4096),
        3,
    ));
    let mut account = SelectedAccount::new(limits(), start()).unwrap();
    let mut recorder = Recorder(Vec::new());
    copy_decimal_v2(&decimal, &mut account.cursor(), owner_at(5), &mut recorder).unwrap();
    assert_eq!(recorder.0, [516, 516]);
}

/// The units of the `Work` requests of one run, in order.
fn work_units(requests: &[ValueFundingRequest]) -> Vec<u64> {
    requests
        .iter()
        .filter_map(|request| match request {
            ValueFundingRequest::Work { units } => Some(*units),
            _ => None,
        })
        .collect()
}

/// A payload copied in slices: (name, source, request index of the first slice,
/// requests per slice, slice count). The 100,000 bytes are 390 slices of 256
/// and one of 160; the 5,000 limbs are 19 of 256 and one of 136, each asking
/// `Work` then `InitializeInteger`.
fn sliced_sources() -> Vec<(&'static str, Value, usize, usize, usize)> {
    vec![
        ("string", string(100_000), 3, 1, 391),
        ("bytes", bytes(100_000), 4, 1, 391),
        ("integer", two_to(5000 * 32 - 1), 2, 2, 20),
    ]
}

#[test]
#[trace("FR-418-AC-2")]
fn a_large_payload_is_copied_in_slices_of_at_most_256_units_and_equals_the_source() {
    for (name, source, first, per_slice, slices) in sliced_sources() {
        let mut copied = run(&source, &Script::default());
        let copy = completed(&mut copied);
        match (&source, &copy) {
            (Value::String(left), Value::String(right)) => assert_eq!(left, right),
            (Value::Bytes(left), Value::Bytes(right)) => assert_eq!(left, right),
            (Value::Integer(left), Value::Integer(right)) => assert_eq!(left, right),
            _ => panic!("the variant changed"),
        }
        assert_eq!(copied.requests.len(), first + per_slice * slices, "{name}");
        let slice_work = work_units(&copied.requests[first..]);
        assert_eq!(slice_work.len(), slices, "{name}");
        assert!(slice_work.iter().all(|units| *units <= 256), "{name}");
        // Every slice but the last is full; the planned updates are all written.
        assert!(slice_work[..slices - 1].iter().all(|units| *units == 256));
        assert_eq!(
            slice_work.iter().sum::<u64>(),
            schedule(&source).updates,
            "{name}"
        );
        // The grants are those of the schedule, unchanged by slicing.
        let planned = schedule(&source);
        let cursor = copied.account.cursor();
        assert_eq!(
            consumed(&cursor, LimitKind::WorkUnits),
            planned.work_grants()
        );
        assert_eq!(cursor.pending().stream_ordinal, planned.grants());
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn cancellation_at_slice_k_stops_within_256_further_units_with_grants_as_scheduled() {
    for (name, source, first, per_slice, slices) in sliced_sources() {
        let planned = schedule(&source);
        for slice in [0, 1, slices / 2, slices - 2, slices - 1] {
            let index = first + per_slice * slice;
            let mut stopped = run(
                &source,
                &Script {
                    cancel_at: Some(index),
                    ..Script::default()
                },
            );
            assert_eq!(
                accounting(&stopped),
                &ValueCopyV2Error::CancellationObserved
            );
            // The request that fired the cancel was the last one shown: the copy
            // stops before the next request, so at most the one admitted slice
            // (256 units) is written after the cancel.
            assert_eq!(stopped.requests.len(), index + 1, "{name} slice {slice}");
            let admitted = work_units(&stopped.requests[first..]);
            assert_eq!(admitted.len(), slice + 1);
            assert!(*admitted.last().unwrap() <= 256);
            let cursor = stopped.account.cursor();
            assert_eq!(
                consumed(&cursor, LimitKind::WorkUnits),
                planned.work_grants()
            );
            assert_eq!(cursor.pending().stream_ordinal, planned.grants());
            assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 0);
            assert_eq!(consumed(&cursor, LimitKind::ProjectionBytes), 0);
        }
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn a_refusal_at_slice_k_returns_the_callers_error() {
    for (name, source, first, per_slice, slices) in sliced_sources() {
        let planned = schedule(&source);
        for slice in [0, 1, slices / 2, slices - 1] {
            let index = first + per_slice * slice;
            let mut refused = run(
                &source,
                &Script {
                    refuse_at: Some(index),
                    ..Script::default()
                },
            );
            assert_eq!(
                refused.result.clone().unwrap_err(),
                V2Funded::Funding("refused"),
                "{name} slice {slice}"
            );
            assert_eq!(refused.requests.len(), index + 1);
            let cursor = refused.account.cursor();
            assert_eq!(
                consumed(&cursor, LimitKind::WorkUnits),
                planned.work_grants()
            );
            assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 0);
        }
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn a_multibyte_string_is_sliced_at_character_boundaries() {
    // 200 three-byte characters: 600 bytes. Offset 256 is inside a character, so
    // the first slice ends at 255; no slice splits a character.
    let source = Value::String("\u{20ac}".repeat(200));
    let mut copied = run(&source, &Script::default());
    let copy = completed(&mut copied);
    let (Value::String(left), Value::String(right)) = (&source, &copy) else {
        panic!("string")
    };
    assert_eq!(left, right);
    let slices = work_units(&copied.requests[1..]);
    assert_eq!(slices, [255, 255, 90]);
    assert_eq!(slices.iter().sum::<u64>(), 600);
}

#[test]
#[trace("FR-418-AC-2")]
fn rational_decimal_and_unit_exponents_are_sliced_like_integers() {
    // A rational of two 300-limb parts: each part is one block, then 256 + 44.
    let wide = Integer::one().shifted_left(300 * 32 - 1);
    let rational =
        Rational::new(wide.add(&Integer::one()), wide.add(&Integer::from(3_i64))).unwrap();
    let mut copied = run_rational(&rational, &Script::default());
    assert_eq!(copied.result.clone().unwrap(), rational);
    assert_eq!(work_units(&copied.requests), [1, 256, 44, 256, 44]);
    assert_eq!(
        copied
            .requests
            .iter()
            .filter(|request| matches!(request, ValueFundingRequest::Reserve { .. }))
            .count(),
        2
    );
    assert!(copied
        .account
        .cursor()
        .snapshot()
        .consumed(LimitKind::WorkUnits)
        .is_some());

    let decimal = Decimal::from_representation(DecimalRepresentation::new(wide.clone(), 3));
    let copied = run_decimal(&decimal, &Script::default());
    let copy = copied.result.clone().unwrap();
    assert_eq!(
        copy.representation().coefficient(),
        decimal.representation().coefficient()
    );
    assert_eq!(work_units(&copied.requests), [1, 256, 44, 256, 44]);

    // A compound unit's exponents are copied in slices too.
    let unit = UnitId::Compound(
        vec![
            (node("metre"), wide.clone()),
            (node("second"), Integer::from(-2_i64)),
        ]
        .into_boxed_slice(),
    );
    let quantity = Value::Quantity(Quantity::new(
        Rational::new(Integer::from(3_i64), Integer::from(4_i64)).unwrap(),
        unit,
    ));
    let copied = run(&quantity, &Script::default());
    let Ok(Value::Quantity(copy)) = &copied.result else {
        panic!("copied")
    };
    assert_eq!(copy.unit().compound_terms().unwrap()[0].1, wide);
    assert!(work_units(&copied.requests)
        .iter()
        .all(|units| *units <= 256));
}
