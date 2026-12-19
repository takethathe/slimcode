//! The Part re-export through `slimcode-sdk` alone (ticket 01).
//!
//! A host that depends only on `slimcode-sdk` can name and construct both Part
//! variants without a direct dependency on the model crate. Importing `Part`
//! from `slimcode_sdk` here makes a missing re-export a compile failure.

use slimcode_sdk::Part;

#[test]
fn sdk_only_host_can_construct_and_round_trip_both_part_variants() {
    let parts = vec![
        Part::Text {
            text: "look at this".into(),
        },
        Part::image("data:image/png;base64,AAA"),
    ];
    let json = serde_json::to_string(&parts).unwrap();
    let back: Vec<Part> = serde_json::from_str(&json).unwrap();
    assert_eq!(back, parts);
}
