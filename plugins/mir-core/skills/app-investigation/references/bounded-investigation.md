# One feature: evidence and reconstruction

Inspired by morluto/rea at cd10ee1 (MIT).
9e6c624 was unlicensed when first adapted.
Version comparison adapted from morluto/rea at dd02d8f (MIT).

1. Pin the artifact: name, version, platform, source, digest, time. Name one feature, its entry and exit
   points, the permitted operations and what is excluded. Different versions are separate evidence. To compare
   two, match items by digests, source maps, exported names or manifest identifiers, never by minified names or
   position, and report additions or removals only when both versions are fully covered.
2. Follow the feature from input through decisions and state to output, and stop at other features. Tracing and
   launching each need a permission that covers them.
3. Label each claim as direct static evidence, static inference, runtime observation or Unknown, with the exact
   artifact, path and offset or trace, conditions and time. Static inference does not show that a branch ran or
   that a server behaves so.
4. Before a reconstruction, write a behavior contract: inputs, outputs, errors, persistent state, timing,
   platforms and excluded behavior. Derive it from permitted evidence and implement it independently.
5. Compare the reconstruction with that contract on the same cases and conditions: normal, failure, state
   change, lifecycle, timing and platform, as they apply. Record expected and actual results for both pinned
   artifacts. When an artifact, requirement, environment or case changes, the affected proofs are void.
6. Return the feature map, the evidence, the coverage of the comparison and the open questions. Leave
   contradictions as Unknown with both sides and name the check that would decide. A sampled pass or equal
   appearance is no full equivalence.
