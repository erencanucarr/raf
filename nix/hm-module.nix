self:
{
  config,
  lib,
  pkgs,
  ...
}:

let
  cfg = config.programs.raf;
  toml = pkgs.formats.toml { };
  inherit (lib) mkOption types;
  busNames = [
    "dev.erencan.Raf"
    "org.freedesktop.FileManager1"
    "org.freedesktop.impl.portal.desktop.raf"
  ];
in
{
  options.programs.raf = {
    enable = lib.mkEnableOption "Raf, a fast file manager that runs as a resident service";

    package = mkOption {
      type = types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
      defaultText = lib.literalExpression "raf.packages.\${system}.default";
      description = "The Raf package.";
    };

    service.enable = mkOption {
      type = types.bool;
      default = true;
      description = ''
        Whether to install the systemd user unit and the D-Bus service files. The unit
        starts Raf with the graphical session, so the first window opens from a warm
        process; the D-Bus files let the session bus start it for
        `org.freedesktop.FileManager1` ("Show in folder"). Without them the first
        `raf` command becomes the service.
      '';
    };

    settings = mkOption {
      type = toml.type;
      default = { };
      example = lib.literalExpression ''
        {
          appearance = "dark";
          view.default = "grid";
          sort.by = "modified";
          keys.reload = [ "F5" ];
          theme.dark.accent = "#88c0c8";
        }
      '';
      description = ''
        Written to {file}`$XDG_CONFIG_HOME/raf/config.toml`. Unset keys keep the built-in
        defaults; `raf config template` lists every key.
      '';
    };

    style = mkOption {
      type = types.nullOr types.lines;
      default = null;
      example = ''
        .raf-toolbar { padding: 8px; }
      '';
      description = ''
        GTK CSS written to {file}`$XDG_CONFIG_HOME/raf/style.css`, loaded after the theme
        tokens.
      '';
    };
  };

  config = lib.mkIf cfg.enable {
    home.packages = [ cfg.package ];

    xdg.configFile = {
      "raf/config.toml" = lib.mkIf (cfg.settings != { }) {
        source = toml.generate "raf-config.toml" cfg.settings;
      };
      "raf/style.css" = lib.mkIf (cfg.style != null) { text = cfg.style; };
    };

    xdg.dataFile = lib.mkIf cfg.service.enable (
      lib.genAttrs' busNames (
        name:
        lib.nameValuePair "dbus-1/services/${name}.service" {
          source = "${cfg.package}/share/dbus-1/services/${name}.service";
        }
      )
      // {
        "xdg-desktop-portal/portals/raf.portal".source =
          "${cfg.package}/share/xdg-desktop-portal/portals/raf.portal";
      }
    );

    systemd.user.services.raf = lib.mkIf cfg.service.enable {
      Unit = {
        Description = "Raf file manager service";
        PartOf = [ "graphical-session.target" ];
        After = [ "graphical-session.target" ];
        ConditionEnvironment = "WAYLAND_DISPLAY";
      };
      Service = {
        Type = "dbus";
        BusName = "dev.erencan.Raf";
        ExecStart = "${lib.getExe cfg.package} --gapplication-service";
        Restart = "on-failure";
      };
      Install.WantedBy = [ "graphical-session.target" ];
    };
  };
}
