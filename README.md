# RunePaper

RunePaper is a desktop app for managing wallpapers and screensaver content. The
plan is to use [Rune](https://github.com/anomalyco/rune) for the interface and
the [PaperToy fork](https://github.com/bigFin/papertoy) as the first rendering
backend.

The goal is one Library for editable GLSL and other kinds of animations.
RunePaper would own the Library and playback controls, while each engine
would report what it can render. Lock-screen artwork would be an explicit
still-image export; RunePaper would not handle authentication.

## Status

This repository is a starting point, not a release. The existing PaperToy
Desktop remains in the PaperToy fork. No renderer migration or plugin API has
shipped.

Start with the [project hub](PROJECT.md) for the next step, progress, and
links to the specs. The [product spec](SPEC.md) is the short overview.
