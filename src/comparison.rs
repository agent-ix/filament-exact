// SPDX-License-Identifier: AGPL-3.0-or-later
//! Scalar comparison operators and the type-checking refusals that precede
//! evaluation.
//!
//! An [`IllTyped`] comparison is `refused { code: ill_typed }` at type checking;
//! it is not a peer [`crate::outcome::Outcome`] and consumes no charge.
//!
//! [`ComparisonOperator::holds`] is `pub`: it is a pure decision over an
//! already-computed `Ordering`, so exposing it exposes no unmetered
//! computation.

use core::cmp::Ordering;

/// A comparison request.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ComparisonOperator {
    /// `==`.
    Equal,
    /// `!=`.
    NotEqual,
    /// `<`.
    Less,
    /// `<=`.
    LessOrEqual,
    /// `>`.
    Greater,
    /// `>=`.
    GreaterOrEqual,
}

impl ComparisonOperator {
    /// Every operator.
    pub const ALL: [Self; 6] = [
        Self::Equal,
        Self::NotEqual,
        Self::Less,
        Self::LessOrEqual,
        Self::Greater,
        Self::GreaterOrEqual,
    ];

    /// Whether the operator needs an ordering rather than only identity.
    pub fn is_ordering(self) -> bool {
        match self {
            Self::Equal | Self::NotEqual => false,
            Self::Less | Self::LessOrEqual | Self::Greater | Self::GreaterOrEqual => true,
        }
    }

    /// Decide the operator over an exact ordering of its operands.
    ///
    /// `pub`, not `pub(crate)`: a caller's own text comparison, which
    /// returns its own outcome type, calls it directly. It is a pure decision over an
    /// already-computed `Ordering`, so widening charges or exposes nothing.
    pub fn holds(self, ordering: Ordering) -> bool {
        match self {
            Self::Equal => ordering.is_eq(),
            Self::NotEqual => ordering.is_ne(),
            Self::Less => ordering.is_lt(),
            Self::LessOrEqual => ordering.is_le(),
            Self::Greater => ordering.is_gt(),
            Self::GreaterOrEqual => ordering.is_ge(),
        }
    }
}

/// The type-checking refusal `refused { code: ill_typed }`.
///
/// It is also the refusal of a malformed declared type.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, thiserror::Error)]
#[error("ill_typed: {cause:?}")]
pub struct IllTyped {
    /// Why the comparison has no common type.
    pub cause: IllTypedCause,
}

impl IllTyped {
    /// Stable refusal code.
    pub const CODE: &'static str = "ill_typed";
}

/// The typed reason for an [`IllTyped`] refusal.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[cfg_attr(feature = "json-object", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "json-object", serde(rename_all = "kebab-case"))]
pub enum IllTypedCause {
    /// The operands use different text profiles and no explicit common-profile
    /// conversion was applied.
    DistinctTextProfiles,
    /// The operands are members of different enum declaration nodes.
    DistinctEnumDeclarations,
    /// An ordering operator was applied to an unordered enumeration.
    UnorderedEnumOrdering,
    /// Quantity operands, or a conversion's source and target, have
    /// incompatible dimensions.
    IncompatibleDimensions,
    /// Arithmetic was applied to a unit whose composed root offset is nonzero.
    AffineUnitArithmetic,
    /// Addition, subtraction or comparison of operands in different units;
    /// conversion never occurs implicitly.
    DistinctUnits,
    /// A `Decimal[lo, hi; smin, smax; mode]` declaration has `lo > hi`,
    /// `smin > smax` or `smax > u32::MAX`.
    MalformedDecimalType,
    /// A `Quantity<U>[min, max]` declaration has a bound in a unit other
    /// than `U`.
    MalformedBoundedQuantityType,
    /// IEEE operands have different widths and no explicit width conversion
    /// was selected.
    DistinctIeeeWidths,
    /// An IEEE operation or comparison mixes an IEEE operand with an exact
    /// integer, rational or decimal operand.
    IeeeWithExactOperand,
    /// An IEEE value is converted directly to `Decimal`, `Integer` or
    /// `Int[..]`; only a `Rational[..]` target is defined.
    IeeeToNonRationalExact,
    /// `type-mismatch`: the operands or a value and its expected
    /// position have no common declared type and no admitted conversion.
    TypeMismatch,
    /// `operator-ineligible`: the operator is not defined for the
    /// operand type, such as `=` on an IEEE-bearing type.
    OperatorIneligible,
    /// `ambiguous-literal`: a collection or `rational` literal has no
    /// unique expected type.
    AmbiguousLiteral,
}

impl IllTypedCause {
    /// The closed `cause` tag, for the causes the complete-V1 cause
    /// table names.
    pub fn tag(self) -> Option<&'static str> {
        match self {
            Self::TypeMismatch => Some("type-mismatch"),
            Self::OperatorIneligible => Some("operator-ineligible"),
            Self::AmbiguousLiteral => Some("ambiguous-literal"),
            Self::DistinctTextProfiles
            | Self::DistinctEnumDeclarations
            | Self::UnorderedEnumOrdering
            | Self::IncompatibleDimensions
            | Self::AffineUnitArithmetic
            | Self::DistinctUnits
            | Self::MalformedDecimalType
            | Self::MalformedBoundedQuantityType
            | Self::DistinctIeeeWidths
            | Self::IeeeWithExactOperand
            | Self::IeeeToNonRationalExact => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use core::cmp::Ordering;

    use super::*;

    /// each comparison operator decides its Boolean from an exact
    /// ordering exactly as its QSpec-FR-149 name reads.
    #[test]
    fn holds_matches_the_operator_name() {
        assert!(ComparisonOperator::Less.holds(Ordering::Less));
        assert!(!ComparisonOperator::Less.holds(Ordering::Equal));
        assert!(ComparisonOperator::GreaterOrEqual.holds(Ordering::Equal));
        assert!(!ComparisonOperator::Equal.holds(Ordering::Greater));
    }

    /// only the three catalogued causes have a `tag`; every
    /// other cause is a kernel-internal reason with no closed spelling.
    #[test]
    fn only_catalogued_causes_have_a_tag() {
        assert_eq!(IllTypedCause::TypeMismatch.tag(), Some("type-mismatch"));
        assert_eq!(IllTypedCause::DistinctUnits.tag(), None);
    }
}
