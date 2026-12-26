---
name: ui-design
description: "UI/UX design for flows, wireframes, component specs and consequential frontend choices."
---

# UI Design

## Use When
- When a UI change has material interaction, accessibility, visual-system, or responsive-layout uncertainty.
- When designing user flows, wireframes, or component specifications.
- A tiny bounded edit inside an established design system may proceed directly with a focused check.
- Repository-specific UI rules stay in the repository that owns them.

## Workflow
1. Inspect the existing flow and design system.
2. Resolve the material UX choice with the smallest useful artifact. When alternatives compete, build them as
   labelled variants behind one switch and show a screenshot of each.
3. Implement or hand off the bounded result and run the smallest relevant UI/accessibility check.
   Where a migration must look the same, compare images; the baseline images are the specification and are
   never edited to pass.

Inspired by cursor/plugins at 3f7f415 (MIT, pstack by Lauren Tan).
