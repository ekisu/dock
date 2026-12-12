{
  description = "Dock — remote command execution in Codex Cloud";
  inputs.nixpkgs.url = "github:nixos/nixpkgs/nixos-unstable";

  outputs = { self, nixpkgs }:
    let
      system = "x86_64-linux";
      pkgs = nixpkgs.legacyPackages.${system};
      dock = pkgs.callPackage ./nix/package.nix { };
      module = home: { config, lib, pkgs, ... }:
        let cfg = config.programs.dock; in {
          options.programs.dock = {
            enable = lib.mkEnableOption "Dock for Codex Cloud";
            package = lib.mkPackageOption self.packages.${pkgs.stdenv.hostPlatform.system} "dock" { };
          } // lib.optionalAttrs home {
            enableOpenCodeSkill = lib.mkEnableOption "the Dock skill for OpenCode";
          };
          config = lib.mkIf cfg.enable (if home then {
            home.packages = [ cfg.package ];
            xdg.configFile."opencode/skills/dock/SKILL.md" = lib.mkIf cfg.enableOpenCodeSkill {
              source = "${cfg.package}/share/dock/SKILL.md";
            };
          } else {
            environment.systemPackages = [ cfg.package ];
          });
        };
    in {
      packages.${system} = {
        inherit dock;
        default = dock;
        unwrapped = dock.unwrapped;
      };
      checks.${system}.dock = dock;
      nixosModules.default = module false;
      homeManagerModules.default = module true;
    };
}
