//! In-game menu host: layout and the present-time draw pass.
//!
//! Off unless `LARP_MENU=1` (or the legacy `VICTORY_MENU=1`): no pass, no
//! atlas, no extra input work. While the menu is closed the present reads one
//! atomic flag and returns.

mod layout;
mod render;

use std::sync::Mutex;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;

use crate::host::Host;

pub(crate) use render::Renderer;

/// The renderer lives across presents; the presenter's thread records it.
static RENDERER: Mutex<Option<Renderer>> = Mutex::new(None);

/// DPI scale for the window, 1 to 3.
fn dpi_scale() -> u32 {
    let dpi = crate::host::shown_dpi().map(|(dpi, _)| dpi).unwrap_or(96);
    ((dpi + 48) / 96).clamp(1, 3)
}

/// Draw the menu over `back` (in `COPY_DEST`; left in `PRESENT` when this
/// returns true). Returns false when the menu is closed or there is nothing
/// to draw, leaving the caller's normal transition untouched.
pub(crate) fn draw(
    host: &Host,
    list: &ID3D12GraphicsCommandList,
    back: &ID3D12Resource,
    (width, height): (u32, u32),
    format: DXGI_FORMAT,
    slot: usize,
) -> bool {
    // One atomic load while the menu is closed or off.
    let Some(snapshot) = larp_core::menu::snapshot() else {
        return false;
    };
    let scale = dpi_scale();
    let laid_out = layout::layout(&snapshot, width, height, scale);
    larp_core::menu::set_rows(laid_out.rows);
    let mut held = RENDERER.lock().unwrap_or_else(|e| e.into_inner());
    if held.is_none() {
        match render::make(host, format) {
            Ok(made) => *held = Some(made),
            Err(error) => {
                tracing::warn!(%error, "menu: could not make its pipeline");
                return false;
            }
        }
    }
    let Some(renderer) = held.as_mut() else {
        return false;
    };
    let drew = renderer.record(host, list, back, (width, height), format, &laid_out.draw, slot);
    if drew {
        static ONCE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !ONCE.swap(true, std::sync::atomic::Ordering::Relaxed) {
            tracing::info!(
                quads = laid_out.draw.quads.len(),
                scale,
                rows = laid_out.rows,
                "menu: pass drew at output resolution"
            );
        }
    }
    drop(held);
    // Callbacks with no script tick run here, and state is flushed at most
    // once a second. Both are cheap while closed, and `draw` is not reached
    // then.
    larp_core::menu::pump_from_present();
    larp_core::menu::flush();
    drew
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8G8B8A8_UNORM;

    /// The pipeline is accepted by the device (no draw, no swap chain).
    #[test]
    fn the_menu_pipeline_is_made() {
        let Some(host) = crate::host::host() else {
            eprintln!("skipping menu pipeline: no D3D12 device");
            return;
        };
        match render::make(host, DXGI_FORMAT_R8G8B8A8_UNORM) {
            Ok(_) => {}
            Err(error) => panic!("menu pipeline refused: {error}"),
        }
    }
}
