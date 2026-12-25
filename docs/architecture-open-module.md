# Architecture: open a module

`OverviewView` → `AdminClient.openModule(path)` → `greda module <path> --db <db>` → JSON on stdout.
The engine reads the index and computes the rows (`greda_core::layout::module_layers`); the app
only draws them (ADR-0007). Nothing is written, and the schema does not change.

**Which files are inside.** A path no deeper than the Overview's cut holds what its card counted
(`app` holds only the files directly in `app`, because `app/Services` is a card of its own). A
deeper path holds everything below it. `(root)` holds the files at the top.

**Items.** In a folder: its direct subfolders and files. In a file: every symbol except the file
itself. **Links** are the ones the Overview counts: `CALLS`, `IMPORTS`, `HANDLES`, `INHERITS`,
`IMPLEMENTS`. Links to code without a file are left out.

**Output.** The shape of the Overview's module graph, so that one view draws both. Items also have
`kind` and `path`, and the graph has `uses` and `used_by`: `{name, weight}`, by folder for a folder
and by file for a file. At most 60 items, the most connected first; `overflow` counts the rest.

**App.** `modulePath` holds the open levels and `inside` the graph of the last one. Loading a
project closes them. A late answer for a level that is no longer open is dropped. Items without a
link inside form the last row, because a method that only others call has to be reachable too.

## Tasks
- [x] T1 `greda module` for folders, files and `(root)`, with tests
- [x] T2 Open a module from the Overview and go back by the path above the map
- [x] T3 Files show their symbols; a symbol opens its call chain
- [x] T4 Links that leave the module, and the number of hidden items
- [x] T5 A picture of an open module (`GREDA_MODULE`) and a run of the real view with clicks
- [x] T6 App icon
- [x] T7 Version 0.1.3
- [x] T8 The call chain of a method that calls a popular one shows that method, not the callers of the other {added}
- [x] T9 Modules without dependencies can be opened too {added}
