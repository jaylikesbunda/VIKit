// one-off cross-check: C bitstream scanner vs dxc -dumpbin receipt (static read of PE bytes)
#include <cstdio>
#include <cstring>
#include <vector>
#include <cstdint>
#include "devicex/devicex_proxy.h"
int main(int argc, char** argv) {
  if (argc < 2) { std::printf("usage: dxil_scan <pe>
"); return 2; }
  FILE* f = std::fopen(argv[1], "rb"); std::vector<unsigned char> d;
  std::fseek(f, 0, SEEK_END); d.resize(std::ftell(f)); std::fseek(f, 0, SEEK_SET); std::fread(d.data(), 1, d.size(), f); std::fclose(f);
  int n = 0;
  for (size_t i = 0; i + 32 < d.size(); i++) {
    if (std::memcmp(&d[i], "DXBC", 4)) continue;
    uint32_t size; std::memcpy(&size, &d[i + 24], 4);
    char first[64]; uint32_t cnt = 0;
    int r = devicex_dxil_xbox_intrinsics(&d[i], size, first, sizeof(first), &cnt);
    std::printf("%d %u %d %u %s\n", n++, size, r, cnt, first);
  }
}
