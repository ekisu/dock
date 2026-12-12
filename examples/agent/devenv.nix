{ lib, options, ... }: {
  config = lib.optionalAttrs (options ? dock.opencode) {
    dock.opencode = {
      enable = true;
      serve = true;
    };
  };
}
