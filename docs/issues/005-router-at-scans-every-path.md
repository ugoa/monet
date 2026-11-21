# `Router::at` scans every registered path

- Labels: enhancement, performance
- Found by: the comment audit of 2026-11-21

## Problem

`Router::at` looks for an existing route with the same path using `id_to_path.iter().find(..)`, so
building a router with `n` routes takes quadratic time. The deleted comment excused it: "find() is
O(n) operation, but acceptable because it only runs during launching period". It also runs for
every route of a router that is nested or merged.

## Proposed fix

Keep a `HashMap` from path to route id next to `id_to_path`, and look the path up in it.
