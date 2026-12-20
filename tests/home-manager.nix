{
  homeManager,
  papertoy,
  system ? "x86_64-linux",
}: let
  pkgs = homeManager.inputs.nixpkgs.legacyPackages.${system};
  inherit (pkgs) lib;
  desktop = papertoy.packages.${system}.desktop;
  marker = "papertoy-desktop/start-in-tray-managed";
  unit = "systemd/user/papertoy-tray.service";
  wantsLink = "systemd/user/graphical-session.target.wants/papertoy-tray.service";
  trayFiles = [marker wantsLink unit];
  services = config: config.systemd.user.services;
  managedFiles = config: lib.filterAttrs (name: _: lib.hasInfix "papertoy" name) config.xdg.configFile;
  eval = module:
    (homeManager.lib.homeManagerConfiguration {
      inherit pkgs;
      modules = [
        papertoy.homeManagerModules.default
        {
          home = {
            username = "papertoy-test";
            homeDirectory = "/home/papertoy-test";
            stateVersion = "24.11";
          };
          xdg = {
            enable = true;
            configHome = "/home/papertoy-test/custom-config";
          };
          systemd.user.startServices = true;
        }
        module
      ];
    }).config;

  disabled = eval {};
  enabled = eval {programs.papertoy.enable = true;};
  noTray = eval {
    programs.papertoy = {
      enable = true;
      startInTray = false;
    };
  };
  wrapper = pkgs.writeShellScriptBin "papertoy-desktop" ''
    exec ${desktop}/bin/papertoy-desktop --profile-dir '/home/papertoy-test/custom profile' "$@"
  '';
  overridden = eval {
    programs.papertoy = {
      enable = true;
      package = wrapper;
    };
  };
  mockPipes = pkgs.writeShellScriptBin "paper-pipes" "exit 0";
  withPipes = eval {
    programs.papertoy = {
      enable = true;
      package = wrapper;
      pipesPackage = mockPipes;
    };
  };
  pipesLauncher = lib.findFirst (p: p.name == "runepaper-with-pipes") null withPipes.home.packages;
  mockDrop = pkgs.writeShellScriptBin "paperdrop" "exit 0";
  withEngines = pipesPackage: dropPackage: eval {
    programs.papertoy = {
      enable = true;
      package = wrapper;
      inherit pipesPackage dropPackage;
    };
  };
  withDrop = withEngines null mockDrop;
  withBoth = withEngines mockPipes mockDrop;
  launcherFor = name: config: lib.findFirst (p: p.name == name) null config.home.packages;
  dropLauncher = launcherFor "runepaper-with-drop" withDrop;
  bothLauncher = launcherFor "runepaper-with-pipes-and-drop" withBoth;
  usesLauncher = launcher: config:
    launcher != null && !(installed wrapper config)
    && config.xdg.desktopEntries."io.github.bigFin.PapertoyDesktop".exec == "${launcher}/bin/papertoy-desktop"
    && (lib.toList (services config).papertoy-tray.Service.ExecStart) == ["${launcher}/bin/papertoy-desktop --tray-only"];
  tray = (services enabled).papertoy-tray;
  installed = package: config:
    (builtins.filter (p: toString p == toString package) config.home.packages) == [package];
in
  assert !disabled.programs.papertoy.enable;
  assert !(installed desktop disabled);
  assert !(services disabled ? papertoy-tray);
  assert managedFiles disabled == {};
  assert enabled.programs.papertoy.startInTray;
  assert enabled.programs.papertoy.pipesPackage == null;
  assert enabled.programs.papertoy.dropPackage == null;
  assert enabled.xdg.desktopEntries."io.github.bigFin.PapertoyDesktop".exec == "${desktop}/bin/papertoy-desktop";
  assert installed desktop enabled;
  assert builtins.attrNames (managedFiles enabled) == trayFiles;
  assert enabled.xdg.configFile.${unit}.source == enabled.xdg.configFile.${wantsLink}.source;
  assert enabled.xdg.configFile.${marker}.text == "";
  assert enabled.xdg.configFile.${marker}.target == "custom-config/${marker}";
  assert tray.Unit.PartOf == ["graphical-session.target"];
  assert tray.Install.WantedBy == ["graphical-session.target"];
  assert tray.Unit.ConditionEnvironment == "WAYLAND_DISPLAY";
  assert tray.Unit.X-SwitchMethod == "keep-old";
  assert tray.Unit.StartLimitIntervalSec == "60s";
  assert tray.Unit.StartLimitBurst == 5;
  assert tray.Service.Restart == "on-failure";
  assert tray.Service.RestartSec == "2s";
  assert (lib.toList tray.Service.ExecStart) == ["${desktop}/bin/papertoy-desktop --tray-only"];
  assert installed desktop noTray;
  assert !(services noTray ? papertoy-tray);
  assert managedFiles noTray == {};
  assert installed wrapper overridden && !(installed desktop overridden);
  assert (lib.toList (services overridden).papertoy-tray.Service.ExecStart) == ["${wrapper}/bin/papertoy-desktop --tray-only"];
  assert builtins.attrNames (managedFiles overridden) == trayFiles;
  assert pipesLauncher != null && !(installed wrapper withPipes);
  assert withPipes.xdg.desktopEntries."io.github.bigFin.PapertoyDesktop".exec == "${pipesLauncher}/bin/papertoy-desktop";
  assert (lib.toList (services withPipes).papertoy-tray.Service.ExecStart) == ["${pipesLauncher}/bin/papertoy-desktop --tray-only"];
  assert withPipes.programs.papertoy.pipesPackage == mockPipes;
  assert withDrop.programs.papertoy.dropPackage == mockDrop;
  assert withDrop.programs.papertoy.pipesPackage == null;
  assert usesLauncher dropLauncher withDrop;
  assert usesLauncher bothLauncher withBoth; {
    enableDefault = "disabled, no desktop package, unit, or marker";
    enabled = "desktop package installed once; graphical session starts the tray";
    startInTrayFalse = "desktop package kept without a unit or marker";
    pipesPackage = "optional configured wrapper used for Settings and tray";
    pipesWrapperDrv = pipesLauncher.drvPath;
    dropPackage = "optional, independently or with 3D Pipes";
    dropWrapperDrv = dropLauncher.drvPath;
    bothWrapperDrv = bothLauncher.drvPath;
    packageOverride = "custom profile wrapper installed once and used by the unit";
  }
