# Licenses of what the linkers add

The linkers for Windows and Android put small parts of their toolchains into our programs. No crate names them, so
their license texts are kept here, and `xtask/src/notices.rs` adds them to `THIRD-PARTY-LICENSES.txt` for the targets
that contain them. They are here and not read from the toolchain, so that every machine writes the same file and the
gate, which has neither toolchain, can check it.

| Folder | In | Where the text is from |
|---|---|---|
| `mingw-w64` | Windows programs: the start code, `libmingw32`, `libmingwex`, and what `libmsvcrt` adds to its imports | Debian's `/usr/share/doc/mingw-w64-common/copyright` (10.0.0-3): the entries for the whole and for `mingw-w64-crt/`, with the license they refer to. Left out: headers, tools, `winpthreads` and `getopt.c`, none of which is linked |
| `gcc-runtime` | Windows programs: `libgcc_eh` and `crtend.o` | Debian's `/usr/share/doc/gcc-mingw-w64-base/copyright` (GCC 12.2.0): the runtime library exception, which lets a program that contains these parts keep its own terms |
| `llvm-libunwind` | The Android library | The NDK's `toolchains/llvm/prebuilt/linux-x86_64/NOTICE` (27.3.13750724): the license of the LLVM project with its exceptions |
| `android-start-file` | The Android library: `crtbegin_so.o` | The head of `libc/arch-common/bionic/crtbegin_so.c` in Android's `platform/bionic` |

What is linked was read from the linkers' map files on 2026-12-28. After a change of toolchain, look again: build with
`cargo rustc -p crewcraft --bin crewcraft --target x86_64-pc-windows-gnu -- -C link-arg=-Wl,-Map=<file>`, and the same
with `-p crewcraft-android --lib --target aarch64-linux-android`, and compare the archives named there with this table.
