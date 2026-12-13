{
  description = "RunePaper desktop for Wayland shader wallpapers";

  inputs = {
    # Follow the fork's master when deliberately updating this input.
    # flake.lock keeps ordinary builds on the exact verified revision.
    papertoy.url = "github:bigFin/papertoy/master";
    nixpkgs.follows = "papertoy/nixpkgs";
  };

  outputs = {
    self,
    nixpkgs,
    papertoy,
  }: {
    packages = nixpkgs.lib.genAttrs ["x86_64-linux" "aarch64-linux"] (system: let
      pkgs = nixpkgs.legacyPackages.${system};
      desktop = pkgs.callPackage ./nix/desktop.nix {
        renderer = papertoy.packages.${system}.audio;
      };
    in {
      inherit desktop;
      default = desktop;
    });

    homeManagerModules.default = import ./nix/home-manager.nix self;
    homeManagerModules.papertoy = self.homeManagerModules.default;
  };
}
