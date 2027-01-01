# ADR-0129: A run's frames in one render, and text beyond ASCII

- **Status**: accepted
- **Date**: 2027-01-01
- **Extends**: [ADR-0014](0014-text-rendering-and-minimal-ui.md), [ADR-0075](0075-frame-time-from-timestamp-queries-and-repeated-frames.md), [ADR-0091](0091-input-in-recordings-spans-of-held-keys-and-motion-by-tick.md)

## Context

To see a fight move, a game rendered one picture per frame: each `render --ticks N` started a process, opened the GPU, uploaded every asset and simulated from tick 0 again. Sixty frames took sixty times as long as one, and the later ones longest.

Its HUD said "DOWN RESPAWNING" because a dash and an ellipsis drew nothing. An atlas held printable ASCII, and any other character was dropped without a word.

## Decision

**Frames**
- **`render --every N`, `--from T`** draw the run as it goes: after `T` ticks and every `N` from there to `--ticks`, in one process, one simulation and one context. Each picture is the one `render --ticks` gives of that tick.
- **`--to walk.png` numbers them** `walk_00000.png` and on, from 0 without gaps, as `ffmpeg -i walk_%05d.png` wants.
- **`--to walk.mp4` is a video** at the sim's own speed. Frames are piped to `ffmpeg`, run as a program, so weft links no encoder. Without one on the `PATH` it fails before anything is simulated. The video is written beside its name and moved there when it's whole.
- **It's `render`**, with its cameras, sizes, recordings and detail, and both surfaces have it.

**Text**
- **A character that isn't in a font's atlas is added to it**, by making the atlas again. It still starts with printable ASCII, so a HUD in plain English costs what it did.
- **A font that lacks one borrows the engine's own**, which has Latin, punctuation, arrows and box drawing.
- **What neither has is drawn as a box.** Silently nothing is the one answer that hides the mistake.

## Alternatives considered

- **A `weft_record` operation of its own.** It would repeat every parameter of `render`.
- **`--frames`.** It's taken: one world drawn many times, for timing.
- **Sound in the video.** `mix` writes the same run's WAV, and `ffmpeg` joins the two.
- **All of Latin-1 from the start.** The next missing character would be the same bug.
- **Shaping.** Ligatures, right-to-left scripts and joined accents need a shaper. Precomposed letters don't.

## Consequences

- Live water (ADR-0116) runs on from frame to frame here, as in a window, so it isn't the same as at that tick alone.
- The first frame with a new character takes a few milliseconds more.

## Revisit when

- A game's text needs shaping.
