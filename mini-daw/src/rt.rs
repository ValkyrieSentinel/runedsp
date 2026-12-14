//! Watching the real-time rule from the inside.
//!
//! Everything called from `Engine::process` must not allocate, lock or do
//! I/O (see the crate docs). This module makes that checkable:
//!
//! - [`AudioScope`] marks the current thread as "inside an audio block" for
//!   as long as it lives. The engine and the JACK callback open one.
//! - [`CountingAlloc`] is a global allocator that counts allocations made
//!   inside such a scope. The mini-daw program installs it, so the status
//!   line can say "the audio thread allocated N times" (a CLAP plugin that
//!   allocates shows up here too), and the tests install it to fail on any
//!   allocation in the engine.
//! - [`mini_daw_block_begin`] / [`mini_daw_block_end`] / [`mini_daw_xrun`]
//!   are empty functions with fixed names, so a tracer (tools/rt-trace.sh,
//!   bpftrace) can hook the start and end of every audio block and every
//!   xrun with uprobes, without any cost when nobody is tracing.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering};

thread_local! {
    // const and no destructor: safe to touch from inside the allocator
    static DEPTH: Cell<u32> = const { Cell::new(0) };
}

static AUDIO_ALLOCS: AtomicU64 = AtomicU64::new(0);
static AUDIO_FREES: AtomicU64 = AtomicU64::new(0);
static AUDIO_ALLOC_BYTES: AtomicU64 = AtomicU64::new(0);

/// While alive, the current thread counts as running audio. Nests.
pub struct AudioScope(());

impl AudioScope {
    #[inline]
    pub fn enter() -> Self {
        DEPTH.with(|d| d.set(d.get() + 1));
        AudioScope(())
    }
}

impl Drop for AudioScope {
    #[inline]
    fn drop(&mut self) {
        DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    }
}

/// True inside an [`AudioScope`] on this thread.
#[inline]
pub fn in_audio() -> bool {
    DEPTH.with(|d| d.get() > 0)
}

/// Allocations made inside an audio scope since the program started, on any
/// thread. Only counted when [`CountingAlloc`] is the global allocator.
pub fn audio_allocations() -> u64 {
    AUDIO_ALLOCS.load(Ordering::Relaxed)
}

/// Frees made inside an audio scope (freeing can take the allocator's lock
/// as much as allocating can).
pub fn audio_frees() -> u64 {
    AUDIO_FREES.load(Ordering::Relaxed)
}

/// Bytes asked for by those allocations.
pub fn audio_allocated_bytes() -> u64 {
    AUDIO_ALLOC_BYTES.load(Ordering::Relaxed)
}

/// The system allocator, counting what happens inside an audio scope.
/// Install with `#[global_allocator] static A: CountingAlloc = CountingAlloc;`
pub struct CountingAlloc;

#[inline]
fn note_alloc(size: usize) {
    if DEPTH.try_with(|d| d.get() > 0).unwrap_or(false) {
        AUDIO_ALLOCS.fetch_add(1, Ordering::Relaxed);
        AUDIO_ALLOC_BYTES.fetch_add(size as u64, Ordering::Relaxed);
    }
}

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note_alloc(layout.size());
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        note_alloc(layout.size());
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        note_alloc(new_size);
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if DEPTH.try_with(|d| d.get() > 0).unwrap_or(false) {
            AUDIO_FREES.fetch_add(1, Ordering::Relaxed);
        }
        unsafe { System.dealloc(ptr, layout) }
    }
}

/// Called at the start of every audio block. Empty on purpose: a uprobe
/// point for tools/rt-trace.bt.
#[unsafe(no_mangle)]
#[inline(never)]
pub extern "C" fn mini_daw_block_begin(frames: u32, sample_rate: u32) {
    // an empty asm block counts as a side effect, so the optimiser keeps
    // the function and every call to it (black_box alone is not enough)
    unsafe {
        std::arch::asm!("/* {0} {1} */", in(reg) frames as u64, in(reg) sample_rate as u64, options(nostack, preserves_flags))
    }
}

/// Called at the end of every audio block. See [`mini_daw_block_begin`].
#[unsafe(no_mangle)]
#[inline(never)]
pub extern "C" fn mini_daw_block_end(frames: u32) {
    unsafe {
        std::arch::asm!("/* {0} */", in(reg) frames as u64, options(nostack, preserves_flags))
    }
}

/// Called when JACK reports an xrun (a block that came too late, heard as a
/// click). See [`mini_daw_block_begin`].
#[unsafe(no_mangle)]
#[inline(never)]
pub extern "C" fn mini_daw_xrun() {
    unsafe { std::arch::asm!("", options(nostack, preserves_flags)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scope_nests() {
        assert!(!in_audio());
        let a = AudioScope::enter();
        let b = AudioScope::enter();
        drop(a);
        assert!(in_audio());
        drop(b);
        assert!(!in_audio());
    }
}
