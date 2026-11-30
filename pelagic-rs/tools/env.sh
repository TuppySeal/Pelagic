# Source this before cargo on Windows with the GNU Rust toolchain:  . tools/env.sh
# The GNU toolchain's own dlltool needs an assembler it doesn't ship, so a copy of llvm-ar named dlltool.exe
# (llvm-ar acts as llvm-dlltool under that name) goes first on PATH. Needs: rustup component add llvm-tools
TC="$HOME/.rustup/toolchains/stable-x86_64-pc-windows-gnu/lib/rustlib/x86_64-pc-windows-gnu/bin"
SHIM="$HOME/.cargo/pelagic-shim"
if [ ! -f "$SHIM/dlltool.exe" ] && [ -f "$TC/llvm-ar.exe" ]; then mkdir -p "$SHIM" && cp "$TC/llvm-ar.exe" "$SHIM/dlltool.exe"; fi
export PATH="$SHIM:$HOME/.cargo/bin:$TC/self-contained:$PATH"
