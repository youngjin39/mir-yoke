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
        let mut body = body.to_owned();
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
