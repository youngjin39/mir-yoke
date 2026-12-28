//! The frozen B30 records keep the authored Profile of the release that still staffed tasks
//! and left out the generator's cleanup grant. They hold only its length and SHA-256, so each
//! record is compared with today's text put back into the former words by two substitutions.
use serde_json::Value;

/// Counts the places one record needs each substitution of `fixtures/former-profile.json`.
#[derive(Default)]
pub struct Former {
    pub places: [usize; 2],
}
impl Former {
    pub fn text(&mut self, body: &str) -> String {
        let words: [Value; 2] =
            serde_json::from_str(include_str!("../fixtures/former-profile.json")).unwrap();
        let mut body = contract(body);
        for (places, row) in self.places.iter_mut().zip(words) {
            let (today, former) = (
                row["today"].as_str().unwrap(),
                row["former"].as_str().unwrap(),
            );
            *places += body.matches(today).count();
            body = body.replace(today, former);
        }
        body
    }
}

/// Since the capture two notes on Yoke's own bootstrap left the drafted product contract.
pub fn contract(body: &str) -> String {
    if !body.contains(" \u{2014} Repository Contract\n\n## Outcome and completion\n") {
        return body.to_owned();
    }
    let words: [Value; 2] =
        serde_json::from_str(include_str!("../fixtures/former-contract.json")).unwrap();
    let mut body = body.to_owned();
    for row in words {
        let today = row["today"].as_str().unwrap();
        assert_eq!(body.matches(today).count(), 1, "{}", row["name"]);
        body = body.replace(today, row["former"].as_str().unwrap());
    }
    body
}
