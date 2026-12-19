#!/usr/bin/env bash
# Build both X11 packages as an ordinary user. Does not install or start either service.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"
source /etc/os-release
if [[ $ID != ubuntu || $VERSION_ID != 24.04 || $(dpkg --print-architecture) != amd64 ]]; then
    echo 'This build targets Ubuntu 24.04 amd64.' >&2
    exit 1
fi
for tool in git cargo c++ qmake6 make pwsh python python3 npm cmake ninja curl dpkg-shlibdeps; do
    command -v "$tool" >/dev/null || { echo "Missing $tool. See docs/LINUX.md" >&2; exit 1; }
done
version=$(python3 -c 'import tomllib; print(tomllib.load(open("client/crates/rhremote-ui/Cargo.toml", "rb"))["package"]["version"])')
output=${1:-"$root/dist/ubuntu-$version"}
[[ ! -e $output ]] || { echo "Output already exists: $output" >&2; exit 1; }
jobs=${JOBS:-$(nproc)}
if [[ -z ${JOBS:-} && $jobs -gt 8 ]]; then jobs=8; fi
target=$(realpath -m "${CARGO_TARGET_DIR:-$root/target}")
build="$target/ubuntu-x11"
mkdir -p "$build"

# Use the shared desktop patches in a dedicated checkout. The 'libs' submodule
# contains only Windows/macOS prebuilts. Ubuntu links its distro libraries.
moon="$build/moonlight-qt"
if [[ ! -d "$moon/.git" ]]; then
    git clone --depth 1 --branch v6.1.0 https://github.com/moonlight-stream/moonlight-qt.git "$moon"
fi
[[ $(git -C "$moon" rev-parse HEAD) == f786e94c7b2f943e24e65d7d74deb539b827fc84 ]] || {
    echo "Unexpected Moonlight revision in $moon" >&2; exit 1;
}
git -C "$moon" submodule update --init --recursive --jobs "$jobs" -- \
    app/SDL_GameControllerDB h264bitstream/h264bitstream moonlight-common-c/moonlight-common-c \
    qmdnsengine/qmdnsengine soundio/libsoundio
pwsh -NoProfile -File tools/prepare-windows.ps1 -SourceDir "$moon"
mkdir -p "$build/qt"
(
    cd "$build/qt"
    qmake6 "$moon/moonlight-qt.pro" CONFIG+=release
    make -j"$jobs" release
)

# Pin the Linux binaries for server/sunshine/third-party/build-deps. A shallow
# checkout without tags would otherwise select the latest FFmpeg release.
ffmpeg="$build/Linux-x86_64-ffmpeg.tar.gz"
if [[ ! -f $ffmpeg ]]; then
    curl -fL --retry 3 -o "$ffmpeg.part" \
        https://github.com/LizardByte/build-deps/releases/download/v2026.724.203728/Linux-x86_64-ffmpeg.tar.gz
    mv "$ffmpeg.part" "$ffmpeg"
fi
echo "2c27d4694b4ed0e734f497d4bd62f1b3662cbbc4ded2a69f2dc4b703441eebb3  $ffmpeg" | sha256sum -c -
tar xzf "$ffmpeg" -C "$build"
sun="$build/cmake-build-ubuntu"
BRANCH=main BUILD_VERSION="$version" cmake -S server/sunshine -B "$sun" -G Ninja \
    -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX=/usr \
    -DSUNSHINE_ASSETS_DIR=share/rhremote-sunshine \
    -DSUNSHINE_EXECUTABLE_PATH=/usr/lib/rhremote/server/sunshine \
    -DBUILD_DOCS=OFF -DBUILD_TESTS=OFF -DSUNSHINE_ENABLE_TRAY=OFF \
    -DSUNSHINE_ENABLE_X11=ON -DSUNSHINE_ENABLE_VAAPI=ON \
    -DSUNSHINE_ENABLE_CUDA=OFF -DSUNSHINE_ENABLE_DRM=OFF -DSUNSHINE_ENABLE_VULKAN=OFF \
    -DSUNSHINE_ENABLE_WAYLAND=OFF -DSUNSHINE_ENABLE_PORTAL=OFF -DSUNSHINE_ENABLE_KWIN=OFF \
    -DFFMPEG_PREPARED_BINARIES="$build/ffmpeg"
cmake --build "$sun" --parallel "$jobs" --target sunshine web-ui
c++ -std=c++17 -O2 server/linux/display-probe.cpp -o "$build/RHRemoteDisplay" -lX11 -lXrandr
cargo build --locked --release --jobs "$jobs" --target-dir "$target" -p rhremote-ui -p rhremote-host
python3 tools/package-linux.py --version "$version" --output "$output" \
    --client "$target/release/RHRemote" --engine "$build/qt/app/moonlight" \
    --host "$target/release/RHRemoteHost" --sunshine "$sun/sunshine" \
    --display "$build/RHRemoteDisplay" --assets "$sun/assets"
(cd "$output" && sha256sum --check SHA256SUMS.txt)
