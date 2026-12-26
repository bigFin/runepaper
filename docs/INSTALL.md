# Install RunePaper and its renderers

## NixOS and Nix: recommended for the full suite

RunePaper's desktop package includes PaperToy with audio tools. PaperPipes,
PaperDrop, and PaperX are optional executables. The five engine packages in
the tested setup are PaperToy `default`, PaperToy `audio`, PaperPipes, PaperDrop,
and PaperX. You do not need to install both PaperToy variants into one profile.

With Nix flakes enabled, use the RunePaper and PaperToy Cachix binary caches.
Follow Cachix's prompts for your Nix installation. Cache misses may build from
source. The caches do not guarantee a substitute for every optional engine.

```sh
cachix use bigfin-runepaper
cachix use bigfin-papertoy
nix run github:bigFin/runepaper
```

To install the desktop persistently, use `nix profile add github:bigFin/runepaper`.
Add any optional engines you want on `PATH`, then start `papertoy-desktop`:

```sh
nix profile add github:bigFin/paperpipes github:bigFin/paperdrop github:bigFin/paperx
papertoy-desktop
```

Or try them together without changing your profile:

```sh
nix shell github:bigFin/runepaper github:bigFin/paperpipes github:bigFin/paperdrop github:bigFin/paperx -c papertoy-desktop
```

On non-NixOS desktops, Nix does not replace the host graphics stack. You still
need a working EGL/OpenGL or Vulkan driver as required by the renderer. Silent
preview and shader validation also need Bubblewrap to be allowed to create
unprivileged user namespaces. If the host denies this, check the distribution's
supported application-specific policy with your administrator. Do not disable
AppArmor globally.

## Native x86_64 tarballs: PaperToy and PaperPipes only

The two renderers can produce unwrapped GNU/Linux x86_64 binaries via
`nix build .#foreign` in their respective source checkouts. Nix is needed to
build that output, not to run the extracted binaries. These binaries target
glibc 2.27 or newer, use the host loader at `/lib64/ld-linux-x86-64.so.2`, and
have no link-time PipeWire dependency. Release dry-runs verified the archives,
checksums, and licenses and smoke-tested the binaries on Ubuntu 24.04.5 without
`/nix/store` (PaperToy `--help` and PaperPipes `--list-themes`). This is not a
native RunePaper desktop bundle or a claim of
Flatpak, AppImage, or aarch64 support.

If a release provides a native archive, download it and its `SHA256SUMS` from
that same release. Verify the checksum before extracting, then keep the bundled
`LICENSE` and `licenses/` alongside the binary. For example, in a directory
with the archive and checksum file (set `archive` to the downloaded filename):

```sh
grep -F "  $archive" SHA256SUMS | sha256sum --check && tar -xzf "$archive"
```

Run the extracted `bin/papertoy` or `bin/paperpipes` with `--help` first. For
Wayland wallpaper playback, the compositor must expose `zwlr_layer_shell_v1`
and `wp_viewporter`. Stock GNOME Wayland does not meet that requirement.
Standalone PaperToy also supports X11 with RandR 1.3; that does not make the
RunePaper desktop or the other engines X11 applications.

## Distro dependency notes

These are package names to look for, not claims that each distro was tested.
Use the host's matching Mesa or vendor GPU driver in addition to the libraries.
X11 libraries below are for PaperToy. Development packages are not needed to
run the native tarballs.

| Distro | Native runtime libraries | Source build additions |
| --- | --- | --- |
| Arch | `wayland`, `libglvnd`, `libpng`; PaperToy: `libx11`, `libxrandr`, `libxext` | `base-devel`, `pkgconf`, `wayland-protocols`, `utf8proc`, `libpipewire`; PaperToy: `libxrender` |
| Fedora | `wayland-libs`, `libglvnd-egl`, `libglvnd-glx`, `libpng`; PaperToy: `libX11`, `libXrandr`, `libXext` | `pkgconf-pkg-config`, `wayland-devel`, `wayland-protocols-devel`, `libglvnd-devel`, `libpng-devel`, `utf8proc-devel`, `pipewire-devel`; PaperToy: `libX11-devel`, `libXrandr-devel`, `libXext-devel`, `libXrender-devel` |
| Ubuntu 24.04 / Debian 13 | `libwayland-client0`, `libwayland-egl1`, `libegl1`, `libgl1`, `libpng16-16t64`; PaperToy: `libx11-6`, `libxrandr2`, `libxext6` | `build-essential`, `pkg-config`, `libwayland-dev`, `wayland-protocols`, `libglvnd-dev`, `libpng-dev`, `libutf8proc-dev`, `libpipewire-0.3-dev`; PaperToy: `libx11-dev`, `libxrandr-dev`, `libxext-dev`, `libxrender-dev` |

For source builds, use the engine checkout's pinned Zig version (0.15.2 for
the audited sources) and follow its build instructions. The development headers
for PipeWire support compilation; they do not imply an ELF dependency in the
foreign binary.

- **Optional audio:** Native capture can load `libpipewire-0.3.so.0` at runtime.
  Install the PipeWire runtime and working user service if you want capture.
  `pw-record` is the capture CLI, `wpctl` inspects the session, and `pw-dump`
  is used for app discovery. Look for `pipewire` and `wireplumber` on Arch and
  Fedora (some tools may be split into subpackages); on Ubuntu and Debian look
  for `libpipewire-0.3-0t64`, `pipewire-bin`, and `wireplumber`. Silent wallpaper
  does not require PipeWire.
- **Optional video export:** RunePaper MP4 export needs `ffmpeg` with the
  `libx264` encoder. Check with `ffmpeg -hide_banner -encoders | grep libx264`.
  Fedora's stock `ffmpeg-free` lacks `libx264`; use an encoder-enabled build
  from a source you trust if you need MP4 export.
- **PaperDrop and PaperX:** Use Nix for these engines rather than assuming
  equivalent distro packages. PaperDrop needs `libprojectM-4.so.4` with its
  timing patch. PaperX expects the XScreenSaver 6.15 hacks and resources at
  the paths configured by its build. Their Nix packages supply those inputs.
