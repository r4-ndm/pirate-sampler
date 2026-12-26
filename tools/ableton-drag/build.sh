#!/bin/sh
# Builds the small Wine drag bridge used for dragging clips out of Ableton Live under Wine.
#
# Needs clang, lld and Wine's MinGW import libraries (libkernel32.a, libuser32.a, libshell32.a,
# libws2_32.a). Builds two PE files into target/ableton-drag/ by default:
#   ps_ableton_drag.dll     injected into Ableton, watches its OLE drag tracker
#   ps_ableton_inject.exe   injects the DLL into a named process in the same Wine prefix
set -eu

here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
root=$(CDPATH= cd -- "$here/../.." && pwd)
out=${1:-"$root/target/ableton-drag"}
libs=${WINE_IMPORT_LIBS:-/usr/lib/wine/x86_64-windows}

mkdir -p "$out"
cflags="--target=x86_64-w64-windows-gnu -O2 -ffreestanding -fno-builtin -fno-stack-protector -mno-stack-arg-probe -nostdlib -fuse-ld=lld"

clang $cflags -shared -L"$libs" -lkernel32 -luser32 -lshell32 -lws2_32 \
    -Wl,--entry,DllMainCRTStartup -o "$out/ps_ableton_drag.dll" "$here/ps_ableton_drag.c"
clang $cflags -L"$libs" -lkernel32 -luser32 \
    -Wl,--entry,mainCRTStartup -Wl,--subsystem,console \
    -o "$out/ps_ableton_inject.exe" "$here/ps_ableton_inject.c"

echo "built $out/ps_ableton_drag.dll and $out/ps_ableton_inject.exe"
