use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use windows::Win32::Graphics::Direct3D12::{
    D3D12_HEAP_DESC, D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS, D3D12_HEAP_PROPERTIES,
    D3D12_HEAP_TYPE_DEFAULT, ID3D12Heap,
};

const HEAP: u64 = 16 << 20;
const LARGEST: u64 = 1 << 20;
const ALIGN: u64 = 1 << 16;
const SLACK: u64 = 64 << 20;

struct Counts {
    live: AtomicU64,
    kept: AtomicU64,
}

static COUNTS: Counts = Counts { live: AtomicU64::new(0), kept: AtomicU64::new(0) };

struct Book;

impl Drop for Book {
    fn drop(&mut self) {
        COUNTS.kept.fetch_sub(HEAP, Relaxed);
    }
}

pub(crate) struct Placed {
    _book: Arc<Book>,
    bytes: u64,
}

impl Drop for Placed {
    fn drop(&mut self) {
        COUNTS.live.fetch_sub(self.bytes, Relaxed);
    }
}

struct Now {
    heap: ID3D12Heap,
    next: u64,
    book: Arc<Book>,
}

static SLABS: Mutex<Option<Now>> = Mutex::new(None);

pub(crate) fn place(size: u64) -> Option<(ID3D12Heap, u64, Placed)> {
    if size == 0 || size > LARGEST {
        return None;
    }
    let bytes = size.next_multiple_of(ALIGN);
    let old = {
        let mut current = SLABS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(now) = current.as_mut()
            && let Some(end) = now.next.checked_add(bytes)
            && end <= HEAP
        {
            let at = now.next;
            now.next = end;
            COUNTS.live.fetch_add(bytes, Relaxed);
            let placed = Placed { _book: now.book.clone(), bytes };
            return Some((now.heap.clone(), at, placed));
        }
        current.take()
    };
    drop(old);
    let live = COUNTS.live.load(Relaxed);
    let kept = COUNTS.kept.load(Relaxed);
    if kept.saturating_add(HEAP) > live.saturating_add(bytes).saturating_mul(2).saturating_add(SLACK) {
        return None;
    }
    let heap = make()?;
    let book = Arc::new(Book);
    let placed = Placed { _book: book.clone(), bytes };
    let replaced = {
        let mut current = SLABS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(now) = current.as_mut()
            && let Some(end) = now.next.checked_add(bytes)
            && end <= HEAP
        {
            let at = now.next;
            now.next = end;
            COUNTS.live.fetch_add(bytes, Relaxed);
            let p = Placed { _book: now.book.clone(), bytes };
            let h = now.heap.clone();
            drop(current);
            drop(placed);
            drop(book);
            drop(heap);
            return Some((h, at, p));
        }
        COUNTS.kept.fetch_add(HEAP, Relaxed);
        COUNTS.live.fetch_add(bytes, Relaxed);
        current.replace(Now { heap: heap.clone(), next: bytes, book })
    };
    drop(replaced);
    Some((heap, 0, placed))
}

fn make() -> Option<ID3D12Heap> {
    let host = crate::host::host()?;
    let desc = D3D12_HEAP_DESC {
        SizeInBytes: HEAP,
        Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
        Alignment: 0,
        Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
    };
    let mut heap: Option<ID3D12Heap> = None;
    // SAFETY: a plain heap creation.
    let made = unsafe { host.device.CreateHeap(&desc, &mut heap) };
    let Some(heap) = made.as_ref().ok().and(heap) else {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::warn!(error = ?made.err(), "host copies: no heap to place them in: each is made on its own (said once)")
        });
        return None;
    };
    crate::hostmem::heap(crate::hostmem::Pool::Copies, &heap);
    crate::residency::set_heap(&host.device, &heap, crate::residency::Priority::Elevated);
    crate::host::name(&heap, || "host copies of memory the GPU owns".to_owned());
    Some(heap)
}
