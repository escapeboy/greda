# Dispatch-frame collapse — implementation evidence

The build-plan rules the label is the **concrete forwarded target** and describes the
mechanism as *"walk consecutive dispatch frames down to the first non-dispatch frame,
max 4."* Implemented empirically (below), that mechanism needs one correction to hit the
ruled intent: **the target is the forwarding (LAST) child, not the first non-dispatch
child.** The *intent* (concrete target) is unchanged; only the frame-selection is corrected.

## Evidence — a controlled facade probe under xdebug trace

`LogFacade::error('hello')` where `LogFacade` is a `Facade` bound to a concrete `Logger9`
(standalone script, `greda-oracle:8.3`, `xdebug.mode=trace`). The executed frames:

```
L2  Illuminate\Support\Facades\Facade::__callStatic     @ probe.php:13   ← USER SITE
L3    Illuminate\Support\Facades\Facade::getFacadeRoot   (resolves the instance)
L3    Logger9->error                                     @ Facade.php:363 ← CONCRETE TARGET
```

`__callStatic` has two user-defined direct children at level 3: `getFacadeRoot` (FIRST —
instance resolution, a side call) and `Logger9->error` (LAST — the forwarded call).

- **"First non-dispatch child"** → `getFacadeRoot`. **Wrong** (operationally useless; not
  what the developer called).
- **"Forwarding (last) child"** → `Logger9->error`. **Correct** — the concrete target the
  ruling intends.

`__callStatic` is `return $instance->$method(...$args);`: it resolves the instance first
(the side calls) and forwards last. So the forwarded concrete is always the dispatch
frame's **last user-defined direct child**. If that child is itself a dispatch frame
(facade→container, Model→Builder, …), recurse into *its* last child — counting consecutive
dispatch frames, **max 4**. Chain > 4 or no target ⇒ the site is **UNUSABLE** (dropped and
counted), never a miss.

## Verification

`collapse_trace.py` on the probe trace emits, for `probe.php:13`:

```json
{"callee_fqn":"Illuminate\\Support\\Facades\\Facade::__callStatic","kind":"immediate","via":"facade"}
{"callee_fqn":"Logger9::error","kind":"collapsed","via":"facade","chain":1}
```

— the secondary (immediate-frame) and primary (concrete-target) labels, exactly as the
two-row S4 reporting requires. The parser emits `direct`/`immediate`/`collapsed` records
and a `dropped_unusable` count; it only collapses dispatch frames invoked from a genuine
user site in the corpus (inner machinery frames feed their parent's walk, never emit).
