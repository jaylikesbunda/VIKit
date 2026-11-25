// Prints the devicex translation/provenance table as Markdown.
#include <cstdio>
#include "devicex/devicex_proxy.h"
int main() {
  std::printf("| id | object | slot | Xbox shape | PC target / action | tier | provenance |\n|---|---|---|---|---|---|---|\n");
  for (uint32_t i = 0; i < devicex_translation_count(); i++) {
    const devicex_translation_info* t = devicex_translation_get(i);
    const char* tier = t->tier == DEVICEX_TIER_STRICT ? "STRICT" : t->tier == DEVICEX_TIER_PROBE ? "PROBE" : "REFUSE";
    std::printf("| %s | %s | 0x%X | %s | %s | %s | %s |\n", t->id, t->object, t->slot_offset, t->xbox_shape, t->pc_target, tier, t->provenance);
  }
}
