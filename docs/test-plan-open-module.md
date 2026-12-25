# Test plan: open a module

| Case | Expected |
|---|---|
| Folder with subfolders and files | one item per direct child, links between them summed |
| `app` when `app/Services` is a module | only the files directly in `app` |
| `(root)` | the files at the top |
| `app/Service` next to `app/Services` | a shared prefix does not mix them |
| File | its classes, methods and functions, with the calls between them |
| File without symbols | no items, links out still listed |
| Links across the border | in `uses` / `used_by`, never as an arrow |
| More than 60 items | 60 and the right `overflow` |
| Path that is not in the index | an error, no empty map |
| Same index twice | the same bytes |
| Card counts | same number of files as the card in the Overview, on real projects |
| Click, double click, path, *Open call chain* | select, open, go back, change to the call chain |
| Another project while a module is open | the Overview of the new project |
