//! Discord's window size on Linux, measured from GPUI's mouse-move events: a
//! native Wayland surface hands out no geometry, X cannot see it, and GPUI
//! keeps the size in `Window` fields no locator reaches. The listener rides on
//! the stack floating panels are drawn in, which spans the window.

use std::{
   ffi::c_void,
   sync::{
      Mutex,
      OnceLock,
      PoisonError,
      atomic::{
         AtomicBool,
         Ordering,
      },
   },
};

use phoenix_sigs::locate::scroll::MouseMove;

use crate::gpui::{
   RawDiv,
   RcFnVtbl,
};

static MOVES: OnceLock<MouseMove> = OnceLock::new();

static WINDOW: Mutex<Option<(f32, f32)>> = Mutex::new(None);

static WINDOW_VTBL: RcFnVtbl = RcFnVtbl::zst(on_window_move as *const c_void);

pub fn install(ix: &crate::located::LazyIndex<'_>) {
   // The listener goes into a div's `Interactivity`, which only the modal's
   // dismiss locators reach.
   if !crate::modal::has_interactivity() {
      log::warn!("window: no div interactivity in this build, the window's size stays unknown");
      return;
   }
   match crate::located::get("scroll::mouse_move", || {
      phoenix_sigs::locate::scroll::mouse_move(ix)
   }) {
      Ok(moves) => {
         let _ = MOVES.set(moves);
      },
      Err(err) => log::warn!("window: {err}, the window's size stays unknown"),
   }
}

/// The window as the last mouse move over a tracked div measured it. A resize
/// with no panel shown lands on the next move.
pub fn size() -> Option<(f32, f32)> {
   *WINDOW.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Measures the window from `div`, which must span it.
pub fn track(div: &mut RawDiv) {
   let Some(moves) = MOVES.get().copied() else {
      return;
   };
   let Some(interactivity) = crate::modal::interactivity(div) else {
      return;
   };
   // SAFETY: `interactivity` is the div's live `Interactivity`, and
   // `listeners` the offset of a `Vec` inside it that `sigs` checked against
   // the struct's size.
   let listeners = unsafe { interactivity.add(moves.listeners) };
   if !holds_listeners(listeners) {
      static WARNED: AtomicBool = AtomicBool::new(false);
      if !WARNED.swap(true, Ordering::Relaxed) {
         log::warn!("window: the overlay's listeners are not a vector, the window is not tracked");
      }
      return;
   }
   // The listener reads nothing through its `self`, but a `Box<dyn Fn>` holds
   // a non-null pointer, so it gets one that is never dereferenced.
   let data = std::ptr::without_provenance_mut::<u8>(1);
   // SAFETY: `listeners` is a live `Vec` inside the div's `Interactivity`
   // whose capacity and buffer were just checked; `push` is Discord's own
   // push for it, and `WINDOW_VTBL` is zero-sized, so GPUI neither reads nor
   // frees `data`.
   unsafe {
      crate::gpui::push_listener(
         moves.push,
         listeners.cast::<c_void>(),
         data,
         &raw const WINDOW_VTBL,
      );
   }
}

/// Whether `vec` reads as the `Vec` of two-word boxes a push extends: no more
/// items than room, a capacity whose bytes fit an allocation, and a buffer
/// aligned for them (dangling while it holds none). A push past a capacity it
/// trusts writes outside the buffer.
fn holds_listeners(vec: *const u8) -> bool {
   // SAFETY: `vec` points into the live `Interactivity` the caller read it
   // from, at a `[cap, ptr, len]` the locator found there.
   let held = unsafe { vec.cast::<crate::discord::RawVec>().read_unaligned() };
   held.len <= held.cap
      && held
         .cap
         .checked_mul(2 * size_of::<usize>())
         .is_some_and(|bytes| isize::try_from(bytes).is_ok())
      && !held.ptr.is_null()
      && held.ptr.addr().is_multiple_of(align_of::<usize>())
}

/// # Safety
///
/// Called by GPUI with the live hitbox of the div this was pushed onto.
unsafe fn on_window_move(
   _data: *const u8,
   _event: *const u8,
   _phase: u8,
   hitbox: *const c_void,
   _window: *const c_void,
   _app: *mut u8,
) {
   let _ = std::panic::catch_unwind(|| {
      let Some(moves) = MOVES.get().copied() else {
         return;
      };
      // SAFETY: this listener's live hitbox, whose `bounds` is an origin then
      // a size, two `f32` each, at the offset `sigs` decoded.
      let [left, top, width, height] = unsafe {
         hitbox
            .cast::<u8>()
            .add(moves.hitbox_bounds)
            .cast::<[f32; 4]>()
            .read_unaligned()
      };
      // The div starts at the window's origin, so its far edge is the
      // window's size.
      let size = (left + width, top + height);
      // NaN or infinity would pin or unbound every panel's placement, so
      // the last real size stays.
      if !(size.0.is_finite() && size.1.is_finite() && size.0 > 0.0 && size.1 > 0.0) {
         return;
      }
      let was = WINDOW.lock().unwrap_or_else(PoisonError::into_inner).replace(size);
      // The frame this move belongs to was laid out against the old size.
      if was != Some(size) {
         crate::modal::refresh_overlays();
      }
   });
}
