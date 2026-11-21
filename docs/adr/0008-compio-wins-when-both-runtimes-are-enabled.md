# 8. compio wins when both runtime features are enabled

- Status: Accepted
- Date: 2026-11-21

## Context

Cargo features are additive. Another crate in the build may turn on monet's default `tokio-rt`
feature, even though the app asked for `compio-rt`.

## Decision

- With `compio-rt` on, monet uses compio, whether or not `tokio-rt` is on too. tokio is used only
  when `tokio-rt` is on and `compio-rt` is off.
- The selected runtime crate is re-exported as `monet::rt`, at the version that the workers use.
- Unit tests check which runtime is picked for each combination.

## Consequences

- A crate that asks for `compio-rt` always gets compio.
