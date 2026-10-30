# uta 常用命令；`just` 列出全部

set windows-shell := ["powershell.exe", "-NoLogo", "-Command"]

# 列出所有命令
default:
    @just --list

# 调试构建
build:
    cargo build

# 发布构建
release:
    cargo build --release --locked

# 全静态 musl 构建（需 Linux + musl 工具链）
musl:
    scripts/build-musl.sh

# 运行：just run search 十一月的萧邦
run *ARGS:
    cargo run -- {{ARGS}}

# 格式化
fmt:
    cargo fmt --all

# 检查格式（不修改）
fmt-check:
    cargo fmt --all --check

# clippy（默认特性 + 无 qimei 特性，与 CI 一致）
lint:
    cargo clippy --all-targets -- -D warnings
    cargo clippy --all-targets --no-default-features -- -D warnings

# 单元测试
test:
    cargo test

# 网络测试（标 #[ignore]，需要真实网络与 config.toml）
test-net:
    cargo test -- --ignored

# 提交前的完整检查（等同 CI）
ci: fmt-check lint test
    cargo package --locked

# 清理构建产物
clean:
    cargo clean
