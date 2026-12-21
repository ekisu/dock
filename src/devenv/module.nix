{ config, lib, pkgs, ... }:
let
  inherit (lib) mkOption types;
  cfg = config.dock;
  consumers = cfg.consumers;
  launcher = name: c: pkgs.writeShellScriptBin name ''
    exec ${pkgs.python3}/bin/python3 -IS ${./consumer.py} ${lib.escapeShellArgs (
      [ c.scope c.provider c.importer ] ++ c.command
    )} "$@"
  '';
in {
  options.dock = {
    autoStart = mkOption {
      type = types.listOf (types.strMatching "[a-zA-Z0-9][a-zA-Z0-9._-]*");
      default = [];
      description = "Processes for Dock to start after provisioning.";
    };
    images = mkOption {
      type = types.listOf (types.strMatching "[a-z0-9][a-zA-Z0-9._:/@-]*");
      default = [];
      description = "Docker images for Dock to pull after installing the packages.";
    };
    contents = mkOption {
      type = types.listOf types.str;
      readOnly = true;
      internal = true;
      default = lib.unique (map (p: p.name or "") config.packages);
    };
    consumers = mkOption {
      default = {};
      type = types.attrsOf (types.submodule {
        options = {
          provider = mkOption { type = types.enum [ "openai" ]; default = "openai"; };
          scope = mkOption { type = types.enum [ "job" "workspace" ]; };
          importer = mkOption { type = types.str; };
          command = mkOption { type = types.nonEmptyListOf types.str; };
        };
      });
    };
    opencode = {
      enable = lib.mkEnableOption "OpenCode with Dock OpenAI leases";
      package = mkOption { type = types.package; default = pkgs.opencode; };
      port = mkOption { type = types.port; default = 4096; };
      serve = lib.mkEnableOption "workspace OpenCode server";
    };
  };

  config = {
    dock.consumers = lib.mkIf cfg.opencode.enable (
      let
        binary = "${cfg.opencode.package}/bin/opencode";
        server = pkgs.writeShellScript "dock-opencode-serve" ''
          set -eu
          umask 077
          OPENCODE_SERVER_PASSWORD=$(${pkgs.openssl}/bin/openssl rand -hex 32)
          export OPENCODE_SERVER_PASSWORD
          printf '%s\n' "$OPENCODE_SERVER_PASSWORD" > "$HOME/server-password"
          exec ${binary} serve --hostname 127.0.0.1 --port ${toString cfg.opencode.port}
        '';
        importer = toString (pkgs.writeShellScript "import-opencode" ''
          exec ${pkgs.python3}/bin/python3 -IS ${./opencode.py} ${binary}
        '');
      in {
        dock-opencode = {
          inherit importer;
          scope = "job";
          command = [ binary "run" "--standalone" ];
        };
      } // lib.optionalAttrs cfg.opencode.serve {
        dock-opencode-server = {
          inherit importer;
          scope = "workspace";
          command = [ (toString server) ];
        };
      }
    );
    packages = lib.mapAttrsToList launcher (lib.filterAttrs (_: c: c.scope == "job") consumers);
    processes = lib.mapAttrs (name: c: {
      exec = "exec ${launcher name c}/bin/${name}";
    }) (lib.filterAttrs (_: c: c.scope == "workspace") consumers);
  };
}
