# KI

A fast, native code editor written in pure Rust (GPUI). Cursor's look, VS Code's features.

Download the latest build from [Releases](https://github.com/KhaledMedhat/ki/releases).

## Build

```sh
cargo run -- <folder>     # opens <folder> in KI (defaults to the current folder)
cargo test
```

Windows needs the MSVC linker + Windows SDK. Either install "Desktop development with C++" from
Visual Studio Build Tools, or use [portable-msvc](https://gist.github.com/mmozeiko/7f3162ec2988e81e56d5c4e22cde9977)
and point `~/.cargo/config.toml` at it (`linker`, `LIB`, `INCLUDE`, `GPUI_FXC_PATH`).
