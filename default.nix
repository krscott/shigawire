{
  lib,
  stdenv,
}:

stdenv.mkDerivation {
  name = "shigawire";

  src = lib.cleanSource ./.;

  nativeBuildInputs = [ ];
  buildInputs = [ ];

  installPhase = ''
    runHook preInstall

    mkdir -p "$out/bin"
    printf '%s\n' \
      '#!/usr/bin/env bash' \
      'set -euo pipefail' \
      'echo "Hello from shigawire"' \
      >"$out/bin/shigawire"
    chmod +x "$out/bin/shigawire"

    runHook postInstall
  '';

  meta.mainProgram = "shigawire";
}
