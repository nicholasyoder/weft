# hecs 0.10.5, with change stamps

This is [hecs](https://github.com/Ralith/hecs) 0.10.5 as published on crates.io (MIT or Apache-2.0, see `LICENSE-*`), used by path from the root `Cargo.toml`, so a game in another repository gets it too ([ADR-0118](../../docs/decisions/0118-hecs-by-path-so-a-game-can-live-in-its-own-repository.md)). It adds change stamps, so the renderer can skip what nothing wrote ([ADR-0077](../../docs/decisions/0077-change-stamps-in-the-ecs-and-a-sync-that-skips-what-nothing-wrote.md)). Every change is marked `weft:` in the source:

- `fresh_change_stamp()`: a process-wide counter. Every stamp is one, so a later change has a greater stamp, and no two archetypes, in any worlds, share one.
- `Archetype::structure_stamp()`: replaced when an entity is added, removed or moved (`allocate`, `remove`, `move_to`, `set_len`, `set_entity_id`, `merge`, `clear`).
- `Archetype::change_stamp::<T>()` and `row_change_stamps::<T>()`: a column's and each row's stamp, replaced whenever a `T` is handed out mutably or written: `FetchWrite` (every query with `&mut T`, marking each row it yields), `RefMut` (`World::get`, `EntityRef::get`), `ArchetypeColumnMut` (every row), `get_unchecked` with `&mut T`, and `put_dynamic` (an insert, replacing or moving). A row's stamp moves with its component on a swap-remove.
- `ComponentRef::UNIQUE`, a hidden constant, tells `get_unchecked` which references are unique.
- `#![allow(...)]` in `lib.rs` for warnings newer compilers give on its older idioms.

Tests of the stamps live in `crates/engine-core/tests/change_stamps.rs`, so the workspace gate runs them; hecs's own tests pass with `cargo test --manifest-path vendor/hecs/Cargo.toml`. To move to a newer hecs, re-apply the `weft:` changes to its source.
