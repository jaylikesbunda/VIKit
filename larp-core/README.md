# larp

A compatibility layer that runs an Xbox Series title natively on Windows
from files the user supplies.

**This repository contains no game files, code or assets.** You need your own
copy of the game. It is not affiliated with or endorsed by the game's
developer or publisher.

## Credits

This project is GPL-3.0-or-later and builds on the work of the wider
compatibility-layer community. Upstream copyright and license notices are
retained in the source files; see [LICENSE](LICENSE).

## Building

Requirements: Windows 10/11 x64, Rust (pinned in `rust-toolchain.toml`), a
C++17 compiler, and `dxc` (the one `DXC` names, else the newest of the Windows
Kits, else `dxc` on the path).

```powershell
cargo build --release -p larp
target\release\larp.exe run <game dir>\<the title's exe> --execute
```

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
