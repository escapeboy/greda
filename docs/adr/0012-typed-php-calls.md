# ADR-0012 — PHP calls resolved from declared types, on every index

**Status:** Accepted (2026-12-24)
**Narrows:** [[0004-real-lsp-not-hybrid-lsp]], for PHP only. The language server stays
the way to get `lsp` edges, and the only one for the other languages.

## Context

Without a language server the graph matched calls by method name. Measured on four
private Laravel applications (400 random methods each, against the references
intelephense returns), those callers had a precision of 0.10 and a recall of 0.97: an
agent that asks "who calls this" got ten names for each real one. Most machines an
agent runs on have no language server, and `resolve` answers for one symbol at a time.

## Decision

`greda_semantics::php_types` reads every PHP file once for its declarations, then
follows types through each body: `$this`, typed properties, parameters and returns,
docblocks, `new`, `app(X::class)`, assignments, `instanceof`, `foreach`, enums, casts,
Eloquent queries, relations and scopes, facades through the maps of ADR-0009.

- An edge found this way has provenance `typed`, between `facade` and `lsp`.
- **It says nothing when it does not know.** A receiver without a declared class keeps
  its bare-name edge, and `greda_trace` reports it apart, as `possible`. So does one
  where only some of the types are known: one branch of an `if`, a variable passed by
  reference, an interface from `vendor/` that a class here may implement indirectly.
- A call on a class also reaches the methods that override it in the classes below.
  More than 32 of them, and the call is `possible` instead.
- When every call behind a bare-name edge is answered, that edge is deleted.
- Laravel calls that are not written as calls are edges too: a dispatched job runs
  `handle`, an event runs its listeners, a Livewire test runs the action it names, and
  `with('items.product')` runs the relation methods.
- A changed file is read again. When its declarations changed, every file is, and those
  with another answer are written again. The refreshed graph equals a fresh index.
- It is part of the default index. `--mode fast` leaves it out.

## Why this is not the treadmill of ADR-0004

It reads what the code declares and stops there: no generics solver, no inference from
usage across files, no stubs for the standard library. When a rule is missing, the
answer is `possible`, not a wrong class.

## Measured

Same four applications, 1600 methods. The reference is intelephense, which does not see
Livewire strings, dispatched jobs, scopes, factories or relation names, so a true edge
of those kinds counts here as wrong.

| | Precision | Recall |
|---|---|---|
| Matched by name (0.1.0) | 0.10 | 0.97 |
| `typed` and `facade` | 0.79 | 0.96 |
| with `possible` | 0.32 | 0.97 |

Two samples of the edges counted as wrong were checked against the source. In 32 written
as ordinary calls, all were correct. Of 94 without a call expression, all were relation
names, relation properties read, or events that reach their listeners.

Full indexing of `laravel/framework` `src` takes about 1.6 times as long as `--mode fast`, and four times the CPU.

## Costs

1. PHP and Laravel rules to maintain as both change.
2. Classes in `vendor/` are not read. A method that returns a vendor type ends the chain
   unless a rule covers it.
