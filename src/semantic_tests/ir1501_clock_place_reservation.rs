// SPDX-License-Identifier: AGPL-3.0-or-later
//! Exact retained-storage admission for clock-place references (FR-415).
#![cfg(feature = "json-object")]

use filament_exact::{
    ClockPlaceReference, ClockPlaceReferenceError, NodeKey, PathSegment, Reservation,
    ReservationDenied, UniverseId,
};
use ix_trace_rs::trace;
use std::prelude::v1::*;
use std::string::String;

const P: &str = r#"["source","a","i","ix://i/calls"]"#;
const S: &str = r#"["source","a","i","ix://i/C"]"#;
const T: &str = r#"[["field",["source","a","i","ix://i/C"],"ix://i/C/x",["clock"]]]"#;
const TQ: &str = r#"[["field",["source","a","i","ix://i/C"],"ix://i/C/q",["collection","sequence","0",null,["clock"]]],["collection","sequence","0",null,["clock"]]]"#;
const A: &str = "place/v2/5b22736f75726365222c2261222c2269222c2269783a2f2f692f63616c6c73225d/22632f6422/5b22736f75726365222c2261222c2269222c2269783a2f2f692f43225d/5b5b226669656c64222c5b22736f75726365222c2261222c2269222c2269783a2f2f692f43225d2c2269783a2f2f692f432f78222c5b22636c6f636b225d5d5d/5b5d";

struct Recorder {
    requests: [usize; 2],
    len: usize,
    deny: bool,
}

impl Recorder {
    fn new(deny: bool) -> Self {
        Self {
            requests: [0; 2],
            len: 0,
            deny,
        }
    }

    fn requests(&self) -> &[usize] {
        &self.requests[..self.len]
    }
}

impl Reservation for Recorder {
    fn reserve(&mut self, bytes: usize) -> Result<(), ReservationDenied> {
        self.requests[self.len] = bytes;
        self.len += 1;
        if self.deny {
            Err(ReservationDenied)
        } else {
            Ok(())
        }
    }
}

fn hex(text: &str) -> String {
    text.bytes().map(|byte| format!("{byte:02x}")).collect()
}

fn slot_place() -> String {
    format!(
        "place/v2/{}/{}/{}/{}/{}",
        hex(P),
        hex(r#""c/d""#),
        hex(S),
        hex(TQ),
        hex(r#"[["slot","1","7"]]"#)
    )
}

fn place(p: &str, k: &str, s: &str, t: &str, j: &str) -> String {
    format!(
        "place/v2/{}/{}/{}/{}/{}",
        hex(p),
        hex(k),
        hex(s),
        hex(t),
        hex(j)
    )
}

fn replace_component(text: &str, index: usize, value: &str) -> String {
    let mut components = text.split('/').map(String::from).collect::<Vec<_>>();
    components[index] = String::from(value);
    components.join("/")
}

fn noncanonical_places(slot_t: &str) -> Vec<String> {
    let components = A.split('/').collect::<Vec<_>>();
    let canonical_s = components[4];
    let mut cases = vec![
        A.replacen("place/v2/", "place/v1/", 1),
        components[..6].join("/"),
        format!("{A}/"),
        String::from("place/v2/"),
        A.replacen('b', "B", 1),
        replace_component(A, 3, "ff"),
        replace_component(A, 4, ""),
        replace_component(A, 4, &canonical_s[..canonical_s.len() - 1]),
        replace_component(A, 4, &canonical_s.replacen('5', "g", 1)),
        place(P, r#""""#, S, TQ, "[]"),
        place(P, "1", S, TQ, "[]"),
        place(P, r#""c/d""#, S, "[]", "[]"),
        place(P, r#""c/d""#, S, T, r#"[["slot","0","0"]]"#),
        place(P, r#""c/d""#, S, T, r#"[["slot","01","0"]]"#),
        place(P, r#""c/d""#, S, TQ, r#"[["slot","0","7"]]"#),
        place(P, r#""c/d""#, S, TQ, r#"[["slot","01","7"]]"#),
        place(P, r#""c/d""#, S, TQ, r#"[["slot","1"]]"#),
        place(P, r#""c/d""#, S, TQ, r#"[["slots","1","7"]]"#),
        place(P, r#""c/d""#, S, TQ, r#"[["slot","1","07"]]"#),
        place(P, r#""c/d""#, S, TQ, "[ ]"),
        place(
            P,
            r#""c/d""#,
            S,
            TQ,
            r#"[["slot","1","7"],["slot","1","7"]]"#,
        ),
        place(P, r#""c/d""#, S, TQ, r#"[["slot","1",7]]"#),
        place(P, r#""c/d""#, S, TQ, "{}"),
        place(r#""x""#, r#""c/d""#, S, TQ, "[]"),
        place(P, r#""c/d""#, S, r#"[{"b":1,"a":1}]"#, "[]"),
        place(P, r#""\u0008""#, S, TQ, r#"[["slot","1","7"]]"#),
        place(P, r#""c/d""#, S, slot_t, "[]"),
    ];
    cases.push(replace_component(A, 5, "ff"));
    cases
}

fn universe(ordinal: &str) -> UniverseId {
    UniverseId::new(
        NodeKey::new("test", vec![PathSegment::Text(ordinal.into())], 0).expect("valid identity"),
    )
}

#[test]
#[trace("FR-415-AC-7")]
fn accepted_place_ids_reserve_exactly_the_single_retained_string() {
    let slot = slot_place();
    let control = place(P, r#""\u0000""#, S, TQ, r#"[["slot","1","7"]]"#);
    let cases = [
        (A, universe("A")),
        (slot.as_str(), universe("slot")),
        (control.as_str(), universe("control")),
    ];
    let _ = allocation_counter::measure(|| {
        let _ = String::from("warm");
    });

    for (text, owner) in cases {
        let mut reservation = Recorder::new(false);
        let mut result = None;
        let info = allocation_counter::measure(|| {
            result = Some(
                ClockPlaceReference::new_for_owner(owner, text, &mut reservation)
                    .expect("canonical place id"),
            );
        });
        assert_eq!(result.expect("constructor result").text(), text);
        assert_eq!(reservation.requests(), [text.len()]);
        assert_eq!(info.count_total, 1);
        assert_eq!(info.bytes_total, text.len() as u64);
    }

    for text in noncanonical_places(TQ).iter() {
        let mut reservation = Recorder::new(false);
        let mut result = None;
        let owner = universe("rejected");
        let info = allocation_counter::measure(|| {
            result = Some(ClockPlaceReference::new_for_owner(
                owner,
                text,
                &mut reservation,
            ));
        });
        assert!(matches!(
            result.expect("constructor result"),
            Err(ClockPlaceReferenceError::Construction(_))
        ));
        assert!(reservation.requests().is_empty());
        assert_eq!(info.count_total, 0);
        assert_eq!(info.bytes_total, 0);
    }

    let mut denied = Recorder::new(true);
    let mut result = None;
    let denied_owner = universe("denied");
    let info = allocation_counter::measure(|| {
        result = Some(ClockPlaceReference::new_for_owner(
            denied_owner,
            A,
            &mut denied,
        ));
    });
    assert!(matches!(
        result.expect("constructor result"),
        Err(ClockPlaceReferenceError::Reservation(_))
    ));
    assert_eq!(denied.requests(), [A.len()]);
    assert_eq!(info.count_total, 0);
    assert_eq!(info.bytes_total, 0);

    let mut malformed = Recorder::new(false);
    let mut result = None;
    let malformed_owner = universe("malformed");
    let info = allocation_counter::measure(|| {
        result = Some(ClockPlaceReference::new_for_owner(
            malformed_owner,
            "place/v2/",
            &mut malformed,
        ));
    });
    assert!(matches!(
        result.expect("constructor result"),
        Err(ClockPlaceReferenceError::Construction(_))
    ));
    assert!(malformed.requests().is_empty());
    assert_eq!(info.count_total, 0);
    assert_eq!(info.bytes_total, 0);
}
