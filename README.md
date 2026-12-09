<p align="center"><img src="assets/icono.svg" alt="" width="112" height="112"></p>
<h1 align="center">C60</h1>
<p align="center"><em>Put a record on.</em></p>

C60 is a desktop music player for the albums you keep on your own drive. Point it at a folder, pick a track, and line up the next one without interrupting what’s playing. It supports MP3, FLAC, and PCM WAV.

## KEYS

| Key | What it does |
| :-- | :-- |
| <kbd>↑</kbd> / <kbd>↓</kbd> | Browse the list without changing the music |
| <kbd>Enter</kbd> | Play the selected track |
| <kbd>Space</kbd> | Pause or resume |
| <kbd>←</kbd> / <kbd>→</kbd> | Play the previous or next track |

---

# INSTALL

## Arch Linux (x86_64)

Copy and run this command to download, verify, and install C60:

```sh
pkg="$(mktemp -d)/c60-0.2.0-1-x86_64.pkg.tar.zst" && \
  curl -fL -o "$pkg" 'https://github.com/offluisangel/C60/releases/download/v0.2.0/c60-0.2.0-1-x86_64.pkg.tar.zst' && \
  printf '%s  %s\n' 'd7bb20a267d19a7c0ab7ac16c423d92d80f115f8af76468a6f396f4021b16ca9' "$pkg" | sha256sum -c - && \
  sudo pacman -U "$pkg"
```

Then open **C60** from your applications menu.

## Other Linux distributions (x86_64)

[Download C60 v0.2.0 for Linux](https://github.com/offluisangel/C60/releases/download/v0.2.0/c60-0.2.0-linux-x86_64.tar.gz).

Open a terminal in the download folder and run:

```sh
mkdir -p c60-linux
tar -xzf c60-0.2.0-linux-x86_64.tar.gz -C c60-linux
./c60-linux/install.sh
```

No `sudo` is needed. After installation, open **C60** from your applications menu.

## Windows (x86_64)

[Download C60 v0.2.0 for Windows](https://github.com/offluisangel/C60/releases/download/v0.2.0/c60.exe), then open `c60.exe`.
