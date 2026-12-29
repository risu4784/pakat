"""Verify that every image in an ICO is embedded verbatim in a Windows EXE."""
import ctypes
from ctypes import wintypes
from pathlib import Path
import struct
import sys


def verify(executable, icon):
    kernel = ctypes.WinDLL('kernel32', use_last_error=True)
    kernel.LoadLibraryExW.argtypes = [wintypes.LPCWSTR, wintypes.HANDLE, wintypes.DWORD]
    kernel.LoadLibraryExW.restype = wintypes.HMODULE
    kernel.FindResourceW.argtypes = [wintypes.HMODULE, ctypes.c_void_p, ctypes.c_void_p]
    kernel.FindResourceW.restype = wintypes.HRSRC
    kernel.SizeofResource.argtypes = [wintypes.HMODULE, wintypes.HRSRC]
    kernel.SizeofResource.restype = wintypes.DWORD
    kernel.LoadResource.argtypes = [wintypes.HMODULE, wintypes.HRSRC]
    kernel.LoadResource.restype = wintypes.HGLOBAL
    kernel.LockResource.argtypes = [wintypes.HGLOBAL]
    kernel.LockResource.restype = ctypes.c_void_p
    kernel.FreeLibrary.argtypes = [wintypes.HMODULE]
    # Load as data only: never execute the application.
    module = kernel.LoadLibraryExW(str(Path(executable).resolve()), None, 0x22)
    if not module:
        raise ctypes.WinError(ctypes.get_last_error())

    def resource(kind, name):
        handle = kernel.FindResourceW(module, name, kind)
        if not handle:
            raise ctypes.WinError(ctypes.get_last_error())
        size = kernel.SizeofResource(module, handle)
        pointer = kernel.LockResource(kernel.LoadResource(module, handle))
        if not pointer:
            raise ctypes.WinError(ctypes.get_last_error())
        return ctypes.string_at(pointer, size)

    try:
        source = Path(icon).read_bytes()
        count = struct.unpack_from('<HHH', source)[2]
        # winresource assigns the application icon group ID 1.
        group = resource(14, 1)
        assert struct.unpack_from('<HHH', group) == (0, 1, count)
        sizes = []
        for index in range(count):
            entry = struct.unpack_from('<BBBBHHII', source, 6 + index * 16)
            embedded = struct.unpack_from('<BBBBHHIH', group, 6 + index * 14)
            assert entry[:7] == embedded[:7], 'Icon directory metadata differs'
            image = source[entry[7]:entry[7] + entry[6]]
            assert resource(3, embedded[7]) == image, 'Embedded icon image differs'
            sizes.append((entry[0] or 256, entry[1] or 256))
        print(f'Verified {Path(executable).resolve()}: {sizes}; all images match {icon} byte for byte')
    finally:
        kernel.FreeLibrary(module)


if __name__ == '__main__':
    verify(sys.argv[1], sys.argv[2] if len(sys.argv) > 2 else 'assets/pakat.ico')
