// SPDX-License-Identifier: AGPL-3.0-or-later
mod cancellation;
mod edges;
mod kernel;
mod retention;

use crate::{StorageBudget, StorageClass, ValueLimits};

/// Diagnostic measurement inputs may be set to the settings owner's final
/// limits without changing production code. The eight values follow
/// LimitKind::ALL; the ninth is the workspace byte bound.
fn timing_configuration() -> (ValueLimits, u64) {
    let values = std::env::var("QSL_KERNEL_FIXTURE_LIMITS").ok().map_or(
        [8192, 4096, 4096, 16384, 8192, 8192, 1024, 8192, 16777216],
        |text| {
            let values: alloc::vec::Vec<u64> = text
                .split(',')
                .map(|part| part.trim().parse().expect("unsigned fixture limit"))
                .collect();
            values
                .try_into()
                .expect("eight value limits and workspace bytes")
        },
    );
    let [integer_bits, decimal_digits, scale_expansion, text_input_bytes, text_scalars, normalized_scalars, unit_edges, value_occurrences, workspace] =
        values;
    assert!(integer_bits >= 128 && decimal_digits >= 32 && scale_expansion >= 1);
    assert!(text_input_bytes >= 16 && text_scalars >= 8 && normalized_scalars >= 16);
    assert!(value_occurrences >= 16 && workspace >= 4096);
    (
        ValueLimits {
            integer_bits,
            decimal_digits,
            scale_expansion,
            text_input_bytes,
            text_scalars,
            normalized_scalars,
            unit_edges,
            value_occurrences,
        },
        workspace,
    )
}

fn timing_storage() -> StorageBudget {
    StorageBudget::new(StorageClass::Workspace, timing_configuration().1)
}

fn timing_size(value: u64) -> usize {
    usize::try_from(value).expect("measurement input fits native size")
}
