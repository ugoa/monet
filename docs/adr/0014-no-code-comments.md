# 14. No code comments

- Status: Accepted
- Date: 2026-11-21

## Context

Comments drift from the code that they describe. Many repeat what the code already says, some
refer to code that no longer exists, and some excuse a shortcut, which then spreads.

## Decision

- The codebase has no comments, rustdoc included. Each comment is classified and handled:
  - a tautology or a stale comment is deleted;
  - an excuse for a hack is deleted, and the hack is filed as an issue;
  - a decision record moves into an ADR in `docs/adr`.
  Usage instructions, such as how to try an example, move into a README.
- The `// SAFETY:` comment next to the `unsafe` call in `monet/src/acceptor.rs` remains in the
  baseline, because Rust convention keeps the justification for `unsafe` code next to it.

## Consequences

- monet has no rustdoc on docs.rs. The README, `examples/README.md` and these ADRs are its
  documentation.
- Doctests became ordinary tests.
