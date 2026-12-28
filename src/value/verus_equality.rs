// SPDX-License-Identifier: AGPL-3.0-or-later
//! Structural Decimal projection with opaque payloads for the other variants.

use super::*;

verus! {

impl Value {
    /// The owner-issued Decimal variant, with its retained payload.
    pub(crate) open spec fn decimal_view(&self) -> Option<Decimal> {
        match self {
            Self::Decimal(value) => Some(*value),
            _ => None,
        }
    }

    /// A completed copy of an inline Decimal retains its exact pairs.
    pub closed spec fn preserves_inline_decimal_copy(&self, original: &Self) -> bool {
        match original.decimal_view() {
            Some(decimal) if decimal.retained_inline().is_some() && decimal.normalized_inline().is_some()
                => match self.decimal_view() {
                    Some(copy) => copy.preserves_inline_copy(&decimal),
                    None => false,
                },
            _ => true,
        }
    }
}

#[verifier::external_type_specification]
#[verifier::external_body]
pub struct ExValueRational(Rational);

#[verifier::external_type_specification]
#[verifier::external_body]
pub struct ExValueIeeeValue(IeeeValue);

#[verifier::external_type_specification]
#[verifier::external_body]
pub struct ExValueQuantity(Quantity);

#[verifier::external_type_specification]
#[verifier::external_body]
pub struct ExValueText(Text);

#[verifier::external_type_specification]
#[verifier::external_body]
pub struct ExValueNativeString(NativeString);

#[verifier::external_type_specification]
#[verifier::external_body]
pub struct ExValueNativeBytes(NativeBytes);

#[verifier::external_type_specification]
#[verifier::external_body]
pub struct ExValueJsonObject(JsonObject);

#[verifier::external_type_specification]
#[verifier::external_body]
pub struct ExValueClockPlaceReference(ClockPlaceReference);

#[verifier::external_type_specification]
#[verifier::external_body]
pub struct ExValueUuid(Uuid);

#[verifier::external_type_specification]
#[verifier::external_body]
pub struct ExValueTimestamp(Timestamp);

#[verifier::external_type_specification]
#[verifier::external_body]
pub struct ExValueEnumMember(EnumMember);

#[verifier::external_type_specification]
#[verifier::external_body]
pub struct ExValuePopulationId(PopulationId);

#[verifier::external_type_specification]
#[verifier::external_body]
pub struct ExValueOption(OptionValue);

#[verifier::external_type_specification]
#[verifier::external_body]
pub struct ExValueComposite(CompositeValue);

#[verifier::external_type_specification]
#[verifier::external_body]
pub struct ExValueUnion(UnionValue);

#[verifier::external_type_specification]
#[verifier::external_body]
pub struct ExValueCollection(CollectionValue);

#[verifier::external_type_specification]
#[verifier::external_body]
pub struct ExValueMap(MapValue);

#[verifier::external_type_specification]
#[verifier::external_body]
pub struct ExValueObjectReference(ObjectReference);

#[verifier::external_type_specification]
#[verifier::external_body]
#[verifier::reject_recursive_types(T)]
pub struct ExValueArc<T: ?Sized>(ValueArc<T>);

} // verus!
