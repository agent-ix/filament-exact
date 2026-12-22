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
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StopNeeded {
    /// The exact, at-least or unrepresentable amount.
    pub amount: Needed,
    /// What the amount counts.
    pub unit: StopUnit,
}

impl Hash for StopNeeded {
    fn hash<H: Hasher>(&self, state: &mut H) {
        match self.amount {
            Needed::Exact(amount) => (0_u8, amount).hash(state),
            Needed::AtLeast(amount) => (1_u8, amount).hash(state),
            Needed::Unrepresentable => 2_u8.hash(state),
        }
        self.unit.hash(state);
    }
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
    #[must_use]
    pub fn search_limit(setting: &'static str, bound: u64, needed: u128) -> Self {
        Self::named_limit(StopCause::SearchLimit, setting, bound, needed, StopUnit::Count)
    }

    /// Construct the common record for a named bound with an explicit cause
    /// and unit. `needed` is the measured size or attempted count at refusal.
    #[must_use]
    pub fn named_limit(
        cause: StopCause,
        setting: &'static str,
        bound: u64,
        needed: u128,
        unit: StopUnit,
    ) -> Self {
        let amount = if needed <= u128::from(u64::MAX) {
            Needed::Exact(needed as u64)
        } else {
            Needed::AtLeast(u64::MAX)
        };
        Self::limit(
            cause,
            setting,
            bound,
            StopNeeded {
                amount,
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
    #[implements("FR-286-AC-5")]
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
    #[implements("FR-286-AC-5")]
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
        let mut output = serializer.serialize_struct("StopRecord", 8)?;
        output.serialize_field("cause", record.cause.as_str())?;
        output.serialize_field("setting", &record.setting)?;
        output.serialize_field("bound", &record.bound.map(U64String))?;
        output.serialize_field("needed", &needed)?;
        output.serialize_field("location", &location)?;
        output.serialize_field("call_stack", &call_stack)?;
        output.serialize_field("position", &position)?;
        output.serialize_field("steps", &record.steps.map(U64String))?;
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
    use alloc::vec::Vec;
    use crate::Needed;
    use ix_trace_rs::trace;

    #[trace("FR-286-AC-5")]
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
        let wire = serde_json::to_value(record.wire(|_| "location".to_owned()))
            .expect("stop record wire serializes");
        assert_eq!(wire["cause"], "search-limit");
        assert_eq!(wire["bound"], "7");
        assert_eq!(wire["needed"]["kind"], "at-least");
        assert_eq!(wire["needed"]["amount"], "8");
        assert_eq!(wire["position"]["index"], "3");
        assert_eq!(wire["steps"], "19");
    }

    #[test]
    fn named_search_limit_has_the_common_stop_shape() {
        let record = StopRecord::search_limit("model.declaration_records", 1010, 1011);
        assert_eq!(record.cause, StopCause::SearchLimit);
        assert_eq!(record.setting, Some("model.declaration_records"));
        assert_eq!(record.bound, Some(1010));
        assert_eq!(
            record.needed,
            Some(StopNeeded {
                amount: Needed::Exact(1011),
                unit: StopUnit::Count,
            })
        );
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
    /// A stop with no location, stack, position or steps yet; the execution
    /// context fills those.
    pub(crate) fn bare(cause: StopCause) -> Self {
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
    pub(crate) fn limit(
        cause: StopCause,
        setting: &'static str,
        bound: u64,
        needed: StopNeeded,
    ) -> Self {
        Self {
            setting: Some(setting),
            bound: Some(bound),
            needed: Some(needed),
            ..Self::bare(cause)
        }
    }

    /// A cancel or deadline stop: its own cause, no bound and never a verdict.
    pub(crate) fn interruption(cause: CancelCause) -> Self {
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
    #[implements("FR-255-AC-1", "FR-286-AC-5")]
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
                Ok(Self::limit(cause, limit_setting(limit), bound, needed))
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
                Ok(Self::limit(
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
