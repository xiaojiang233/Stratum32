#include <windows.h>

// No CRT startup or host-side console helpers.
void start(void) {
    static const char message[] = "Hello from Stratum32!\r\n";
    DWORD written = 0;
    HANDLE out = GetStdHandle(STD_OUTPUT_HANDLE);
    BOOL ok = WriteFile(out, message, sizeof(message) - 1, &written, NULL);
    ExitProcess(ok && written == sizeof(message) - 1 ? 0 : 1);
}
