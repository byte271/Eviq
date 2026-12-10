#!/bin/sh
# Installs Eviq: downloads the release for this machine over HTTPS, checks its SHA-256, tries the
# binary before installing it, and leaves any existing install untouched when something fails.
#
#   curl -fsSL https://raw.githubusercontent.com/byte271/Eviq/main/install.sh | sh
#   sh install.sh --prefix /usr/local            # install into /usr/local/bin
#   sh install.sh --version v0.3.0-alpha.1       # a specific alpha release
#   sh install.sh --archive FILE --sha256 HEX    # a downloaded archive
#   sh install.sh --from-source                  # build with cargo instead
set -eu

repo=byte271/Eviq
prefix=${EVIQ_PREFIX:-${HOME:+$HOME/.local}}
version=latest
archive=
sha=
source=0

die() {
    echo "eviq install: $*" >&2
    exit 1
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --prefix) [ "$#" -ge 2 ] || die "--prefix needs a directory"; prefix=$2; shift 2 ;;
        --version) [ "$#" -ge 2 ] || die "--version needs a tag"; version=$2; shift 2 ;;
        --archive) [ "$#" -ge 2 ] || die "--archive needs a path or URL"; archive=$2; shift 2 ;;
        --sha256) [ "$#" -ge 2 ] || die "--sha256 needs a checksum"; sha=$2; shift 2 ;;
        --from-source) source=1; shift ;;
        -h|--help) sed -n '2,9p' "$0"; exit 0 ;;
        *) die "unknown option $1 (see --help)" ;;
    esac
done

case "$prefix" in
    /*) ;;
    *) die "the prefix must be an absolute path" ;;
esac
bin="$prefix/bin"

if [ "$source" = 1 ]; then
    command -v cargo >/dev/null 2>&1 || die "--from-source needs Rust; get it from https://rustup.rs"
    cargo install --locked --git "https://github.com/$repo" --root "$prefix" eviq
    echo "Installed $("$bin/eviq" --version) at $bin/eviq"
    exit 0
fi

case "$(uname -s):$(uname -m)" in
    Linux:x86_64) target=linux-x86_64 ;;
    Linux:aarch64 | Linux:arm64) target=linux-aarch64 ;;
    Darwin:arm64) target=macos-arm64 ;;
    Darwin:x86_64) target=macos-x86_64 ;;
    *) die "no prebuilt Eviq for $(uname -s) $(uname -m); try --from-source" ;;
esac

tmp=$(mktemp -d "${TMPDIR:-/tmp}/eviq-install-XXXXXX")
trap 'rm -rf "$tmp"' EXIT HUP INT TERM

fetch() {
    curl --fail --location --proto '=https' --tlsv1.2 --silent --show-error --retry 3 --output "$2" "$1"
}

name="eviq-$target.tar.gz"
if [ -z "$archive" ]; then
    case "$version" in
        latest) base="https://github.com/$repo/releases/latest/download" ;;
        *) base="https://github.com/$repo/releases/download/$version" ;;
    esac
    archive="$base/$name"
    [ -n "$sha" ] || { fetch "$archive.sha256" "$tmp/sum" || die "no release for $target at $base; try --from-source"; sha=$(cut -d' ' -f1 < "$tmp/sum"); }
fi
case "$archive" in
    https://*) fetch "$archive" "$tmp/$name" || die "download failed: $archive" ;;
    http://*) die "refusing a download that is not HTTPS" ;;
    *) cp "$archive" "$tmp/$name" ;;
esac

case "$sha" in
    *[!0-9a-f]* | "") die "the SHA-256 must be 64 lowercase hex characters" ;;
esac
[ "${#sha}" -eq 64 ] || die "the SHA-256 must be 64 lowercase hex characters"
if command -v sha256sum >/dev/null 2>&1; then
    got=$(sha256sum "$tmp/$name" | cut -d' ' -f1)
else
    got=$(shasum -a 256 "$tmp/$name" | cut -d' ' -f1)
fi
[ "$got" = "$sha" ] || die "checksum mismatch: expected $sha, got $got"

# The archive holds the binary and the docs that go with it, and nothing that could escape.
tar -tzf "$tmp/$name" > "$tmp/members"
while IFS= read -r member; do
    case "/$member/" in */../*) die "unsafe path in the archive: $member" ;; esac
    case "$member" in /*) die "absolute path in the archive: $member" ;; esac
done < "$tmp/members"
mkdir "$tmp/x"
tar -xzf "$tmp/$name" -C "$tmp/x"
new="$tmp/x/eviq"
[ -f "$new" ] || new=$(find "$tmp/x" -type f -name eviq | head -n 1)
[ -n "$new" ] && [ -f "$new" ] || die "the archive has no eviq binary"
chmod 755 "$new"
"$new" --version >/dev/null 2>&1 || die "the downloaded binary does not run on this machine"

# Put it next to the target first, then rename over it: never a half-written eviq on PATH.
mkdir -p "$bin"
cp "$new" "$bin/.eviq.new"
mv -f "$bin/.eviq.new" "$bin/eviq"
"$bin/eviq" --version >/dev/null 2>&1 || die "the installed binary does not run; check $bin/eviq"

echo "Installed $("$bin/eviq" --version) at $bin/eviq"
case ":$PATH:" in
    *":$bin:"*) echo "Run: eviq" ;;
    *) echo "Add it to your PATH:  export PATH=\"$bin:\$PATH\"" ;;
esac
