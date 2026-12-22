{ pkgs, module }:

let
  inherit (pkgs) lib;

  # Exercise the exported module without adding Home Manager to the flake inputs.
  evaluate =
    hmModule: settings:
    (lib.evalModules {
      specialArgs = { inherit pkgs; };
      modules = [
        # Shared and per-user configurations may both import the module.
        hmModule
        hmModule
        {
          options.home.packages = lib.mkOption {
            type = lib.types.listOf lib.types.package;
            default = [ ];
          };
          config.programs.shigawire = settings;
        }
      ];
    }).config.home.packages;
  packagesFor = evaluate module;

  client = {
    enable = true;
    url = "http://127.0.0.1:15984/memories";
    username = "heighliner-client-notes";
    passwordFile = "/run/heighliner-couchdb-clients/notes";
  };
  installed = packagesFor client;
  standalone = {
    enable = true;
    url = "http://127.0.0.1:5984/notes";
    username = "writer's $USER";
    passwordFile = "/run/secrets/notes password";
  };

  # Inspect what the CLI receives without reading a password or contacting CouchDB.
  probe = pkgs.writeShellScriptBin "shigawire" ''
    printf '%s\n' "$SHIGAWIRE_DATABASE_URL" "$SHIGAWIRE_USERNAME" "$SHIGAWIRE_PASSWORD_FILE" "$@"
  '';
  probeModule = import ../home-manager.nix { ${pkgs.stdenv.hostPlatform.system}.default = probe; };
  check =
    settings:
    let
      wrapper = lib.head (evaluate probeModule settings);
    in
    ''
      SHIGAWIRE_DATABASE_URL=http://127.0.0.1:5984/other ${wrapper}/bin/shigawire recall 'two words' > actual
      diff -u - actual <<'EXPECTED'
      ${settings.url}
      ${settings.username}
      ${settings.passwordFile}
      recall
      two words
      EXPECTED
    '';

  rejects = settings: !(builtins.tryEval (lib.head (packagesFor settings)).drvPath).success;
in
assert packagesFor { } == [ ];
assert packagesFor (client // { enable = false; }) == [ ];
assert lib.length installed == 1;
assert lib.all (key: rejects (removeAttrs client [ key ])) [
  "url"
  "username"
  "passwordFile"
];
assert lib.all (bad: rejects (client // bad)) [
  { url = "http://example.org:5984/memories"; }
  { url = "http://127.0.0.1:0/memories"; }
  { url = "http://127.0.0.1:65536/memories"; }
  { url = "http://127.0.0.1:5984/_users"; }
  { username = ""; }
  { username = "user:password"; }
  { passwordFile = "relative"; }
  { passwordFile = ./home-manager.nix; }
  { passwordFile = "/nix/store/password"; }
  { passwordFile = "/run/${pkgs.hello}"; }
];
pkgs.runCommand "shigawire-home-manager" { } ''
  ${lib.head installed}/bin/shigawire --version
  ${check client}
  ${check standalone}
  touch "$out"
''
