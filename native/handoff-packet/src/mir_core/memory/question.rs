//! What a full-text search asks for when somebody asks a question. FTS5 joins bare words with AND,
//! and no passage holds every word of a sentence, so a question found nothing. Here one word is
//! enough for a passage, and the rank of FTS5 (BM25) puts the passages with more and rarer words first.
//! Mir Harness and Mir Yoke hold this file with the same bytes.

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
        let (mut words, mut whole) = (Vec::new(), Vec::new());
        for word in chosen.into_iter().take(MOST_WORDS) {
            let (name, parts) = expression(word);
            let loose = [name.clone(), parts].concat().join(" OR ");
            if !words.contains(&loose) {
                words.push(loose);
                whole.push(name.join(" OR "));
            }
        }
        Self {
            exact,
            words,
            whole,
        }
    }

    /// Matches a text with every quoted phrase and, without one, any of the words.
    pub fn any(&self) -> String {
        self.asked(&self.words)
    }

    fn asked(&self, words: &[String]) -> String {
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
        let every = self.asked(&self.whole);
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
}

fn quoted(text: &str) -> String {
    format!("\"{text}\"")
}

fn is_common(token: &str) -> bool {
    COMMON.contains(&&*token.to_ascii_lowercase())
        || COMMON_KOREAN.contains(&token)
        || ASKS
            .iter()
            .any(|end| token.strip_suffix(end).is_some_and(|word| !word.is_empty()))
}

/// A word with its stems, or a name such as `D-112` or a path as one phrase; and the longer
/// parts of such a name, each alone.
fn expression(word: &[String]) -> (Vec<String>, Vec<String>) {
    let alone = |token: &String| [vec![quoted(token)], stems(token)].concat();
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

/// A Korean word carries its particle at the end, one or two syllables: ask for its start too.
fn stems(token: &str) -> Vec<String> {
    let characters: Vec<char> = token.chars().collect();
    let syllables = characters
        .iter()
        .rev()
        .take_while(|c| is_korean(**c))
        .count();
    (1..=2)
        .filter(|cut| syllables >= cut + 2)
        .map(|cut| {
            let start: String = characters[..characters.len() - cut].iter().collect();
            format!("{}*", quoted(&start))
        })
        .collect()
}

#[cfg(test)]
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
        assert_eq!(question.any(), r#""release" OR "go" OR "out""#);
        let (every, most, words) = question.for_facts();
        assert_eq!(every, question.any());
        assert!(most.ends_with("HAVING COUNT(*)>=2)"));
        assert_eq!(words.len(), 3);
        let one = ask("release");
        assert_eq!(one.for_facts(), (one.any(), String::new(), &[][..]));
        assert_eq!(ask("release").any(), r#""release""#);
        assert_eq!(
            ask("release Release release").any(),
            r#""release" OR "Release""#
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
        assert_eq!(ask("docs/a.md").any(), r#""docs a md" OR "docs" OR "md""#);
    }

    #[test]
    fn quoted_text_must_be_there() {
        let question = ask(r#"who wrote "in the end" and "it" there"#);
        assert_eq!(
            question.any(),
            r#"("in the end" AND "it") AND ("in the end" OR "it" OR "wrote")"#
        );
        assert_eq!(
            ask(r#""in the end""#).any(),
            r#"("in the end") AND ("in the end")"#
        );
        assert_eq!(ask(r#"an open " quote"#).any(), r#""open" OR "quote""#);
        assert_eq!(ask(r#""" word"#).any(), r#""word""#);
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
        assert_eq!(ask("GitHub\u{c5d0}\u{c11c}").any(), r#""GitHub""#);
        // "mueos-inga" (what is it) asks; "inga" alone is a word (approval).
        let what = "D-112\u{c740} \u{bb34}\u{c5c7}\u{c778}\u{ac00}";
        assert_eq!(ask(what).any(), ask("D-112").any());
        assert_eq!(ask("D-112 \u{c778}\u{ac00}").words.len(), 2);
    }
}
