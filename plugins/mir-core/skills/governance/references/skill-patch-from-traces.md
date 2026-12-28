# Propose a patch from recorded cases

Inspired by microsoft/SkillOpt at 84b36cd.
Inspired by cursor/plugins at 3f7f415 (MIT, pstack by Lauren Tan).

On the owner's request, for a skill or for the source of CLAUDE.md or AGENTS.md. Do not harvest transcripts.

1. Group authorized, redacted cases by the failure or success that comes back, and give each group a problem-class
   ID under the [improvement loop](../../repo-maintenance/references/improvement-loop.md). Keep what will still
   hold in six months and would change what an agent does; a single incident is no rule.
2. Set an edit budget, then propose the smallest addition, replacement or deletion in the canonical source. An
   empty proposal is valid.
3. Choose with some cases and judge with others. Compare the unchanged text with the proposal: improved,
   regressed, still failing and stable cases, and the length. A score, also of a model, is advisory.
4. Give one proposal for each skill, with its cases, the comparison, the rejected edits and the case that shows
   that the remedy works. The Main takes a subset or none; check the chosen ones together before they go in.

The patch stays a proposal until it is adopted under the owner's rules. A score, a learned wording or an observed
preference grants no write authority and is no policy.

Feedback that a learner reads describes the visible mistake and the wanted behavior. It never holds hidden
answers, check expressions, private labels or the reasoning of a judge.
