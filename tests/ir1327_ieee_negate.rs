// SPDX-License-Identifier: AGPL-3.0-or-later
//! Public IEEE sign negation and native meter evidence.

use filament_exact::{
    evaluate_ieee, Bounds, IeeeOperation, IeeeOperationKind, IeeeValue, IeeeWidth, RoundingMode,
    ValueLimits,
};
use filament_exact::{Integer, LimitKind, Outcome};

fn limits(width: u64, work: u64) -> ValueLimits {
    ValueLimits {
        integer_bits: width,
        decimal_digits: 0,
        scale_expansion: 0,
        text_input_bytes: 0,
        text_scalars: 0,
        normalized_scalars: 0,
        unit_edges: 0,
        value_occurrences: 1,
    }
}

fn value(width: IeeeWidth, bits: u64) -> IeeeValue {
    match width {
        IeeeWidth::Binary32 => IeeeValue::binary32(u32::try_from(bits).unwrap()),
        IeeeWidth::Binary64 => IeeeValue::binary64(bits),
    }
}

/// Trace: FR-394-AC-1, FR-394-AC-2
#[test]
fn negate_flips_only_sign_for_qspec_patterns_under_every_mode() {
    // QSpec FR-148-AC-11 names these representative bit patterns and modes.
    for (width, mask, patterns) in [
        (
            IeeeWidth::Binary32,
            0x8000_0000,
            &[
                0x3f80_0000,
                0,
                0x8000_0000,
                0x7f80_0000,
                0x7f80_0001,
                0xffc0_0005,
            ][..],
        ),
        (
            IeeeWidth::Binary64,
            0x8000_0000_0000_0000,
            &[
                0x3ff0_0000_0000_0000,
                0,
                0x8000_0000_0000_0000,
                0x7ff0_0000_0000_0000,
                0x7ff0_0000_0000_0001,
                0xfff8_0000_0000_0005,
            ][..],
        ),
    ] {
        for &bits in patterns {
            for mode in RoundingMode::ALL {
                let source = value(width, bits);
                assert_eq!(
                    IeeeOperation::Negate(source).kind(),
                    IeeeOperationKind::Negate
                );
                let result = evaluate_ieee(
                    IeeeOperation::Negate(source),
                    mode,
                    &mut Bounds::new(
                        limits(width.bits().into(), 2),
                        filament_exact::Cancel::new(),
                    ),
                    &filament_exact::StorageBudget::new(
                        filament_exact::StorageClass::Workspace,
                        1 << 30,
                    ),
                )
                .unwrap()
                .completed()
                .expect("negation completes");
                assert_eq!(result.value().width(), width);
                assert_eq!(
                    result.value().bits(),
                    bits ^ mask,
                    "{width:?} {bits:#x} {mode:?}"
                );
                assert!(result.flags().is_empty());
                assert_eq!(result.provenance().width(), width);
                assert_eq!(result.provenance().rounding(), mode);
                assert_eq!(result.value().is_signaling_nan(), source.is_signaling_nan());
                let restored = evaluate_ieee(
                    IeeeOperation::Negate(result.value()),
                    mode,
                    &mut Bounds::new(
                        limits(width.bits().into(), 2),
                        filament_exact::Cancel::new(),
                    ),
                    &filament_exact::StorageBudget::new(
                        filament_exact::StorageClass::Workspace,
                        1 << 30,
                    ),
                )
                .unwrap()
                .completed()
                .expect("second negation completes");
                assert_eq!(restored.value().bits(), bits);
            }
        }
    }
}
