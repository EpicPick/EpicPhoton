# Rawler in EpicPhoton (GNU LGPL 2.1)

EpicPhoton reads camera RAW files (CR2, CR3, NEF, ARW, RAF, DNG…) with **Rawler 0.8.0**, a
library of the [dnglab](https://github.com/dnglab/dnglab) project by Daniel Vogelbacher, Pedro
Côrte-Real and contributors. Rawler is licensed under the **GNU Lesser General Public License,
version 2.1** (`LGPL-2.1.txt`). EpicPhoton itself is licensed under MIT OR Apache-2.0.

Both `epicphoton.exe` and `epicphoton-studio.exe` contain Rawler, compiled from its unmodified
crates.io release and linked statically (Rust links its libraries into the executable).
EpicPhoton does not modify Rawler.

## What you receive with each release

To meet section 6 of the LGPL, every release on
<https://github.com/EpicPick/EpicPhoton/releases> carries, next to the program:

- `rawler-0.8.0-source.tar.gz`: the complete source of Rawler as linked (the crates.io package
  `rawler-0.8.0.crate`, whose SHA-256 is recorded in `Cargo.lock` and in `SHA256SUMS.txt`);
- `EpicPhoton-v<version>-source.zip`: the complete source of that EpicPhoton version, with its
  `Cargo.lock` and the generated CUDA PTX (the documentation pictures are left out), from which the executables in the archive were built.

You may modify Rawler and rebuild EpicPhoton with your modified version, for your own use, and
reverse-engineer EpicPhoton to debug such modifications. Nothing in EpicPhoton's licence or
in this archive restricts that.

## Rebuilding EpicPhoton with a modified Rawler

1. Install Rust 1.99 (MSVC toolchain) and the Visual Studio Build Tools (C++). The CUDA
   Toolkit is not needed: the build uses the committed PTX.
2. Unpack `EpicPhoton-v<version>-source.zip`, and unpack (or modify) Rawler in a folder of
   your choice, say `C:\src\rawler-0.8.0`.
3. Add to the end of EpicPhoton's root `Cargo.toml`, under the existing `[patch.crates-io]`
   section:

   ```toml
   rawler = { path = "C:/src/rawler-0.8.0" }
   ```

4. Build: `cargo build --release -p epicphoton-cli -p epicphoton-desktop`. The new
   executables are in `target\release\`.

Your modified Rawler must keep a compatible public interface (the functions EpicPhoton calls
are in `crates/photon-app/src/raw.rs`). If a release's source link is ever missing, ask
EpicPick, who distributes EpicPhoton; the offer to provide that source stands for three years from
the release date.
