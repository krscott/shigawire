{
  stdenvNoCC,
  stdenv,
  fetchurl,
  unzip,
  makeWrapper,
  autoPatchelfHook,
  zlib,
}:

let
  version = "0.2026.12.13.c2ee748";
  # Match the toolchain recorded in the release's version.json.
  target = "x86_64-unknown-linux-gnu";
  rustVersion = "1.100.1";
  rustComponent =
    name: hash:
    fetchurl {
      url = "https://static.rust-lang.org/dist/2026-11-27/${name}-${rustVersion}-${target}.tar.xz";
      inherit hash;
    };
in
stdenvNoCC.mkDerivation {
  pname = "verus";
  inherit version;

  srcs = [
    (fetchurl {
      url = "https://github.com/verus-lang/verus/releases/download/release/${version}/verus-${version}-x86-linux.zip";
      hash = "sha256-iavKs9fChBTD9rikOOZ6XR9F1EMuZ6b1ZRML5g126GU=";
    })
    (rustComponent "rustc" "sha256-6Ojwp52iOnUmrqNPLaWeluqPUeTvXlo4MfcfQeY6SV4=")
    (rustComponent "rust-std" "sha256-J8b/jOfWqWjcmMdODCFKkqHnth18KwJxiQQLxkmkvcE=")
  ];
  sourceRoot = ".";

  nativeBuildInputs = [
    unzip
    autoPatchelfHook
    makeWrapper
  ];
  buildInputs = [
    stdenv.cc.cc.lib
    zlib
  ];
  dontStrip = true;

  # Run the driver directly so verification needs neither rustup nor a host compiler.
  installPhase = ''
    mkdir -p "$out/lib"
    cp rustc-*/rustc/lib/*.so* "$out/lib/"
    cp -r rust-std-*/rust-std-${target}/lib/rustlib "$out/lib/"
    cp verus-x86-linux/{rust_verify,z3,*.so,*.rlib,vstd.vir} "$out/lib/"

    makeWrapper "$out/lib/rust_verify" "$out/bin/verus" \
      --set VERUS_ROOT "$out/lib" \
      --set VERUS_Z3_PATH "$out/lib/z3" \
      --add-flags "--sysroot $out"
  '';

  meta.mainProgram = "verus";
}
