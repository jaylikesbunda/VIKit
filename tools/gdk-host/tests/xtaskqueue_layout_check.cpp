// xtaskqueue_layout_check.cpp -- ABI cross-check of gdkhost/xtaskqueue.h
// against the public XTaskQueue.h / XAsync.h / XAsyncProvider.h headers of
// the libHttpClient oracle.  Compiled only by the differential build
// (extract/vice-parity/runtime-thunks/diff), with the oracle's public
// include directory on the path.  Every check is a static_assert, so a
// layout drift is a compile error; the executable just prints the table.
#include "pch.h"   // oracle shim: <windows.h>, pal.h, XTaskQueue.h, XAsync*.h
#include "gdkhost/xtaskqueue.h"
#include <cstddef>
#include <cstdio>

#define SAME_SIZE(a, b) static_assert(sizeof(a) == sizeof(b), "sizeof " #a " != " #b)
#define SAME_OFF(a, fa, b, fb) static_assert(offsetof(a, fa) == offsetof(b, fb), "offsetof " #a "." #fa)

SAME_SIZE(gdkhost_xasync_block, XAsyncBlock);
SAME_OFF(gdkhost_xasync_block, queue, XAsyncBlock, queue);
SAME_OFF(gdkhost_xasync_block, context, XAsyncBlock, context);
SAME_OFF(gdkhost_xasync_block, callback, XAsyncBlock, callback);
SAME_OFF(gdkhost_xasync_block, internal, XAsyncBlock, internal);
SAME_SIZE(((gdkhost_xasync_block*)0)->internal, ((XAsyncBlock*)0)->internal);

SAME_SIZE(gdkhost_xasync_provider_data, XAsyncProviderData);
SAME_OFF(gdkhost_xasync_provider_data, async, XAsyncProviderData, async);
SAME_OFF(gdkhost_xasync_provider_data, bufferSize, XAsyncProviderData, bufferSize);
SAME_OFF(gdkhost_xasync_provider_data, buffer, XAsyncProviderData, buffer);
SAME_OFF(gdkhost_xasync_provider_data, context, XAsyncProviderData, context);

SAME_SIZE(gdkhost_xtaskqueue_registration_token, XTaskQueueRegistrationToken);
SAME_OFF(gdkhost_xtaskqueue_registration_token, token, XTaskQueueRegistrationToken, token);
SAME_SIZE(gdkhost_xtaskqueue_handle, XTaskQueueHandle);
SAME_SIZE(gdkhost_xtaskqueue_port_handle, XTaskQueuePortHandle);
SAME_SIZE(gdkhost_xtaskqueue_dispatch_mode, XTaskQueueDispatchMode);
SAME_SIZE(gdkhost_xtaskqueue_port, XTaskQueuePort);
SAME_SIZE(gdkhost_xasync_op, XAsyncOp);
SAME_SIZE(gdkhost_hresult, HRESULT);

static_assert(GDKHOST_XTASKQUEUE_MODE_MANUAL == (uint32_t)XTaskQueueDispatchMode::Manual, "Manual");
static_assert(GDKHOST_XTASKQUEUE_MODE_THREAD_POOL == (uint32_t)XTaskQueueDispatchMode::ThreadPool, "ThreadPool");
static_assert(GDKHOST_XTASKQUEUE_MODE_SERIALIZED_THREAD_POOL == (uint32_t)XTaskQueueDispatchMode::SerializedThreadPool, "Serialized");
static_assert(GDKHOST_XTASKQUEUE_MODE_IMMEDIATE == (uint32_t)XTaskQueueDispatchMode::Immediate, "Immediate");
static_assert(GDKHOST_XTASKQUEUE_PORT_WORK == (uint32_t)XTaskQueuePort::Work, "Work");
static_assert(GDKHOST_XTASKQUEUE_PORT_COMPLETION == (uint32_t)XTaskQueuePort::Completion, "Completion");
static_assert(GDKHOST_XASYNC_OP_BEGIN == (uint32_t)XAsyncOp::Begin, "Begin");
static_assert(GDKHOST_XASYNC_OP_DO_WORK == (uint32_t)XAsyncOp::DoWork, "DoWork");
static_assert(GDKHOST_XASYNC_OP_GET_RESULT == (uint32_t)XAsyncOp::GetResult, "GetResult");
static_assert(GDKHOST_XASYNC_OP_CANCEL == (uint32_t)XAsyncOp::Cancel, "Cancel");
static_assert(GDKHOST_XASYNC_OP_CLEANUP == (uint32_t)XAsyncOp::Cleanup, "Cleanup");

// Function shapes: the gdk-host function types must be call-compatible
// with the public declarations (same parameter list, same result width).
static_assert(sizeof(decltype(XTaskQueueDispatch(nullptr, XTaskQueuePort::Work, 0))) ==
              sizeof(decltype(gdkhost_xtaskqueue_dispatch(nullptr, 0, 0))), "Dispatch result");
static_assert(sizeof(decltype(XTaskQueueGetCurrentProcessTaskQueue(nullptr))) ==
              sizeof(decltype(gdkhost_xtaskqueue_get_current_process_task_queue(nullptr))), "GetCurrent result");

int main()
{
    std::printf("XAsyncBlock          size=%zu (gdkhost %zu)\n", sizeof(XAsyncBlock), sizeof(gdkhost_xasync_block));
    std::printf("XAsyncProviderData   size=%zu (gdkhost %zu)\n", sizeof(XAsyncProviderData), sizeof(gdkhost_xasync_provider_data));
    std::printf("XTaskQueueRegistrationToken size=%zu\n", sizeof(XTaskQueueRegistrationToken));
    std::printf("offsets queue=%zu context=%zu callback=%zu internal=%zu\n",
                offsetof(XAsyncBlock, queue), offsetof(XAsyncBlock, context),
                offsetof(XAsyncBlock, callback), offsetof(XAsyncBlock, internal));
    std::printf("layout check: all static assertions passed\n");
    return 0;
}
