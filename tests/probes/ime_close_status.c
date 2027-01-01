// i686-w64-mingw32-clang ime_close_status.c -o ime-close.exe -limm32 -luser32
// Run under Wine and Hitode. Exit 0 requires a real default IME window.
#include <windows.h>
#include <imm.h>
#include <stdio.h>

int main(void)
{
    HWND window = CreateWindowA("STATIC", "IME probe", WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                                0, 0, 320, 160, NULL, NULL, GetModuleHandleA(NULL), NULL);
    if (!window) return 2;
    UpdateWindow(window);
    HWND ime = ImmGetDefaultIMEWnd(window);
    if (!ime) return 3;
    for (int i = 0; i < 2; ++i) {
        LRESULT result = SendMessageA(ime, WM_IME_CONTROL, IMC_CLOSESTATUSWINDOW, 0);
        printf("IMC_CLOSESTATUSWINDOW returned %ld\n", (long)result);
        if (result != 0) return 1;
    }
    DestroyWindow(window);
    return 0;
}
