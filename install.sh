#!/bin/sh
# Install the published Linux binary. This also works when piped into sh.
set -eu

DEFAULT_VERSION=latest
REPOSITORY=https://github.com/blablygd-hash/ascii-player
download_dir=
stage_dir=

die() { printf 'ascii installer: %s\n' "$*" >&2; exit 1; }
need() { command -v "$1" >/dev/null 2>&1 || die "Required command not found: $1"; }
cleanup() {
    if [ -n "$stage_dir" ]; then rm -rf -- "$stage_dir"; fi
    if [ -n "$download_dir" ]; then rm -rf -- "$download_dir"; fi
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM HUP

download() {
    curl --fail --silent --show-error --location --proto '=https' --proto-redir '=https' \
        --tlsv1.2 --connect-timeout 15 --max-time 180 --retry 2 --output "$2" "$1" ||
        die "Download failed: $1. Check the connection and whether this release has been published."
}

as_root() {
    if [ "$(id -u)" -eq 0 ]; then "$@"; else need sudo; sudo "$@"; fi
}

install_dependencies() {
    if command -v pacman >/dev/null 2>&1; then
        as_root pacman -S --needed --noconfirm ffmpeg mpv fontconfig ttf-dejavu yt-dlp deno curl
    elif command -v apt-get >/dev/null 2>&1; then
        as_root apt-get update
        as_root apt-get install -y ffmpeg libmpv2 fontconfig fonts-dejavu-core yt-dlp curl
    else
        die "--install-deps supports Arch and Ubuntu/Debian. Install FFmpeg, libmpv, fontconfig and a monospace font with your package manager, then run without --install-deps."
    fi
}

main() {
    version=$DEFAULT_VERSION
    bin_dir=${HOME:?HOME is not set}/.local/bin
    dependencies=false
    while [ "$#" -gt 0 ]; do
        case "$1" in
            --version) [ "$#" -ge 2 ] || die '--version needs a tag, e.g. v0.2.0'; version=$2; shift 2 ;;
            --bin-dir) [ "$#" -ge 2 ] || die '--bin-dir needs a directory'; bin_dir=$2; shift 2 ;;
            --install-deps) dependencies=true; shift ;;
            -h|--help)
                printf '%s\n' 'Usage: sh install.sh [--version v0.2.0] [--bin-dir DIR] [--install-deps]' \
                    'Installs ascii-player and the ascii command in ~/.local/bin.' \
                    '--install-deps installs runtime packages on Arch or Ubuntu/Debian using sudo.'
                return ;;
            *) die "Unknown option: $1" ;;
        esac
    done
    case "$bin_dir" in /*) ;; *) die '--bin-dir must be an absolute path' ;; esac
    [ "$(uname -s)" = Linux ] || die 'Prebuilt binaries support Linux only.'
    case "$(uname -m)" in
        x86_64|amd64) target=x86_64-unknown-linux-gnu ;;
        aarch64|arm64) target=aarch64-unknown-linux-gnu ;;
        *) die 'Supported processors: x86_64 and ARM64 (aarch64).' ;;
    esac
    for tool in curl tar sha256sum mktemp install readlink getconf awk; do need "$tool"; done
    glibc=$(getconf GNU_LIBC_VERSION 2>/dev/null) || die 'Prebuilt binaries need glibc 2.35+. musl/Alpine is not supported.'
    case "$glibc" in 'glibc '*) glibc=${glibc#glibc } ;; *) die 'Prebuilt binaries need glibc 2.35+.' ;; esac
    major=${glibc%%.*}
    minor=${glibc#*.}; minor=${minor%%.*}
    case "$major" in ''|*[!0-9]*) die "Cannot read glibc version: $glibc" ;; esac
    case "$minor" in ''|*[!0-9]*) die "Cannot read glibc version: $glibc" ;; esac
    if [ "$major" -lt 2 ] || { [ "$major" -eq 2 ] && [ "$minor" -lt 35 ]; }; then
        die "glibc $glibc is too old. Use glibc 2.35+ or build from source."
    fi
    if [ "$version" = latest ]; then
        release_url=$(curl --fail --silent --show-error --location --head --proto '=https' \
            --proto-redir '=https' --tlsv1.2 --connect-timeout 15 --max-time 60 \
            --output /dev/null --write-out '%{url_effective}' "$REPOSITORY/releases/latest") ||
            die 'Cannot find the latest release. Check the connection and GitHub Releases.'
        version=${release_url##*/}
    fi
    # Tags become paths and a checksum filename; accept stable numeric versions only.
    case "$version" in v*) numbers=${version#v} ;; *) die 'Version must look like v0.2.0.' ;; esac
    case "$numbers" in ''|*[!0-9.]*|.*|*.|*..*) die 'Version must look like v0.2.0.' ;; esac
    [ "$(printf '%s' "$numbers" | tr -cd '.' | wc -c)" -eq 2 ] || die 'Version must look like v0.2.0.'
    if [ -e "$bin_dir/ascii" ] || [ -L "$bin_dir/ascii" ]; then
        [ -L "$bin_dir/ascii" ] && [ "$(readlink "$bin_dir/ascii")" = ascii-player ] ||
            die "$bin_dir/ascii already exists and is not our symlink. Choose another --bin-dir."
    fi
    [ ! -d "$bin_dir/ascii-player" ] || die "$bin_dir/ascii-player is a directory."
    stem=ascii-player-$version-$target
    archive=$stem.tar.gz
    base=$REPOSITORY/releases/download/$version
    download_dir=$(mktemp -d "${TMPDIR:-/tmp}/ascii-download.XXXXXXXX")
    printf 'Downloading ASCII Player %s (%s)...\n' "$version" "$target"
    download "$base/$archive" "$download_dir/$archive"
    download "$base/SHA256SUMS" "$download_dir/SHA256SUMS"
    # Only check this archive, even though the manifest lists all architectures.
    checksum=$(awk -v name="$archive" '$2 == name { print $1 }' "$download_dir/SHA256SUMS")
    [ "${#checksum}" -eq 64 ] || die 'Missing or invalid archive checksum.'
    case "$checksum" in *[!0-9a-fA-F]*) die 'Invalid archive checksum.' ;; esac
    printf '%s  %s\n' "$checksum" "$archive" > "$download_dir/selected.sha256"
    (cd "$download_dir" && sha256sum -c selected.sha256) || die 'Checksum verification failed; nothing was installed.'
    # Extract just the binary to stdout; archive paths never become filesystem paths.
    tar -xzOf "$download_dir/$archive" "$stem/ascii-player" > "$download_dir/ascii-player" ||
        die 'The archive does not contain the expected binary.'
    chmod 755 "$download_dir/ascii-player"
    actual=$("$download_dir/ascii-player" --version) || die 'This binary cannot run on your system.'
    [ "$actual" = "ascii-player $numbers" ] || die "Unexpected binary version: $actual"
    if [ "$dependencies" = true ]; then install_dependencies; fi
    mkdir -p -- "$bin_dir"
    bin_dir=$(cd "$bin_dir" && pwd -P)
    stage_dir=$(mktemp -d "$bin_dir/.ascii-install.XXXXXXXX")
    install -m755 "$download_dir/ascii-player" "$stage_dir/ascii-player"
    ln -s ascii-player "$stage_dir/ascii"
    mv -f -- "$stage_dir/ascii-player" "$bin_dir/ascii-player"
    mv -f -- "$stage_dir/ascii" "$bin_dir/ascii"
    printf 'Installed %s in %s\n' "$actual" "$bin_dir"
    case ":${PATH:-}:" in
        *":$bin_dir:"*) printf '%s\n' 'Run: ascii video.mp4' ;;
        *) printf 'Add %s to your PATH to use the ascii command.\n' "$bin_dir"
           if [ "$bin_dir" = "$HOME/.local/bin" ]; then
               printf '%s\n' 'For this shell: export PATH="$HOME/.local/bin:$PATH"'
           fi ;;
    esac
    if [ "$dependencies" = false ]; then
        printf '%s\n' 'Runtime: FFmpeg (ffmpeg + ffprobe), libmpv, fontconfig and a monospace font.' \
            'On Arch or Ubuntu/Debian, add --install-deps to install these packages.'
    fi
    printf '%s\n' 'Online links also need a current yt-dlp. For YouTube, install Deno and the yt-dlp EJS components (see README).'
}

main "$@"
