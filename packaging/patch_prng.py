"""Rewrite the bcryptprimitives.dll import name in musichub.exe to musichub_prng.dll.

Rust's Windows std imports ProcessPrng from bcryptprimitives.dll, which only exists
on Windows 10 1809+.  Replacing the DLL name with our compatibility shim keeps the
binary loadable on Windows 8 / 8.1 while remaining a no-op on Windows 10/11.
"""
import sys
from pathlib import Path

src = Path(sys.argv[1])
dst = Path(sys.argv[2]) if len(sys.argv) > 2 else src
data = bytearray(src.read_bytes())
old = b"bcryptprimitives.dll\x00"
new_name = b"musichub_prng.dll"
new = new_name + b"\x00" * (len(old) - len(new_name))
assert len(new) == len(old)
count = data.count(old)
if count == 0:
    if data.count(b"musichub_prng.dll\x00") == 1:
        print("already patched:", dst)
        if src != dst:
            dst.write_bytes(data)
        sys.exit(0)
    raise SystemExit("bcryptprimitives.dll import not found; exe layout changed")
if count != 1:
    raise SystemExit(f"unexpected bcryptprimitives.dll occurrences: {count}")
idx = data.index(old)
data[idx:idx + len(old)] = new
dst.write_bytes(data)
print(f"patched {dst} at offset 0x{idx:x}: bcryptprimitives.dll -> musichub_prng.dll")
