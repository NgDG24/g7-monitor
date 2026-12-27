#!/bin/sh
# g7-monitor installer - downloads a published release and installs it on a
# Linux host. Safe to re-run: existing configuration and the existing systemd
# unit are never overwritten.
#
# One-line install (latest release):
#   curl -fsSL https://raw.githubusercontent.com/NgDG24/g7-monitor/main/scripts/install.sh | sudo sh
#
# Pin a version, or keep full control over the steps:
#   curl -fsSL https://raw.githubusercontent.com/NgDG24/g7-monitor/main/scripts/install.sh | sudo sh -s -- --version v0.3.0
#   sudo sh scripts/install.sh --dry-run
#
# Options:
#   --version <tag>   Release to install, for example v0.3.0 (default: latest)
#   --no-systemd      Install files only, do not enable the systemd service
#   --uninstall       Remove the installed binaries and web assets
#   --dry-run         Print what would happen and change nothing
#   --help            Show this help and exit
#
# Everything is verified against the release SHA256SUMS.txt before it lands on
# disk. Any checksum mismatch aborts the install.

set -eu

REPO="NgDG24/g7-monitor"
GITHUB="https://github.com"
API="https://api.github.com/repos/${REPO}"
RAW_BASE="https://raw.githubusercontent.com/${REPO}/main"

BIN_DIR="/usr/local/bin"
SHARE_DIR="/usr/local/share/g7-monitor"
WEB_DIR="${SHARE_DIR}/web"
CONFIG_DIR="/etc/g7-monitor"
CONFIG_FILE="${CONFIG_DIR}/config.toml"
UNIT_FILE="/etc/systemd/system/g7-monitor.service"
DATA_DIR="/var/lib/g7-monitor"

VERSION=""
USE_SYSTEMD=1
DO_UNINSTALL=0
DRY_RUN=0

# The binary and example lists are spelled out at each use site instead of being
# expanded from a string, so no word splitting (`SC2086`) can turn one entry into
# two files.

# ------------------------------------------------------------------ helpers

say() {
    printf '%s\n' "$*"
}

note() {
    printf '  %s\n' "$*"
}

warn() {
    printf 'warning: %s\n' "$*" >&2
}

die() {
    printf 'error: %s\n' "$*" >&2
    exit 1
}

usage() {
    cat <<'EOF'
g7-monitor installer

Usage:
  install.sh [options]

Options:
  --version <tag>   Release tag to install, for example v0.3.0 (default: latest)
  --no-systemd      Install files only; do not enable the systemd service
  --uninstall       Remove installed binaries and web assets
  --dry-run         Show what would be done and exit without changing anything
  -h, --help        Show this help and exit

Install locations:
  /usr/local/bin/g7-monitor              API server
  /usr/local/bin/g7-tui                  terminal dashboard
  /usr/local/bin/g7-stats                shell reporter
  /usr/local/share/g7-monitor/web/       dashboard assets
  /etc/g7-monitor/config.toml            configuration (never overwritten)
  /etc/systemd/system/g7-monitor.service unit (never overwritten)
  /var/lib/g7-monitor/                   database and rollups

Examples:
  curl -fsSL https://raw.githubusercontent.com/NgDG24/g7-monitor/main/scripts/install.sh | sudo sh
  sudo sh scripts/install.sh --version v0.3.0
  sudo sh scripts/install.sh --dry-run
  sudo sh scripts/install.sh --uninstall
EOF
}

run() {
    if [ "${DRY_RUN}" -eq 1 ]; then
        note "would run: $*"
    else
        "$@"
    fi
}

# Best-effort variant for teardown steps that may legitimately fail.
try_run() {
    if [ "${DRY_RUN}" -eq 1 ]; then
        note "would run: $*"
    else
        "$@" || warn "command failed (ignored): $*"
    fi
}

need_root() {
    if [ "$(id -u)" -ne 0 ]; then
        die "must run as root (try: sudo sh $0)"
    fi
}

# ------------------------------------------------------------------ arguments

while [ $# -gt 0 ]; do
    case "$1" in
        --version)
            [ $# -ge 2 ] || die "--version needs a value, for example --version v0.3.0"
            VERSION="$2"
            shift 2
            ;;
        --version=*)
            VERSION="${1#--version=}"
            shift
            ;;
        --no-systemd)
            USE_SYSTEMD=0
            shift
            ;;
        --uninstall)
            DO_UNINSTALL=1
            shift
            ;;
        --dry-run)
            DRY_RUN=1
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            die "unknown option: $1 (see --help)"
            ;;
    esac
done

# ------------------------------------------------------------------ platform

detect_os() {
    os="$(uname -s 2>/dev/null || echo unknown)"
    case "${os}" in
        Linux) ;;
        *) die "unsupported operating system: ${os} (Linux only)" ;;
    esac
}

detect_arch() {
    machine="$(uname -m 2>/dev/null || echo unknown)"
    case "${machine}" in
        x86_64|amd64) ARCH="amd64" ;;
        aarch64|arm64) ARCH="arm64" ;;
        *) die "unsupported architecture: ${machine} (need x86_64 or aarch64)" ;;
    esac
}

# ------------------------------------------------------------------ network

has_cmd() {
    command -v "$1" >/dev/null 2>&1
}

require_tools() {
    for tool in curl tar awk; do
        has_cmd "${tool}" || die "required tool not found: ${tool}"
    done
    if ! has_cmd sha256sum && ! has_cmd shasum && ! has_cmd openssl; then
        die "need sha256sum, shasum or openssl to verify the download"
    fi
}

sha256_of() {
    if has_cmd sha256sum; then
        sha256sum "$1" | awk '{print $1}'
    elif has_cmd shasum; then
        shasum -a 256 "$1" | awk '{print $1}'
    else
        openssl dgst -sha256 "$1" | awk '{print $NF}'
    fi
}

latest_version() {
    body="$(curl -fsSL --proto '=https' --retry 3 --connect-timeout 20 \
        -H 'Accept: application/vnd.github+json' "${API}/releases/latest" 2>/dev/null)" \
        || return 1
    printf '%s\n' "${body}" | tr ',' '\n' \
        | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' \
        | head -n 1
}

download() {
    url="$1"
    dest="$2"
    curl -fsSL --proto '=https' --retry 3 --connect-timeout 20 --max-time 600 \
        -o "${dest}" "${url}"
}

# ------------------------------------------------------------------ actions

verify_checksum() {
    archive="$1"
    sums="$2"
    base="$(basename "${archive}")"
    expected="$(awk -v name="${base}" '$2 == name || $2 == "./" name { print $1 }' "${sums}" | head -n 1)"
    [ -n "${expected}" ] || die "no checksum for ${base} in SHA256SUMS.txt"
    actual="$(sha256_of "${archive}")"
    [ -n "${actual}" ] || die "could not compute the SHA256 of ${base}"
    if [ "${expected}" != "${actual}" ]; then
        printf 'error: checksum mismatch for %s\n  expected %s\n  actual   %s\n' \
            "${base}" "${expected}" "${actual}" >&2
        exit 1
    fi
    note "sha256 ok: ${base}"
}

install_file() {
    src="$1"
    dst="$2"
    mode="$3"
    if [ "${DRY_RUN}" -eq 1 ]; then
        note "would install ${dst} (mode ${mode})"
        return 0
    fi
    mkdir -p "$(dirname "${dst}")"
    # Atomic replacement: stage next to the target, set the mode there, then rename
    # over it. A running binary keeps its old inode (so the service is not ETXTBSY)
    # and an interrupted install never leaves a truncated file in /usr/local/bin.
    staged="${dst}.new"
    cp -f "${src}" "${staged}" || die "could not stage ${dst}"
    chmod "${mode}" "${staged}" || die "could not set the mode of ${staged}"
    mv -f "${staged}" "${dst}" || die "could not replace ${dst}"
    note "installed ${dst}"
}

systemd_reload() {
    if ! has_cmd systemctl; then
        warn "systemctl not found; skipping service management"
        return 0
    fi
    run systemctl daemon-reload
    try_run systemctl enable g7-monitor
    run systemctl restart g7-monitor
    if [ "${DRY_RUN}" -eq 0 ]; then
        sleep 1
        if systemctl is-active --quiet g7-monitor; then
            note "service g7-monitor is running"
        else
            warn "service g7-monitor is not running; check: journalctl -u g7-monitor -n 50"
        fi
    fi
}

removed() {
    if [ "${DRY_RUN}" -eq 1 ]; then
        note "would remove: $*"
    else
        note "removed: $*"
    fi
}

do_uninstall() {
    say "==> Removing g7-monitor"
    if has_cmd systemctl && [ -f "${UNIT_FILE}" ]; then
        try_run systemctl stop g7-monitor
        try_run systemctl disable g7-monitor
        run rm -f "${UNIT_FILE}"
        try_run systemctl daemon-reload
    fi
    for bin in g7-monitor g7-tui g7-stats; do
        if [ -f "${BIN_DIR}/${bin}" ]; then
            run rm -f "${BIN_DIR}/${bin}"
            removed "${BIN_DIR}/${bin}"
        fi
    done
    if [ -d "${SHARE_DIR}" ]; then
        run rm -rf "${SHARE_DIR}"
        removed "${SHARE_DIR}"
    fi
    say ""
    say "Kept on purpose:"
    note "${CONFIG_FILE} (configuration)"
    note "${DATA_DIR} (database and history)"
    say "Delete them by hand if you really want a clean slate."

    if [ "${DRY_RUN}" -eq 1 ]; then
        say ""
        say "==> Dry run: nothing was changed."
    else
        say ""
        say "==> g7-monitor uninstalled."
    fi
}

# ------------------------------------------------------------------ main

say "==> g7-monitor installer"

if [ "${DO_UNINSTALL}" -eq 1 ]; then
    if [ "${DRY_RUN}" -eq 0 ]; then
        need_root
    fi
    do_uninstall
    exit 0
fi

detect_os
detect_arch
say "host: Linux/${ARCH}"

# `--version latest` means the same as no version at all: resolve the newest tag
# from the GitHub API instead of downloading a `g7-monitor-latest-*.tar.gz`
# asset that never exists.
case "${VERSION}" in
    latest | LATEST | Latest) VERSION="" ;;
esac

if [ -z "${VERSION}" ]; then
    if resolved="$(latest_version)" && [ -n "${resolved}" ]; then
        VERSION="${resolved}"
    else
        if [ "${DRY_RUN}" -eq 1 ]; then
            warn "could not query the GitHub API; assuming the latest release"
            VERSION="latest"
        else
            die "could not query ${API}/releases/latest (no network or rate limited); pass --version <tag>"
        fi
    fi
fi

case "${VERSION}" in
    v*) ;;
    latest) ;;
    *) VERSION="v${VERSION}" ;;
esac

if [ "${VERSION}" = "latest" ]; then
    # dry run only (the API could not be reached): the release asset is served by
    # releases/latest/download and its exact tag is unknown
    PKG="g7-monitor-<latest-tag>-linux-${ARCH}"
    BASE_URL="${GITHUB}/${REPO}/releases/latest/download"
else
    PKG="g7-monitor-${VERSION}-linux-${ARCH}"
    BASE_URL="${GITHUB}/${REPO}/releases/download/${VERSION}"
fi
ARCHIVE="${PKG}.tar.gz"

say "release: ${VERSION}"
say "asset:   ${ARCHIVE}"

if [ "${DRY_RUN}" -eq 1 ]; then
    say ""
    say "==> Dry run: planned steps"
    note "download ${BASE_URL}/${ARCHIVE}"
    note "download ${BASE_URL}/SHA256SUMS.txt"
    note "verify the SHA256 of ${ARCHIVE} against SHA256SUMS.txt"
    note "unpack into a temporary directory"
    for bin in g7-monitor g7-tui g7-stats; do
        note "install ${BIN_DIR}/${bin} (mode 0755)"
    done
    note "install dashboard assets into ${WEB_DIR}"
    if [ -f "${CONFIG_FILE}" ]; then
        note "keep existing ${CONFIG_FILE}"
    else
        note "install ${CONFIG_DIR}/config.toml from deploy/config.example.toml"
    fi
    if [ -f "${UNIT_FILE}" ]; then
        note "keep existing ${UNIT_FILE}"
    else
        note "install ${UNIT_FILE} from deploy/g7-monitor.service.example"
    fi
    note "create ${DATA_DIR}"
    if [ "${USE_SYSTEMD}" -eq 1 ] && has_cmd systemctl; then
        note "systemctl daemon-reload && systemctl enable --now g7-monitor"
    else
        note "skip systemd (disabled or unavailable)"
    fi
    say ""
    say "==> Dry run: nothing was changed."
    exit 0
fi

need_root
require_tools

TMPDIR_INSTALL="$(mktemp -d 2>/dev/null || mktemp -d -t g7monitor)"
cleanup() {
    rm -rf "${TMPDIR_INSTALL}"
}
trap cleanup EXIT HUP INT TERM

say ""
say "==> Downloading"
download "${BASE_URL}/${ARCHIVE}" "${TMPDIR_INSTALL}/${ARCHIVE}" \
    || die "download failed: ${BASE_URL}/${ARCHIVE}"
download "${BASE_URL}/SHA256SUMS.txt" "${TMPDIR_INSTALL}/SHA256SUMS.txt" \
    || die "download failed: ${BASE_URL}/SHA256SUMS.txt"

say ""
say "==> Verifying"
verify_checksum "${TMPDIR_INSTALL}/${ARCHIVE}" "${TMPDIR_INSTALL}/SHA256SUMS.txt"

say ""
say "==> Installing files"
mkdir -p "${TMPDIR_INSTALL}/unpacked"
tar -xzf "${TMPDIR_INSTALL}/${ARCHIVE}" -C "${TMPDIR_INSTALL}/unpacked" \
    || die "could not unpack ${ARCHIVE}"

PKG_ROOT="${TMPDIR_INSTALL}/unpacked/${PKG}"
if [ ! -d "${PKG_ROOT}" ]; then
    PKG_ROOT="$(find "${TMPDIR_INSTALL}/unpacked" -mindepth 1 -maxdepth 1 -type d | head -n 1)"
fi
if [ -z "${PKG_ROOT}" ] || [ ! -d "${PKG_ROOT}" ]; then
    die "unexpected archive layout in ${ARCHIVE}"
fi

for bin in g7-monitor g7-tui g7-stats; do
    [ -f "${PKG_ROOT}/bin/${bin}" ] || die "archive is missing bin/${bin}"
    install_file "${PKG_ROOT}/bin/${bin}" "${BIN_DIR}/${bin}" 0755
done

if [ -d "${PKG_ROOT}/web" ]; then
    mkdir -p "${WEB_DIR}"
    cp -R "${PKG_ROOT}/web/." "${WEB_DIR}/"
    note "installed dashboard assets in ${WEB_DIR}"
else
    warn "archive has no web/ directory; the dashboard will be unavailable"
fi

mkdir -p "${CONFIG_DIR}" "${DATA_DIR}"

for example in g7-monitor.service.example config.example.toml; do
    if [ ! -f "${PKG_ROOT}/deploy/${example}" ]; then
        warn "archive is missing deploy/${example}"
    fi
done

if [ -f "${CONFIG_FILE}" ]; then
    note "kept existing ${CONFIG_FILE}"
elif [ -f "${PKG_ROOT}/deploy/config.example.toml" ]; then
    install_file "${PKG_ROOT}/deploy/config.example.toml" "${CONFIG_FILE}" 0644
else
    warn "no config.example.toml in the archive; using built-in defaults"
fi

if [ -f "${UNIT_FILE}" ]; then
    note "kept existing ${UNIT_FILE}"
elif [ -f "${PKG_ROOT}/deploy/g7-monitor.service.example" ]; then
    install_file "${PKG_ROOT}/deploy/g7-monitor.service.example" "${UNIT_FILE}" 0644
else
    warn "no g7-monitor.service.example in the archive; skipping the unit file"
fi

if [ "${USE_SYSTEMD}" -eq 1 ] && [ -f "${UNIT_FILE}" ]; then
    say ""
    say "==> Starting the service"
    systemd_reload
else
    say ""
    note "systemd not touched (--no-systemd or no unit file)"
fi

say ""
say "==> Done"
say "Installed ${VERSION} on Linux/${ARCH}."
say ""
say "Next steps:"
note "- Edit ${CONFIG_FILE} (listen address, disks, tariff, API token)."
note "- The API defaults to loopback only. To reach it from another device,"
note "  bind a tailnet/LAN address and set G7_API_TOKEN."
if [ "${USE_SYSTEMD}" -eq 1 ] && [ -f "${UNIT_FILE}" ]; then
    note "- Service: systemctl status g7-monitor"
    note "- Logs:    journalctl -u g7-monitor -f"
else
    note "- Start it by hand: g7-monitor"
fi
note "- Quick check: curl -fsS http://127.0.0.1:8080/api/stats | head"
note "- Terminal dashboard: g7-tui   |   shell report: g7-stats"
say ""
say "Docs: ${GITHUB}/${REPO}#readme"
say "Uninstall: curl -fsSL ${RAW_BASE}/scripts/install.sh | sudo sh -s -- --uninstall"
