# Roadmap

- `docs/ROADMAP.md` is only an index of the list files, the pinned item and the item format. The
  lists are `docs/FEATURES.md`, `docs/BUGS.md`, `docs/PERFORMANCE.md` and `docs/QUALITY.md`. A new kind of
  work gets a new list file and an index row.
- `## Next` in `docs/ROADMAP.md` pins the item to do first by its id, which also leads its category.
  The commit that deletes that item removes the section or pins another.
- Each list is a set of `# Category` headings, and under each one bullet per item:

  ```markdown
  # Capture
  - [M] `capture-pipewire`: consume the portal's PipeWire node into `Frame`s
  - [S, blocked by: capture-pipewire] `capture-cursor-metadata`: forward cursor metadata
  ```

  The bracket holds the size (`S`, `M`, `L`, `XL`) and optionally `blocked by:` with the
  comma-separated ids of the items it waits on. The id is a unique kebab-case slug in backticks.
- **An implemented item is deleted** from its list in the same commit, along with its id in any
  other item's `blocked by`. The lists hold only outstanding work and never get "done" markers.
- A bug found while working goes into `docs/BUGS.md` in the same commit that finds it, unless that
  commit fixes it.
