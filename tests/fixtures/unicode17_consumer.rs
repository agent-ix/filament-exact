// SPDX-License-Identifier: AGPL-3.0-or-later
//! Exercise the actual owner's public Unicode profile from an ordinary consumer.

use filament_exact::{NormalizationForm, TextProfile, UNICODE_TEXT_DEFINITION, UNICODE_VERSION};

fn main() {
    assert_eq!(UNICODE_VERSION, (17, 0, 0));
    assert_eq!(
        UNICODE_TEXT_DEFINITION,
        "filament.value.text.unicode-17.0.0/v1"
    );
    for (profile, form, input, expected) in [
        (TextProfile::Nfc, NormalizationForm::Nfc, "e\u{301}", "é"),
        (TextProfile::Nfd, NormalizationForm::Nfd, "é", "e\u{301}"),
        (
            TextProfile::Nfkc,
            NormalizationForm::Nfkc,
            "\u{FB03}",
            "ffi",
        ),
        (
            TextProfile::Nfkd,
            NormalizationForm::Nfkd,
            "\u{212B}",
            "A\u{30A}",
        ),
    ] {
        assert_eq!(profile.normalization(), Some(form));
        assert_eq!(profile.table_definition(), Some(UNICODE_TEXT_DEFINITION));
        let bounds = filament_exact::Bounds::new(filament_exact::ValueLimits {
            integer_bits: 64, decimal_digits: 64, scale_expansion: 64,
            text_input_bytes: 64, text_scalars: 64, normalized_scalars: 64,
            unit_edges: 64, value_occurrences: 64,
        }, filament_exact::Cancel::new());
        let storage = filament_exact::StorageBudget::new(filament_exact::StorageClass::Workspace, 4096);
        let declared = filament_exact::TextType::new(0, 64, profile).unwrap();
        let normalized = filament_exact::text_from_str(input, &declared, &bounds, &storage).completed().unwrap();
        assert_eq!(normalized.retained(), expected, "{profile:?}");
        let distinct = filament_exact::text_from_str("distinct", &declared, &bounds, &storage).completed().unwrap();
        assert_ne!(normalized.retained(), distinct.retained());
    }
    assert_eq!(TextProfile::UnicodeScalars.table_definition(), None);
    assert_eq!(TextProfile::BinaryUtf8.table_definition(), None);
}
