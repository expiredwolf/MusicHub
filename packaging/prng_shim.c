/*
 * Compatibility shim for Rust std's ProcessPrng import.
 * Windows 8 / 8.1 do not export ProcessPrng from bcryptprimitives.dll
 * (it was added in Windows 10 1809).  We implement the same entry point
 * using the legacy RtlGenRandom (SystemFunction036, available since XP).
 */
#include <windows.h>

typedef BOOLEAN (WINAPI *RtlGenRandomFn)(PVOID, ULONG);

__declspec(dllexport) BOOL WINAPI ProcessPrng(BYTE *pbData, SIZE_T cbData) {
    static RtlGenRandomFn gen = NULL;
    if (!gen) {
        HMODULE advapi = LoadLibraryW(L"advapi32.dll");
        if (advapi) {
            gen = (RtlGenRandomFn)(void *)GetProcAddress(advapi, "SystemFunction036");
        }
    }
    if (!gen) return FALSE;
    while (cbData > 0) {
        ULONG chunk = cbData > 0xFFFFFFFFu ? 0xFFFFFFFFu : (ULONG)cbData;
        if (!gen(pbData, chunk)) return FALSE;
        pbData += chunk;
        cbData -= chunk;
    }
    return TRUE;
}

BOOL WINAPI DllMain(HINSTANCE hinst, DWORD reason, LPVOID reserved) {
    (void)hinst; (void)reason; (void)reserved;
    return TRUE;
}
