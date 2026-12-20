# Subagents and Model Usage

## Subagent Strategy
- Use subagents liberally to keep main context window clean
- Offload research, exploration, and parallel analysis to subagents
- For complex problems, throw more compute at it via subagents
- One task per subagent for focused execution

## Model Usage Policy
- Expensive, high-capability models (e.g. Claude Opus, GPT-*-sol class) are reserved for planning, task breakdown, delegation, supervision, code review and verification.
- Implementation is delegated to cheaper models (e.g. Claude Sonnet, Haiku, GPT-*-mini/luna class) running as sub-agents with complete context, a bounded scope and explicit verification steps.
- The planning model reviews every delegated diff, runs the build/tests/linters itself, and fixes only review findings directly; it does not write bulk implementation code.
- Small, trivial edits (a few lines, docs, config) may be done directly when delegation would cost more than the change.
