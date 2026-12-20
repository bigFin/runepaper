papertoy: {
  config,
  lib,
  pkgs,
  ...
}: let
  cfg = config.programs.papertoy;
  engineFlags = lib.optionalString (cfg.pipesPackage != null)
    "--add-flags '--pipes-renderer ${lib.getExe' cfg.pipesPackage "paper-pipes"}'"
    + lib.optionalString (cfg.dropPackage != null)
    " --add-flags '--drop-renderer ${lib.getExe' cfg.dropPackage "paperdrop"}'";
  launcher =
    if cfg.pipesPackage == null && cfg.dropPackage == null
    then cfg.package
    else pkgs.symlinkJoin {
      name = "runepaper-with-" + lib.concatStringsSep "-and-" (
        lib.optional (cfg.pipesPackage != null) "pipes" ++ lib.optional (cfg.dropPackage != null) "drop"
      );
      paths = [cfg.package];
      nativeBuildInputs = [pkgs.makeWrapper];
      postBuild = ''
        rm "$out/bin/papertoy-desktop"
        makeWrapper ${cfg.package}/bin/papertoy-desktop "$out/bin/papertoy-desktop" \
          ${engineFlags}
        entry=share/applications/io.github.bigFin.PapertoyDesktop.desktop
        if test -e "$out/$entry"; then
          rm "$out/$entry"
          substitute ${cfg.package}/"$entry" "$out/$entry" \
            --replace-warn '${cfg.package}/bin/papertoy-desktop' "$out/bin/papertoy-desktop"
        fi
      '';
    };
in {
  options.programs.papertoy = {
    enable = lib.mkEnableOption "Papertoy Settings and tray on Linux Wayland";

    startInTray = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = ''
        Start Papertoy in the tray at graphical sign-in without opening
        Settings or automatically restoring a saved wallpaper. Has no effect
        unless Papertoy is enabled.
      '';
    };

    pipesPackage = lib.mkOption {
      type = lib.types.nullOr lib.types.package;
      default = null;
      description = ''
        Optional external package providing `bin/paper-pipes` for 3D Pipes
        wallpapers. Leave null to use normal command-line, environment or PATH
        discovery without adding a package dependency.
      '';
    };

    dropPackage = lib.mkOption {
      type = lib.types.nullOr lib.types.package;
      default = null;
      description = ''
        Optional external package providing `bin/paperdrop` for MilkDrop
        wallpapers. Leave null to use normal command-line, environment or PATH
        discovery without adding a package dependency.
      '';
    };

    package = lib.mkOption {
      type = lib.types.package;
      default = papertoy.packages.${pkgs.stdenv.hostPlatform.system}.desktop;
      defaultText = lib.literalExpression "papertoy.packages.\${pkgs.stdenv.hostPlatform.system}.desktop";
      description = ''
        Papertoy desktop package to install. It must provide
        `bin/papertoy-desktop`, including support for `--tray-only`.
      '';
    };
  };

  config = lib.mkIf cfg.enable (lib.mkMerge [
    {
      assertions = [
        {
          assertion = pkgs.stdenv.hostPlatform.isLinux;
          message = "programs.papertoy is supported only on Linux Wayland.";
        }
      ];
    }
    (lib.mkIf pkgs.stdenv.hostPlatform.isLinux {
      home.packages = [launcher];

      xdg.desktopEntries."io.github.bigFin.PapertoyDesktop" = {
        name = "RunePaper";
        comment = "Choose a Wayland shader wallpaper and manage playback settings";
        exec = "${launcher}/bin/papertoy-desktop";
        icon = "io.github.bigFin.PapertoyDesktop";
        categories = ["Settings" "DesktopSettings"];
        terminal = false;
        settings = {
          Keywords = "RunePaper;PaperToy;wallpaper;shader;screensaver;";
          StartupNotify = "true";
        };
      };

      systemd.user.services.papertoy-tray = lib.mkIf cfg.startInTray {
        Unit = {
          Description = "Papertoy desktop tray";
          PartOf = ["graphical-session.target"];
          After = ["graphical-session-pre.target"];
          ConditionEnvironment = "WAYLAND_DISPLAY";
          # Leave an existing tray and any applied wallpaper alone on switch.
          X-SwitchMethod = "keep-old";
          StartLimitIntervalSec = "60s";
          StartLimitBurst = 5;
        };
        Service = {
          ExecStart = "${launcher}/bin/papertoy-desktop --tray-only";
          Restart = "on-failure";
          RestartSec = "2s";
        };
        Install.WantedBy = ["graphical-session.target"];
      };

      # Keep this out of the writable wallpaper profile directory: that
      # location can also belong to a standalone renderer configuration.
      xdg.configFile."papertoy-desktop/start-in-tray-managed" = lib.mkIf cfg.startInTray {
        text = "";
      };
    })
  ]);
}
