# ADR-0123: HUD anchors, flat quads and the viewport's size

- **Status**: accepted
- **Date**: 2027-01-01
- **Extends**: [ADR-0014](0014-text-rendering-and-minimal-ui.md)'s text pass

## Context

`Text` was placed in pixels from the top left corner. An ammo count in the bottom right, or anything centred, was right at one window size only, and a system couldn't ask what the size was. There was no way to draw a health bar or a crosshair but out of letters.

## Decision

- **`anchor`**, nine of them (`"top_left"`, `"top_center"`, … `"bottom_right"`), on `Text` and quads. The element's own matching point goes on that point of the screen: `"bottom_right"` puts its bottom right corner in the screen's. `x` and `y` then move it, always right and down. The default, `"top_left"`, is what `Text` did, to the pixel, and isn't in the dump.
- **Before the offset it's on a whole pixel**, so what's centred on an odd size isn't blurred over two.
- **Each line of a text is aligned by the anchor**, so a right-anchored block's lines end together.
- **`HudQuad`**: a flat rectangle with a size in pixels, a linear color, `alpha`, an `anchor` and a `layer`. They're drawn by layer and then entity, under every `Text`, by the pass and pipeline the text has. A value out of range fails at load, or at render for one built in Rust.
- **`ViewportSize { width, height }`** is a resource every `Sim` has. In `play` it's the window's size in physical pixels, from before the first tick and after each resize. In `render` it's the image's. What draws nothing has the game's default render size.

## Alternatives considered

- **Sizes as shares of the screen.** A bar would stretch with the window's shape. A system that wants that has `ViewportSize`.
- **Offsets that point inward from each anchor.** `x = 20` would read well in every corner, and then mean nothing at the center. One rule for all nine is easier to keep in mind.
- **Lines aligned by a field of their own.** Nobody has wanted left-aligned lines in a right-anchored block yet.
- **A UI library.** It brings input, layout and a style of its own. A HUD is a few bars and numbers.

## Consequences

- A system that writes what it computes from `ViewportSize` makes the world depend on the picture's size: a dump from `inspect` can then differ from what `render --width 1920` ran with. It's still the same every time for one size.
- Sizes are in pixels, so a HUD is half as big on a screen with twice as many. A game scales it by `ViewportSize` if it wants.

## Revisit when

- A game needs images, rotated quads, see-through text, or buttons.
