let
  heighliner = builtins.getFlake "github:krscott/heighliner/74165fb294f6399bd1016186dbbfdee9095703a9";
  shigawire = (builtins.getFlake (toString ../.)).packages.x86_64-linux.default;
  inherit (heighliner.inputs.nixpkgs) lib;

  node =
    { config, ... }:
    let
      client = config.services.heighliner.databases.clients.notes;
    in
    {
      services.heighliner.databases.clients.notes = {
        database = "notes";
        user = "alice";
      };
      environment.systemPackages = [ shigawire ];
      environment.variables = {
        SHIGAWIRE_DATABASE_URL = client.url;
        SHIGAWIRE_USERNAME = client.username;
        SHIGAWIRE_PASSWORD_FILE = client.passwordFile;
      };
      virtualisation.memorySize = 2048;
    };
in
heighliner.legacyPackages.x86_64-linux.vmTests.fleet.extend {
  modules = [
    {
      name = lib.mkForce "shigawire-shadow";
      nodes.alpha = node;
      nodes.beta = node;
      testScript = lib.mkForce (builtins.readFile ./shadow.py);
    }
  ];
}
