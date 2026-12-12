# SPDX-License-Identifier: GPL-3.0-only
{
  zig2nix,
  system,
}: let
  env = zig2nix.outputs.zig-env.${system} {
    zig = zig2nix.outputs.packages.${system}.zig-0_15_2;
  };
  libs = with env.pkgs; [wayland libglvnd libpng];
in
  env.package {
    src = ../engines/pipes;
    nativeBuildInputs = with env.pkgs; [wayland-protocols wayland-scanner];
    buildInputs = libs;
    zigWrapperLibs = libs;
    zigPreferMusl = false;
    postInstall = ''
      install -Dm644 LICENSE "$out/share/licenses/runepaper-pipes/LICENSE"
    '';
  }
