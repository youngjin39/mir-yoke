//! The Korean words that name a group of Profile references in a question.
#![forbid(unsafe_code)]
use std::collections::BTreeSet;
const WORDS: [(&str, &[&str]); 6] = [
    (
        "code",
        &[
            "\u{bc84}\u{adf8}", // bug
            "\u{cf54}\u{b4dc}", // code
            "\u{ad6c}\u{d604}", // implementation
        ],
    ),
    (
        "documentation",
        &[
            "\u{bb38}\u{c11c}", // document
            "\u{c124}\u{acc4}", // design
        ],
    ),
    (
        "configuration",
        &[
            "\u{ad6c}\u{c131}",         // composition
            "\u{c124}\u{c815}",         // setting
            "\u{d504}\u{b85c}\u{d544}", // profile
        ],
    ),
    (
        "verification",
        &[
            "\u{ac80}\u{c99d}",         // verification
            "\u{ac8c}\u{c774}\u{d2b8}", // gate
            "\u{d14c}\u{c2a4}\u{d2b8}", // test
        ],
    ),
    (
        "workflow",
        &[
            "\u{bcd1}\u{d569}",                 // merge
            "\u{c704}\u{c784}",                 // delegation
            "\u{c791}\u{c5c5}",                 // work
            "\u{d504}\u{b85c}\u{c138}\u{c2a4}", // process
            "\u{d6c5}",                         // hook
        ],
    ),
    (
        "exception",
        &[
            "\u{b7f0}\u{d0c0}\u{c784}", // runtime
            "\u{bc30}\u{d3ec}",         // release
            "\u{bcf4}\u{d638}",         // protection
            "\u{be44}\u{bc00}",         // secret
            "\u{c608}\u{c678}",         // exception
            "\u{c704}\u{d5d8}",         // risk
        ],
    ),
];
/// A Hangul syllable.
pub fn is_korean(character: char) -> bool {
    ('\u{ac00}'..='\u{d7a3}').contains(&character)
}
/// The groups that the question names. Korean writes a particle onto the end of its word, so a
/// token that begins with a word of the list names it too.
pub(super) fn groups(terms: &BTreeSet<String>) -> impl Iterator<Item = &'static str> {
    let named = |word: &&str| terms.iter().any(|term| term.starts_with(word));
    let groups = WORDS
        .iter()
        .filter(move |(_, words)| words.iter().any(named));
    groups.map(|(kind, _)| *kind)
}
/// The word for a hook has one syllable, and other tokens of one character name nothing.
pub(super) fn is_word(token: &str) -> bool {
    WORDS.iter().any(|(_, words)| words.contains(&token))
}
