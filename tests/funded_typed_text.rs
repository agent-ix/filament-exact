// SPDX-License-Identifier: AGPL-3.0-or-later
//! The reached typed UTF-8 owner shares reserved copy without byte validation.
use filament_exact::{
    Reservation, ReservationDenied, TextPayload, TextPayloadError, TextProvenance,
    TextReservationError,
};
use ix_trace_rs::trace;

#[derive(Default)]
struct Admission {
    seen: usize,
    denied: Option<usize>,
    blocks: u64,
    bytes: u64,
    initialized: usize,
}
impl Admission {
    fn event(&mut self) -> Result<(), ReservationDenied> {
        let at = self.seen;
        self.seen += 1;
        if Some(at) == self.denied {
            Err(ReservationDenied)
        } else {
            Ok(())
        }
    }
}
impl Reservation for Admission {
    fn initialize_payload(
        &mut self,
        _retention: filament_exact::ValueRetention,
        bytes: usize,
    ) -> Result<(), ReservationDenied> {
        self.event()?;
        assert_eq!(
            self.blocks, 0,
            "initialization permission precedes allocation"
        );
        self.initialized += bytes;
        Ok(())
    }
    fn reserve(&mut self, bytes: usize) -> Result<(), ReservationDenied> {
        self.event()?;
        self.blocks += 1;
        self.bytes += u64::try_from(bytes).unwrap();
        Ok(())
    }
    fn mechanical_work(&mut self, _: u64) -> Result<(), ReservationDenied> {
        self.event()
    }
}

#[trace("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-11")]
#[test]
fn typed_str_copy_preserves_runtime_provenance_and_exact_prior_storage_permissions() {
    for text in [
        "",
        "aé🦀",
        "a much longer already validated original Rust string",
    ] {
        let mut admission = Admission::default();
        let mut result = None;
        let actual = allocation_counter::measure(|| {
            result = Some(TextPayload::from_str_reserved(text, &mut admission));
        });
        let copied = result.unwrap().unwrap();
        assert_eq!(copied.as_str(), text);
        assert_eq!(copied.provenance(), &TextProvenance::Runtime);
        assert_eq!(admission.initialized, text.len());
        assert_eq!(actual.count_total, admission.blocks);
        assert_eq!(actual.bytes_total, admission.bytes);
        for denied in 0..admission.seen {
            let mut stopped = Admission {
                denied: Some(denied),
                ..Admission::default()
            };
            let mut result = None;
            let actual = allocation_counter::measure(|| {
                result = Some(TextPayload::from_str_reserved(text, &mut stopped));
            });
            assert_eq!(
                result,
                Some(Err(TextPayloadError::Reservation(
                    TextReservationError::Denied
                )))
            );
            assert_eq!(stopped.seen, denied + 1);
            assert_eq!(actual.count_current, 0);
        }
    }
}

#[trace("FR-418-AC-11")]
#[test]
fn general_byte_input_retains_its_original_invalid_utf8_decision_before_storage() {
    let mut admission = Admission {
        denied: Some(0),
        ..Admission::default()
    };
    assert!(matches!(
        TextPayload::from_utf8_reserved(&[b'a', 0xff], &mut admission),
        Err(TextPayloadError::InvalidUtf8(filament_exact::InvalidUtf8 {
            valid_up_to: 1
        }))
    ));
    assert_eq!(admission.seen, 0);
}
