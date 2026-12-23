// SPDX-License-Identifier: AGPL-3.0-or-later
//! FR-286's common stop record: the one shape every route writes when an
//! operation reaches a bound, its deadline or a cancellation.
//!
//! A stop is never a verdict: it establishes nothing about the thing being
//! evaluated, whatever its cause. Value, storage, search, live-frame and input
//! stops are deterministic, so the same package, inputs and bounds give the
//! same record on every backend. A deadline or cancel stop is not
//! deterministic and says so through [`StopCause::class`].

use alloc::{string::String, vec::Vec};
use core::hash::{Hash, Hasher};

use crate::{CancelCause, LimitKind, Location, Needed, PhysicalStop, Stop};
use ix_trace_rs::implements;
#[cfg(feature = "json-object")]
use serde::ser::SerializeStruct;
#[cfg(feature = "json-object")]
use serde::{Serialize, Serializer};

/// The closed vocabulary of `StopRecord.cause` (FR-286).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum StopCause {
    /// A semantic value-size bound.
    ValueLimit,
    /// A retained or working byte bound.
    StorageLimit,
    /// A discrete visit, state, edge, record, trial or candidate bound.
    SearchLimit,
    /// The live-frame bound of the current application.
    LiveFrames,
    /// A supplied input-byte bound.
    InputLimit,
    /// The finite caller deadline expired.
    Deadline,
    /// The caller requested cancellation.
    Cancelled,
}

/// Whether a stop reproduces on every backend.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StopClass {
    /// Same package, inputs and bounds give the same stop everywhere.
    Deterministic,
    /// The stop depends on time or on the caller. It never feeds a verdict,
    /// an identity or a cross-build comparison.
    Interrupted,
}

impl StopCause {
    /// Every cause, in FR-286's table order.
    pub const ALL: [Self; 7] = [
        Self::ValueLimit,
        Self::StorageLimit,
        Self::SearchLimit,
        Self::LiveFrames,
        Self::InputLimit,
        Self::Deadline,
        Self::Cancelled,
    ];

    /// The wire spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ValueLimit => "value-limit",
            Self::StorageLimit => "storage-limit",
            Self::SearchLimit => "search-limit",
            Self::LiveFrames => "live-frames",
            Self::InputLimit => "input-limit",
            Self::Deadline => "deadline",
            Self::Cancelled => "cancelled",
        }
    }

    /// Resolve an exact wire spelling.
    #[must_use]
    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|cause| cause.as_str() == code)
    }

    /// Whether this cause is deterministic or an interruption.
    #[must_use]
    pub const fn class(self) -> StopClass {
        match self {
            Self::ValueLimit
            | Self::StorageLimit
            | Self::SearchLimit
            | Self::LiveFrames
            | Self::InputLimit => StopClass::Deterministic,
            Self::Deadline | Self::Cancelled => StopClass::Interrupted,
        }
    }
}

impl From<CancelCause> for StopCause {
    fn from(cause: CancelCause) -> Self {
        match cause {
            CancelCause::Requested => Self::Cancelled,
            CancelCause::Deadline => Self::Deadline,
        }
    }
}

/// The unit a `needed` amount is counted in.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum StopUnit {
    /// Integer magnitude bits.
    Bits,
    /// Decimal coefficient digits.
    Digits,
    /// Decimal places of scale expansion.
    Places,
    /// Bytes.
    Bytes,
    /// Unicode scalar values.
    Scalars,
    /// Unit-path edges.
    Edges,
    /// Value occurrences.
    Occurrences,
    /// Live call frames.
    Frames,
    /// Discrete visits, states, records or candidates.
    Count,
}

impl StopUnit {
    /// The wire spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bits => "bits",
            Self::Digits => "digits",
            Self::Places => "places",
            Self::Bytes => "bytes",
            Self::Scalars => "scalars",
            Self::Edges => "edges",
            Self::Occurrences => "occurrences",
            Self::Frames => "frames",
            Self::Count => "count",
        }
    }

    /// The unit of one kernel value-limit dimension.
    #[must_use]
    pub const fn of_limit(kind: LimitKind) -> Self {
        match kind {
            LimitKind::IntegerBits => Self::Bits,
            LimitKind::DecimalDigits => Self::Digits,
            LimitKind::ScaleExpansion => Self::Places,
            LimitKind::TextInputBytes => Self::Bytes,
            LimitKind::TextScalars | LimitKind::NormalizedScalars => Self::Scalars,
            LimitKind::UnitEdges => Self::Edges,
            LimitKind::ValueOccurrences => Self::Occurrences,
            LimitKind::LiveOccurrences => Self::Frames,
        }
    }
}

/// How much was needed: exact, a lower bound, or beyond any representable
/// size, with its unit.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct StopNeeded {
    /// The exact, at-least or unrepresentable amount.
    pub amount: Needed,
    /// What the amount counts.
    pub unit: StopUnit,
}

/// A bound stop was requested with a cause or setting the common record
/// cannot carry.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum InvalidLimit {
    /// A deadline or cancel stop has no bound; use [`StopRecord::interruption`].
    #[error("{0:?} is an interruption, not a bound stop")]
    Interruption(StopCause),
    /// A bound stop names the setting that raises it.
    #[error("a bound stop needs a non-empty setting")]
    EmptySetting,
}

/// A named call frame of the evaluator at the moment of a stop.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct CallFrame {
    /// The called function's name.
    pub callee: String,
    /// Where the call happened, when known.
    pub location: Option<Location>,
}

/// The route's own search position: a state index, step, sample, candidate or
/// replay event.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct RoutePosition {
    /// What `index` counts, such as `state`, `sample` or `replay-event`.
    pub kind: &'static str,
    /// The zero-based position.
    pub index: u64,
}

/// FR-286's common stop record.
///
/// Rule S1: `steps` is a build-specific diagnostic. It is excluded from
/// equality and every portable comparison, is never stored in an
/// identity and has no default. Equality over two records is the comparison
/// the standard allows.
#[derive(Clone, Debug)]
#[must_use]
pub struct StopRecord {
    /// Why the operation stopped.
    pub cause: StopCause,
    /// The dotted setting that raises the bound, when the stop has one.
    pub setting: Option<&'static str>,
    /// The configured bound, when the stop has one.
    pub bound: Option<u64>,
    /// What was needed, when the stop has a size or count.
    pub needed: Option<StopNeeded>,
    /// The source location of the operation that stopped.
    pub location: Option<Location>,
    /// The evaluator's call stack, outermost first.
    pub call_stack: Vec<CallFrame>,
    /// The route's own search position, when it has one.
    pub position: Option<RoutePosition>,
    /// The diagnostic step count at the stop. Build-specific (rule S1).
    pub steps: Option<u64>,
}

impl PartialEq for StopRecord {
    fn eq(&self, other: &Self) -> bool {
        self.cause == other.cause
            && self.setting == other.setting
            && self.bound == other.bound
            && self.needed == other.needed
            && self.location == other.location
            && self.call_stack == other.call_stack
            && self.position == other.position
    }
}

impl Eq for StopRecord {}

impl Hash for StopRecord {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.cause.hash(state);
        self.setting.hash(state);
        self.bound.hash(state);
        self.needed.hash(state);
        self.location.hash(state);
        self.call_stack.hash(state);
        self.position.hash(state);
    }
}

/// A count above the `u64` wire range is a lower bound of `u64::MAX`.
fn needed_amount(needed: u128) -> Needed {
    u64::try_from(needed).map_or(Needed::AtLeast(u64::MAX), Needed::Exact)
}

/// A borrowed FR-286 wire view of a [`StopRecord`].
///
/// `filament-exact::Location` has no generic Serde form. Supply the caller's
/// typed location projection; the rest of FR-286's stop shape, including the
/// build-specific `steps` string, is serialized here.
#[cfg(feature = "json-object")]
pub struct StopRecordWire<'a, Where, Project> {
    record: &'a StopRecord,
    project: Project,
    where_type: core::marker::PhantomData<fn() -> Where>,
}

impl StopRecord {
    /// Construct the common record for a named discrete search bound.
    ///
    /// `needed` is the count that the refused visit would have reached. A
    /// count larger than FR-286's `u64` wire range is represented as a lower
    /// bound, since at least `u64::MAX` visits were needed.
    ///
    /// `setting` must be the non-empty dotted setting that raises the bound.
    pub fn search_limit(setting: &'static str, bound: u64, needed: u128) -> Self {
        let needed = StopNeeded {
            amount: needed_amount(needed),
            unit: StopUnit::Count,
        };
        Self::bounded(StopCause::SearchLimit, setting, bound, needed)
    }

    /// Construct the common record for a named bound with an explicit cause
    /// and unit. `needed` is the measured size or attempted count at refusal.
    ///
    /// # Errors
    ///
    /// [`InvalidLimit`] for a deadline or cancel cause or an empty setting.
    pub fn named_limit(
        cause: StopCause,
        setting: &'static str,
        bound: u64,
        needed: u128,
        unit: StopUnit,
    ) -> Result<Self, InvalidLimit> {
        Self::limit(
            cause,
            setting,
            bound,
            StopNeeded {
                amount: needed_amount(needed),
                unit,
            },
        )
    }

    /// Project this record to its FR-286 JSON wire shape.
    ///
    /// The projection is applied to the primary location and every call-frame
    /// location. `Where` must implement [`Serialize`].
    #[must_use]
    #[cfg(feature = "json-object")]
    #[implements("FSL-FR-286-AC-5")]
    pub fn wire<Where, Project>(&self, project: Project) -> StopRecordWire<'_, Where, Project>
    where
        Project: Fn(&Location) -> Where,
    {
        StopRecordWire {
            record: self,
            project,
            where_type: core::marker::PhantomData,
        }
    }
}

#[cfg(feature = "json-object")]
impl<Where, Project> Serialize for StopRecordWire<'_, Where, Project>
where
    Where: Serialize,
    Project: Fn(&Location) -> Where,
{
    #[implements("FSL-FR-286-AC-5")]
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct NeededWire {
            kind: &'static str,
            amount: Option<U64String>,
            unit: &'static str,
        }

        #[derive(Serialize)]
        struct FrameWire<Where> {
            callee: String,
            location: Option<Where>,
        }

        #[derive(Serialize)]
        struct PositionWire {
            kind: &'static str,
            index: U64String,
        }

        let record = self.record;
        let needed = record.needed.map(|needed| {
            let (kind, amount) = match needed.amount {
                Needed::Exact(amount) => ("exact", Some(amount)),
                Needed::AtLeast(amount) => ("at-least", Some(amount)),
                Needed::Unrepresentable => ("unrepresentable", None),
            };
            NeededWire {
                kind,
                amount: amount.map(U64String),
                unit: needed.unit.as_str(),
            }
        });
        let location = record.location.as_ref().map(&self.project);
        let call_stack = (!record.call_stack.is_empty()).then(|| {
            record
                .call_stack
                .iter()
                .map(|frame| FrameWire {
                    callee: frame.callee.clone(),
                    location: frame.location.as_ref().map(&self.project),
                })
                .collect::<Vec<_>>()
        });
        let position = record.position.map(|position| PositionWire {
            kind: position.kind,
            index: U64String(position.index),
        });
        let mut output =
            serializer.serialize_struct("StopRecord", 7 + usize::from(record.steps.is_some()))?;
        output.serialize_field("cause", record.cause.as_str())?;
        output.serialize_field("setting", &record.setting)?;
        output.serialize_field("bound", &record.bound.map(U64String))?;
        output.serialize_field("needed", &needed)?;
        output.serialize_field("location", &location)?;
        output.serialize_field("call_stack", &call_stack)?;
        output.serialize_field("position", &position)?;
        if let Some(steps) = record.steps {
            output.serialize_field("steps", &U64String(steps))?;
        }
        output.end()
    }
}

#[cfg(feature = "json-object")]
#[derive(Serialize)]
#[serde(transparent)]
struct U64String(#[serde(serialize_with = "serialize_u64_string")] u64);

#[cfg(feature = "json-object")]
fn serialize_u64_string<S: Serializer>(value: &u64, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_str(value)
}

#[cfg(test)]
#[cfg(feature = "json-object")]
mod wire_tests {
    use super::{StopCause, StopNeeded, StopRecord, StopUnit};
    use crate::Needed;
    use alloc::{string::String, vec::Vec};
    use ix_trace_rs::trace;

    #[trace("FSL-FR-286-AC-5")]
    #[test]
    fn wire_preserves_step_diagnostics_and_portable_fields() {
        let record = StopRecord {
            cause: StopCause::SearchLimit,
            setting: Some("search.max_states"),
            bound: Some(7),
            needed: Some(StopNeeded {
                amount: Needed::AtLeast(8),
                unit: StopUnit::Count,
            }),
            location: None,
            call_stack: Vec::new(),
            position: Some(super::RoutePosition {
                kind: "state",
                index: 3,
            }),
            steps: Some(19),
        };
        let wire = serde_json::to_value(record.wire(|_| String::from("location")))
            .expect("stop record wire serializes");
        assert_eq!(wire["cause"], "search-limit");
        assert_eq!(wire["bound"], "7");
        assert_eq!(wire["needed"]["kind"], "at-least");
        assert_eq!(wire["needed"]["amount"], "8");
        assert_eq!(wire["position"]["index"], "3");
        assert_eq!(wire["steps"], "19");
    }

    #[trace("FSL-FR-286-AC-5")]
    #[test]
    fn wire_omits_steps_when_absent_and_never_writes_null() {
        let record = StopRecord::interruption(crate::CancelCause::Requested);
        let wire = serde_json::to_value(record.wire(|_| String::from("location")))
            .expect("stop record wire serializes");
        let object = wire.as_object().expect("a stop record is an object");
        assert!(!object.contains_key("steps"));
        assert_eq!(wire["cause"], "cancelled");
        assert!(wire["bound"].is_null());
        assert!(wire["needed"].is_null());
    }
}

/// The setting a stop names for the live-frame bound.
pub const LIVE_FRAMES_SETTING: &str = "evaluation.live_occurrences";

/// The setting a deadline stop names.
pub const DEADLINE_SETTING: &str = "evaluation.deadline_ms";

/// The setting of one kernel value-limit dimension (`value.<field>`), or the
/// live-frame setting for the session dimension.
#[must_use]
pub const fn limit_setting(kind: LimitKind) -> &'static str {
    match kind {
        LimitKind::IntegerBits => "value.integer_bits",
        LimitKind::DecimalDigits => "value.decimal_digits",
        LimitKind::ScaleExpansion => "value.scale_expansion",
        LimitKind::TextInputBytes => "value.text_input_bytes",
        LimitKind::TextScalars => "value.text_scalars",
        LimitKind::NormalizedScalars => "value.normalized_scalars",
        LimitKind::UnitEdges => "value.unit_edges",
        LimitKind::ValueOccurrences => "value.value_occurrences",
        LimitKind::LiveOccurrences => LIVE_FRAMES_SETTING,
    }
}

/// A kernel refusal that is not a bound stop: it carries no cause, setting or
/// bound, so it is returned unchanged for its own outcome.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NotAStop(pub Stop);

impl StopRecord {
    /// A record with no setting, bound or amount: valid only for the
    /// interruption causes, so it stays private.
    fn bare(cause: StopCause) -> Self {
        Self {
            cause,
            setting: None,
            bound: None,
            needed: None,
            location: None,
            call_stack: Vec::new(),
            position: None,
            steps: None,
        }
    }

    /// A bound stop: its cause, the setting that raises it, the bound and the
    /// size or count that did not fit.
    ///
    /// # Errors
    ///
    /// [`InvalidLimit`] for a deadline or cancel cause (use
    /// [`Self::interruption`]) or an empty setting.
    pub fn limit(
        cause: StopCause,
        setting: &'static str,
        bound: u64,
        needed: StopNeeded,
    ) -> Result<Self, InvalidLimit> {
        if cause.class() == StopClass::Interrupted {
            return Err(InvalidLimit::Interruption(cause));
        }
        if setting.is_empty() {
            return Err(InvalidLimit::EmptySetting);
        }
        Ok(Self::bounded(cause, setting, bound, needed))
    }

    fn bounded(cause: StopCause, setting: &'static str, bound: u64, needed: StopNeeded) -> Self {
        Self {
            setting: Some(setting),
            bound: Some(bound),
            needed: Some(needed),
            ..Self::bare(cause)
        }
    }

    /// A cancel or deadline stop: its own cause, no bound and never a verdict.
    pub fn interruption(cause: CancelCause) -> Self {
        let cause = StopCause::from(cause);
        Self {
            setting: (cause == StopCause::Deadline).then_some(DEADLINE_SETTING),
            ..Self::bare(cause)
        }
    }

    /// Classify a kernel [`Stop`] into the common record, before the
    /// execution context adds location, stack, position and steps.
    ///
    /// `storage_setting` names the owner whose byte bound a storage stop
    /// reached. A semantic refusal and a physical allocation or capacity
    /// failure are not bound stops and come back unchanged.
    ///
    /// # Errors
    ///
    /// Returns [`NotAStop`] for `Semantic`, `Physical::Allocation` and
    /// `Physical::Capacity`.
    #[implements("FSL-FR-255-AC-1", "FSL-FR-286-AC-5")]
    pub fn from_kernel(stop: Stop, storage_setting: &'static str) -> Result<Self, NotAStop> {
        match stop {
            Stop::ValueLimit {
                limit,
                bound,
                needed,
            } => {
                let cause = match limit {
                    LimitKind::LiveOccurrences => StopCause::LiveFrames,
                    LimitKind::IntegerBits
                    | LimitKind::DecimalDigits
                    | LimitKind::ScaleExpansion
                    | LimitKind::TextInputBytes
                    | LimitKind::TextScalars
                    | LimitKind::NormalizedScalars
                    | LimitKind::UnitEdges
                    | LimitKind::ValueOccurrences => StopCause::ValueLimit,
                };
                let needed = StopNeeded {
                    amount: needed,
                    unit: StopUnit::of_limit(limit),
                };
                Ok(Self::bounded(cause, limit_setting(limit), bound, needed))
            }
            Stop::Cancelled { cause } => Ok(Self::interruption(cause)),
            Stop::Physical(PhysicalStop::WorkspaceLimit {
                class: _,
                bound,
                requested,
            }) => {
                let needed = StopNeeded {
                    amount: requested,
                    unit: StopUnit::Bytes,
                };
                Ok(Self::bounded(
                    StopCause::StorageLimit,
                    storage_setting,
                    bound,
                    needed,
                ))
            }
            stop @ (Stop::Semantic(_)
            | Stop::Physical(
                PhysicalStop::Allocation { .. } | PhysicalStop::Capacity { .. },
            )) => Err(NotAStop(stop)),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    use super::{
        InvalidLimit, NotAStop, StopCause, StopNeeded, StopRecord, StopUnit, DEADLINE_SETTING,
        LIVE_FRAMES_SETTING,
    };
    use crate::{CancelCause, LimitKind, Needed, PhysicalStop, SemanticStop, Stop, StorageClass};
    use ix_trace_rs::trace;

    fn hash_of(record: &StopRecord) -> u64 {
        let mut hasher = DefaultHasher::new();
        record.hash(&mut hasher);
        hasher.finish()
    }

    fn count(amount: Needed) -> StopNeeded {
        StopNeeded {
            amount,
            unit: StopUnit::Count,
        }
    }

    #[trace("FSL-FR-286-AC-5")]
    #[test]
    fn named_search_limit_has_the_common_stop_shape() {
        let record = StopRecord::search_limit("model.declaration_records", 1010, 1011);
        assert_eq!(record.cause, StopCause::SearchLimit);
        assert_eq!(record.setting, Some("model.declaration_records"));
        assert_eq!(record.bound, Some(1010));
        assert_eq!(record.needed, Some(count(Needed::Exact(1011))));
    }

    #[trace("FSL-FR-286-AC-5")]
    #[test]
    fn hash_and_equality_ignore_the_build_specific_steps() {
        let mut with_steps = StopRecord::search_limit("search.max_states", 7, 8);
        let without_steps = with_steps.clone();
        with_steps.steps = Some(41);
        assert_eq!(with_steps, without_steps);
        assert_eq!(hash_of(&with_steps), hash_of(&without_steps));
        let other_bound = StopRecord::search_limit("search.max_states", 9, 8);
        assert_ne!(hash_of(&other_bound), hash_of(&without_steps));
    }

    #[trace("FSL-FR-286-AC-5")]
    #[test]
    fn named_limit_clamps_a_count_above_u64_to_a_lower_bound() {
        let above = u128::from(u64::MAX) + 1;
        let record = StopRecord::search_limit("search.max_states", 1, above);
        assert_eq!(record.needed, Some(count(Needed::AtLeast(u64::MAX))));
        let at_max = StopRecord::named_limit(
            StopCause::StorageLimit,
            "storage.retained_bytes",
            1,
            u128::from(u64::MAX),
            StopUnit::Bytes,
        )
        .expect("a storage bound is a valid limit");
        assert_eq!(
            at_max.needed,
            Some(StopNeeded {
                amount: Needed::Exact(u64::MAX),
                unit: StopUnit::Bytes,
            })
        );
    }

    #[trace("FSL-FR-286-AC-5")]
    #[test]
    fn bound_constructors_refuse_what_the_schema_refuses() {
        for cause in [StopCause::Deadline, StopCause::Cancelled] {
            assert_eq!(
                StopRecord::named_limit(cause, "evaluation.deadline_ms", 1, 2, StopUnit::Count),
                Err(InvalidLimit::Interruption(cause))
            );
            assert_eq!(
                StopRecord::limit(cause, "x.y", 1, count(Needed::Exact(2))),
                Err(InvalidLimit::Interruption(cause))
            );
        }
        assert_eq!(
            StopRecord::limit(StopCause::ValueLimit, "", 1, count(Needed::Exact(2))),
            Err(InvalidLimit::EmptySetting)
        );
        for cause in StopCause::ALL {
            let built = StopRecord::limit(cause, "x.y", 1, count(Needed::Exact(2)));
            assert_eq!(
                built.is_ok(),
                cause.class() == super::StopClass::Deterministic
            );
        }
    }

    #[trace("FSL-FR-286-AC-5")]
    #[test]
    fn cancel_and_deadline_stops_carry_no_bound() {
        let cancelled = StopRecord::interruption(CancelCause::Requested);
        assert_eq!(cancelled.cause, StopCause::Cancelled);
        let deadline = StopRecord::interruption(CancelCause::Deadline);
        assert_eq!(deadline.cause, StopCause::Deadline);
        assert_eq!(deadline.setting, Some(DEADLINE_SETTING));
        assert_eq!(cancelled.setting, None);
        for record in [&cancelled, &deadline] {
            assert_eq!(record.bound, None);
            assert_eq!(record.needed, None);
        }
        let kernel = StopRecord::from_kernel(
            Stop::Cancelled {
                cause: CancelCause::Deadline,
            },
            "storage.retained_bytes",
        )
        .expect("a kernel cancel is a stop");
        assert_eq!(kernel, deadline);
    }

    #[trace("FSL-FR-255-AC-1", "FSL-FR-286-AC-5")]
    #[test]
    fn from_kernel_maps_causes_settings_and_units() {
        let live = StopRecord::from_kernel(
            Stop::ValueLimit {
                limit: LimitKind::LiveOccurrences,
                bound: 3,
                needed: Needed::Exact(4),
            },
            "storage.retained_bytes",
        )
        .expect("a live-frame limit is a stop");
        assert_eq!(live.cause, StopCause::LiveFrames);
        assert_eq!(live.setting, Some(LIVE_FRAMES_SETTING));
        assert_eq!(live.bound, Some(3));
        assert_eq!(
            live.needed,
            Some(StopNeeded {
                amount: Needed::Exact(4),
                unit: StopUnit::Frames,
            })
        );

        let value = StopRecord::from_kernel(
            Stop::ValueLimit {
                limit: LimitKind::IntegerBits,
                bound: 64,
                needed: Needed::AtLeast(65),
            },
            "storage.retained_bytes",
        )
        .expect("a value limit is a stop");
        assert_eq!(value.cause, StopCause::ValueLimit);
        assert_eq!(value.setting, Some("value.integer_bits"));
        assert_eq!(
            value.needed,
            Some(StopNeeded {
                amount: Needed::AtLeast(65),
                unit: StopUnit::Bits,
            })
        );

        let storage = StopRecord::from_kernel(
            Stop::Physical(PhysicalStop::WorkspaceLimit {
                class: StorageClass::Retained,
                bound: 4096,
                requested: Needed::Unrepresentable,
            }),
            "storage.retained_bytes",
        )
        .expect("a workspace limit is a stop");
        assert_eq!(storage.cause, StopCause::StorageLimit);
        assert_eq!(storage.setting, Some("storage.retained_bytes"));
        assert_eq!(storage.bound, Some(4096));
        assert_eq!(
            storage.needed,
            Some(StopNeeded {
                amount: Needed::Unrepresentable,
                unit: StopUnit::Bytes,
            })
        );
    }

    #[trace("FSL-FR-255-AC-1")]
    #[test]
    fn from_kernel_returns_non_bound_stops_unchanged() {
        for stop in [
            Stop::Semantic(SemanticStop::IntegerSpelling),
            Stop::Physical(PhysicalStop::Allocation { requested_bytes: 8 }),
            Stop::Physical(PhysicalStop::Capacity {
                requested: Needed::Unrepresentable,
            }),
        ] {
            assert_eq!(
                StopRecord::from_kernel(stop.clone(), "storage.retained_bytes"),
                Err(NotAStop(stop))
            );
        }
    }
}
