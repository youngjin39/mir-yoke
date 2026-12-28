//! Facts by the name of their subject. The text index holds only the predicate and the text
//! of a fact, but the lessons and the memory map show a fact under the name of its subject.
use super::{
    distill::{FactScope, fts_search},
    question::is_common,
};
use rusqlite::Connection;

/// The fit of a name that is the whole question.
const EXACT: usize = usize::MAX;

/// The facts of a question in order: first those of the subject that it names, then the
/// text search as it is, then the subjects whose name holds only a part of it. Only ids.
pub(crate) fn matching(
    c: &Connection,
    question: &str,
    limit: i64,
    history: bool,
    scope: FactScope,
) -> rusqlite::Result<Vec<i64>> {
    let text = fts_search(c, question, limit, history, scope)?;
    let mut named = named(c, &Question::new(question), history, scope)?;
    let part = named.split_off(named.partition_point(|(fit, _)| *fit == EXACT));
    let ids = |facts: Vec<(usize, i64)>| facts.into_iter().map(|(_, id)| id);
    let text = text.into_iter().map(|(id, ..)| id);
    let mut seen = std::collections::HashSet::new();
    let found = ids(named).chain(text).chain(ids(part));
    // A negative limit is none, as in SQLite.
    let limit = usize::try_from(limit).unwrap_or(usize::MAX);
    Ok(found.filter(|id| seen.insert(*id)).take(limit).collect())
}

/// The facts whose subject fits, the best first and then the newest.
fn named(
    c: &Connection,
    question: &Question,
    history: bool,
    scope: FactScope,
) -> rusqlite::Result<Vec<(usize, i64)>> {
    if question.0.is_empty() {
        return Ok(vec![]);
    }
    let scope = scope.clause(history);
    let mut facts = c.prepare(&format!(
        "SELECT f.id, e.slug, e.canonical_name FROM facts f
         JOIN entities e ON e.id = f.subject_entity_id
         WHERE (? OR f.status = 'active') {scope}"
    ))?;
    let mut rows = facts.query([history])?;
    let mut found = Vec::new();
    while let Some(row) = rows.next()? {
        let names = [row.get(1)?, row.get::<_, Option<String>>(2)?];
        let fits = names.iter().flatten().map(|name| question.fit(name));
        if let Some(fit) = fits.max().filter(|fit| *fit > 0) {
            found.push((fit, row.get(0)?));
        }
    }
    found.sort_unstable_by(|a, b| b.cmp(a));
    Ok(found)
}

/// The words of a name: `Lantern Wick`, `lantern_wick` and `lantern-wick` are the same one.
fn words(text: &str) -> Vec<String> {
    let text = text.to_lowercase();
    let words = text.split(|c: char| !c.is_alphanumeric());
    words.filter(|w| !w.is_empty()).map(str::to_owned).collect()
}

/// The question, parted at its blanks: each part is a word or a name such as `lantern-wick`.
struct Question(Vec<Vec<String>>);

impl Question {
    fn new(text: &str) -> Self {
        let parts = text.split_whitespace().map(words);
        Self(parts.filter(|part| !part.is_empty()).collect())
    }

    /// How many parts of the question the name of a subject holds, or 0 when it does not fit:
    /// it must hold half of them, or one that is a name itself. One common word is not
    /// enough, or a long question would find almost every subject.
    fn fit(&self, subject: &str) -> usize {
        let name = words(subject);
        if name.iter().eq(self.0.iter().flatten()) {
            return EXACT;
        }
        // Two letters stand inside too many words, so they count only as a whole one.
        let holds = |word: &String| {
            let inside = |whole: &String| word.chars().count() > 2 && whole.contains(&**word);
            name.iter().any(|whole| whole == word || inside(whole))
        };
        let asks = |part: &&Vec<String>| part.len() == 1 && is_common(&part[0]);
        let common = self.0.iter().filter(asks).count();
        let common = if common < self.0.len() { common } else { 0 };
        let held = self.0.iter().filter(|part| part.iter().all(holds));
        let held = held.filter(|part| common == 0 || !asks(part));
        let (count, named) = held.fold((0, false), |(count, named), part| {
            (count + 1, named || part.len() > 1)
        });
        if named || count * 2 >= self.0.len() - common {
            count
        } else {
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_fits_by_what_it_holds() {
        for (question, subject, fit) in [
            ("lantern-wick-first", "lantern-wick-first", EXACT),
            ("Lantern Wick FIRST", "lantern-wick-first", EXACT),
            ("lantern_wick/first ", "lantern-wick-first", EXACT),
            ("wick lantern first", "lantern-wick-first", 3),
            ("wick", "lantern-wick-first", 1),
            ("ick", "lantern-wick-first", 1),
            // Two letters: only a whole word.
            ("ck", "lantern-wick-first", 0),
            ("t9", "t9-glass-door", 1),
            ("adr-9", "adr-9-oil", 1),
            ("adr-9", "adr-99-ferry", 0),
            // Half of the words is enough, less is not.
            ("copper lantern", "lantern-wick-first", 1),
            ("old copper lantern", "lantern-wick-first", 0),
            // The common words of a question ask for nothing.
            (
                "which oil does the lantern wick use",
                "lantern-wick-first",
                2,
            ),
            ("what does it do", "lantern-wick-first", 0),
            // A whole name inside a sentence.
            ("why is it lantern-wick again", "lantern-wick-first", 1),
            ("why is it lantern-oil again", "lantern-wick-first", 0),
            // Neither character is a wildcard.
            ("l_n%n", "lantern-wick-first", 0),
            ("lamp", "lantern-wick-first", 0),
        ] {
            assert_eq!(Question::new(question).fit(subject), fit, "{question}");
        }
        assert!(Question::new(" -%_\"").0.is_empty());
    }
}
