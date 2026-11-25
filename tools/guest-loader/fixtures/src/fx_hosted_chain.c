/* fx_hosted_chain -- the staged startup chain, all against gdk-host.
 *
 * XGameRuntimeInitialize -> XPackageMount -> XMemAlloc ->
 * D3D12SerializeVersionedRootSignature -> XAudio2Create.
 *
 * This is the core-boot ABI test: every import here is a proven-exact
 * hosted entry (XGameRuntimeInitialize, XPackageMount,
 * XPackageCloseMountHandle, XMemAlloc, XMemFree,
 * D3D12SerializeVersionedRootSignature, XAudio2_9!#1), so the fixture runs
 * WITHOUT --allow-source-abi and the ABI gate must not stop it.
 *
 * EXPECTS: every stage through first_audio_call; no first failure; zero
 * abi_refused imports.  Pass --content-root so the host package seam can
 * mount a local directory.
 */
#include <windows.h>
#include <stdio.h>
#include <string.h>

__declspec(dllimport) void* XMemAlloc(size_t size, unsigned long long attributes);
__declspec(dllimport) void  XMemFree(void* p, unsigned long long attributes);
__declspec(dllimport) long  XGameRuntimeInitialize(void);
__declspec(dllimport) void  XGameRuntimeUninitialize(void);
__declspec(dllimport) long  XPackageMount(const char* identifier, void** mount);
__declspec(dllimport) void  XPackageCloseMountHandle(void* mount);
__declspec(dllimport) long  D3D12SerializeVersionedRootSignature(
    const void* desc, void** blob, void** error_blob);
__declspec(dllimport) long  XAudio2Create(void** engine, unsigned flags,
                                          unsigned processor);

typedef struct {
    unsigned version;
    struct {
        unsigned num_parameters;
        const void* parameters;
        unsigned num_static_samplers;
        const void* static_samplers;
        unsigned flags;
    } desc;
} versioned_root_signature_desc;

int main(void)
{
    versioned_root_signature_desc desc;
    void* mount = NULL;
    void* blob = NULL;
    void* error_blob = NULL;
    void* memory;
    long hr_init, hr_mount, hr_d3d, hr_audio;

    hr_init = XGameRuntimeInitialize();
    hr_mount = XPackageMount("fixture", &mount);
    memory = XMemAlloc(256, 0x05E50000ull);

    memset(&desc, 0, sizeof(desc));
    desc.version = 1;
    hr_d3d = D3D12SerializeVersionedRootSignature(&desc, &blob, &error_blob);
    hr_audio = XAudio2Create(NULL, 0, 0);

    printf("fx_hosted_chain init=0x%08lX mount=0x%08lX mem=%d "
           "d3d12=0x%08lX audio=0x%08lX\n",
           (unsigned long)hr_init, (unsigned long)hr_mount, memory != NULL,
           (unsigned long)hr_d3d, (unsigned long)hr_audio);

    if (memory) XMemFree(memory, 0);
    if (mount) XPackageCloseMountHandle(mount);
    XGameRuntimeUninitialize();
    return 0;
}
