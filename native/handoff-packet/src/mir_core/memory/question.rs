//! What a full-text search asks for when somebody asks a question. FTS5 joins bare words with AND,
//! and no passage holds every word of a sentence, so a question found nothing. Here one word is
//! enough for a passage, and the rank of FTS5 (BM25) puts the passages with more and rarer words first.
//! Mir Yoke owns this file. Mir Harness holds a copy with the same bytes, which is never edited there.

use std::collections::HashSet;

/// Words that nearly every English text holds. They choose nothing and only move the rank.
const COMMON: &[&str] = &[
    "a", "about", "after", "all", "an", "and", "any", "are", "as", "at", "be", "before", "but",
    "by", "can", "did", "do", "does", "for", "from", "had", "has", "have", "here", "how", "i",
    "if", "in", "into", "is", "it", "its", "may", "me", "must", "my", "not", "of", "on", "or",
    "our", "should", "so", "still", "than", "that", "the", "their", "them", "then", "there",
    "these", "they", "this", "those", "to", "us", "was", "we", "were", "what", "when", "where",
    "which", "who", "why", "will", "with", "would", "you", "your",
];
/// The same in Korean: which, how, when, what, why.
const COMMON_KOREAN: &[&str] = &[
    "\u{c5b4}\u{b5a4}",
    "\u{c5b4}\u{b5bb}\u{ac8c}",
    "\u{c5b8}\u{c81c}",
    "\u{bb34}\u{c5c7}",
    "\u{c65c}",
];
/// The ends of a Korean question: "-nayo", "-gayo", "-inga", "-neunga" and "-nikka".
const ASKS: &[&str] = &[
    "\u{b098}\u{c694}",
    "\u{ac00}\u{c694}",
    "\u{c778}\u{ac00}",
    "\u{b294}\u{ac00}",
    "\u{b2c8}\u{ae4c}",
];
/// SQLite joins at most 500 selects, one for each word of `for_facts`.
const MOST_WORDS: usize = 64;
const NOTHING: &str = "\"__noop__\"";

/// The words of a question, each as an expression of FTS5.
pub struct Question {
    /// Text in quotes, which a hit must hold as it is.
    exact: Vec<String>,
    words: Vec<String>,
    /// The same words, but a name of several parts only as a whole.
    whole: Vec<String>,
    /// The same words as they were written.
    asked: Vec<Vec<String>>,
}

impl Question {
    /// `tokens` cuts a text as the index does.
    pub fn new(query: &str, tokens: impl Fn(&str) -> Vec<String>) -> Self {
        let (mut exact, mut loose) = (Vec::new(), String::new());
        let mut rest = query;
        while let Some((before, (phrase, after))) = rest
            .split_once('"')
            .and_then(|(before, after)| Some((before, after.split_once('"')?)))
        {
            loose += before;
            loose.push(' ');
            let phrase = tokens(phrase);
            if !phrase.is_empty() {
                exact.push(quoted(&phrase.join(" ")));
            }
            rest = after;
        }
        loose += rest;
        let all: Vec<_> = loose
            .split_whitespace()
            .map(&tokens)
            .filter(|word| !word.is_empty())
            .map(without_particle)
            .collect();
        let chosen: Vec<_> = all
            .iter()
            .filter(|word| word.len() > 1 || !is_common(&word[0]))
            .collect();
        // A question of common words only is asked as it stands.
        let chosen = if chosen.is_empty() && exact.is_empty() {
            all.iter().collect()
        } else {
            chosen
        };
        let (mut words, mut whole, mut asked) = (Vec::new(), Vec::new(), Vec::new());
        for word in chosen.into_iter().take(MOST_WORDS) {
            let (name, parts) = expression(word);
            let loose = [name.clone(), parts].concat().join(" OR ");
            if !words.contains(&loose) {
                words.push(loose);
                whole.push(name.join(" OR "));
                asked.push(word.clone());
            }
        }
        Self {
            exact,
            words,
            whole,
            asked,
        }
    }

    /// Matches a text with every quoted phrase and, without one, any of the words.
    pub fn any(&self) -> String {
        self.expression(&self.words)
    }

    fn expression(&self, words: &[String]) -> String {
        let every: Vec<_> = self.exact.iter().chain(words).cloned().collect();
        match (every.is_empty(), self.exact.is_empty()) {
            (true, _) => NOTHING.into(),
            (_, true) => every.join(" OR "),
            _ => format!(
                "({}) AND ({})",
                self.exact.join(" AND "),
                every.join(" OR ")
            ),
        }
    }

    /// What a fact `f` must match, the further condition for it and the parameters of that. A fact
    /// is one short sentence, so one word of a long question or one part of a name says nothing
    /// about it: it must hold more than half of the words.
    pub fn for_facts(&self) -> (String, String, &[String]) {
        let every = self.expression(&self.whole);
        if self.whole.len() < 2 {
            return (every, String::new(), &[]);
        }
        let one = "SELECT rowid AS id FROM facts_fts WHERE facts_fts MATCH ?";
        let each = vec![one; self.whole.len()].join(" UNION ALL ");
        let most = self.whole.len() / 2 + 1;
        let most =
            format!("AND f.id IN (SELECT id FROM ({each}) GROUP BY id HAVING COUNT(*)>={most})");
        (every, most, &self.whole)
    }

    /// What to say about passages of which none holds more than half of the words: one of them
    /// may be the answer, but an answer to another question looks the same.
    pub fn weak<'a>(&self, passages: impl IntoIterator<Item = &'a str>) -> Option<String> {
        let all = self.asked.len();
        if all < 2 || !self.exact.is_empty() {
            return None;
        }
        let held = passages.into_iter().map(|passage| {
            let text: HashSet<_> = plain(passage).collect();
            let holds = |part: String| {
                let start = |s: &String| text.iter().any(|word| word.starts_with(&**s));
                let other = other_number(&part).is_some_and(|other| text.contains(&other));
                text.contains(&part) || other || stems(&part).iter().any(start)
            };
            let held = |word: &&Vec<String>| word.iter().all(|part| plain(part).all(holds));
            let words = self.asked.iter().filter(held).map(|word| word.join("-"));
            words.collect::<Vec<_>>()
        });
        let best = held.max_by_key(Vec::len)?;
        (best.len() * 2 <= all).then(|| {
            format!(
                "[weak] no passage holds more than {} of the {all} words asked for ({}) \u{2014} it may \
                 answer another question; try other words or the language of the documents",
                best.len(),
                best.join(", ")
            )
        })
    }
}

/// The words of a text in small letters.
fn plain(text: &str) -> impl Iterator<Item = String> {
    let words = text.split(|c: char| !c.is_alphanumeric());
    words.filter(|w| !w.is_empty()).map(str::to_lowercase)
}

fn quoted(text: &str) -> String {
    format!("\"{text}\"")
}

pub(crate) fn is_common(token: &str) -> bool {
    COMMON.contains(&&*token.to_ascii_lowercase())
        || COMMON_KOREAN.contains(&token)
        || ASKS
            .iter()
            .any(|end| token.strip_suffix(end).is_some_and(|word| !word.is_empty()))
}

/// A word with its stems, or a name such as `D-112` or a path as one phrase; and the longer
/// parts of such a name, each alone.
fn expression(word: &[String]) -> (Vec<String>, Vec<String>) {
    let alone = |token: &String| {
        let stems = stems(token).into_iter().map(|start| quoted(&start) + "*");
        let other = other_number(token).map(|other| quoted(&other));
        std::iter::once(quoted(token))
            .chain(other)
            .chain(stems)
            .collect::<Vec<_>>()
    };
    if let [token] = word {
        return (alone(token), Vec::new());
    }
    let long = |token: &&String| token.chars().count() > 1 && !is_common(token);
    (
        vec![quoted(&word.join(" "))],
        word.iter().filter(long).flat_map(alone).collect(),
    )
}

/// `D-112` and `GitHub` with a Korean particle behind them are asked without it.
fn without_particle(mut word: Vec<String>) -> Vec<String> {
    if let Some(last) = word.last_mut() {
        let name = last.trim_end_matches(is_korean);
        if name.chars().any(|c| c.is_ascii_alphanumeric()) {
            *last = name.to_owned();
        }
    }
    word
}

fn is_korean(c: char) -> bool {
    ('\u{ac00}'..='\u{d7a3}').contains(&c)
}

/// `backup` for `backups`, and the other way round. Only these two forms: a word that merely starts
/// the same, such as `model` for `mode`, is another one.
fn other_number(token: &str) -> Option<String> {
    let word = token.len() > 3 && token.chars().all(|c| c.is_ascii_alphabetic());
    (word && !is_common(token)).then(|| match token.strip_suffix(['s', 'S']) {
        Some(one) => one.to_owned(),
        None => format!("{token}s"),
    })
}

/// A Korean word carries its particle at the end, one or two syllables: ask for its start too.
fn stems(token: &str) -> Vec<String> {
    if is_common(token) {
        return Vec::new();
    }
    let characters: Vec<char> = token.chars().collect();
    let syllables = characters
        .iter()
        .rev()
        .take_while(|c| is_korean(**c))
        .count();
    (1..=2)
        .filter(|cut| syllables >= cut + 2)
        .map(|cut| characters[..characters.len() - cut].iter().collect())
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::Question;

    fn ask(query: &str) -> Question {
        Question::new(query, |text| {
            text.split(|c: char| !c.is_alphanumeric())
                .filter(|part| !part.is_empty())
                .map(str::to_owned)
                .collect()
        })
    }

    #[test]
    fn a_question_asks_for_any_of_its_own_words() {
        let question = ask("When does a release go out?");
        assert_eq!(
            question.any(),
            r#""release" OR "releases" OR "go" OR "out""#
        );
        let (every, most, words) = question.for_facts();
        assert_eq!(every, question.any());
        assert!(most.ends_with("HAVING COUNT(*)>=2)"));
        assert_eq!(words.len(), 3);
        let one = ask("release");
        assert_eq!(one.for_facts(), (one.any(), String::new(), &[][..]));
        assert_eq!(ask("release").any(), r#""release" OR "releases""#);
        assert_eq!(
            ask("Backups backup Backups").any(),
            r#""Backups" OR "Backup" OR "backup" OR "backups""#
        );
    }

    #[test]
    fn a_question_of_common_words_is_asked_as_it_stands() {
        assert_eq!(ask("what is it").any(), r#""what" OR "is" OR "it""#);
        assert_eq!(ask("  ?! ").any(), r#""__noop__""#);
    }

    #[test]
    fn a_name_of_several_parts_is_a_phrase_and_its_longer_parts() {
        assert_eq!(ask("D-112").any(), r#""D 112" OR "112""#);
        assert_eq!(ask("D-112").for_facts().0, r#""D 112""#);
        assert_eq!(
            ask("docs/a.md").any(),
            r#""docs a md" OR "docs" OR "doc" OR "md""#
        );
    }

    #[test]
    fn quoted_text_must_be_there() {
        let question = ask(r#"who wrote "in the end" and "it" there"#);
        assert_eq!(
            question.any(),
            r#"("in the end" AND "it") AND ("in the end" OR "it" OR "wrote" OR "wrotes")"#
        );
        assert_eq!(
            ask(r#""in the end""#).any(),
            r#"("in the end") AND ("in the end")"#
        );
        assert_eq!(
            ask(r#"an open " quote"#).any(),
            r#""open" OR "opens" OR "quote" OR "quotes""#
        );
        assert_eq!(ask(r#""" word"#).any(), r#""word" OR "words""#);
    }

    #[test]
    fn a_passage_with_few_of_the_words_is_weak() {
        let question = ask("How many vacation days does an employee get?");
        let told = question
            .weak(["Backups are kept 30 days.", "Nothing"])
            .unwrap();
        assert!(told.starts_with("[weak] no passage holds more than 1 of the 5 words"));
        assert!(told.contains("(days)"), "{told}");
        assert_eq!(
            question.weak(["Each employee has 30 days of VACATION"]),
            None
        );
        assert_eq!(question.weak([]), None);
        assert!(
            ask("mode switch")
                .weak(["the model switch"])
                .unwrap()
                .contains("(switch)")
        );
        assert_eq!(ask("vacation").weak(["other"]), None);
        assert_eq!(
            ask(r#""30 days" of vacation leave"#).weak(["30 days"]),
            None
        );
    }

    #[test]
    fn a_korean_word_is_found_without_its_particle() {
        // "backup-reul" (object particle), "eonje" (when), "jiu-nayo" (does one delete).
        let question =
            ask("\u{bc31}\u{c5c5}\u{b97c} \u{c5b8}\u{c81c} \u{c9c0}\u{c6b0}\u{b098}\u{c694}?");
        assert_eq!(
            question.any(),
            "\"\u{bc31}\u{c5c5}\u{b97c}\" OR \"\u{bc31}\u{c5c5}\"*"
        );
        assert_eq!(ask("\u{bc31}\u{c5c5}").any(), "\"\u{bc31}\u{c5c5}\"");
        assert_eq!(ask("D-112\u{c740}").any(), ask("D-112").any());
        assert_eq!(
            ask("GitHub\u{c5d0}\u{c11c}").any(),
            r#""GitHub" OR "GitHubs""#
        );
        // "mueos-inga" (what is it) asks; "inga" alone is a word (approval).
        let what = "D-112\u{c740} \u{bb34}\u{c5c7}\u{c778}\u{ac00}";
        assert_eq!(ask(what).any(), ask("D-112").any());
        assert_eq!(ask("D-112 \u{c778}\u{ac00}").words.len(), 2);
    }
}
