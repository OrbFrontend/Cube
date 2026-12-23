#!/bin/sh
# Installs the latest Cube release on macOS or Linux, for this user only:
#   curl -fsSL https://raw.githubusercontent.com/OrbFrontend/Cube/main/install.sh | sh
# Run it again to update or repair. Archive names and layout come from
# .github/workflows/release.yml.
set -eu

REPO="https://github.com/OrbFrontend/Cube"
# ONNX Runtime has to stay beside cube, so both live here and BIN has a link.
APP="${XDG_DATA_HOME:-$HOME/.local/share}/cube/bin"
BIN="$HOME/.local/bin"

die() {
    echo "Cube wasn't installed: $*" >&2
    exit 1
}

platform() {
    os=$(uname -s) arch=$(uname -m)
    case "$os" in
        Darwin)
            os=macos
            # A terminal running under Rosetta says x86_64 on Apple Silicon.
            if [ "$(sysctl -n hw.optional.arm64 2>/dev/null || true)" = 1 ]; then arch=arm64; fi
            ;;
        Linux) os=linux ;;
        *) die "there is no build for $os. On Windows, use install.ps1." ;;
    esac
    case "$arch" in
        x86_64 | amd64) arch=x86_64 ;;
        arm64 | aarch64) arch=arm64 ;;
        *) die "there is no build for $arch processors." ;;
    esac
}

sha256() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1"
    else
        shasum -a 256 "$1"
    fi | cut -d ' ' -f 1
}

# Written beside the old one, then renamed over it: safe while Cube runs.
place() {
    cp "$1" "$2.$$.part"
    chmod 755 "$2.$$.part"
    mv -f "$2.$$.part" "$2"
}

# Put BIN on PATH in the file the user's shell reads.
add_to_path() {
    # Kept as text, for the shell to expand.
    # shellcheck disable=SC2016
    line='case ":$PATH:" in *":$HOME/.local/bin:"*) ;; *) export PATH="$HOME/.local/bin:$PATH" ;; esac'
    case "${SHELL:-}" in
        */zsh) rc="${ZDOTDIR:-$HOME}/.zshrc" ;;
        */bash)
            rc="$HOME/.bashrc"
            if [ "$os" = macos ]; then
                # Terminal opens login shells: bash reads the first of these.
                for rc in "$HOME/.bash_profile" "$HOME/.bash_login" "$HOME/.profile" "$HOME/.bash_profile"; do
                    if [ -f "$rc" ]; then break; fi
                done
            fi
            ;;
        */fish)
            rc="${XDG_CONFIG_HOME:-$HOME/.config}/fish/conf.d/cube.fish"
            # shellcheck disable=SC2016
            line='contains -- "$HOME/.local/bin" $PATH; or set -gx PATH "$HOME/.local/bin" $PATH'
            ;;
        *) rc="$HOME/.profile" ;;
    esac
    if ! grep -qsF "$line" "$rc"; then
        if ! { mkdir -p "$(dirname "$rc")" && printf '\n# Added by the Cube installer\n%s\n' "$line" >>"$rc"; }; then
            echo "Couldn't write to $rc. Add $BIN to your PATH yourself."
            return
        fi
    fi
    echo "$BIN was added to your PATH in $rc."
}

main() {
    for tool in curl tar; do
        command -v "$tool" >/dev/null 2>&1 || die "it needs $tool."
    done
    platform

    # The latest release's page redirects to its tag.
    url=$(curl -fsSL -o /dev/null -w '%{url_effective}' "$REPO/releases/latest") || die "couldn't reach GitHub."
    tag=${url##*/}
    case "$tag" in v[0-9]*) ;; *) die "couldn't find the latest release." ;; esac
    name="cube-$tag-$os-$arch"
    files="$REPO/releases/download/$tag"

    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    trap 'exit 1' HUP INT TERM

    echo "Downloading Cube $tag for $os-$arch..."
    curl -fsSL -o "$tmp/SHA256SUMS" "$files/SHA256SUMS" || die "couldn't download $tag. If it was just released, try again in a few minutes."
    curl -fL --progress-bar -o "$tmp/$name.tar.gz" "$files/$name.tar.gz" || die "couldn't download $name.tar.gz."
    want=$(awk -v f="$name.tar.gz" '$2 == f || $2 == "*" f { print $1 }' "$tmp/SHA256SUMS")
    [ -n "$want" ] || die "the release has no checksum for $name.tar.gz."
    [ "$(sha256 "$tmp/$name.tar.gz")" = "$want" ] || die "the download doesn't match its checksum. Try again."
    tar -xzf "$tmp/$name.tar.gz" -C "$tmp" || die "couldn't unpack $name.tar.gz."
    "$tmp/$name/cube" --version >/dev/null || die "this build doesn't run on your system."

    if [ -e "$BIN/cube" ] && [ ! -L "$BIN/cube" ]; then
        die "$BIN/cube is already there and isn't from this installer. Move it away and try again."
    fi
    mkdir -p "$APP" "$BIN"
    if [ "$os" = linux ]; then
        place "$tmp/$name/libonnxruntime.so.1" "$APP/libonnxruntime.so.1"
    fi
    place "$tmp/$name/cube" "$APP/cube"
    ln -sf "$APP/cube" "$BIN/cube"

    echo "Installed Cube $tag in $APP."
    if [ "$os-$arch" = macos-x86_64 ]; then
        echo "For OCR and voice, also run: brew install onnxruntime"
    fi
    next=cube
    if [ "$os" = linux ]; then next="cube setup"; fi
    case ":$PATH:" in
        *":$BIN:"*)
            other=$(command -v cube || true)
            if [ -n "$other" ] && [ "$other" != "$BIN/cube" ]; then
                echo "Another cube comes first on your PATH: $other. Remove it to use this one."
            fi
            echo "To start, run: $next"
            ;;
        *)
            add_to_path
            echo "To start, open a new terminal and run: $next"
            ;;
    esac
}

# Last, so a download cut short runs nothing.
main
