{
  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-utils.url = "github:numtide/flake-utils";
  };

  outputs =
    {
      self,
      nixpkgs,
      flake-utils,
      ...
    }:
    let
      supportedSystems = [
        "x86_64-linux"
        "aarch64-linux"
        "x86_64-darwin"
        "aarch64-darwin"
      ];
    in
    flake-utils.lib.eachSystem supportedSystems (
      system:
      let
        pkgs = nixpkgs.legacyPackages.${system};

        package = pkgs.callPackage ./default.nix { };
      in
      {
        packages = {
          "shigawire" = package;
          default = package;
          embedding-model = package.SHIGAWIRE_MINILM;
        }
        // pkgs.lib.optionalAttrs (system == "x86_64-linux") {
          verus = pkgs.callPackage ./verification/verus.nix { };
        };

        checks.default = package;
        checks.home-manager = import ./tests/home-manager.nix {
          inherit pkgs;
          module = self.homeManagerModules.default;
        };

        devShells.couchdb = pkgs.mkShell {
          inherit (package) SHIGAWIRE_MINILM;
          packages = [
            pkgs.cargo
            pkgs.rustc
          ];
          GNU_TIME = "${pkgs.time}/bin/time";
          COUCHDB = "${pkgs.couchdb3}";
        };

        devShells.default = pkgs.mkShell {
          inherit (package) SHIGAWIRE_MINILM;
          packages = with pkgs; [
            cargo
            rustc
            rustfmt
            clippy
            just
            nixfmt
            shfmt
            shellcheck
            bash
          ];
        };

        formatter = pkgs.nixfmt;
      }
    )
    // {
      homeManagerModules.default = import ./home-manager.nix self.packages;
    };
}
