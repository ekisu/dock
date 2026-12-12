{ ... }: {
  imports = [ ./.dock/module.nix ];
  dock.opencode = {
    enable = true;
    serve = true;
  };
}
