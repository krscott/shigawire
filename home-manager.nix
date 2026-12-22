packages:
{
  config,
  lib,
  pkgs,
  ...
}:

let
  cfg = config.programs.shigawire;
  cli = packages.${pkgs.stdenv.hostPlatform.system}.default;

  validUrl =
    url:
    let
      port = builtins.match "http://127[.]0[.]0[.]1:0*([1-9][0-9]{0,4})/[a-z][a-z0-9_-]{0,127}" url;
    in
    port != null && lib.toInt (builtins.head port) <= 65535;
in
{
  # Preserve file identity across imports of the flake's module function.
  key = ./home-manager.nix;
  _file = ./home-manager.nix;

  options.programs.shigawire = {
    enable = lib.mkEnableOption "Shigawire with a local CouchDB database";

    url = lib.mkOption {
      type = lib.types.addCheck lib.types.str validUrl // {
        description = "a local database URL of the form http://127.0.0.1:<port>/<database>";
      };
      example = "http://127.0.0.1:5984/memories";
      description = "URL of an existing CouchDB database.";
    };

    username = lib.mkOption {
      type = lib.types.strMatching "[^:\r\n]+";
      description = "CouchDB account scoped to this database.";
    };

    passwordFile = lib.mkOption {
      type =
        lib.types.addCheck lib.types.str (
          s:
          !builtins.hasContext s
          && lib.hasPrefix "/" s
          && !lib.path.hasPrefix (/. + builtins.storeDir) (/. + s)
        )
        // {
          description = "an absolute path string outside the Nix store";
        };
      example = "/run/secrets/shigawire";
      description = "Absolute path string to a private, single-line password file read by the CLI at runtime.";
    };
  };

  config = lib.mkIf cfg.enable {
    home.packages = [
      (pkgs.writeShellScriptBin "shigawire" ''
        export SHIGAWIRE_DATABASE_URL=${lib.escapeShellArg cfg.url}
        export SHIGAWIRE_USERNAME=${lib.escapeShellArg cfg.username}
        export SHIGAWIRE_PASSWORD_FILE=${lib.escapeShellArg cfg.passwordFile}
        exec ${lib.getExe cli} "$@"
      '')
    ];
  };
}
