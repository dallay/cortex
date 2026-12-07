def approved_path($uri):
  $uri == "apps/huginn/src/config.rs"
  or $uri == "apps/huginn/src/ui_settings.rs"
  or $uri == "apps/rook/src/di.rs"
  or $uri == "apps/rook/src/config.rs"
  or $uri == "apps/rook/src/init.rs"
  or $uri == "apps/rook/src/main.rs"
  or $uri == "crates/huginn/runtime/src/tools.rs"
  or $uri == "crates/infrastructure/db-migration/src/lib.rs"
  or $uri == "crates/infrastructure/providers-openai/src/codex/mod.rs"
  or $uri == "third_party/candle-core/src/npy.rs"
  or $uri == "third_party/candle-core/src/quantized/imatrix_file.rs"
  or $uri == "third_party/candle-core/src/safetensors.rs";

def authorized_suppression:
  .ruleId == "rust.actix.path-traversal.tainted-path.tainted-path"
  and (.suppressions | type == "array" and length > 0
       and all(.[]; type == "object" and .kind == "inSource"))
  and (.locations | type == "array" and any(.[];
       .physicalLocation.artifactLocation.uri as $uri | approved_path($uri)));

if length != 1 or (.[0].runs | type) != "array"
  or any(.[0].runs[]; type != "object") then
  error("expected one Semgrep SARIF document with a runs array")
else
  .[0] | .runs[].results |= (
    if . == null then []
    elif type == "array" then map(
      if type != "object" then error("expected SARIF result to be an object")
      elif .suppressions != null and (.suppressions | type) != "array" then
        error("expected SARIF suppressions to be an array or null")
      else select((.suppressions // []) as $suppressions
                  | ($suppressions | length == 0) or (authorized_suppression | not))
      end
    )
    else error("expected SARIF results to be an array or null")
    end
  )
end
