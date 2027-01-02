---
name: clarify-intent
description: "Settle what the owner wants before you build: a request can be read in ways that lead to different work, names a solution but no purpose, or the owner says that you misunderstood. Also an interview on request (\"grill me\"). A clear request needs none."
---

# Clarify intent

The result is a reading of the request that the owner recognises as their own, with no more questions than that takes.

## Ask, say or just do

| The request | What you do |
|---|---|
| has one reading, or its readings end in the same work | Do it. No question. |
| has one likelier reading, and a wrong guess is cheap to undo | Say the reading in one sentence and go on. |
| has readings that end in different work, and a wrong guess costs much or cannot be undone | Say the reading, ask, and wait. Go on meanwhile only with what every reading needs. |
| follows a correction by the owner ("that is not what I meant") | [Start from the purpose again](#after-a-correction). |

## Steps

1. **Look first.** Read the words themselves, what the owner said before, the purpose of the project, its register of
   decisions in force and the code. Ask nothing that is answered there. In spoken or hasty text, take an odd name
   for the known one that it sounds like, and say which you took.
2. **Say it back** in the owner's language, in at most five short lines: what shall be better and for whom, what they will have or do in
   the end, what is not part of it, what you assumed. Speak of the result and its use, not of the mechanism. For something that is used,
   give one made example of the use: a wrong reading shows there first.
3. **Ask only what changes the work**, at most three questions, the costliest first. Number them, and give each a recommended
   answer with its reason, so that "yes" is an answer. Purpose, priority, policy and taste are the owner's. Technical
   choices are yours: propose them. With more open decisions than that, or when the owner asks to be questioned, hold an
   [interview in rounds](references/frontier-interview.md).
4. **Show what you add.** Name what the request lacks and needs, as your proposal. An approval step, a
   review, a store or a wider scope that nobody mentioned is never built in silently: ask, or leave it out.
5. **Keep it.** Write the owner's words verbatim, the reading and what is excluded into the project's cursor document before the design or
   the code, when the request lets you write. Then a later session starts from the words and not from your summary of them.
6. **Hold the work against the words** before you show a design or a result. Read them once more and name for each part the
   sentence that it serves. A part that serves none goes, or you say why it is there.

## After a correction

Do not patch the last version. Say what you had read, what the owner means now, and what else rests on the wrong
reading; then change all of that. After a second correction on the same point stop building: show two or three short, different
outcomes as examples and let the owner choose.

## Limits

- An answer settles what it names. It approves no push, release, installation, deletion or other outward step.
- Where the project lets the agent take its own recommendation, take it and say so. That covers choices of method, not an open purpose.
- Silence is no answer. In a remote channel ask with a numbered text list, last in the message.
- When no reply can come, as in a scheduled run, do not wait: record the open questions with your recommended answers, do what every
  reading needs, and say what is blocked.

Inspired by mattpocock/skills at 5beb35b.
