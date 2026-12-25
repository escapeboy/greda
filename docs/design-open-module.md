# Open a module in the Overview

**Problem.** The Overview shows how modules depend on each other. A click shows what one module
uses and what uses it, and there it ends: the inside of `app/Services` cannot be seen. "Open call
chain" jumps to a single symbol, not to the module.

**Agreed with the owner, 2026-12-25**

1. A double click on a module, or *Open module* below the map, opens it.
2. Inside are its folders and files as cards, with arrows for what uses what, like the Overview.
3. A folder opens the same way. A file shows its classes and methods. A method leads to its call chain.
4. A path above the map (`Overview › app/Services › Billing`) leads back to any level.
5. Links that leave the module are a list below the map, not arrows.
6. A large module shows its most connected items and says how many are hidden.

**Not included:** a new MCP tool or a change to the six that exist, the web UI, and modules of the
bundled demo, which has no index to read.
