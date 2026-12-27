#include <windows.h>
void start(void) {
    HANDLE h = CreateFileW(L"C:\\data.TXT", GENERIC_READ, FILE_SHARE_READ, 0, OPEN_EXISTING, 0, 0);
    if (h == INVALID_HANDLE_VALUE) ExitProcess(1);
    BYTE data[64];
    DWORD n = 0;
    BOOL ok = ReadFile(h, data, sizeof(data), &n, NULL);
    CloseHandle(h);
    if (!ok) ExitProcess(2);
    Sleep(10);
    WriteFile(GetStdHandle(STD_OUTPUT_HANDLE), data, n, &n, NULL);
    ExitProcess(0);
}
