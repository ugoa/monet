# The router panics instead of answering 404 and 405

- Labels: bug
- Found by: the comment audit of 2026-11-21

## Problem

When a route matches but has no handler for the request's method, and no `any` fallback, `Router`
panics with "No handler for `{method}` at Path `{path}`". The connection is closed, and the client
gets no response. A request that matches no route at all behaves the same way unless the router has
a `catch` handler. The code had the comment "TODO: Add allowed method in 405 response". The README's
Status section documents the behavior.

## Proposed fix

Answer a path without a route with 404, and a method without a handler with 405 and an `Allow`
header that lists the route's methods, including `HEAD` when the route has `GET`.
