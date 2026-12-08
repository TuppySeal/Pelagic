# Source this before cargo on Windows:  . tools/env.sh
# Builds use the x86_64-pc-windows-gnullvm target with the llvm-mingw toolchain (clang, lld, llvm-dlltool):
#   rustup target add x86_64-pc-windows-gnullvm
#   unzip llvm-mingw-<ver>-ucrt-x86_64.zip (github.com/mstorsjo/llvm-mingw) into ~/.cargo/
# The plain rustup GNU toolchain lacks an assembler for dlltool, and its exes crash at start.
LM="$(ls -d "$HOME"/.cargo/llvm-mingw-*-ucrt-x86_64 2>/dev/null | sort | tail -1)"
export PATH="$LM/bin:$HOME/.cargo/bin:$PATH"
export CARGO_BUILD_TARGET=x86_64-pc-windows-gnullvm
export CARGO_TARGET_X86_64_PC_WINDOWS_GNULLVM_LINKER=x86_64-w64-mingw32-clang
export CC_x86_64_pc_windows_gnullvm=x86_64-w64-mingw32-clang
export AR_x86_64_pc_windows_gnullvm=llvm-ar
# build scripts and proc-macros still run on the host: on the GNU host, link those with the toolchain's own gcc
# (source this from pelagic-rs, so that rustc is the version rust-toolchain.toml pins)
GCC="$(rustc --print sysroot)/lib/rustlib/x86_64-pc-windows-gnu/bin/self-contained/x86_64-w64-mingw32-gcc.exe"
if [ -f "$GCC" ]; then export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER="$GCC"; fi
