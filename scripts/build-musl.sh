#!/bin/sh
# 构建 x86_64-unknown-linux-musl 全静态 release 二进制。
#
# rustls 依赖的 ring 含 C/汇编代码，需要能产出 musl 目标的 C 编译器，按顺序查找：
#   1. 已设置的 CC_x86_64_unknown_linux_musl
#   2. x86_64-linux-musl-gcc / musl-gcc（Debian/Ubuntu: apt install musl-tools）
#   3. zig（zig cc 自带 musl 交叉编译）
set -eu

TARGET=x86_64-unknown-linux-musl
cd "$(dirname "$0")/.."

# 当前 rustc 没有 musl 标准库时用 rustup 安装（nix devshell 的工具链已自带）
if [ ! -d "$(rustc --print sysroot)/lib/rustlib/$TARGET" ]; then
  if ! command -v rustup >/dev/null 2>&1; then
    echo "错误：当前 Rust 工具链缺少 $TARGET 标准库，且没有 rustup 可安装" >&2
    exit 1
  fi
  echo "安装 Rust target $TARGET …" >&2
  rustup target add "$TARGET"
fi

if [ -z "${CC_x86_64_unknown_linux_musl:-}" ]; then
  if command -v x86_64-linux-musl-gcc >/dev/null 2>&1; then
    CC_x86_64_unknown_linux_musl=x86_64-linux-musl-gcc
  elif command -v musl-gcc >/dev/null 2>&1; then
    CC_x86_64_unknown_linux_musl=musl-gcc
  elif command -v zig >/dev/null 2>&1; then
    # cc-rs 会附加 clang 风格的 --target=<rust triple>，zig 不认，用包装脚本过滤掉
    tmpdir="$(mktemp -d)"
    trap 'rm -rf "$tmpdir"' EXIT
    wrapper="$tmpdir/zig-cc-musl"
    cat >"$wrapper" <<'EOF'
#!/bin/sh
for a in "$@"; do
  shift
  case "$a" in --target=*) ;; *) set -- "$@" "$a" ;; esac
done
exec zig cc -target x86_64-linux-musl "$@"
EOF
    chmod +x "$wrapper"
    CC_x86_64_unknown_linux_musl="$wrapper"
  else
    echo "错误：找不到 musl C 编译器。请安装 musl-tools（提供 musl-gcc）或 zig 后重试。" >&2
    exit 1
  fi
fi
export CC_x86_64_unknown_linux_musl
echo "使用 C 编译器：$CC_x86_64_unknown_linux_musl" >&2

cargo build --release --target "$TARGET" "$@"

BIN="target/$TARGET/release/uta"
echo "产物：$BIN（$(du -h "$BIN" | cut -f1)）" >&2
if command -v readelf >/dev/null 2>&1 && readelf -l "$BIN" | grep -q INTERP; then
  echo "错误：产物仍依赖动态链接器" >&2
  exit 1
fi
