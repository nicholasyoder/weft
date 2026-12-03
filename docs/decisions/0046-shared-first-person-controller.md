# ADR-0046: The first-person controller is an engine built-in

- **Status**: accepted
- **Date**: 2026-12-02

## Context

The campsite's first-person controller (`FirstPerson` on a kinematic capsule, `FirstPersonCamera` on the camera, and the `first_person`/`first_person_camera` systems) lived in `games/campsite/src/first_person.rs`. The sandbox has its own third-person controller. Campsite pain point P14 logged that every game rewrites the same `move_character` + gravity + jump code, and accepted it "until a third game wants one". The alley, the second vertical slice and the third game, wants exactly the campsite's controller: a person at real scale, walking a 6 m street.

The controller is generic: its tuning is all scene-authored fields with documented real-world defaults, and nothing in it knows about firewood or fires. The gameplay backlog already wanted "an engine-owned, scene-authorable character controller" ([ADR-0036](0036-character-settings-and-half-space-ground.md)).

## Decision

1. **A new crate, `engine-controller`**, holds the controller, moved unchanged from the campsite (`git mv`, only its docs made game-neutral). It depends on `engine-core`, `engine-physics` (the character move) and `engine-render` (the `Camera` it aims). It doesn't depend on `engine-cli`.
2. **It's built in.** `engine_cli::registry::{components, systems}` register `FirstPerson`, `FirstPersonCamera`, `first_person` and `first_person_camera` under the names the campsite already used, so the stock `engine` binary, `engine-mcp` and every game binary load a first-person scene with no game code. The `Named` impls live in `engine-cli`'s registry, beside the other built-ins'.
3. **The campsite drops its copy** and its registrations; its scene is unchanged, and its controller tests now import `engine_controller`. Its render and its `inspect` dump are byte-identical before and after.
4. **The sandbox keeps its third-person controller.** It's a different rig (camera follow, different tuning) from an older phase, and moving it would change its feel for no game's benefit. A shared third-person rig can come when a game wants one.

## Alternatives considered

- **Keep copying it per game** (P14's "accepted for now"). Two first-person games with identical tuning would drift, and a fix to one (the mouse-delta bug, campsite P22, was engine-side but found here) wouldn't reach the other.
- **A shared crate under `games/`** (say `games/common`) that games depend on but the engine doesn't register. Games would still each register the same four names, the stock `engine`/`engine-mcp` couldn't load a first-person scene, and it would be engine code in all but name.
- **Put it in `engine-physics`.** The camera rig needs `engine-render`'s `Camera`, which physics shouldn't depend on.
- **Put it in `engine-cli`.** That crate is the CLI and operation layer; gameplay systems don't belong there. Only the registrations do.
- **Turn it into an engine-owned character component on the physics body** (store `CharacterSettings` on the collider, ADR-0036's "revisit"). A bigger redesign than either game needs; the scene-authored component already is the scene-authorable path.

## Consequences

- A new first-person game is scene data: a capsule with `FirstPerson`, a camera with `FirstPersonCamera`, and the two systems around `physics`. The alley has no Rust components of its own at M0.
- The component and system names are now engine names, reserved in every game's registry. A game that wants a different first-person controller registers its own under different names.
- The campsite's controller tests (`games/campsite/tests/first_person.rs`) stay the controller's deepest tests, because they walk a real scene; `crates/engine-cli/tests/first_person.rs` checks the stock binary loads and runs it.
- The controller's defaults are a contract for both games: retuning one retunes the other.

## Revisit when

- A game wants a different feel from the same controller that scene fields can't express (head bob, crouch, ladders). Extend it here, behind fields whose defaults keep today's behaviour.
- A third-person or vehicle game arrives: lift the sandbox's rig the same way, or write a shared one.
- Step-up at box corners is fixed (campsite P24): `step_height`'s default can then change for both games.
