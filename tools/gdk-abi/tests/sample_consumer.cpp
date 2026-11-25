// sample_consumer.cpp -- proves the headers are valid C++ and that the sealed
// boundary is documented at compile time.
#include "gdkabi/gdkabi.h"

#include <cstdio>
#include <type_traits>

static_assert(sizeof(gdkabi_guid) == 16, "GUID layout");
static_assert(std::is_standard_layout<gdkabi_guid>::value, "GUID layout");
static_assert(sizeof(gdkabi_hresult) == 4, "HRESULT is 32-bit");
static_assert(GDKABI_ERA_AVAILABLE == 0, "no ERA VM is provided by this layer");

int main()
{
    uint32_t run = 0, failed = 0;

    std::printf("gdk-abi C++ consumer, layer %s\n", gdkabi_version());

    if (gdkabi_selftest(&run, &failed) != GDKABI_S_OK || failed != 0) {
        std::printf("selftest failed (%u/%u)\n", failed, run);
        return 1;
    }

    // Boundary calls are expected to fail; a success here would be a defect.
    if (gdkabi_era_activate_app() != GDKABI_E_BOUNDARY) {
        std::printf("boundary contract violated\n");
        return 1;
    }

    gdkabi_xmem_stats stats{};
    if (gdkabi_xmem_get_stats(&stats) != GDKABI_S_OK) {
        std::printf("stats call failed\n");
        return 1;
    }

    std::printf("C++ consumer ok (%u internal checks)\n", run);
    return 0;
}
