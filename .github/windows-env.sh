#!/usr/bin/env bash
# Build environment for whisper.cpp on Windows (MSVC). Appends to $GITHUB_ENV.
#
# cmake-rs (used by whisper-rs-sys) sets CMAKE_{C,CXX}_FLAGS_RELEASE for the
# Visual Studio generator from cc-rs flags built at opt-level 0, i.e. *without*
# /O2. That silently compiles ggml unoptimised (/Od): CPU inference was 30-50x
# slower than it should be. whisper-rs-sys forwards CMAKE_* env vars as cmake
# defines, and cmake-rs keeps a variable that is already defined, so set them
# here. Dash syntax: Git Bash would rewrite "/O2" as a path.
#
# -EHsc: cmake-rs also replaces CMAKE_CXX_FLAGS (CMake's default carries /EHsc).
# Without it clang-cl refuses ggml's try/catch, and cl builds it without proper
# unwinding - ggml-vulkan's CPU fallback depends on catching an exception.
#
# NB: whisper-rs-sys has no rerun-if-env-changed for these, so changing them
# needs a new rust-cache key.
set -euo pipefail
{
  echo 'LIBCLANG_PATH=C:\Program Files\LLVM\bin'
  echo 'CMAKE_C_FLAGS_RELEASE=-MD -O2 -Ob2 -DNDEBUG'
  echo 'CMAKE_CXX_FLAGS_RELEASE=-MD -O2 -Ob2 -DNDEBUG -EHsc'
} >> "$GITHUB_ENV"
