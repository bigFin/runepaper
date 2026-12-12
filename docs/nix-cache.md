# Publishing RunePaper builds to a Cachix binary cache

RunePaper publishes its `.#desktop` (default) closure to the
[bigfin-runepaper](https://app.cachix.org/cache/bigfin-runepaper) Cachix cache,
with `bigfin-papertoy.cachix.org` configured as an upstream cache so renderer
paths are shared rather than duplicated.

## Use it

Add the cache permanently with the Cachix CLI:

```sh
cachix use bigfin-runepaper
```

Or pass it explicitly on a single `nix run` / `nix build` command:

```sh
nix run github:bigFin/runepaper \
  --extra-substituters https://bigfin-runepaper.cachix.org \
  --extra-trusted-public-keys bigfin-runepaper.cachix.org-1:Uv1aUJbYUzpOKX6o2QJuuB8AVGPkyi2iUK0FpK14Qk0=
```

## How publishing works

`.github/workflows/publish-cache.yaml` runs on pushes to `main` and on manual
`workflow_dispatch` inside `bigFin/runepaper`, only when `CACHIX_CACHE_NAME` is
set. Pull requests do not trigger it.

The build step pulls the pinned PaperToy renderer from
`bigfin-papertoy.cachix.org` as a read-only substituter, builds `.#desktop`
(running the locked Rust test suite), and passes only the built store path to
the pinned Cachix action using the `CACHIX_AUTH_TOKEN` secret stored in the
`main`-restricted `cachix-publish` GitHub environment.
