/* fx_unwind -- C++ exceptions and table-based SEH across the loader.
 *
 * The recursive thrower destroys four Trackers while unwinding; a correct
 * .pdata registration lets __gxx_personality_seh0 walk every frame.  seh_probe
 * then takes an access violation inside a hand-written scope table.
 *
 * EXPECTS: mapped..main_winmain reached, at least one first-chance exception
 * recorded, and no first failure.
 */
#include <windows.h>
#include <cstdio>
#include <cstring>
#include <stdexcept>

extern "C" int seh_probe(void);

extern "C" {
__declspec(dllimport) void* XMemAlloc(size_t size, unsigned long long attributes);
__declspec(dllimport) void  XMemFree(void* p, unsigned long long attributes);
}

extern "C" LONG NTAPI seh_handler(EXCEPTION_POINTERS* info)
{
    if (info->ExceptionRecord->ExceptionCode == EXCEPTION_ACCESS_VIOLATION) {
        return EXCEPTION_EXECUTE_HANDLER;
    }
    return EXCEPTION_CONTINUE_SEARCH;
}

struct Tracker {
    static int destroyed;
    ~Tracker() { destroyed++; }
};
int Tracker::destroyed = 0;

__attribute__((noinline)) static void thrower(int depth)
{
    Tracker tracker;
    if (depth == 3) throw std::runtime_error("fx_unwind");
    thrower(depth + 1);
}

int main(void)
{
    int caught = 0;
    int seh = 0;
    void* memory = XMemAlloc(64, 0);
    if (memory) XMemFree(memory, 0);
    try {
        thrower(0);
    } catch (const std::exception& error) {
        caught = 1;
        printf("fx_unwind cpp caught: %s\n", error.what());
    }
    seh = seh_probe();
    printf("fx_unwind seh=%d destructors=%d\n", seh, Tracker::destroyed);
    return (caught && seh == 1 && Tracker::destroyed == 4) ? 0 : 1;
}
