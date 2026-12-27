// SPDX-License-Identifier: AGPL-3.0-or-later
#![cfg(all(not(kani), not(feature = "test-support")))]

use core::panic::{RefUnwindSafe, UnwindSafe};

use filament_exact::Cancel;
use ix_trace_rs::trace;

#[trace("FR-383-AC-2")]
#[test]
fn public_cancellation_handles_keep_their_unwind_safety() {
    fn accepts_unwind_safe(_: impl UnwindSafe + RefUnwindSafe) {}

    let caller = Cancel::new();
    accepts_unwind_safe(caller.clone());
    accepts_unwind_safe(caller.with_deadline(|| false));
}
