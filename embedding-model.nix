{
  fetchurl,
  linkFarm,
  onnxruntime,
  stdenv,
}:

let
  revision = "1110a243fdf4706b3f48f1d95db1a4f5529b4d41";
  base = "https://huggingface.co/sentence-transformers/all-MiniLM-L6-v2/resolve/${revision}";
in
linkFarm "all-MiniLM-L6-v2" {
  "onnxruntime" = "${onnxruntime}/lib/libonnxruntime${stdenv.hostPlatform.extensions.sharedLibrary}";
  "model.onnx" = fetchurl {
    url = "${base}/onnx/model.onnx";
    hash = "sha256-b9XXL+RYnxifjrwAZELbtSm7fOOPgIIRJoJSRhYEZFI=";
  };
  "tokenizer.json" = fetchurl {
    url = "${base}/tokenizer.json";
    hash = "sha256-vlDDYo8r9bteOn8XsfdGEbJWGjon7qsF5aow9BFXIDc=";
  };
}
