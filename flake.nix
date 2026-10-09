{
  description = "uta —— QQ 音乐搜索 / 下载命令行工具（Rust）开发环境";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    {
      nixpkgs,
      rust-overlay,
      ...
    }:
    let
      system = "x86_64-linux";
      pkgs = import nixpkgs {
        inherit system;
        overlays = [ rust-overlay.overlays.default ];
      };
      # 与 CI（dtolnay/rust-toolchain@stable）一致用 stable；edition 2024 + let chains 需要 ≥ 1.88。
      # 具体版本由 flake.lock 里的 rust-overlay 钉住，升级跑 `nix flake update rust-overlay`。
      toolchain = pkgs.rust-bin.stable.latest.default.override {
        extensions = [
          "rust-src"
          "rust-analyzer"
        ];
        # 全静态构建（scripts/build-musl.sh）
        targets = [ "x86_64-unknown-linux-musl" ];
      };
      # rustls 依赖的 ring 含 C 代码，musl 目标需要能产出 musl 目标文件的 C 编译器
      muslCC = pkgs.pkgsCross.musl64.stdenv.cc;
    in
    {
      devShells.${system}.default = pkgs.mkShell {
        name = "uta";

        packages = [
          toolchain
          muslCC
          pkgs.file # 检查产物是否 static-pie
        ];

        env = {
          RUST_BACKTRACE = "1";
          # scripts/build-musl.sh 优先使用该变量
          CC_x86_64_unknown_linux_musl = "${muslCC}/bin/${muslCC.targetPrefix}cc";
        };

        shellHook = ''
          echo "uta devshell: $(rustc --version)；musl 构建：scripts/build-musl.sh"
        '';
      };

      formatter.${system} = pkgs.nixfmt-rfc-style;
    };
}
