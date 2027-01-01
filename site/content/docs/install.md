# Install

Download the compiler with one line, then check that it starts.

The download holds two programs: `ferro`, the compiler, and `ferro-pkg`, which gets packages. Together they are about 680 KB.

Ferro uses `clang` to make the final program, so install that too.

## macOS

For Macs with Apple silicon. This puts both programs in `~/.local/bin`.

```sh
mkdir -p ~/.local/bin && curl -fsSL https://github.com/Helms-AI/ferro/releases/download/v0.5.2/ferro-v0.5.2-macos-arm64.tar.gz | tar -xz -C ~/.local/bin ferro ferro-pkg && ~/.local/bin/ferro --version
```

Get `clang` with Apple's command-line tools:

```sh
xcode-select --install
```

## Linux on x86-64

```sh
mkdir -p ~/.local/bin && curl -fsSL https://github.com/Helms-AI/ferro/releases/download/v0.5.2/ferro-v0.5.2-linux-x86_64.tar.gz | tar -xz -C ~/.local/bin ferro ferro-pkg && ~/.local/bin/ferro --version
```

Get `clang` from your system's packages, for example `sudo apt install clang`.

## Linux on ARM64

```sh
mkdir -p ~/.local/bin && curl -fsSL https://github.com/Helms-AI/ferro/releases/download/v0.5.2/ferro-v0.5.2-linux-aarch64.tar.gz | tar -xz -C ~/.local/bin ferro ferro-pkg && ~/.local/bin/ferro --version
```

## Windows

There is no Windows compiler to download. On macOS or Linux, Ferro can make [object files for Windows](targets).

## The terminal cannot find ferro

Add the folder to your path. For zsh:

```sh
echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.zshrc && source ~/.zshrc
```

## Check the download

Each release has a list of SHA-256 checksums:

```sh
curl -fsSL https://github.com/Helms-AI/ferro/releases/download/v0.5.2/SHA256SUMS.txt
```

## Remove it

```sh
rm ~/.local/bin/ferro ~/.local/bin/ferro-pkg
```
