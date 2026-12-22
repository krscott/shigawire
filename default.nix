{
  callPackage,
  lib,
  rustPlatform,
}:

let
  manifest = builtins.fromTOML (builtins.readFile ./Cargo.toml);
in
rustPlatform.buildRustPackage {
  pname = manifest.package.name;
  inherit (manifest.package) version;

  src = lib.fileset.toSource {
    root = ./.;
    fileset = lib.fileset.unions [
      ./Cargo.toml
      ./Cargo.lock
      ./skills
      ./src
    ];
  };
  cargoLock.lockFile = ./Cargo.lock;

  SHIGAWIRE_MINILM = callPackage ./embedding-model.nix { };
  checkFlags = [ "--include-ignored" ];

  # Retain the bundle even when the linker discards unused inference code.
  postInstall = ''
    mkdir -p "$out/share/shigawire"
    ln -s "$SHIGAWIRE_MINILM"/* "$out/share/shigawire/"
    cp -r skills "$out/share/shigawire/"
  '';

  doInstallCheck = true;
  installCheckPhase = ''
    runHook preInstallCheck
    "$out/bin/shigawire" > help.txt
    grep -F 'Usage: shigawire' help.txt
    for file in model.onnx tokenizer.json onnxruntime; do
      test -s "$out/share/shigawire/$file"
    done
    for skill in remember recall; do
      installed="$out/share/shigawire/skills/$skill"
      diff -r "skills/$skill" "$installed"
      grep -Fx 'disable-model-invocation: true' "$installed/SKILL.md"
      grep -Fx '  allow_implicit_invocation: false' "$installed/agents/openai.yaml"
      env -i "$out/bin/shigawire" "--skill-$skill" > printed.md
      cmp "skills/$skill/SKILL.md" printed.md
    done
    runHook postInstallCheck
  '';

  meta.mainProgram = manifest.package.name;
}
