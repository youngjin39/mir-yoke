# Domain words, responsibilities

Two ways to settle a design before the code exists. Take one only where its question is open: what do the words and
rules mean, or which part does what. Both work for modules, services, commands, skills and agents, not only for classes.

## Domain words (DDD)

For business rules, for a word that people use in two meanings, or for a new boundary between modules or projects.

1. **One word, one meaning.** Take the nouns and verbs from the owner, the documents and the code. Settle synonyms and
   double meanings, and ask the owner about the meaning of a rule, not about the technique.
2. **One home.** Keep the words where the project keeps them already: its ontology map, the concepts of `spec/`, or a
   short table in its guide. The scenario rows, the tests, the names in the code and the messages use them. Correct
   the names that you touch; a wide rename is a change of its own.
3. **Boundary.** Draw it where the same word begins to mean something else, or where rules change for different
   reasons or owners. Each side keeps its own model, and one named place translates between them.
4. **Rules that always hold.** Give each one a single place that every change goes through, so that no caller can
   skip it. What must agree at any moment is written together. Across a boundary, a message that comes late or
   twice is a scenario row.
5. **Where it does not fit.** Storing and showing data, scripts and configuration need the words at most. Add no
   entity, repository, layer or event for the sake of the pattern: each needs a rule that it protects.

## Responsibilities (RDD, responsibility-driven design)

For a new structure of several parts, or a part that has grown until nobody can say what it is for. First settle what each part
is for and what it does; its fields, tables and algorithms come later.

1. **Card.** One for each part: its purpose in one sentence, what it knows, does and decides, and which parts it asks
   for help. A responsibility is a duty in a few words, not a method.
2. **Walk the scenarios.** Send each scenario row through the cards, the failures too: who gets the request, who decides, who
   keeps the result. A step without an owner is a gap, a step with two owners is a double. Move duties between
   the cards until every row passes. This costs minutes; the same move in code costs days.
3. **Place.** A decision goes to the part that knows what it depends on, so that callers ask for a result instead of
   fetching the data and deciding themselves. Handing out plain information is a fair duty, too.
4. **Contract.** For each request between two parts: what the caller must give, what it can rely on, and who answers for a
   failure. The caller knows nothing about how the work is done. The contract is what the tests check.
5. **Control.** Name the part that starts and orders the steps, and leave the rules with the parts that own them. Warning
   signs: one part decides everything while the others only hold data; control is scattered so that nobody finds it;
   a chain of parts only passes the request on. Solve similar cases in the same way.
6. **Split and join.** Split a part whose purpose needs two sentences. Join parts that always change together, and
   remove one without a duty of its own.

Cards are for thinking and may be thrown away. What stays goes where the project describes its modules: the module card, the
module's own comment or `spec/`. One function, a script or a simple tool needs no cards.
