#!/bin/bash
# Keep single-Mac generation independent of the patched pool / activation capture runtime.
set -euo pipefail
src="${1:?Pass a fresh checkout directory}"
rev=ce8635e3eeda898d63529232e5c8da116b92b875  # b13414
git init -q "$src"
git -C "$src" fetch --depth 1 https://github.com/ggml-org/llama.cpp.git "$rev"
git -C "$src" checkout --detach FETCH_HEAD
test "$(git -C "$src" rev-parse HEAD)" = "$rev"
cmake -S "$src" -B "$src/build-dyno" -DCMAKE_BUILD_TYPE=Release \
    -DGGML_RPC=OFF -DLLAMA_BUILD_SERVER=ON -DLLAMA_BUILD_UI=OFF -DLLAMA_USE_PREBUILT_UI=OFF \
    -DOPENSSL_USE_STATIC_LIBS=TRUE -DOPENSSL_ROOT_DIR="$(brew --prefix openssl@3)"
cmake --build "$src/build-dyno" --target llama-server -j 8
bin="$src/build-dyno/bin"
cp "$src/LICENSE" "$bin/llama-LICENSE"
cp "$(brew --prefix openssl@3)/LICENSE.txt" "$bin/openssl-LICENSE.txt"
"$bin/llama-server" --help > "$src/build-dyno/flags.txt" 2>&1
grep -q draft-mtp "$src/build-dyno/flags.txt"
grep -q draft-dflash2 "$src/build-dyno/flags.txt"
