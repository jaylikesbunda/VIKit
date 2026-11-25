/* devicex_iids.h -- public GUIDs used by the proxy.
 *
 * Values are copied from the Windows SDK d3d12.h DEFINE_GUID block (verified by
 * tools/devicex-proxy/inventory/gen_slot_tables.py).  They are declared local
 * to avoid depending on a particular import library's GUID exports.
 */
#ifndef DEVICEX_IIDS_H
#define DEVICEX_IIDS_H

#include <windows.h>

#define DEVICEX_GUID(a,b,c,d,e,f,g,h,i,j,k) \
    { 0x##a##u, 0x##b##u, 0x##c##u, { 0x##d, 0x##e, 0x##f, 0x##g, 0x##h, 0x##i, 0x##j, 0x##k } }

static const GUID devicex_iid_IUnknown_v =
    DEVICEX_GUID(00000000,0000,0000,c0,00,00,00,00,00,00,46);
static const GUID devicex_iid_ID3D12Object_v =
    DEVICEX_GUID(c4fec28f,7966,4e95,9f,94,f4,31,cb,56,c3,b8);
static const GUID devicex_iid_ID3D12DeviceChild_v =
    DEVICEX_GUID(905db94b,a00c,4140,9d,f5,2b,64,ca,9e,a3,57);
static const GUID devicex_iid_ID3D12Pageable_v =
    DEVICEX_GUID(63ee58fb,1268,4835,86,da,f0,08,ce,62,f0,d6);
static const GUID devicex_iid_ID3D12Device_v =
    DEVICEX_GUID(189819f1,1db6,4b57,be,54,18,21,33,9b,85,f7);
static const GUID devicex_iid_ID3D12Device1_v =
    DEVICEX_GUID(77acce80,638e,4e65,88,95,c1,f2,33,86,86,3e);
static const GUID devicex_iid_ID3D12Device2_v =
    DEVICEX_GUID(30baa41e,b15b,475c,a0,bb,1a,f5,c5,b6,43,28);
static const GUID devicex_iid_ID3D12Device3_v =
    DEVICEX_GUID(81dadc15,2bad,4392,93,c5,10,13,45,c4,aa,98);
static const GUID devicex_iid_ID3D12Device4_v =
    DEVICEX_GUID(e865df17,a9ee,46f9,a4,63,30,98,31,5a,a2,e5);
static const GUID devicex_iid_ID3D12Device5_v =
    DEVICEX_GUID(8b4f173b,2fea,4b80,8f,58,43,07,19,1a,b9,5d);
static const GUID devicex_iid_ID3D12Device6_v =
    DEVICEX_GUID(c70b221b,40e4,4a17,89,af,02,5a,07,27,a6,dc);
static const GUID devicex_iid_ID3D12Device7_v =
    DEVICEX_GUID(5c014b53,68a1,4b9b,8b,d1,dd,60,46,b9,35,8b);
static const GUID devicex_iid_ID3D12Device8_v =
    DEVICEX_GUID(9218e6bb,f944,4f7e,a7,5c,b1,b2,c7,b7,01,f3);
static const GUID devicex_iid_ID3D12Device9_v =
    DEVICEX_GUID(4c80e962,f032,4f60,bc,9e,eb,c2,cf,a1,d8,3c);
static const GUID devicex_iid_ID3D12Device10_v =
    DEVICEX_GUID(517f8718,aa66,49f9,b0,2b,a7,ab,89,c0,60,31);
static const GUID devicex_iid_ID3D12Device11_v =
    DEVICEX_GUID(5405c344,d457,444e,b4,dd,23,66,e4,5a,ee,39);
static const GUID devicex_iid_ID3D12Device12_v =
    DEVICEX_GUID(5af5c532,4c91,4cd0,b5,41,15,a4,05,39,5f,c5);
static const GUID devicex_iid_ID3D12Device13_v =
    DEVICEX_GUID(14eecffc,4df8,40f7,a1,18,5c,81,6f,45,69,5e);
static const GUID devicex_iid_ID3D12Device14_v =
    DEVICEX_GUID(5f6e592d,d895,44c2,8e,4a,88,ad,49,26,d3,23);
static const GUID devicex_iid_ID3D12PipelineState_v =
    DEVICEX_GUID(765a30f3,f624,4c6f,a8,28,ac,e9,48,62,24,45);
static const GUID devicex_iid_ID3D12ProtectedResourceSession_v =
    DEVICEX_GUID(6cd696f4,f289,40cc,80,91,5a,6c,0a,09,9c,3d);
static const GUID devicex_iid_ID3D12ProtectedResourceSession1_v =
    DEVICEX_GUID(d6f12dd6,76fb,406e,89,61,42,96,ee,fc,04,09);

static const GUID* const devicex_device_family_iids[] = {
    &devicex_iid_IUnknown_v,
    &devicex_iid_ID3D12Object_v,
    &devicex_iid_ID3D12DeviceChild_v,
    &devicex_iid_ID3D12Pageable_v,
    &devicex_iid_ID3D12Device_v,
    &devicex_iid_ID3D12Device1_v,
    &devicex_iid_ID3D12Device2_v,
    &devicex_iid_ID3D12Device3_v,
    &devicex_iid_ID3D12Device4_v,
    &devicex_iid_ID3D12Device5_v,
    &devicex_iid_ID3D12Device6_v,
    &devicex_iid_ID3D12Device7_v,
    &devicex_iid_ID3D12Device8_v,
    &devicex_iid_ID3D12Device9_v,
    &devicex_iid_ID3D12Device10_v,
    &devicex_iid_ID3D12Device11_v,
    &devicex_iid_ID3D12Device12_v,
    &devicex_iid_ID3D12Device13_v,
    &devicex_iid_ID3D12Device14_v,
    NULL,
};

/* Child-interface IIDs (public d3d12.h) used by the Xbox-ABI child adapters. */
static const GUID devicex_iid_ID3D12Resource_v =
    DEVICEX_GUID(696442be,a72e,4059,bc,79,5b,5c,98,04,0f,ad);
static const GUID devicex_iid_ID3D12Resource1_v =
    DEVICEX_GUID(9d5e227a,4430,4161,88,b3,3e,ca,6b,b1,6e,19);
static const GUID devicex_iid_ID3D12Resource2_v =
    DEVICEX_GUID(be36ec3b,ea85,4aeb,a4,5a,e9,d7,64,04,a4,95);
static const GUID devicex_iid_ID3D12DescriptorHeap_v =
    DEVICEX_GUID(8efb471d,616c,4f49,90,f7,12,7b,b7,63,fa,51);
static const GUID devicex_iid_ID3D12CommandQueue_v =
    DEVICEX_GUID(0ec870a6,5d7e,4c22,8c,fc,5b,aa,e0,76,16,ed);
static const GUID devicex_iid_ID3D12CommandAllocator_v =
    DEVICEX_GUID(6102dee4,af59,4b09,b9,99,b4,4d,73,f0,9b,24);
static const GUID devicex_iid_ID3D12CommandList_v =
    DEVICEX_GUID(7116d91c,e7e4,47ce,b8,c6,ec,81,68,f4,37,e5);
static const GUID devicex_iid_ID3D12Fence_v =
    DEVICEX_GUID(0a753dcf,c4d8,4b91,ad,f6,be,5a,60,d9,5a,76);
static const GUID devicex_iid_ID3D12Fence1_v =
    DEVICEX_GUID(433685fe,e22b,4ca0,a8,db,b5,b4,f4,dd,0e,4a);
static const GUID devicex_iid_ID3D12RootSignature_v =
    DEVICEX_GUID(c54a6b66,72df,4ee8,8b,e5,a9,46,a1,42,92,14);
/* Console-only command-list IID: the DMA (copy) list.  Measured MULTI
 * (SPEC section 1: OMK dma_list.rs, TUX guids.rs, SCARAB via LEO section 4.1). */
static const GUID devicex_iid_ID3D12XboxDmaCommandList_v =
    DEVICEX_GUID(30bc77b9,8379,4b25,95,de,b8,58,8c,42,27,5d);

/* ID3D12GraphicsCommandList .. List10, with the public slot count of each. */
static const struct { GUID iid; unsigned slots; } devicex_list_levels[] = {
    { DEVICEX_GUID(7013c015,d161,4b63,a0,8c,23,85,52,dd,8a,cc), 86 },
    { DEVICEX_GUID(34ed2808,ffe6,4c2b,b1,1a,ca,bd,2b,0c,59,e1), 84 },
    { DEVICEX_GUID(ee936ef9,599d,4d28,93,8e,23,c4,ad,05,ce,51), 82 },
    { DEVICEX_GUID(dd171223,8b61,4769,90,e3,16,0c,cd,e4,e2,c1), 81 },
    { DEVICEX_GUID(c3827890,e548,4cfa,96,cf,56,89,a9,37,0f,80), 80 },
    { DEVICEX_GUID(55050859,4024,474c,87,f5,64,72,ea,ee,44,ea), 79 },
    { DEVICEX_GUID(8754318e,d3a9,4541,98,cf,64,5b,50,dc,48,74), 77 },
    { DEVICEX_GUID(6fda83a7,b84c,4e38,9a,c8,c7,bd,22,01,6b,3d), 68 },
    { DEVICEX_GUID(38c3e585,ff17,412c,91,50,4f,c6,f9,d7,2a,28), 67 },
    { DEVICEX_GUID(553103fb,1fe7,4557,bb,38,94,6d,7d,0e,7c,a7), 66 },
    { DEVICEX_GUID(5b160d0f,ac1b,4185,8b,a8,b3,ae,42,a5,a4,55), 60 },
};

#endif /* DEVICEX_IIDS_H */
