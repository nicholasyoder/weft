# ADR-0023: Asset sourcing — any source, standard formats, dev-side tooling

- **Status**: accepted
- **Date**: 2026-12-01

## Context

Realistic graphics need realistic content: scanned materials, HDR skies, detailed props. Weft's only content path so far is procedural headless Blender ([ADR-0009](0009-asset-generation-workflow.md)), which can't produce photoreal organic assets on its own. The question was where realistic assets should come from, and how much of that the engine itself should know about.

ADR-0009 already established that asset *generation* is a developer-side workflow, never an engine feature (hardcoding external generation APIs into `engine import` was explicitly rejected).

## Decision

1. **The engine accepts standard files, not sources.** `engine import` stays source-agnostic. Assets a developer makes themselves or obtains anywhere (Blender, Substance, their own scans, marketplace purchases) are first-class, through exactly the same path as anything else.
2. **Free CC0 libraries (Poly Haven, ambientCG) and procedural generation are the default sources** for Weft's own games and fixtures. They need no money, accounts, or license tracking, and are freely redistributable in this repo.
3. **Source-specific tooling lives under `tools/`, outside the engine**, consistent with ADR-0009. This covers a CC0 fetch script, FBX/OBJ → glTF conversion, and procedural generators.
4. **The engine's job is to accept the formats realistic content arrives in**: HDR images, compressed textures, alpha-cutout materials, and glTF features like instancing and hierarchy. The import side grows to match, as in [`docs/design/assets.md`](../design/assets.md).

## Alternatives considered

- **Build library integrations into `engine import`** (for example `engine import polyhaven:<id>`). Rejected for the same reason as ADR-0009: it couples the engine to external services and their APIs and terms. A tool script gives agents the same no-GUI workflow without that coupling.
- **Native FBX/OBJ importers in the engine.** Rejected for now. glTF is the open interchange format, and headless Blender already converts the others reliably. A second and third import path would multiply the code to maintain and test.
- **Rely on AI 3D generation as the primary source.** Rejected as primary. Current output isn't photoreal (messy topology, baked lighting, unreliable PBR maps). It's fine as a developer-side option for background content.

## Consequences

- Developers keep full freedom over content. The engine never limits where assets come from.
- Weft's own repo content stays CC0 or otherwise redistributable.
- The import pipeline needs real work before realistic content fits: HDR images (the 8-bit-PNG-only texture path, [ADR-0005](0005-asset-pipeline.md) decision 3, can't hold them), compression, mips, and LODs.

## Revisit when

- A source offers something critical that can't reasonably be converted to glTF and standard images.
- AI-generated 3D reaches production photoreal quality, and a developer-side workflow for it becomes worth documenting the way ADR-0009 documents Blender.
