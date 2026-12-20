{
  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-utils.url = "github:numtide/flake-utils";
  };

  outputs =
    {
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
          embedding-model = pkgs.callPackage ./embedding-model.nix { };
        }
        // pkgs.lib.optionalAttrs (system == "x86_64-linux") {
          verus = pkgs.callPackage ./verification/verus.nix { };
        };

        checks.default = package;

        devShells.couchdb = pkgs.mkShell {
          packages = [
            pkgs.cargo
            pkgs.rustc
          ];
          COUCHDB = "${pkgs.couchdb3}";
        };

        devShells.embedding = pkgs.mkShell {
          packages = [
            pkgs.cargo
            pkgs.rustc
            pkgs.clippy
          ];
          ORT_DYLIB_PATH = "${pkgs.onnxruntime}/lib/libonnxruntime${pkgs.stdenv.hostPlatform.extensions.sharedLibrary}";
        };

        devShells.default = pkgs.mkShell {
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
    );
}
