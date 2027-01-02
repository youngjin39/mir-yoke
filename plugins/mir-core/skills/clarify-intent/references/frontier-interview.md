# Frontier interview rounds

Inspired by mattpocock/skills at 5beb35b.

For an interview that the owner starts, or more open decisions than three questions hold. Look first, as the skill says.

1. Map the decisions that carry the work as a tree: for each its prerequisites and its state (`confirmed`, `derived`, `assumed`, `conflict`, `open`). The frontier
   is every open human decision whose prerequisites are settled.
2. Ask the whole frontier in one numbered round. Give each question a recommended answer with a short reason,
   phrased so that "yes" accepts it. Example: "Should exports include archived rows? Recommended answer: yes,
   because the stated audit goal includes historical records."
3. Facts are the agent's job: look them up. Defer a question that depends on a pending fact, and go on with
   the others.
4. Wait for the answers. Restate a free-text answer that carries scope, conditions or exclusions in one line, and
   have it confirmed in the next round, before you ask what depends on it. Then recompute the frontier. The
   interview ends when it is empty and each branch has a disposition.
5. Sum up scope, decisions and deferred work, and get the owner's confirmation before you act on the design.

When a question needs something to look at, propose a throwaway prototype with its limits and what it should
show. It grants no delivery and no deletion.

In a remote channel use numbered text lists, never an interactive picker. When a question
tool fails, go on in plain text. When no reply can come, leave one text in the existing task record: the open questions with recommended answers marked as proposals, what
they block, what may go on, and how to resume. Silence is never agreement. Use no
channel that is not authorized.
