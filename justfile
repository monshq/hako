# Where `install` puts things, such as `just prefix=/some/folder install`.
prefix := home_directory() / ".local"

bin := prefix / "bin/hako"
entry := prefix / "share/applications/hako.desktop"
icon := prefix / "share/icons/hicolor/scalable/apps/hako.svg"

_default:
    @just --list

# Build the release version
build:
    cargo build --release --locked

# Install the release version, with its .desktop file and icon
install: build
    install -Dm755 target/release/hako "{{ bin }}"
    install -Dm644 assets/hako.svg "{{ icon }}"
    install -Dm644 assets/hako.desktop "{{ entry }}"
    @# The full path, since a desktop session's PATH often lacks ~/.local/bin.
    sed -i 's|^Exec=.*|Exec="{{ bin }}"|' "{{ entry }}"
    -update-desktop-database -q "{{ parent_directory(entry) }}"

# Remove what `install` put there; games and settings stay
uninstall:
    rm -f "{{ bin }}" "{{ entry }}" "{{ icon }}"
    -update-desktop-database -q "{{ parent_directory(entry) }}"
