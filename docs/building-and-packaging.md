# Building, Testing & Packaging

## 1. Build Prerequisites

- **Rust**: `1.100+` (`rustup toolchain install stable`) with `clippy`
- **Python**: `3.10+` (for `tools/verify_packaging.py` and `tools/package.py`)

### Linux System Libraries
Because `crates/kibo-desktop` enables `default = ["native-webview"]` (`wry`, `tao`, `gtk`), both GTK 3 and WebKitGTK 4.1 development headers are required on Linux:

- **Ubuntu / Debian**:
  ```bash
  sudo apt-get update && sudo apt-get install -y --no-install-recommends \
    pkg-config cmake bubblewrap dpkg-dev rpm desktop-file-utils \
    fonts-liberation fonts-liberation2 libfontconfig1-dev libfreetype-dev \
    libx11-dev libx11-xcb-dev libxcb1-dev libxcursor-dev libxi-dev libxrandr-dev \
    libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libgtk-3-dev \
    libwebkit2gtk-4.1-dev libsoup-3.0-dev xvfb
  ```
- **Fedora**:
  ```bash
  sudo dnf install -y --setopt=install_weak_deps=False \
    ca-certificates curl git tar gzip gcc gcc-c++ make pkgconf-pkg-config cmake \
    python3 rpm rpm-build desktop-file-utils bubblewrap liberation-sans-fonts \
    liberation-mono-fonts fontconfig-devel freetype-devel libX11-devel libxcb-devel \
    libXcursor-devel libXi-devel libXrandr-devel libxkbcommon-devel \
    libxkbcommon-x11-devel wayland-devel gtk3-devel webkit2gtk4.1-devel \
    libsoup3-devel xorg-x11-server-Xvfb
  ```

---

## 2. Building Binaries

```bash
# Linux / macOS release binary -> ./dist/kibo
sh build-sandbox.sh

# Windows release binary -> .\dist\kibo.exe
build-rust.cmd
```

To build without the native WebView feature:

```bash
cargo build --release --locked -p kibo-desktop --no-default-features
```

---

## 3. Running Verification & Tests

Kibo runs tests with `--locked --test-threads=1` to mirror CI:

```bash
python3 tools/verify_packaging.py
cargo check --locked --all-targets
cargo test --locked -p kibo-core -- --test-threads=1
cargo test --locked -p kibo --lib -- --test-threads=1
xvfb-run -a cargo test --locked -p kibo-desktop --bin kibo -- --test-threads=1
cargo test --locked -p kibo --tests -- --test-threads=1
```

*(On Windows and macOS, omit `xvfb-run -a` for the `kibo-desktop` tests.)*

---

## 4. Packaging Native Installers (`tools/package.py`)

Before packaging or tagging a release (`v*`), make sure workspace crate versions (`Cargo.toml`, `crates/kibo-core/Cargo.toml`, `crates/kibo-desktop/Cargo.toml`) match the release tag and `Cargo.lock` is up to date.

```bash
python3 tools/verify_packaging.py
python3 tools/package.py
```

`tools/package.py` produces platform artifacts in `dist/` along with `.sha256` files:
- **Linux (`x86_64` / `aarch64`)**: Portable binary, `.deb` (`dpkg-deb` + `dpkg-shlibdeps` + `bubblewrap` dep), and `.rpm` (`tools/packaging/kibo.spec`).
- **Windows (`x86_64`)**: Portable `.exe` and per-user `.msi` via WiX 3.14 (`tools/packaging/windows.wxs`).
- **Windows (`aarch64`)**: Portable `.exe` and per-user `.msi` via WiX v4 (`tools/packaging/windows-arm64.wxs` + `WixToolset.UI.wixext`).
- **macOS**: Portable binary, `Kibo.app` bundle, and `.pkg` via `pkgbuild` (with optional `codesign` & `notarytool`).

GitHub Actions workflows in [.github/workflows/ci.yml](../.github/workflows/ci.yml) and [.github/workflows/release.yml](../.github/workflows/release.yml) automate multi-OS checks, Fedora RPM verification, artifact staging, and `SHA256SUMS.txt` release publishing on `v*` tags.
